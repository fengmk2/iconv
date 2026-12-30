//! Single-byte encoders for little-endian ARM64.
use std::arch::aarch64::*;

const STEP: usize = 64;

include!(concat!(env!("OUT_DIR"), "/alphabets.rs"));

// Each ASCII-compatible codec has a dense interval of 128 code points.
// Saturating the original units yields an ASCII candidate. Subtracting
// the interval start first yields a table index. Unsupported values
// saturate outside both ranges, including values below the interval.
#[inline]
pub(super) fn encode_range(
    index: usize,
    table: &super::ByteCode,
    input: &[u16],
    out: &mut [u8],
) -> usize {
    let (base, alphabet) = &ALPHABETS[index];
    let mut done = 0;
    // SAFETY: Two 64-byte loads cover the alphabet. Each iteration reads
    // sixteen complete units and writes one complete 16-byte slot.
    unsafe {
        let start = vdupq_n_u16(*base);
        let first = vld1q_u8_x4(alphabet.as_ptr());
        let second = vld1q_u8_x4(alphabet.as_ptr().add(64));
        for (src, dst) in input
            .as_chunks::<16>()
            .0
            .iter()
            .zip(out.as_chunks_mut::<16>().0)
        {
            let a = vld1q_u16(src.as_ptr());
            let b = vld1q_u16(src.as_ptr().add(8));
            let raw = vqmovn_high_u16(vqmovn_u16(a), b);
            let key = vqmovn_high_u16(vqmovn_u16(vsubq_u16(a, start)), vsubq_u16(b, start));
            let check = vminq_u8(raw, key);
            let low = vqtbx4q_u8(raw, first, key);
            let mapped = vqtbx4q_u8(low, second, veorq_u8(key, vdupq_n_u8(64)));
            if vmaxvq_u8(check) < 128 {
                vst1q_u8(dst.as_mut_ptr(), mapped);
            } else {
                // Repair isolated punctuation in a local copy. A high
                // surrogate can change the output width, so never publish
                // speculative bytes from this group on failure.
                let bad = vcgeq_u8(check, vdupq_n_u8(128));
                let packed = vshrn_n_u16::<4>(vreinterpretq_u16_u8(bad));
                let mut lanes =
                    vget_lane_u64::<0>(vreinterpret_u64_u8(packed)) & 0x1111_1111_1111_1111;
                if lanes.count_ones() > 3 {
                    break;
                }
                let mut fixed = [0; 16];
                vst1q_u8(fixed.as_mut_ptr(), mapped);
                while lanes != 0 {
                    let lane = lanes.trailing_zeros() as usize / 4;
                    let value = table.get(src[lane]);
                    if value >= 0x200 {
                        return done;
                    }
                    fixed[lane] = if value < 256 { value as u8 } else { b'?' };
                    lanes &= lanes - 1;
                }
                *dst = fixed;
            }
            done += 16;
        }
    }
    done
}

// Each equality mask contains sixteen 00/ff bytes. SHRN leaves four
// identical bits per byte. Give each row a bit in the same nibble.
#[inline]
unsafe fn missing(a: uint8x16_t, b: uint8x16_t, c: uint8x16_t, d: uint8x16_t) -> u64 {
    let pack = |mask| {
        vget_lane_u64::<0>(vreinterpret_u64_u8(vshrn_n_u16::<4>(vreinterpretq_u16_u8(
            mask,
        ))))
    };
    const ROW: u64 = 0x1111_1111_1111_1111;
    !((pack(a) & ROW) | (pack(b) & (ROW << 1)) | (pack(c) & (ROW << 2)) | (pack(d) & (ROW << 3)))
}

#[inline]
fn first_lane(mask: u64) -> usize {
    let bit = mask.trailing_zeros() as usize;
    // Four consecutive bits describe bytes 0, 16, 32 and 48 of a block.
    (bit >> 2) + (bit & 3) * 16
}

// Prefer one equality check for an isolated symbol when all the
// exceptions in a block agree. A high surrogate needs lookahead.
fn common_symbol(src: &[u16; STEP], mut mask: u64) -> Option<u16> {
    let unit = src[first_lane(mask)];
    if (0x400..0x460).contains(&unit) || (0xd800..0xdc00).contains(&unit) {
        return None;
    }
    mask &= mask - 1;
    while mask != 0 {
        if src[first_lane(mask)] != unit {
            return None;
        }
        mask &= mask - 1;
    }
    Some(unit)
}

