use napi::bindgen_prelude::*;
use napi::JsString;
use napi_derive::napi;

const fn consecutive<const N: usize>(base: u16) -> [u16; N] {
    let mut values = [0; N];
    let mut i = 0;
    while i < N {
        values[i] = base + i as u16;
        i += 1;
    }
    values
}

const ASCII: [u16; 128] = consecutive(0);
const CYRILLIC: [u16; 64] = consecutive(0xc0);

// IDs below this range refer to a multibyte encoding or UTF-8.
pub(crate) const FIRST_ID: usize = 16;

mod identity;

struct ByteCode {
    ascii: bool,
    diff: [u8; 16],
    #[cfg(all(target_arch = "aarch64", target_endian = "little"))]
    split: [u8; 256],
    #[cfg(all(target_arch = "aarch64", target_endian = "little"))]
    latin: [u8; 128],
    decode: [u16; 256],
    pages: [u16; 256],
}

include!(concat!(env!("OUT_DIR"), "/single.rs"));

// A public registry can contain modified definitions, even under built-in
// names. Accept the precompiled mapping only on a complete match.
#[napi]
pub fn single_byte_id(encode: &[u16], decode: &[u16]) -> i32 {
    if encode.len() != 65536 {
        return -1;
    }
    let pages = encode.as_chunks::<256>().0;
    let found = MAPS.iter().position(|map| {
        map.decode == decode
            && map
                .pages
                .iter()
                .zip(pages)
                .all(|(&index, page)| PAGES[index as usize] == *page)
    });
    found.map_or(-1, |id| (id + FIRST_ID) as i32)
}

fn mapping(id: usize) -> Result<&'static ByteCode> {
    MAPS.get(id.wrapping_sub(FIRST_ID))
        .ok_or_else(|| Error::from_reason("Invalid codec"))
}

#[napi]
pub fn remap_narrow(
    env: &Env,
    #[napi(ts_arg_type = "Uint8Array")] bytes: napi::Unknown,
    id: u32,
) -> Result<()> {
    let table = mapping(id as usize)?;
    if !table.ascii {
        return Err(Error::from_reason("Invalid codec"));
    }
    crate::units::remap_bytes(env, bytes, |input| {
        if identity::unchanged(input, table) {
            return;
        }
        remap(input, table);
    })
}

// The adapter provides a separate copy of the input. The destination
// has exactly one byte per unit, since Latin-1 has no surrogate pairs.
pub(crate) fn write_latin1(id: usize, input: &[u8], out: &mut [u8]) -> Option<()> {
    let table = MAPS.get(id.checked_sub(FIRST_ID)?)?;
    #[cfg(all(target_arch = "aarch64", target_endian = "little"))]
    if table.ascii && input.len() >= 16 {
        arm64::latin(input, out, &table.latin);
        return Some(());
    }
    out.copy_from_slice(input);
    if !table.ascii || !input.is_ascii() {
        remap(out, table);
    }
    Some(())
}

fn remap(input: &mut [u8], table: &ByteCode) {
    let map = &PAGES[table.pages[0] as usize];
    #[cfg(all(target_arch = "aarch64", target_endian = "little"))]
    let start = if table.ascii {
        arm64::remap(input, &table.latin)
    } else {
        0
    };
    #[cfg(not(all(target_arch = "aarch64", target_endian = "little")))]
    let start = 0;
    for v in &mut input[start..] {
        *v = u8::try_from(map[*v as usize]).unwrap_or(b'?');
    }
}

impl ByteCode {
    #[inline]
    fn get(&self, unit: u16) -> u16 {
        let [page, offset] = unit.to_be_bytes();
        PAGES[self.pages[page as usize] as usize][offset as usize]
    }
}

pub(crate) fn encode_short(id: usize, input: &[u16], out: &mut [u8]) -> Result<usize> {
    let table = mapping(id)?;
    let mut i = 0;
    #[cfg(all(target_arch = "aarch64", target_endian = "little"))]
    if table.ascii && input.len() >= 16 {
        i = arm64::encode_range(id - FIRST_ID, table, input, out);
    }
    let mut pos = i;
    while i < input.len() {
        while let Some(block) = input[i..].first_chunk::<8>() {
            let Some(bytes) = mapped_bytes(block.map(|u| table.get(u)), b'?') else {
                break;
            };
            out[pos..pos + 8].copy_from_slice(&bytes);
            pos += 8;
            i += 8;
        }
        if i == input.len() {
            break;
        }
        let value = table.get(input[i]);
        i += 1;
        if value >= 0x200 && i < input.len() && input[i] & 0xfc00 == 0xdc00 {
            i += 1;
        }
        out[pos] = if value < 256 { value as u8 } else { b'?' };
        pos += 1;
    }
    Ok(pos)
}

