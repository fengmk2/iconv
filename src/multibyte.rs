//! Direct UTF-16 ↔ legacy byte conversions. The build script flattens each
//! two-level decode trie, retaining separate entries for longer sequences.
use napi::bindgen_prelude::*;
use napi::JsString;
use napi_derive::napi;

#[cfg(any(
    target_arch = "x86_64",
    all(target_arch = "aarch64", target_endian = "little")
))]
#[path = "pair_blocks.rs"]
pub(crate) mod pair_blocks;

#[cfg(all(target_arch = "aarch64", target_endian = "little"))]
#[path = "encode_blocks.rs"]
mod encode_blocks;
#[cfg(all(target_arch = "aarch64", target_endian = "little"))]
use encode_blocks::encode_prefix;

// A two-byte entry must not straddle a cache line or virtual memory page.
// include_bytes! by itself only guarantees byte alignment.
#[repr(C, align(64))]
struct Aligned<const N: usize>([u8; N]);

struct Table {
    single: &'static [u8; 512],
    pair: &'static [u8; 65536],
    simple: &'static [u8; 65536],
    extra: &'static [(u16, u16)],
    encode: &'static [u8; 131072],
    legacy: &'static [u8; 131072],
}

include!(concat!(env!("OUT_DIR"), "/tables.rs"));

// ARM64 NEON has no indexed halfword load. Load four table entries
// into independent SIMD registers and interleave their low lanes.
// This avoids a chain of dependent lane inserts in both directions.
#[cfg(all(target_arch = "aarch64", target_endian = "little"))]
#[inline(always)]
fn gather_four<const N: usize>(table: &[u8; N], keys: u64) -> std::arch::aarch64::uint16x4_t {
    const { assert!(N == 65536 || N == 131072) };
    let result;
    // SAFETY: Each lane is a 16-bit key. The smaller decode table
    // omits the constant high bit of the lead byte. Extracting only
    // log2(N / 2) bits bounds all four 2-byte reads to 0..N. LDR H
    // clears the upper lanes, and ZIP1 preserves the key order.
    unsafe {
        std::arch::asm!(
            "and {a}, {keys}, #{mask}",
            "ubfx {b}, {keys}, #16, #{bits}",
            "ubfx {c}, {keys}, #32, #{bits}",
            "ubfx {d}, {keys}, #48, #{bits}",
            "ldr {v0:h}, [{table}, {a}, lsl #1]",
            "ldr {v1:h}, [{table}, {b}, lsl #1]",
            "ldr {v2:h}, [{table}, {c}, lsl #1]",
            "ldr {v3:h}, [{table}, {d}, lsl #1]",
            "zip1 {v0:v}.4h, {v0:v}.4h, {v1:v}.4h",
            "zip1 {v2:v}.4h, {v2:v}.4h, {v3:v}.4h",
            "zip1 {v0:v}.2s, {v0:v}.2s, {v2:v}.2s",
            mask = const N / 2 - 1, bits = const (N / 2).ilog2(),
            keys = in(reg) keys, table = in(reg) table.as_ptr(),
            a = out(reg) _, b = out(reg) _, c = out(reg) _, d = out(reg) _,
            v0 = out(vreg) result, v1 = out(vreg) _, v2 = out(vreg) _, v3 = out(vreg) _,
            options(pure, readonly, nostack, preserves_flags)
        );
    }
    result
}

#[path = "string_view.rs"]
pub(crate) mod string_view;

#[path = "narrow.rs"]
pub mod narrow;

const GBK: usize = 0;
pub(crate) const GB18030: usize = 1;
const BIG5_ID: usize = 6;
const EUCJP: usize = 7;
const ERROR: u16 = 0xfffe;
const LEAD: u16 = 0xffff;

#[napi]
pub fn multibyte_names() -> Vec<&'static str> {
    NAMES.to_vec()
}

// Give the JS short-string writer a private copy on first use. The compiled
// table must never be writable through a JavaScript ArrayBuffer.
#[napi]
pub fn multibyte_encode_table(id: u32) -> Result<Uint16Array> {
    let table = TABLES
        .get(id as usize)
        .ok_or_else(|| Error::from_reason("Invalid codec"))?;
    let entries = table
        .encode
        .as_chunks::<2>()
        .0
        .iter()
        .copied()
        .enumerate()
        .map(|(unit, [last, first])| match (first, last) {
            // Only default encoders use this table. A missing BMP mapping
            // emits '?' unless it starts a pair or needs GB18030's ranges.
            (0, 0) if unit != 0 && id as usize != GB18030 && !(0xd800..=0xdbff).contains(&unit) => {
                u16::from(b'?')
            }
            // JS writes little-endian codes. A nonzero second byte
            // identifies a two-byte code. Leave ambiguous entries unset.
            (0, byte) => u16::from(byte),
            (_, 0) => 0,
            _ => u16::from_le_bytes([first, last]),
        });
    Ok(Uint16Array::new(entries.collect()))
}