// Windows-1251, PT154 and RK1048 use the same contiguous alphabet.
// Start with ASCII and А..я. If there are several exceptions in one
// block, also look up the two ranges around the alphabet (Ё, і, etc.).
pub(super) fn encode_letters(
    input: &[u16],
    out: &mut [u8],
    map: &[u16; 65536],
    fallback: u8,
) -> usize {
    let n = letters::<false, false>(input, out, map, fallback, 0);
    if input.len() - n < STEP {
        return n;
    }
    n + letters::<true, false>(&input[n..], &mut out[n..], map, fallback, 0)
}

#[inline(never)]
fn letters<const EXTENDED: bool, const EXTRA: bool>(
    input: &[u16],
    out: &mut [u8],
    map: &[u16; 65536],
    fallback: u8,
    page: u16,
) -> usize {
    let mut done = 0;
    let (mut last, mut count) = (u16::MAX, 0);
    // SAFETY: Every load from map starts on a multiple of 16 and reads 16
    // entries. The additional range is 32-aligned, including at U+FFE0.
    // Each iteration reads exactly 64 units and can write at most 64 bytes.
    unsafe {
        let exceptions = |start: usize| {
            let data = vld2q_u8(map.as_ptr().add(start).cast());
            vbslq_u8(vceqzq_u8(data.1), data.0, vdupq_n_u8(fallback))
        };
        let range = if EXTENDED { 96 } else { 64 };
        let limits = vld1q_u8([128, 0, 0, 0, range, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0].as_ptr());
        let before = exceptions(0x400);
        let after = exceptions(0x450);
        let start = usize::from(page & !31);
        let extra_value = vdupq_n_u8(u8::try_from(map[page as usize]).unwrap_or(fallback));
        let extra = uint8x16x2_t(exceptions(start), exceptions(start + 16));

        for (src, dst) in input
            .as_chunks::<STEP>()
            .0
            .iter()
            .zip(out.as_chunks_mut::<STEP>().0)
        {
            let convert = |i: usize| {
                let data = vld2q_u8(src.as_ptr().add(i).cast());
                // TBL returns zero for every unsupported high byte.
                let limit = vqtbl1q_u8(limits, data.1);
                if !EXTENDED {
                    let index = vmlsq_u8(data.0, data.1, vdupq_n_u8(4));
                    let valid = vcltq_u8(index, limit);
                    let mapped = vmlsq_u8(data.0, data.1, vdupq_n_u8(0x14));

                    if !EXTRA {
                        return (mapped, valid);
                    }
                    let same = vceqq_u8(data.1, vdupq_n_u8((page >> 8) as u8));
                    let eq = vandq_u8(same, vceqq_u8(data.0, vdupq_n_u8(page as u8)));
                    return (vbslq_u8(eq, extra_value, mapped), vorrq_u8(valid, eq));
                }
                let valid = vcltq_u8(data.0, limit);
                let base = vsubq_u8(data.0, vdupq_n_u8(0x50));
                let code = vqtbx1q_u8(vqtbx1q_u8(base, before, data.0), after, base);
                let mapped = vbslq_u8(vceqzq_u8(data.1), data.0, code);
                if !EXTRA {
                    return (mapped, valid);
                }
                let offset = vsubq_u8(data.0, vdupq_n_u8(start as u8));
                let same = vceqq_u8(data.1, vdupq_n_u8((start >> 8) as u8));
                let in_range = vandq_u8(same, vcltq_u8(offset, vdupq_n_u8(32)));
                let value = vbslq_u8(valid, mapped, vqtbl2q_u8(extra, offset));
                (value, vorrq_u8(valid, in_range))
            };

            let (a, va) = convert(0);
            let (b, vb) = convert(16);
            let (c, vc) = convert(32);
            let (d, vd) = convert(48);
            let valid = vandq_u8(vandq_u8(va, vb), vandq_u8(vc, vd));
            let mut mask = 0;
            if vminvq_u8(valid) == 0 {
                mask = missing(va, vb, vc, vd);
                let repair_limit = if EXTENDED {
                    7
                } else if EXTRA {
                    2
                } else {
                    1
                };
                if mask.count_ones() > repair_limit {
                    if !EXTENDED && !EXTRA && mask.count_ones() <= 7 {
                        if let Some(unit) = common_symbol(src, mask) {
                            return done
                                + letters::<false, true>(
                                    &input[done..],
                                    &mut out[done..],
                                    map,
                                    fallback,
                                    unit,
                                );
                        }
                    }
                    break;
                }
                // When punctuation comes from the same range in three
                // blocks, load that part of the codec table in registers.
                // This decision is local to this input. Check both bytes
                // of each unit, and leave surrogate pairs to mixed().
                if EXTENDED && !EXTRA && done < 1024 {
                    let current = src[first_lane(mask)] & !31;
                    count = if current == last { count + 1 } else { 1 };
                    last = current;
                    if count >= 3 && !(0xd800..0xdc00).contains(&current) {
                        return done
                            + letters::<true, true>(
                                &input[done..],
                                &mut out[done..],
                                map,
                                fallback,
                                current,
                            );
                    }
                }
            }
            vst1q_u8_x4(dst.as_mut_ptr(), uint8x16x4_t(a, b, c, d));
            while mask != 0 {
                let i = first_lane(mask);
                let value = map[src[i] as usize];
                if value >= 0x200 {
                    // The next writer may shrink a surrogate pair. Leave
                    // no speculative bytes after the shortened result.
                    dst.fill(0);
                    return done;
                }
                dst[i] = u8::try_from(value).unwrap_or(fallback);
                mask &= mask - 1;
            }
            done += STEP;
        }
    }
    done
}