// The N-API callback holds only an immutable, process-lifetime mapping.
// Select it once per codec, so a read needs only the input view. The
// binding never retains a JS handle, input buffer or converted string.
#[napi(ts_return_type = "(bytes: Uint8Array) => string | null")]
pub fn mapped_reader<'env>(env: &'env Env, id: u32) -> Result<napi::Unknown<'env>> {
    let table = mapping(id as usize)?;
    let mut reader = std::ptr::null_mut();
    // SAFETY: mapping returns a reference into the static MAPS array.
    // The callback below is the only user of the opaque data pointer.
    unsafe {
        napi::check_status!(napi::sys::napi_create_function(
            env.raw(),
            c"read".as_ptr(),
            4,
            Some(read_callback),
            std::ptr::from_ref(table).cast_mut().cast(),
            &mut reader
        ))?;
        napi::Unknown::from_napi_value(env.raw(), reader)
    }
}

unsafe extern "C" fn read_callback(
    raw: napi::sys::napi_env,
    info: napi::sys::napi_callback_info,
) -> napi::sys::napi_value {
    // SAFETY: Node supplies the current environment and call frame. Read
    // at most one argument. The static table is borrowed only for reading.
    let result = (|| unsafe {
        let mut data = std::ptr::null_mut();
        let mut first = std::ptr::null_mut();
        let mut count = 1;
        napi::check_status!(napi::sys::napi_get_cb_info(
            raw,
            info,
            &mut count,
            &mut first,
            std::ptr::null_mut(),
            &mut data
        ))?;
        if count == 0 || data.is_null() {
            return Err(Error::from_reason("Missing byte view"));
        }
        let table = &*data.cast::<ByteCode>();
        let env = Env::from_raw(raw);
        let bytes = napi::Unknown::from_napi_value(raw, first)?;
        let text = read_standard(&env, bytes, table)?;
        ToNapiValue::to_napi_value(raw, text)
    })();
    match result {
        Ok(value) => value,
        Err(error) => {
            // SAFETY: Return a pending exception in this callback's scope.
            unsafe { napi::JsError::from(error).throw_into(raw) };
            std::ptr::null_mut()
        }
    }
}

fn read_standard<'env>(
    env: &'env Env,
    bytes: napi::Unknown,
    table: &'static ByteCode,
) -> Result<Option<JsString<'env>>> {
    crate::units::read_bytes(env, bytes, |input| {
        if table.ascii
            && ((input.first().is_some_and(u8::is_ascii) && input.is_ascii())
                || (input.len() >= 128 && identity::unchanged(input, table)))
        {
            return env.create_string_latin1(input).map(Some);
        }
        if input.len() <= 192 {
            let mut units = [std::mem::MaybeUninit::uninit(); 192];
            #[cfg(all(target_arch = "aarch64", target_endian = "little"))]
            let start = if table.ascii && input.len() >= 16 {
                quick_decode(input, table, &mut units)
            } else {
                0
            };
            #[cfg(not(all(target_arch = "aarch64", target_endian = "little")))]
            let start = 0;
            for (slot, &byte) in units[start..].iter_mut().zip(&input[start..]) {
                slot.write(table.decode[byte as usize]);
            }
            // SAFETY: The block loop initialized the prefix. The scalar
            // loop initialized one unit per remaining byte.
            let chars = unsafe { std::slice::from_raw_parts(units.as_ptr().cast(), input.len()) };
            return env.create_string_utf16(chars).map(Some);
        }
        decode_table(env, input, &table.decode).map(Some)
    })
}

#[cfg(all(target_arch = "aarch64", target_endian = "little"))]
mod arm64;