// The first page covers single bytes. Each page after it is indexed by
// the trail byte of one possible lead (0x80 through 0xff). JS uses these
// exact same entries to avoid a native call per byte on tiny stream writes.
#[napi]
pub fn multibyte_decode_table(id: u32) -> Result<Uint16Array> {
    let table = TABLES
        .get(id as usize)
        .ok_or_else(|| Error::from_reason("Invalid codec"))?;
    let entries = table
        .single
        .as_chunks::<2>()
        .0
        .iter()
        .chain(table.pair.as_chunks::<2>().0)
        .copied()
        .map(u16::from_le_bytes)
        .chain(table.extra.iter().flat_map(|&(a, b)| [a, b]));
    Ok(Uint16Array::new(entries.collect()))
}

#[inline]
fn lookup(bytes: &[u8], key: u16) -> u16 {
    u16::from_le_bytes(bytes.as_chunks::<2>().0[key as usize])
}

// EUC-JP and ISO-2022-JP share the JIS X 0208 plane, offset by 0x80.
pub(crate) fn jis_bytes(unit: u16) -> Option<[u8; 2]> {
    let [row, cell] = lookup(TABLES[EUCJP].encode, unit).to_be_bytes();
    if row < 0xa1 {
        return None;
    }
    Some([row - 0x80, cell - 0x80])
}

pub(crate) fn jis_unit(lead: u8, trail: u8) -> Option<u16> {
    if !(0x21..=0x7e).contains(&trail) {
        return None;
    }
    let unit = lookup(TABLES[EUCJP].pair, u16::from_be_bytes([lead, trail + 0x80]));
    (unit != 0).then_some(unit)
}

#[path = "gb18030.rs"]
mod gb18030;

// A byte-at-a-time stream can finish a complete four-byte character with
// one scalar lookup. Keep all range and gap handling in the same function.
#[napi]
pub fn gb18030_scalar(pointer: u32) -> u32 {
    gb18030::scalar(pointer).unwrap_or(0xfffd)
}

fn big5_sequence(first: u16, second: Option<&u16>) -> (u16, usize) {
    let base = if first == 0xca { 0x8862 } else { 0x88a3 };
    match second {
        Some(0x0304) => (base, 2),
        Some(0x030c) => (base + 2, 2),
        _ => (base + 4, 1),
    }
}

#[inline]
fn write_code(out: &mut [u8], pos: usize, code: u16) -> usize {
    let [hi, lo] = code.to_be_bytes();
    out[pos] = hi;
    let end = pos + usize::from(hi != 0);
    out[end] = lo;
    end + 1
}

#[cfg(not(all(target_arch = "aarch64", target_endian = "little")))]
#[inline(always)]
fn encode_block(
    block: &[u16; 8],
    map: &[u8; 131072],
    fallback: Option<u8>,
) -> Option<([u8; 16], usize)> {
    let mut bytes = [0u8; 16];
    if crate::blocks::ascii_block(block, &mut bytes) {
        return Some((bytes, 8));
    }
    let codes = block.map(|unit| lookup(map, unit));
    let n = crate::blocks::pack(codes, &mut bytes, fallback.map(|byte| (&block[..], byte)))?;
    Some((bytes, n))
}

// On baseline x64 builds a per-block SSSE3 call copies each vector
// through memory. Enable the shuffle on the whole loop so it can inline.
// Targets that already require SSSE3 use the grouped loop below.
#[cfg(all(target_arch = "x86_64", not(target_feature = "ssse3")))]
#[target_feature(enable = "ssse3")]
fn encode_prefix_ssse3(
    input: &[u16],
    map: &[u8; 131072],
    out: &mut [u8],
    fallback: u8,
) -> (usize, usize) {
    let (mut i, mut pos) = (0, 0);
    for block in input.as_chunks::<8>().0 {
        let dst = out[pos..].first_chunk_mut::<16>().unwrap();
        if crate::blocks::ascii_block(block, dst) {
            pos += 8;
        } else {
            let codes = block.map(|unit| lookup(map, unit));
            let Some(n) = crate::blocks::pack_ssse3(codes, dst, Some((block, fallback))) else {
                break;
            };
            pos += n;
        }
        i += 8;
    }
    (i, pos)
}

// Convert independent blocks up to the first exceptional character.
#[cfg(not(all(target_arch = "aarch64", target_endian = "little")))]
#[inline(never)]
fn encode_prefix(
    input: &[u16],
    map: &[u8; 131072],
    out: &mut [u8],
    fallback: u8,
) -> (usize, usize) {
    #[cfg(all(target_arch = "x86_64", not(target_feature = "ssse3")))]
    if is_x86_feature_detected!("ssse3") {
        // SAFETY: This CPU supports the shuffle used by the entire loop.
        return unsafe { encode_prefix_ssse3(input, map, out, fallback) };
    }
    let (mut i, mut pos) = (0, 0);
    while let Some(blocks) = input[i..].first_chunk::<48>() {
        let mut result = [([0u8; 16], 0); 6];
        for (dst, src) in result.iter_mut().zip(blocks.as_chunks::<8>().0) {
            let Some(value) = encode_block(src, map, Some(fallback)) else {
                return (i, pos);
            };
            *dst = value;
        }
        for (bytes, len) in result {
            out[pos..pos + 16].copy_from_slice(&bytes);
            pos += len;
        }
        i += 48;
    }
    (i, pos)
}