// Map complete blocks after a high surrogate. Suppress the first half
// of a valid pair. Its low surrogate emits the replacement byte, even
// when it is the first unit in the next group.
#[inline(never)]
pub(super) fn mixed(
    input: &[u16],
    out: &mut [u8],
    map: &[u16; 65536],
    fallback: u8,
) -> (usize, usize) {
    const UNITS: usize = 32;
    let (mut i, mut pos) = (0, 0);
    while let Some(chunk) = input[i..].first_chunk::<{ UNITS + 1 }>() {
        let dst = &mut out[pos..pos + UNITS];
        // SAFETY: Read four groups of eight units plus one lookahead.
        // Each group writes eight bytes and advances at most eight.
        unsafe {
            let mut offset = 0;
            for j in 0..UNITS / 8 {
                let src = chunk[j * 8..].first_chunk::<8>().unwrap();
                let mut codes = [0; 8];
                for (k, pair) in src.as_chunks::<2>().0.iter().enumerate() {
                    let keys = pair.as_ptr().cast::<u32>().read_unaligned();
                    codes[2 * k] = map[keys as u16 as usize];
                    codes[2 * k + 1] = map[(keys >> 16) as usize];
                }
                let mapped = vld1q_u16(codes.as_ptr());
                let valid = vcltq_u16(mapped, vdupq_n_u16(256));
                let bytes = vbslq_u16(valid, mapped, vdupq_n_u16(fallback.into()));
                let next = vld1q_u16(chunk.as_ptr().add(j * 8 + 1));
                let high = vcgeq_u16(mapped, vdupq_n_u16(0x200));
                let (data, skip) = crate::blocks::compact_pairs(bytes, high, next);
                vst1_u8(dst.as_mut_ptr().add(offset), vmovn_u16(data));
                offset += 8 - skip;
            }
            pos += offset;
        }
        i += UNITS;
    }
    (i, pos)
}

// The lower 128 positions are identity mappings for these codecs. A
// byte outside either 64-entry table keeps its previous value in TBX.
struct Latin1 {
    low: uint8x16x4_t,
    high: uint8x16x4_t,
}

impl Latin1 {
    #[inline]
    fn new(map: &[u8; 128]) -> Self {
        // SAFETY: Two 64-byte loads cover the static table exactly.
        unsafe {
            Self {
                low: vld1q_u8_x4(map.as_ptr()),
                high: vld1q_u8_x4(map.as_ptr().add(64)),
            }
        }
    }

    #[inline]
    fn convert(&self, bytes: &[u8; 16]) -> [u8; 16] {
        // SAFETY: The input and result both occupy one complete vector.
        unsafe {
            let data = vld1q_u8(bytes.as_ptr());
            let low = vqtbx4q_u8(data, self.low, vsubq_u8(data, vdupq_n_u8(128)));
            let high = vqtbx4q_u8(low, self.high, vsubq_u8(data, vdupq_n_u8(192)));
            std::mem::transmute::<uint8x16_t, [u8; 16]>(high)
        }
    }
}

// With separate input and output the final store may overlap the
// preceding one. Both read the original bytes, so the overlapping
// lanes never use an already converted byte as their input.
pub(super) fn latin(input: &[u8], out: &mut [u8], map: &[u8; 128]) {
    let mapping = Latin1::new(map);
    let last = input.len() - 16;
    for i in (0..last).step_by(16) {
        let src = input[i..].first_chunk().unwrap();
        *out[i..].first_chunk_mut().unwrap() = mapping.convert(src);
    }
    *out.last_chunk_mut().unwrap() = mapping.convert(input.last_chunk().unwrap());
}