// Windows-1251, PT154 and RK1048 map the main Cyrillic alphabet in order.
// Verify the table before using arithmetic in place of individual lookups.
#[cfg(target_arch = "x86_64")]
#[inline]
fn encode_letters(input: &[u16], out: &mut [u8]) -> usize {
    use std::arch::x86_64::*;
    let mut done = 0;
    // SAFETY: SSE2 is available on x86-64. Each iteration consumes two
    // vectors of eight UTF-16 units and writes one vector of 16 bytes.
    unsafe {
        for (src, dst) in input
            .as_chunks::<16>()
            .0
            .iter()
            .zip(out.as_chunks_mut::<16>().0)
        {
            let convert = |p| {
                let chars = _mm_loadu_si128(p);
                let zero = _mm_setzero_si128();
                let ascii = _mm_cmpeq_epi16(_mm_srli_epi16::<7>(chars), zero);
                let offset = _mm_sub_epi16(chars, _mm_set1_epi16(0x410));
                let letters = _mm_cmpeq_epi16(_mm_srli_epi16::<6>(offset), zero);
                let delta = _mm_and_si128(letters, _mm_set1_epi16(0x350));
                (_mm_sub_epi16(chars, delta), _mm_or_si128(ascii, letters))
            };
            let (a, x) = convert(src.as_ptr().cast());
            let (b, y) = convert(src.as_ptr().add(8).cast());
            if _mm_movemask_epi8(_mm_and_si128(x, y)) != 0xffff {
                break;
            }
            _mm_storeu_si128(dst.as_mut_ptr().cast(), _mm_packus_epi16(a, b));
            done += 16;
        }
    }
    done
}

#[cfg(not(any(
    target_arch = "x86_64",
    all(target_arch = "aarch64", target_endian = "little")
)))]
#[inline]
fn encode_letters(input: &[u16], out: &mut [u8]) -> usize {
    let mut done = 0;
    for (src, dst) in input
        .as_chunks::<16>()
        .0
        .iter()
        .zip(out.as_chunks_mut::<16>().0)
    {
        let mapped = src.map(|u| {
            if u < 128 {
                u
            } else if u.wrapping_sub(0x410) < 64 {
                u - 0x350
            } else {
                256
            }
        });
        if mapped.iter().any(|&u| u > 255) {
            break;
        }
        *dst = mapped.map(|u| u as u8);
        done += 16;
    }
    done
}

// A signed byte in [-64,-1] selects U+0410..U+044F. All other
// negative bytes use the exceptions in the first half of the table.
#[cfg(all(target_arch = "aarch64", target_endian = "little"))]
fn decode_letters<const EXTENDED: bool>(
    input: &[u8],
    map: &[u16; 256],
    out: &mut [std::mem::MaybeUninit<u16>],
) -> usize {
    use std::arch::aarch64::*;
    const BLOCK: usize = 256;

    let threshold = if EXTENDED { -80 } else { -64 };
    // In the extended loop, keep the 16 entries immediately below
    // the alphabet in registers. All other bytes still have to pass
    // the signed minimum check.
    // SAFETY: This interleaved load covers exactly map[176..192].
    let tab = unsafe { vld2q_u8(map.as_ptr().add(176).cast()) };
    let mut done = 0;
    for (src, dst) in input
        .as_chunks::<BLOCK>()
        .0
        .iter()
        .zip(out.as_chunks_mut::<BLOCK>().0)
    {
        // SAFETY: Each zip covers exactly 16 input bytes and 16 output
        // words. Uncommitted output is overwritten by the general decoder.
        unsafe {
            let mut minimum = vdupq_n_s8(127);
            for (bytes, slot) in src
                .as_chunks::<16>()
                .0
                .iter()
                .zip(dst.as_chunks_mut::<16>().0)
            {
                let data = vld1q_u8(bytes.as_ptr());
                let signed = vreinterpretq_s8_u8(data);
                minimum = vminq_s8(minimum, signed);
                let mask = vcltzq_s8(signed);
                let lo = vmlsq_u8(data, mask, vdupq_n_u8(0x50));
                let hi = vandq_u8(mask, vdupq_n_u8(4));
                let (lo, hi) = if EXTENDED {
                    // XOR maps just 0xb0..0xbf to the shuffle indices.
                    let index = veorq_u8(data, vdupq_n_u8(0xb0));
                    (vqtbx1q_u8(lo, tab.0, index), vqtbx1q_u8(hi, tab.1, index))
                } else {
                    (lo, hi)
                };
                vst2q_u8(slot.as_mut_ptr().cast(), uint8x16x2_t(lo, hi));
            }
            if vminvq_s8(minimum) < threshold {
                if EXTENDED {
                    break;
                }
                // Bytes 0x80..0xbf have signed values below -64. Each
                // flagged lane identifies one column of the block that
                // needs table lookups. SHRN packs four bits per column.
                let marked = vcltq_s8(minimum, vdupq_n_s8(threshold));
                let packed = vshrn_n_u16::<4>(vreinterpretq_u16_u8(marked));
                let mut lanes =
                    vget_lane_u64::<0>(vreinterpret_u64_u8(packed)) & 0x1111_1111_1111_1111;
                // A dense block is faster with the general decoder.
                if lanes.count_ones() > 3 {
                    break;
                }
                while lanes != 0 {
                    let lane = lanes.trailing_zeros() as usize / 4;
                    for offset in 0..BLOCK / 16 {
                        let index = offset * 16 + lane;
                        let byte = src[index];
                        if (128..192).contains(&byte) {
                            dst[index].write(map[byte as usize]);
                        }
                    }
                    lanes &= lanes - 1;
                }
            }
            done += BLOCK;
        }
    }
    done
}