fn encode(input: &[u16], id: usize, legacy: bool, fallback: u8, out: &mut [u8]) -> usize {
    if id == GB18030 || (id == GBK && legacy) {
        encode_table::<true, false>(input, id, legacy, fallback, out)
    } else {
        encode_table::<false, true>(input, id, legacy, fallback, out)
    }
}

// Retry after sparse exceptions without rechecking every character on
// inputs that need regular fallback. The largest rejected group has 64
// units. Only advance the boundary when it would split an actual pair.
#[inline(never)]
fn resume_prefix(
    input: &[u16],
    map: &[u8; 131072],
    out: &mut [u8],
    fallback: u8,
    id: usize,
) -> (usize, usize) {
    let (mut i, mut pos) = (0, 0);
    while input.len() - i >= 512 {
        let mut end = i + if cfg!(all(target_arch = "aarch64", target_endian = "little")) {
            64
        } else {
            48
        };
        if input[end - 1] & 0xfc00 == 0xd800 && input[end] & 0xfc00 == 0xdc00 {
            end += 1;
        }
        pos += encode_table::<false, false>(&input[i..end], id, false, fallback, &mut out[pos..]);
        i = end;
        let (n, written) = encode_prefix(&input[i..], map, &mut out[pos..], fallback);
        i += n;
        pos += written;
        // On dense substitutions switch to a loop that can emit
        // fallback bytes and recognize surrogate pairs in parallel.
        #[cfg(all(target_arch = "aarch64", target_endian = "little"))]
        if n == 0 {
            let (used, len) = encode_blocks::with_replacements(
                &input[i..],
                map,
                &mut out[pos..],
                fallback,
                id == BIG5_ID,
            );
            i += used;
            pos += len;
            break;
        }
        #[cfg(not(all(target_arch = "aarch64", target_endian = "little")))]
        if n < 256 {
            break;
        }
    }
    (i, pos)
}

// Avoid four-byte checks in the common two-byte encoders.
fn encode_table<const GB: bool, const BULK: bool>(
    input: &[u16],
    id: usize,
    legacy: bool,
    fallback: u8,
    out: &mut [u8],
) -> usize {
    let table = &TABLES[id];
    let map = if legacy { table.legacy } else { table.encode };
    let minimum = if cfg!(all(target_arch = "aarch64", target_endian = "little")) {
        24
    } else {
        64
    };
    let (mut i, mut pos) = if BULK && !legacy && input.len() >= minimum {
        encode_prefix(input, map, out, fallback)
    } else {
        (0, 0)
    };
    if BULK && !legacy && input.len() - i >= 512 {
        let (n, written) = resume_prefix(&input[i..], map, &mut out[pos..], fallback, id);
        i += n;
        pos += written;
    }
    let mut retry_at = 0;
    while i < input.len() {
        while i >= retry_at {
            let Some(block) = input[i..].first_chunk::<8>() else {
                break;
            };
            let chunk = out[pos..].first_chunk_mut::<16>().unwrap();
            if crate::blocks::ascii_block(block, chunk) {
                i += 8;
                pos += 8;
                continue;
            }
            let codes = block.map(|unit| lookup(map, unit));
            // Only high surrogates can start a multi-unit character in
            // default two-byte mode. Other missing entries use the fallback.
            let replace = (!GB && !legacy).then_some((&input[i..], fallback));
            if let Some(n) = crate::blocks::pack(codes, chunk, replace) {
                i += 8;
                pos += n;
                continue;
            }
            if GB && codes[..4] == [0; 4] {
                if let Some(n) = gb18030::encode_group(block, chunk) {
                    i += n;
                    pos += 16;
                    continue;
                }
                // A mixed group would keep failing the same lookup.
                retry_at = i + 8;
                break;
            }
            // Process the valid prefix once. Repeating the whole lookup for
            // each character before a surrogate would multiply the work by eight.
            for value in codes {
                if value == 0 {
                    break;
                }
                pos = write_code(out, pos, value);
                i += 1;
            }
            break;
        }
        if i == input.len() {
            break;
        }
        let unit = input[i];
        let code = lookup(map, unit);
        if code != 0 || unit == 0 {
            pos = write_code(out, pos, code);
            i += 1;
            continue;
        }
        if id == BIG5_ID && legacy && matches!(unit, 0xca | 0xea) {
            let (bytes, len) = big5_sequence(unit, input.get(i + 1));
            pos = write_code(out, pos, bytes);
            i += len;
            continue;
        }
        i += 1;
        let mut cp = unit as u32;
        if unit & 0xf800 == 0xd800 {
            if unit < 0xdc00 && i < input.len() && input[i] & 0xfc00 == 0xdc00 {
                cp = 0x10000 + (((unit as u32) & 1023) << 10) + (input[i] as u32 & 1023);
                i += 1;
            } else {
                out[pos] = fallback;
                pos += 1;
                continue;
            }
        }
        if GB && cp != 0xe5e5 {
            out[pos..pos + 4].copy_from_slice(&gb18030::encode(cp));
            pos += 4;
            continue;
        }
        if id == BIG5_ID && cp >= 0x10000 {
            let extras = if legacy { BIG5_LEGACY } else { BIG5 };
            // Skip the sparse HKSCS search for emoji outside the encoded range.
            if cp >= extras[0].0 && cp <= extras[extras.len() - 1].0 {
                if let Ok(index) = extras.binary_search_by_key(&cp, |&(key, _)| key) {
                    pos = write_code(out, pos, extras[index].1);
                    continue;
                }
            }
        }
        if id == EUCJP && legacy {
            let value = lookup(JIS_ENCODE, unit);
            if value != 0 {
                out[pos] = 0x8f;
                pos = write_code(out, pos + 1, value);
                continue;
            }
        }
        out[pos] = fallback;
        pos += 1;
    }
    pos
}