// An in-place conversion must never read a previously mapped byte.
// Leave any partial vector to the scalar loop.
pub(super) fn remap(input: &mut [u8], map: &[u8; 128]) -> usize {
    let mapping = Latin1::new(map);
    let (blocks, _) = input.as_chunks_mut::<16>();
    for dst in blocks.iter_mut() {
        *dst = mapping.convert(dst);
    }
    blocks.len() * 16
}

#[cfg(test)]
mod tests {
    use super::super::{consecutive, ASCII, CYRILLIC};
    use super::*;

    #[test]
    fn latin1_tail_uses_the_original_bytes() {
        for table in super::super::MAPS.iter().filter(|t| t.ascii) {
            let map = &super::super::PAGES[table.pages[0] as usize];
            let mut input = [0u8; 192];
            for offset in [0, 73, 128, 255] {
                for (i, byte) in input.iter_mut().enumerate() {
                    *byte = (i as u8).wrapping_add(offset);
                }
                let expected = input.map(|b| u8::try_from(map[b as usize]).unwrap_or(b'?'));
                for len in 16..=input.len() {
                    let mut dst = [0xa5u8; 194];
                    super::latin(&input[..len], &mut dst[1..len + 1], &table.latin);
                    assert_eq!(&dst[1..len + 1], &expected[..len]);
                    assert_eq!(dst[0], 0xa5);
                    assert_eq!(dst[len + 1], 0xa5);
                    let mut inplace = input;
                    let used = super::remap(&mut inplace[..len], &table.latin);
                    assert_eq!(used, len & !15);
                    assert_eq!(&inplace[..used], &expected[..used]);
                    assert_eq!(&inplace[used..], &input[used..]);
                }
            }
        }
    }

    #[test]
    fn dense_intervals_match_all_ascii_compatible_mappings() {
        let maps = super::super::MAPS;
        assert_eq!(ALPHABETS.len(), maps.len());
        for (index, map) in maps.iter().enumerate().filter(|(_, m)| m.ascii) {
            let (base, _) = ALPHABETS[index];
            let mut input = [0u16; 256];
            input[..128].copy_from_slice(&ASCII);
            input[128..].copy_from_slice(&consecutive::<128>(base));
            let mut dst = [0; 256];
            for shift in 0..16 {
                input.rotate_left(1);
                assert_eq!(encode_range(index, map, &input, &mut dst), input.len());
                for (&unit, &byte) in input.iter().zip(&dst) {
                    assert_eq!(
                        byte,
                        u8::try_from(map.get(unit)).unwrap_or(b'?'),
                        "{index}/{shift}"
                    );
                }
            }
        }
    }

    #[test]
    fn exception_repair_commits_only_whole_groups() {
        for (index, map) in super::super::MAPS
            .iter()
            .enumerate()
            .filter(|(_, m)| m.ascii)
        {
            for lane in 0..16 {
                let mut input = [65u16; 32];
                let mut dst = [0x5a; 32];
                for n in 0..3 {
                    let pos = 16 + (lane + 5 * n) % 16;
                    input[pos] = 0xdc00 + n as u16;
                }
                assert_eq!(encode_range(index, map, &input, &mut dst), input.len());
                for (&unit, &byte) in input.iter().zip(&dst) {
                    assert_eq!(byte, u8::try_from(map.get(unit)).unwrap_or(b'?'));
                }
                input[16 + lane] = 0xd800;
                dst.fill(0x5a);
                assert_eq!(encode_range(index, map, &input, &mut dst), 16);
                assert_eq!(dst[..16], [65; 16]);
                assert_eq!(dst[16..], [0x5a; 16]);
            }
        }
    }

    #[test]
    fn extended_alphabet_uses_both_exception_tables_and_the_callers_fallback() {
        let mut map = Box::new([0x100; 65536]);
        map[..128].copy_from_slice(&ASCII);
        map[0x410..0x450].copy_from_slice(&CYRILLIC);
        for i in 0..16 {
            map[0x400 + i] = 0x80 + i as u16;
            map[0x450 + i] = 0xb0 + i as u16;
        }
        let mut src = [0u16; 256];
        src[..128].copy_from_slice(&ASCII);
        src[128..224].copy_from_slice(&consecutive::<96>(0x400));
        let mut dst = [0u8; 256];
        for fallback in 0..=u8::MAX {
            let missing =
                if fallback & 1 == 0 { 0x400 } else { 0x450 } + usize::from(fallback >> 1 & 15);
            let original = std::mem::replace(&mut map[missing], 256);
            assert_eq!(
                letters::<true, false>(&src, &mut dst, &map, fallback, 0),
                src.len()
            );
            for (ch, byte) in src.iter().zip(dst) {
                assert_eq!(byte, u8::try_from(map[*ch as usize]).unwrap_or(fallback));
            }
            map[missing] = original;
        }
    }