// Use the input itself for ASCII and two pairs of table lookups for all
// other bytes. Each pair returns the two halves of 16 UTF-16 units.
#[cfg(all(target_arch = "aarch64", target_endian = "little"))]
fn decode_blocks(input: &[u8], map: &[u16; 256], out: &mut Vec<u16>) -> usize {
    if input.len() < 64 || map[..128] != ASCII {
        return 0;
    }
    let blocks = input.as_chunks::<16>().0;
    out.reserve(blocks.len() * 16);
    let start = out.len();
    let letters = map[192..] == consecutive::<64>(0x410);
    let done = decode_chunks(input, map, out.spare_capacity_mut(), letters);
    // SAFETY: decode_chunks initialized every committed unit.
    unsafe { out.set_len(start + done) };
    done
}

#[cfg(all(target_arch = "aarch64", target_endian = "little"))]
#[inline]
fn decode_chunks(
    input: &[u8],
    map: &[u16; 256],
    space: &mut [std::mem::MaybeUninit<u16>],
    letters: bool,
) -> usize {
    use std::arch::aarch64::*;
    let blocks = input.as_chunks::<16>().0;
    let count = blocks.len() * 16;
    let space = &mut space[..count];
    // SAFETY: The eight 16-element loads cover map[128..256]. Each
    // interleaved store initializes one entire 16-unit output block.
    unsafe {
        let pair = |i: usize| {
            let first = vld2q_u8(map.as_ptr().add(i).cast());
            let second = vld2q_u8(map.as_ptr().add(i + 16).cast());
            let third = vld2q_u8(map.as_ptr().add(i + 32).cast());
            let fourth = vld2q_u8(map.as_ptr().add(i + 48).cast());
            (
                uint8x16x4_t(first.0, second.0, third.0, fourth.0),
                uint8x16x4_t(first.1, second.1, third.1, fourth.1),
            )
        };
        let (low1, high1) = pair(128);
        let (low2, high2) = pair(192);
        let done = if letters {
            let basic = decode_letters::<false>(input, map, space);
            if input.len() - basic < 256 {
                basic
            } else {
                basic + decode_letters::<true>(&input[basic..], map, &mut space[basic..])
            }
        } else {
            0
        };
        let blocks = &blocks[done / 16..];
        let dst = space[done..].as_chunks_mut::<16>().0;
        if letters {
            for (input, slot) in blocks.iter().zip(dst) {
                let bytes = vld1q_u8(input.as_ptr());
                let signed = vreinterpretq_s8_u8(bytes);
                let mask = vcltzq_s8(signed);
                let low = vmlsq_u8(bytes, mask, vdupq_n_u8(0x50));
                let high = vandq_u8(mask, vdupq_n_u8(4));
                let a = vsubq_u8(bytes, vdupq_n_u8(128));
                // The prefix handled blocks with few exceptions. For the rest,
                // two table lookups cost less than an unpredictable branch.
                let result = uint8x16x2_t(vqtbx4q_u8(low, low1, a), vqtbx4q_u8(high, high1, a));
                vst2q_u8(slot.as_mut_ptr().cast(), result);
            }
        } else {
            decode_general(blocks, dst, (low1, high1), (low2, high2));
        }
        count
    }
}