// The short writer has just two JS arguments and never allocates a Vec.
// The first eight codec IDs belong to TABLES, followed by UTF-8 and the
// single-byte tables. Explicit fallback options use the general writer.
pub(crate) const UTF8: usize = 8;

// Round a short input up to one more complete vector only when the
// destination has room. The ordinary encoder handles exact-size buffers.
#[inline]
fn padded_length(id: usize, len: usize, capacity: usize) -> usize {
    if !cfg!(all(target_arch = "aarch64", target_endian = "little")) {
        return len;
    }
    let rounded = len.next_multiple_of(16);
    match id {
        UTF8 if capacity >= rounded * 3 => rounded,
        crate::singlebyte::FIRST_ID.. if len % 16 >= 5 && capacity >= rounded => rounded,
        // Default one- and two-byte codecs can encode trailing NULs in
        // an eight-unit group. GB18030 needs up to four bytes per unit.
        _ if id < TABLES.len() && id != GB18030 && capacity >= len.next_multiple_of(8) * 2 => {
            len.next_multiple_of(8)
        }
        _ => len,
    }
}

#[napi]
pub fn encode_short(
    env: &Env,
    text: JsString,
    #[napi(ts_arg_type = "ArrayBuffer")] storage: napi::Unknown,
) -> Result<u32> {
    crate::units::write_short(env, text, storage, padded_length, write_default)
}

// The ordinary Node-API binding and optional string reader call the
// same default encoder. Inline it so the C ABI path need not return a
// Node-API error object across a second function boundary.
#[inline(always)]
fn write_default(id: usize, input: &[u16], space: &mut [u8]) -> Result<u32> {
    let width = match id {
        GB18030 => 4,
        UTF8 => 3,
        _ if id < TABLES.len() => 2,
        crate::singlebyte::FIRST_ID.. => 1,
        _ => return Err(Error::from_reason("Invalid codec")),
    };
    let out = space
        .get_mut(..input.len() * width)
        .ok_or_else(|| Error::from_reason("Invalid output size"))?;
    let length = match id {
        UTF8 => crate::utf8::encode::encode(input, out),
        crate::singlebyte::FIRST_ID.. if input.len() <= crate::units::SHORT_LIMIT => {
            crate::singlebyte::encode_short(id, input, out)?
        }
        crate::singlebyte::FIRST_ID.. => crate::singlebyte::encode_mapped(id, input, out)?,
        #[cfg(all(target_arch = "aarch64", target_endian = "little"))]
        // Up to ten vectors, handle substitutions in the same loop as lookups.
        _ if input.len() <= 80 => encode_blocks::encode_short(input, TABLES[id].encode, out, id),
        _ => encode(input, id, false, b'?', out),
    };
    Ok(length as u32)
}

#[napi]
pub fn encode_multibyte(
    env: &Env,
    input: JsString,
    id: u32,
    mut out: BufferSlice,
    offset: u32,
    fallback: u8,
    legacy: bool,
) -> Result<u32> {
    let id = id as usize;
    let out = out
        .get_mut(offset as usize..)
        .ok_or_else(|| Error::from_reason("Invalid offset"))?;
    let width = if id == GB18030 || (legacy && id == GBK) {
        4
    } else if legacy && id == EUCJP {
        3
    } else {
        2
    };
    crate::units::with_units(env, input, |units| {
        if id >= TABLES.len() || units.len() > out.len() / width {
            return Err(Error::from_reason("Invalid codec or output size"));
        }
        Ok(encode(units, id, legacy, fallback, out) as u32)
    })
}

#[inline]
fn decode_pairs<const N: usize>(table: &Table, bytes: &[[u8; 2]; N]) -> Option<[u16; N]> {
    let codes = bytes.map(|[lead, trail]| {
        let key = u16::from_be_bytes([lead & 0x7f, trail]);
        lookup(table.simple, key)
    });
    if codes.contains(&0) {
        None
    } else {
        Some(codes)
    }
}

struct Decode<'a> {
    id: usize,
    replacement: &'a [u16],
    fatal: bool,
}