    #[test]
    fn every_unit_as_a_single_exception_and_in_an_extra_range() {
        let mut map = Box::new([256u16; 65536]);
        map[..128].copy_from_slice(&ASCII);
        map[0x410..0x450].copy_from_slice(&CYRILLIC);
        map[0xd800..0xdc00].fill(0x300);

        let mut src = [0x430u16; 4 * STEP];
        let mut dst = [0u8; 4 * STEP];
        for unit in 0..=u16::MAX {
            let lane = usize::from(unit % 64);
            let high = (0xd800..0xdc00).contains(&unit);
            if !high && (unit & 2) != 0 && unit >= 128 && !(0x410..0x450).contains(&unit) {
                map[unit as usize] = (unit >> 5) & 255;
            }
            let expected = u8::try_from(map[unit as usize]).unwrap_or(0x7f);
            src[lane] = unit;
            let done = encode_letters(&src, &mut dst, &map, 0x7f);
            if high {
                assert_eq!(done, 0);
            } else {
                assert_eq!(done, src.len());
                assert_eq!(dst[lane], expected);
            }
            // Identical exceptions in each group exercise the extra symbol
            // comparison or the extended Cyrillic alphabet.
            for block in src.as_chunks_mut::<STEP>().0 {
                block[lane] = unit;
                block[lane ^ 1] = unit;
            }
            let done = encode_letters(&src, &mut dst, &map, 0x7f);
            if high {
                assert_eq!(done, 0);
            } else {
                assert_eq!(done, src.len());
                for block in dst.as_chunks::<STEP>().0 {
                    assert_eq!(block[lane], expected);
                    assert_eq!(block[lane ^ 1], expected);
                    assert_eq!(block[lane ^ 2], 0xe0);
                }
            }
            src.fill(0x430);
        }
    }

    #[test]
    fn one_extra_symbol_can_change_within_the_same_input() {
        let mut map = Box::new([0x100; 65536]);
        map[..128].copy_from_slice(&ASCII);
        map[0x410..0x450].copy_from_slice(&CYRILLIC);
        map[0xd800..0xdc00].fill(0x300);
        map[0x2116] = 0xb9;
        map[0x2014] = 0x97;
        let mut src = [0x435u16; STEP * 5];
        let mut dst = [0; STEP * 5];
        for n in 2..8 {
            for (group, unit) in src
                .as_chunks_mut::<STEP>()
                .0
                .iter_mut()
                .zip([0x2116, 0x2116, 0x2014, 0x2016, 0xffff])
            {
                group[..n].fill(unit);
            }
            for fallback in [0, 0x3f, 0xfe] {
                assert_eq!(encode_letters(&src, &mut dst, &map, fallback), src.len());
                for (&unit, &byte) in src.iter().zip(&dst) {
                    assert_eq!(byte, u8::try_from(map[unit as usize]).unwrap_or(fallback));
                }
            }
            src[STEP * 2 - 1] = 0xd800;
            src[STEP * 2] = 0xdc00;
            assert_eq!(encode_letters(&src, &mut dst, &map, b'?'), STEP);
            src.fill(0x435);
        }
    }

    #[test]
    fn paired_and_isolated_surrogates_at_every_position() {
        let mut map = Box::new([0x100u16; 65536]);
        map[..128].copy_from_slice(&ASCII);
        map[0xd800..0xdc00].fill(0x300);
        let mut src = [b'x' as u16; 97];
        for lane in 0..96 {
            for pair in [
                [0xd800, 0xdc00],
                [0xdbff, 0xdfff],
                [0xd842, 65],
                [0xdc00, 65],
                [0xd800, 0xdbff],
            ] {
                src[lane..lane + 2].copy_from_slice(&pair);
                let mut dst = [0x55; 98];
                let (used, written) = mixed(&src, &mut dst[1..97], &map, 0xff);
                let skip = usize::from(pair[0] & 0xfc00 == 0xd800 && pair[1] & 0xfc00 == 0xdc00);
                assert_eq!((used, written), (96, 96 - skip));
                let expected: Vec<_> = (0..used)
                    .filter(|&i| i != lane || skip == 0)
                    .map(|i| u8::try_from(map[src[i] as usize]).unwrap_or(0xff))
                    .collect();
                assert_eq!(&dst[1..1 + written], expected);
                assert_eq!((dst[0], dst[97]), (0x55, 0x55));
                src[lane..lane + 2].fill(b'x' as u16);
            }
        }
    }
}