#[cfg(all(target_arch = "aarch64", target_endian = "little"))]
#[inline]
fn quick_decode(input: &[u8], table: &ByteCode, units: &mut [std::mem::MaybeUninit<u16>]) -> usize {
    use std::arch::aarch64::*;
    // SAFETY: All four loads stay within the split table.
    unsafe {
        let lo1 = vld1q_u8_x4(table.split.as_ptr());
        let lo2 = vld1q_u8_x4(table.split.as_ptr().add(64));
        let hi1 = vld1q_u8_x4(table.split.as_ptr().add(128));
        let hi2 = vld1q_u8_x4(table.split.as_ptr().add(192));
        decode_general(
            input.as_chunks::<16>().0,
            units.as_chunks_mut::<16>().0,
            (lo1, hi1),
            (lo2, hi2),
        );
    }
    input.len() & !15
}

#[cfg(all(target_arch = "aarch64", target_endian = "little"))]
type Halves = (
    std::arch::aarch64::uint8x16x4_t,
    std::arch::aarch64::uint8x16x4_t,
);

#[cfg(all(target_arch = "aarch64", target_endian = "little"))]
#[inline]
fn decode_general(
    blocks: &[[u8; 16]],
    dst: &mut [[std::mem::MaybeUninit<u16>; 16]],
    (low1, high1): Halves,
    (low2, high2): Halves,
) {
    use std::arch::aarch64::*;
    // SAFETY: Each block contains exactly 16 bytes, and each destination
    // has space for one interleaved store of 16 UTF-16 units.
    unsafe {
        for (input, slot) in blocks.iter().zip(dst) {
            let bytes = vld1q_u8(input.as_ptr());
            let a = vsubq_u8(bytes, vdupq_n_u8(128));
            let b = vsubq_u8(bytes, vdupq_n_u8(192));
            let low = vqtbx4q_u8(vqtbx4q_u8(bytes, low1, a), low2, b);
            let high = vqtbx4q_u8(vqtbl4q_u8(high1, a), high2, b);
            vst2q_u8(slot.as_mut_ptr().cast(), uint8x16x2_t(low, high));
        }
    }
}

#[cfg(target_arch = "x86_64")]
fn decode_blocks(input: &[u8], map: &[u16; 256], out: &mut Vec<u16>) -> usize {
    use std::arch::x86_64::*;
    if input.len() < 32 || map[..128] != ASCII || map[192..] != consecutive::<64>(0x410) {
        return 0;
    }
    let blocks = input.as_chunks::<16>().0;
    out.reserve(blocks.len() * 16);
    let start = out.len();
    let dst = out.spare_capacity_mut().as_chunks_mut::<16>().0;
    // SAFETY: Two 128-bit stores cover each 16-element destination.
    // A block with characters outside the two runs uses direct lookups.
    unsafe {
        for (src, slot) in blocks.iter().zip(dst) {
            let bytes = _mm_loadu_si128(src.as_ptr().cast());
            if _mm_movemask_epi8(_mm_cmplt_epi8(bytes, _mm_set1_epi8(-64))) != 0 {
                for (dst, &byte) in slot.iter_mut().zip(src) {
                    dst.write(map[byte as usize]);
                }
                continue;
            }
            let letters = _mm_cmplt_epi8(bytes, _mm_setzero_si128());
            let low = _mm_add_epi8(bytes, _mm_and_si128(letters, _mm_set1_epi8(0x50)));
            let high = _mm_and_si128(letters, _mm_set1_epi8(4));
            _mm_storeu_si128(slot.as_mut_ptr().cast(), _mm_unpacklo_epi8(low, high));
            _mm_storeu_si128(
                slot.as_mut_ptr().add(8).cast(),
                _mm_unpackhi_epi8(low, high),
            );
        }
        out.set_len(start + blocks.len() * 16);
    }
    blocks.len() * 16
}

#[cfg(target_arch = "aarch64")]
#[inline]
fn mapped_bytes(codes: [u16; 8], fallback: u8) -> Option<[u8; 8]> {
    use std::arch::aarch64::*;
    // SAFETY: The eight UTF-16 entries fit exactly in one vector.
    unsafe {
        let mapped = vld1q_u16(codes.as_ptr());
        if vmaxvq_u16(mapped) >= 0x200 {
            return None;
        }
        let valid = vcltq_u16(mapped, vdupq_n_u16(0x100));
        let bytes = vmovn_u16(vbslq_u16(valid, mapped, vdupq_n_u16(fallback.into())));
        let mut result = [0; 8];
        vst1_u8(result.as_mut_ptr(), bytes);
        Some(result)
    }
}