impl Decode<'_> {
    fn standard(id: u32) -> Result<Decode<'static>> {
        let id = id as usize;
        if id >= TABLES.len() {
            return Err(Error::from_reason("Invalid codec"));
        }
        Ok(Decode {
            id,
            replacement: &[0xfffd],
            fatal: false,
        })
    }

    fn invalid(&self, output: &mut Vec<u16>) -> Option<()> {
        if self.fatal {
            return None;
        }
        output.extend_from_slice(self.replacement);
        Some(())
    }

    // Return the number of input bytes consumed. Keep at most three bytes
    // pending, and reprocess an ASCII trail on malformed input.
    fn run(&self, input: &[u8], out: &mut Vec<u16>) -> Option<usize> {
        let table = &TABLES[self.id];
        let mut i = 0;
        while i < input.len() {
            #[cfg(any(
                target_arch = "x86_64",
                all(target_arch = "aarch64", target_endian = "little")
            ))]
            let stop = if input.len() - i >= 16
                && !(self.id <= GB18030 && input[i] >= 128 && input[i + 1].is_ascii_digit())
            {
                let n = pair_blocks::decode(&input[i..], table.simple, out);
                i += n;
                // Give sparse four-byte codes and expansions a chance to
                // return to block decoding. When a second block stalls,
                // keep the scalar loop for the rest of the dense run.
                if n >= 16 || i == 0 {
                    input.len().min(i + 64)
                } else {
                    input.len()
                }
            } else {
                input.len()
            };
            #[cfg(not(any(
                target_arch = "x86_64",
                all(target_arch = "aarch64", target_endian = "little")
            )))]
            let stop = input.len();
            while i < stop {
                if self.id <= GB18030 && input[i] >= 0x81 {
                    match gb18030::decode_prefix(&input[i..], out) {
                        Some(0) => {}
                        Some(n) => {
                            i += n;
                            continue;
                        }
                        None => {
                            self.invalid(out)?;
                            i += 4;
                            continue;
                        }
                    }
                }
                if let Some(bytes) = input[i..].first_chunk::<8>() {
                    const HIGH: u64 = 0x8080_8080_8080_8080;
                    const LEADS: u64 = 0x0080_0080_0080_0080;
                    let bits = u64::from_le_bytes(*bytes);
                    if bits & HIGH == 0 {
                        // A four-byte character can interrupt the pair decoder
                        // in the middle of otherwise long ASCII runs.
                        if let Some(run) = input[i..].first_chunk::<24>() {
                            if run[8..].is_ascii() {
                                out.extend_from_slice(&run.map(u16::from));
                                i += 24;
                                continue;
                            }
                        }
                        out.extend_from_slice(&bytes.map(u16::from));
                        i += 8;
                        continue;
                    }
                    if bits & 0x0080_8080 == 0 {
                        let n = (bits & HIGH).trailing_zeros() as usize / 8;
                        out.extend_from_slice(&bytes.map(u16::from)[..n]);
                        i += n;
                        continue;
                    }
                    if bits & LEADS == LEADS {
                        let pairs = input[i..].as_chunks::<2>().0;
                        if let Some(batch) = pairs.first_chunk::<8>() {
                            if batch[4..].iter().all(|bytes| bytes[0] >= 128) {
                                if let Some(block) = decode_pairs(table, batch) {
                                    out.extend_from_slice(&block);
                                    i += 16;
                                    continue;
                                }
                            }
                        }
                        if let Some(block) = decode_pairs(table, pairs.first_chunk::<4>().unwrap())
                        {
                            out.extend_from_slice(&block);
                            i += 8;
                            continue;
                        }
                    }
                }
                let first = input[i];
                if first < 128 {
                    out.push(first as u16);
                    i += 1;
                    continue;
                }
                let second = input.get(i + 1).copied().unwrap_or(0);
                let key = u16::from_be_bytes([first & 0x7f, second]);
                let value = lookup(table.pair, key);
                if value != 0 {
                    if value & 0xf800 == 0xd800 {
                        let (a, b) = table.extra[(value - 0xd800) as usize];
                        out.push(a);
                        out.push(b);
                    } else {
                        out.push(value);
                    }
                    i += 2;
                    continue;
                }
                let single = lookup(table.single, first as u16);
                if single != LEAD {
                    if single == ERROR {
                        self.invalid(out)?;
                    } else {
                        out.push(single);
                    }
                    i += 1;
                    continue;
                }
                if i + 1 == input.len() {
                    return Some(i);
                }
                if self.id <= GB18030
                    && second.is_ascii_digit()
                    && (i + 2 == input.len()
                        || (i + 3 == input.len() && (0x81..=0xfe).contains(&input[i + 2])))
                {
                    return Some(i);
                }
                if self.id == EUCJP && first == 0x8f && (0xa1..=0xfe).contains(&second) {
                    if i + 2 == input.len() {
                        return Some(i);
                    }
                    let third = input[i + 2];
                    if (0xa1..=0xfe).contains(&third) {
                        let ptr = (second as u16 - 0xa1) * 94 + third as u16 - 0xa1;
                        let value = lookup(JIS_DECODE, ptr);
                        if value != 0 {
                            out.push(value);
                            i += 3;
                            continue;
                        }
                    }
                    self.invalid(out)?;
                    i += 2 + usize::from(third >= 128);
                    continue;
                }
                self.invalid(out)?;
                i += 1 + usize::from(second >= 128);
            }
        }
        Some(i)
    }

    // Complete the previous character one byte at a time. If it is malformed,
    // run() can reprocess the trail as a new lead. Never copy the whole chunk.
    fn stream(&self, pending: &mut Vec<u8>, mut input: &[u8], out: &mut Vec<u16>) -> Option<()> {
        while !pending.is_empty() {
            let Some((&next, tail)) = input.split_first() else {
                return Some(());
            };
            pending.push(next);
            input = tail;
            let used = self.run(pending, out)?;
            pending.drain(..used);
        }
        let used = self.run(input, out)?;
        pending.extend_from_slice(&input[used..]);
        debug_assert!(pending.len() <= 3);
        Some(())
    }
}

// A reader is selected once when resolving the codec. Avoid unpacking
// the same numeric ID on every complete message.
macro_rules! readers {
    ($($name:ident => $id:expr),+ $(,)?) => {$(
        #[napi]
        pub fn $name<'env>(
            env: &'env Env,
            #[napi(ts_arg_type = "Uint8Array")] bytes: napi::Unknown,
        ) -> Result<Option<Either<JsString<'env>,u32>>> {
            crate::units::read_bytes(env,bytes, |input| decode_multibyte(env,input,$id).map(Some))
        }
    )+};
}

readers!(
    decode_gbk => GBK,
    decode_gb18030 => GB18030,
    decode_cp936 => 2,
    decode_cp949 => 3,
    decode_cp950 => 4,
    decode_shiftjis => 5,
    decode_big5 => BIG5_ID,
    decode_eucjp => EUCJP,
);

/// Return the string or, for large repeated data, the width of a verified
/// self-contained block. The latter avoids a second full-size UTF-16 buffer.
fn decode_multibyte<'env>(
    env: &'env Env,
    input: &[u8],
    id: usize,
) -> Result<Either<JsString<'env>, u32>> {
    if input.first().is_some_and(u8::is_ascii) && input.is_ascii() {
        return env.create_string_latin1(input).map(Either::A);
    }
    #[cfg(any(
        target_arch = "x86_64",
        all(target_arch = "aarch64", target_endian = "little")
    ))]
    if (16..=128).contains(&input.len()) {
        let mut stack = [std::mem::MaybeUninit::uninit(); 128];
        if let Some(units) = pair_blocks::short(input, TABLES[id].simple, &mut stack) {
            return env.create_string_utf16(units).map(Either::A);
        }
    }
    let decoder = Decode::standard(id as u32)?;
    let period = crate::blocks::period(input);
    let large = input.len() >= 32 * 1024;
    crate::units::with_scratch(
        if large {
            period.unwrap_or(input.len())
        } else {
            input.len()
        },
        |units| {
            if let Some(width) = period {
                // Only repeat valid, complete characters. Malformed or incomplete
                // sequences can consume bytes from the start of the next block.
                let strict = Decode {
                    fatal: true,
                    ..decoder
                };
                if strict.run(&input[..width], units) == Some(width) {
                    if large {
                        return Ok(Either::B(width as u32));
                    }
                    crate::blocks::repeat_units(units, input.len() / width);
                    return env.create_string_utf16(units).map(Either::A);
                }
                units.clear();
                units.reserve(input.len());
            }
            #[cfg(all(target_arch = "aarch64", target_os = "macos"))]
            if crate::parallel::pairs(input, units, TABLES[id].simple) {
                return env.create_string_utf16(units).map(Either::A);
            }
            if decoder.run(input, units) != Some(input.len()) {
                units.push(0xfffd);
            }
            env.create_string_utf16(units).map(Either::A)
        },
    )
}

// Decode a self-contained chunk without allocating or mutating a stream.
// An incomplete suffix must be replayed through the ordinary decoder.
#[napi]
pub fn decode_complete_chunk<'env>(
    env: &'env Env,
    #[napi(ts_arg_type = "Uint8Array")] bytes: napi::Unknown,
    id: u32,
) -> Result<Option<JsString<'env>>> {
    let decoder = Decode::standard(id)?;
    crate::units::read_bytes(env, bytes, |input| {
        if input.first().is_some_and(u8::is_ascii) && input.is_ascii() {
            return env.create_string_latin1(input).map(Some);
        }
        crate::units::with_scratch(input.len(), |units| {
            if decoder.run(input, units) == Some(input.len()) {
                env.create_string_utf16(units).map(Some)
            } else {
                Ok(None)
            }
        })
    })
}

#[napi]
pub struct MultibyteDecoder {
    id: usize,
    pending: Vec<u8>,
    scratch: Vec<u16>,
    replacement: Utf16String,
    fatal: bool,
}

#[napi]
impl MultibyteDecoder {
    #[napi(constructor)]
    pub fn new(id: u32, replacement: Utf16String, fatal: bool) -> Result<Self> {
        if id as usize >= TABLES.len() {
            return Err(Error::from_reason("Invalid codec"));
        }
        Ok(Self {
            id: id as usize,
            pending: Vec::new(),
            scratch: Vec::new(),
            replacement,
            fatal,
        })
    }

    // When an application requests a mutable codec, give its decoder
    // any incomplete character which started in a previous chunk.
    #[napi]
    pub fn pending_bytes(&self) -> Buffer {
        self.pending.clone().into()
    }