#[cfg(not(target_arch = "aarch64"))]
#[inline]
fn mapped_bytes(codes: [u16; 8], fallback: u8) -> Option<[u8; 8]> {
    if codes.iter().any(|&code| code >= 0x200) {
        return None;
    }
    Some(codes.map(|code| if code < 0x100 { code as u8 } else { fallback }))
}

// The high bits in the reverse mapping distinguish unassigned characters
// (0x100) and high surrogates (0x200) from the 256 representable bytes.
#[napi]
pub fn encode_single_byte(
    env: &Env,
    input: JsString,
    map: &[u16],
    mut out: BufferSlice,
    offset: u32,
    fallback: u8,
    _id: i32,
) -> Result<u32> {
    let map: &[u16; 65536] = map
        .try_into()
        .map_err(|_| Error::from_reason("Invalid encode table"))?;
    let out = out
        .get_mut(offset as usize..)
        .ok_or_else(|| Error::from_reason("Invalid offset"))?;
    crate::units::with_scratch_units(env, input, |input| {
        encode_with_map(input, map, out, fallback, _id)
    })
}

// Only expand a mapping for a direct long string. This storage contains
// the same immutable codec data as the JS table, never a conversion.
pub(crate) fn encode_mapped(id: usize, input: &[u16], out: &mut [u8]) -> Result<usize> {
    use std::sync::OnceLock;
    type Flat = Box<[u16; 65536]>;
    static FLAT: [OnceLock<Flat>; MAPS.len()] = [const { OnceLock::new() }; MAPS.len()];
    let table = mapping(id)?;
    let map = FLAT[id - FIRST_ID].get_or_init(|| {
        let mut values = Vec::with_capacity(65536);
        for page in table.pages {
            values.extend_from_slice(&PAGES[page as usize])
        }
        values.into_boxed_slice().try_into().unwrap()
    });
    encode_with_map(input, map, out, b'?', id as i32).map(|n| n as usize)
}

fn encode_with_map(
    input: &[u16],
    map: &[u16; 65536],
    out: &mut [u8],
    fallback: u8,
    _id: i32,
) -> Result<u32> {
    #[cfg(all(target_arch = "aarch64", target_endian = "little"))]
    const RETRY: usize = 320;
    #[cfg(not(all(target_arch = "aarch64", target_endian = "little")))]
    const RETRY: usize = 64;

    if out.len() < input.len() {
        return Err(Error::from_reason("Invalid output size"));
    }
    let mut pos = 0;
    let mut i = 0;
    let letters = input.len() >= 64 && map[0x410..0x450] == CYRILLIC && map[..128] == ASCII;

    #[cfg(all(target_arch = "aarch64", target_endian = "little"))]
    if !letters && input.len() >= 16 && fallback == b'?' {
        if let Ok(table) = mapping(_id as usize) {
            if table.ascii {
                i = arm64::encode_range(_id as usize - FIRST_ID, table, input, out);
                pos = i;
            }
        }
    }
    'blocks: while i < input.len() {
        if letters {
            #[cfg(all(target_arch = "aarch64", target_endian = "little"))]
            let done = arm64::encode_letters(&input[i..], &mut out[pos..], map, fallback);
            #[cfg(not(all(target_arch = "aarch64", target_endian = "little")))]
            let done = encode_letters(&input[i..], &mut out[pos..]);
            i += done;
            pos += done;
        }
        // A rejected block contains several exceptions. Leave space for
        // nearby symbols before probing for another Cyrillic run.
        let end = if letters {
            input.len().min(i + RETRY)
        } else {
            input.len()
        };
        while let Some(block) = input[i..end].first_chunk::<8>() {
            let codes = block.map(|u| map[u as usize]);
            let Some(bytes) = mapped_bytes(codes, fallback) else {
                #[cfg(all(target_arch = "aarch64", target_endian = "little"))]
                {
                    let limit = input.len().min(i + 512);
                    let (used, written) =
                        arm64::mixed(&input[i..limit], &mut out[pos..], map, fallback);
                    if used != 0 {
                        i += used;
                        pos += written;
                        continue 'blocks;
                    }
                }
                break;
            };
            out[pos..pos + 8].copy_from_slice(&bytes);
            pos += 8;
            i += 8;
        }
        if i == end {
            continue 'blocks;
        }
        let value = map[input[i] as usize];
        i += 1;
        if value >= 0x200 && i < input.len() && input[i] & 0xfc00 == 0xdc00 {
            i += 1;
        }
        out[pos] = if value < 0x100 { value as u8 } else { fallback };
        pos += 1;
    }
    Ok(pos as u32)
}