    // Skip typed-array conversion for byte-at-a-time streams.
    #[napi]
    pub fn write_byte<'env>(&mut self, env: &'env Env, byte: u8) -> Result<Option<JsString<'env>>> {
        self.write(env, &[byte])
    }

    #[napi]
    pub fn write<'env>(&mut self, env: &'env Env, input: &[u8]) -> Result<Option<JsString<'env>>> {
        let decoder = Decode {
            id: self.id,
            replacement: &self.replacement,
            fatal: self.fatal,
        };
        // N-API copies the UTF-16 data into a new JS string. Reuse the
        // scratch space across short writes, without retaining a large chunk.
        self.scratch.clear();
        self.scratch.reserve(input.len() + self.pending.len());
        let result = if decoder
            .stream(&mut self.pending, input, &mut self.scratch)
            .is_none()
        {
            self.pending.clear();
            Ok(None)
        } else {
            env.create_string_utf16(&self.scratch).map(Some)
        };
        if self.scratch.capacity() > 8192 {
            self.scratch = Vec::new();
        }
        result
    }

    #[napi]
    pub fn end<'env>(&mut self, env: &'env Env) -> Result<Option<JsString<'env>>> {
        let incomplete = !self.pending.is_empty();
        self.pending.clear();
        if incomplete && self.fatal {
            return Ok(None);
        }
        env.create_string_utf16(if incomplete {
            &self.replacement[..]
        } else {
            &[]
        })
        .map(Some)
    }
}

#[cfg(all(test, target_arch = "aarch64", target_os = "macos"))]
pub(crate) fn gbk_pairs_for_test() -> &'static [u8; 65536] {
    TABLES[GBK].simple
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gb18030_range_edges() {
        for cp in [0x80, 0xe7c7, 0xffff, 0x10000, 0x10ffff] {
            assert_eq!(gb18030::decode(gb18030::encode(cp)), Some(cp));
        }
        assert_eq!(gb18030::encode(0xe7c7), [0x81, 0x35, 0xf4, 0x37]);
        assert_eq!(gb18030::decode([0x84, 0x31, 0xa5, 0x30]), None);
        assert_eq!(gb18030::decode([0xfe, 0x39, 0xfe, 0x39]), None);
    }

    #[test]
    fn lookup_tables_and_ids_agree() {
        assert_eq!(NAMES[GBK], "gbk");
        assert_eq!(NAMES[GB18030], "gb18030");
        assert_eq!(NAMES[BIG5_ID], "big5hkscs");
        assert_eq!(NAMES[EUCJP], "eucjp");
        assert_eq!(NAMES.len(), TABLES.len());
        for table in TABLES {
            for data in [
                &table.single[..],
                &table.pair[..],
                &table.simple[..],
                &table.encode[..],
                &table.legacy[..],
            ] {
                assert_eq!(data.as_ptr().align_offset(64), 0);
            }
        }
        assert_eq!(JIS_DECODE.as_ptr().align_offset(64), 0);
        assert_eq!(JIS_ENCODE.as_ptr().align_offset(64), 0);
    }

    #[cfg(all(target_arch = "x86_64", not(target_feature = "ssse3")))]
    #[test]
    fn ssse3_prefix_stops_before_the_first_surrogate_group() {
        if !is_x86_feature_detected!("ssse3") {
            return;
        }
        let map = TABLES[GBK].encode;
        let mut input = [0x4e2d; 80];
        input[8..16].fill(b'A' as u16);
        input[18] = 0;
        input[22] = 0xffff;
        for at in 24..72 {
            input[at] = 0xd800;
            let mut output = [0xaa; 162];
            // SAFETY: SSSE3 was detected above.
            let (used, written) =
                unsafe { encode_prefix_ssse3(&input, map, &mut output[1..161], b'!') };
            assert_eq!(used, at / 8 * 8);
            let mut expected = [0; 160];
            let n = encode_table::<false, false>(&input[..used], GBK, false, b'!', &mut expected);
            assert_eq!(output[1..1 + written], expected[..n]);
            assert_eq!((output[0], output[161]), (0xaa, 0xaa));
            input[at] = 0x4e2d;
        }
    }

    #[test]
    fn mixed_replacements_match_individual_characters() {
        let cp = BIG5[0].0 - 0x10000;
        let special = [
            0, 0xd83d, 0xde03, 0xffff, 0x0040, 0x4e2d, 0x20ac, 0xdfff, 0xd800, 0xd83f, 0xdfff,
            0x3042, 0xdbff, 0xdfff, 0xd800, 0,
        ];
        for id in 0..TABLES.len() {
            if id == GB18030 {
                continue;
            }
            for offset in 0..=72 {
                let mut input: Vec<u16> = special
                    .iter()
                    .copied()
                    .cycle()
                    .skip(offset % special.len())
                    .take(768 + offset)
                    .collect();
                // Put a real HKSCS mapping after several replacement groups.
                let at = 384 + offset;
                input[at] = 0xd800 | (cp >> 10) as u16;
                input[at + 1] = 0xdc00 | (cp & 1023) as u16;
                input.extend([0x0041; 320]);
                input.push(0xd800);
                for fallback in [0, b'!', 255] {
                    let mut expected = Vec::new();
                    let mut src = input.as_slice();
                    while !src.is_empty() {
                        let pair =
                            src.len() > 1 && src[0] & 0xfc00 == 0xd800 && src[1] & 0xfc00 == 0xdc00;
                        let (ch, rest) = src.split_at(1 + usize::from(pair));
                        let mut bytes = [0; 4];
                        let n = encode(ch, id, false, fallback, &mut bytes);
                        expected.extend_from_slice(&bytes[..n]);
                        src = rest;
                    }
                    let mut actual = vec![0xaa; input.len() * 2 + 1];
                    let n = encode(&input, id, false, fallback, &mut actual[..2 * input.len()]);
                    assert_eq!(actual[2 * input.len()], 0xaa);
                    assert_eq!(actual[..n], expected, "id {id}, offset {offset}");
                }
            }
        }
    }

    #[test]
    fn retry_preserves_surrogate_pairs_and_fallbacks() {
        assert!(BIG5.iter().chain(BIG5_LEGACY).all(|&(cp, _)| cp >= 0x20000));
        let input: Vec<u16> = "目錄1234 abc ".repeat(160).encode_utf16().collect();
        let mut expected = vec![0; input.len() * 2];
        let mut actual = expected.clone();
        // Include a Big5-HKSCS mapping, isolated surrogates, a NUL and
        // adjacent high surrogates where only the second starts a pair.
        let cp = BIG5[0].0 - 0x10000;
        let sequence = [
            0xd800,
            0xd83d,
            0xde03,
            0,
            0xffff,
            0xd800 | (cp >> 10) as u16,
            0xdc00 | (cp & 1023) as u16,
            0xdfff,
            0xd83d,
            0xde00,
            0xd800,
            0xdc00,
        ];
        for id in [GBK, BIG5_ID, EUCJP] {
            for start in 0..96 {
                let mut sample = input.clone();
                for offset in [start, start + 615, start + 1200] {
                    sample[offset..offset + sequence.len()].copy_from_slice(&sequence);
                }
                let n = encode_table::<false, false>(&sample, id, false, b'!', &mut expected);
                let len = encode(&sample, id, false, b'!', &mut actual);
                assert_eq!(&actual[..len], &expected[..n]);
            }
            let mut input = input.clone();
            for chunk in input.as_chunks_mut::<8>().0 {
                chunk.copy_from_slice(&[
                    0xd800, 0xdc00, 0xd83c, 0xdf0e, 0xd83f, 0xdfff, 0xd83d, 0xde03,
                ]);
            }
            let n = encode(&input, id, false, b'!', &mut actual);
            assert_eq!(n, input.len() / 2);
            assert!(actual[..n].iter().all(|&v| v == b'!'));
        }
    }

    #[test]
    fn simple_pairs_exclude_two_unit_expansions() {
        let mut expansions = 0;
        for table in TABLES {
            for key in 0..0x8000u16 {
                let code = lookup(table.pair, key);
                let simple = lookup(table.simple, key);
                if code & 0xf800 == 0xd800 {
                    assert_eq!(simple, 0);
                    assert!(usize::from(code - 0xd800) < table.extra.len());
                    expansions += 1;
                } else {
                    assert_eq!(code, simple);
                }
            }
        }
        assert!(expansions > 0);
    }

    #[test]
    fn carry_only_an_unfinished_character() {
        let bytes = [
            0x41, 0x81, 0x30, 0x81, 0x30, 0xff, 0x40, 0x81, 0x30, 0x81, 0x40, 0x8f, 0xa1, 0x41,
            0x81, 0x30, 0x81,
        ];
        for id in 0..TABLES.len() {
            let decoder = Decode {
                id,
                replacement: &[0x3c, 0x3e],
                fatal: false,
            };
            let mut expected = Vec::new();
            let consumed = decoder.run(&bytes, &mut expected).unwrap();
            for width in 1..=bytes.len() {
                let mut pending = Vec::new();
                let mut units = Vec::new();
                for block in bytes.chunks(width) {
                    decoder.stream(&mut pending, block, &mut units).unwrap();
                    assert!(pending.len() <= 3);
                    decoder.stream(&mut pending, &[], &mut units).unwrap();
                }
                assert_eq!(pending, bytes[consumed..]);
                assert_eq!(units, expected);
            }
        }
    }

    #[cfg(all(target_arch = "aarch64", target_endian = "little"))]
    #[test]
    fn every_arm64_lookup_matches_the_scalar_table_in_each_lane() {
        fn check<const N: usize>(table: &[u8; N]) {
            for key in 0..=u16::MAX {
                let keys = [key, key.wrapping_add(1), key.reverse_bits(), !key];
                let expected = keys.map(|k| lookup(table, k & (N / 2 - 1) as u16));
                // SAFETY: Both representations have four integer lanes.
                let values = unsafe {
                    let packed = std::mem::transmute::<[u16; 4], u64>(keys);
                    std::mem::transmute::<std::arch::aarch64::uint16x4_t, [u16; 4]>(gather_four(
                        table, packed,
                    ))
                };
                assert_eq!(values, expected);
            }
        }
        check(TABLES[GBK].encode);
        check(TABLES[GBK].simple);
    }
}