#[napi]
pub fn decode_single_byte<'env>(
    env: &'env Env,
    #[napi(ts_arg_type = "Uint8Array")] bytes: BufferSlice,
    map: &[u16],
) -> Result<JsString<'env>> {
    let input = bytes.as_ref();
    let map: &[u16; 256] = map
        .try_into()
        .map_err(|_| Error::from_reason("Invalid decode table"))?;
    if input.len() < 256
        && input.first().is_some_and(u8::is_ascii)
        && input.is_ascii()
        && map[..128] == ASCII
    {
        return env.create_string_latin1(input);
    }
    decode_table(env, input, map)
}

fn decode_table<'env>(env: &'env Env, input: &[u8], map: &[u16; 256]) -> Result<JsString<'env>> {
    crate::units::with_scratch(input.len(), |chars| {
        if let Some(width) = crate::blocks::period(input) {
            chars.extend(input[..width].iter().map(|&byte| map[byte as usize]));
            crate::blocks::repeat_units(chars, input.len() / width);
        } else {
            #[cfg(any(
                target_arch = "x86_64",
                all(target_arch = "aarch64", target_endian = "little")
            ))]
            let start = decode_blocks(input, map, chars);
            #[cfg(not(any(
                target_arch = "x86_64",
                all(target_arch = "aarch64", target_endian = "little")
            )))]
            let start = 0;
            chars.extend(input[start..].iter().map(|&byte| map[byte as usize]));
        }
        env.create_string_utf16(chars)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(all(target_arch = "aarch64", target_endian = "little"))]
    #[test]
    fn decode_letters_preserves_every_byte_in_mixed_blocks() {
        let mut table = consecutive::<256>(0);
        table[128..192].fill(0xfffd);
        table[192..].copy_from_slice(&consecutive::<64>(0x410));
        let mut bytes = [0u8; 768];
        for (i, byte) in bytes.iter_mut().enumerate() {
            *byte = if i % 3 == 0 {
                192 + (i % 64) as u8
            } else {
                (i % 128) as u8
            };
        }
        for lane in 0..256 {
            let i = 256 + lane;
            let saved = bytes[i];
            for byte in 0..=u8::MAX {
                bytes[i] = byte;
                let mut out = vec![0x4e2d];
                assert_eq!(decode_blocks(&bytes, &table, &mut out), bytes.len());
                assert_eq!(out[0], 0x4e2d);
                assert_eq!(out.len(), bytes.len() + 1);
                assert!(out[1..]
                    .iter()
                    .zip(bytes)
                    .all(|(&unit, b)| unit == table[b as usize]));
            }
            bytes[i] = saved;
        }
    }

    #[cfg(all(target_arch = "aarch64", target_endian = "little"))]
    #[test]
    fn repair_one_or_more_columns_before_a_dense_block() {
        let mut table = consecutive::<256>(0);
        table[128..192].copy_from_slice(&consecutive::<64>(0x300));
        table[192..].copy_from_slice(&consecutive::<64>(0x410));
        let mut bytes = [b'!'; 1024];
        for (block, count) in bytes.as_chunks_mut::<256>().0.iter_mut().zip(1..=4) {
            for col in 0..count {
                for row in [0, 5, 11, 15] {
                    block[row * 16 + col * 5] = 128 + (row * 4 + col) as u8;
                }
            }
        }
        let mut out = vec![];
        assert_eq!(decode_blocks(&bytes, &table, &mut out), bytes.len());
        assert_eq!(out, bytes.map(|b| table[b as usize]));
    }

    #[cfg(not(all(target_arch = "aarch64", target_endian = "little")))]
    #[test]
    fn basic_alphabet_accepts_only_supported_units() {
        let mut src = [0u16; 64];
        let mut dst = [0u8; 64];
        for unit in 0..=u16::MAX {
            let lane = usize::from(unit % 64);
            src[lane] = unit;
            let done = encode_letters(&src, &mut dst);
            if unit < 128 || (0x410..0x450).contains(&unit) {
                assert_eq!(done, src.len());
                assert_eq!(
                    dst[lane],
                    if unit < 128 {
                        unit as u8
                    } else {
                        (unit - 0x350) as u8
                    }
                );
            } else {
                assert!(done <= lane, "accepted U+{unit:04X}");
            }
            src[lane] = 0;
        }
    }
}
