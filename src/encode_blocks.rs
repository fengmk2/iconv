//! ARM64 encoding of mixed one- and two-byte codes. Handle missing
//! mappings in groups and leave HKSCS expansions to the scalar loop.
use super::lookup;
use std::arch::aarch64::*;

// With long ASCII runs the scalar pairs overlap the width checks.
// For interleaved text, gather eight codes directly into a vector.
#[inline(always)]
fn lookup_eight<const RUNS: bool>(src: &[u16; 8], map: &[u8; 131072]) -> [u16; 8] {
    if RUNS {
        let words = std::array::from_fn::<u64, 2, _>(|i| {
            // SAFETY: Two unaligned reads of four units cover src exactly.
            let x = unsafe { src.as_ptr().cast::<u64>().add(i).read_unaligned() };
            let get = |shift| u64::from(lookup(map, (x >> shift) as u16));
            get(0) | (get(16) << 16) | (get(32) << 32) | (get(48) << 48)
        });
        // SAFETY: Both arrays contain 16 bytes of integer lanes.
        return unsafe { std::mem::transmute::<[u64; 2], [u16; 8]>(words) };
    }
    // SAFETY: The words and result are both exactly eight u16 lanes.
    unsafe {
        let [lo, hi] = std::mem::transmute::<[u16; 8], [u64; 2]>(*src);
        let v = vcombine_u16(super::gather_four(map, lo), super::gather_four(map, hi));
        std::mem::transmute::<uint16x8_t, [u16; 8]>(v)
    }
}

// Pack each group as soon as it is available. For GB18030, a missing
// mapping can introduce a four-byte sequence. In that case, or when a
// group contains a possible Big5 expansion, resume at the same boundary.
#[inline]
pub(super) fn encode_short(input: &[u16], map: &[u8; 131072], out: &mut [u8], id: usize) -> usize {
    let mut pos = 0;
    let mut i = 0;
    for block in input.as_chunks::<8>().0 {
        let dst = out[pos..].first_chunk_mut::<16>().unwrap();
        if crate::blocks::ascii_block(block, dst) {
            i += 8;
            pos += 8;
            continue;
        }
        let codes = lookup_eight::<false>(block, map);
        let Some(width) = crate::blocks::pack(
            codes,
            dst,
            (id != super::GB18030).then_some((&input[i..], b'?')),
        ) else {
            break;
        };
        pos += width;
        i += 8;
    }
    if i != input.len() {
        pos += super::encode(&input[i..], id, false, b'?', &mut out[pos..]);
    }
    pos
}

#[inline(never)]
fn encode_groups<const GROUPS: usize, const RUNS: bool>(
    input: &[u16],
    map: &[u8; 131072],
    out: &mut [std::mem::MaybeUninit<u8>],
) -> (usize, usize) {
    let (mut i, mut pos) = (0, 0);
    // SAFETY: Each iteration reads GROUPS complete input vectors. A
    // vector can produce at most 16 bytes. Validate all lanes before
    // advancing the output position, including characters that expand.
    unsafe {
        for part in input.as_chunks::<8>().0.as_chunks::<GROUPS>().0 {
            let dest = &mut out[pos..pos + GROUPS * 16];
            let mut groups = [(vdupq_n_u8(0), 0usize); GROUPS];
            // Defer the missing-mapping check until all independent
            // lookups complete. A zero mask rejects the entire group.
            let mut valid = vdupq_n_u16(u16::MAX);
            for (src, result) in part.iter().zip(groups.iter_mut()) {
                let a = vld1q_u16(src.as_ptr());
                if RUNS {
                    if vmaxvq_u16(a) < 128 {
                        *result = (vcombine_u8(vmovn_u16(a), vdup_n_u8(0)), 8);
                        continue;
                    }

                    // With long runs of ASCII, the input predicts the
                    // shuffle order before the mapping loads finish.
                    // Check it against the actual code widths below.
                    let guess = vcgtq_u16(a, vdupq_n_u16(127));
                    let (indices, length) = crate::blocks::packing(guess);
                    let v = vld1q_u16(lookup_eight::<true>(src, map).as_ptr());
                    let agrees = vceqq_u16(guess, vcgtq_u16(v, vdupq_n_u16(255)));
                    valid = vandq_u16(valid, vbicq_u16(agrees, vceqzq_u16(v)));
                    *result = (vqtbl1q_u8(vreinterpretq_u8_u16(v), indices), length);
                    continue;
                }
                let v = vld1q_u16(lookup_eight::<false>(src, map).as_ptr());
                valid = vminq_u16(valid, v);
                let wide = vcgtq_u16(v, vdupq_n_u16(255));
                let (indices, length) = crate::blocks::packing(wide);
                *result = (vqtbl1q_u8(vreinterpretq_u8_u16(v), indices), length);
            }
            if vminvq_u16(valid) == 0 {
                break;
            }
            let mut len = 0;
            for (bytes, n) in groups {
                vst1q_u8(dest.as_mut_ptr().cast::<u8>().add(len), bytes);
                len += n;
            }
            pos += len;
            i += GROUPS * 8;
        }
    }
    (i, pos)
}

// The selection affects throughput only. Every group validates the
// complete data it reads, and the general encoder handles the remainder.
pub(super) fn encode_prefix(
    input: &[u16],
    map: &[u8; 131072],
    out: &mut [u8],
    _fallback: u8,
) -> (usize, usize) {
    // SAFETY: encode_slots only stores initialized bytes.
    encode_slots(input, map, unsafe { crate::units::output_slots(out) })
}

pub(super) fn encode_slots(
    input: &[u16],
    map: &[u8; 131072],
    out: &mut [std::mem::MaybeUninit<u8>],
) -> (usize, usize) {
    // Three vectors keep the ASCII shortcut inline. More independent
    // groups can run together on interleaved text with fewer branches.
    if input.len() < 192 {
        return encode_groups::<3, true>(input, map, out);
    }
    let mut ascii = 0;
    for units in input[..192].as_chunks::<8>().0 {
        // SAFETY: The group consists of two full words without padding.
        let words = unsafe { std::mem::transmute::<[u16; 8], [u64; 2]>(*units) };
        ascii += usize::from((words[0] | words[1]) & 0xff80_ff80_ff80_ff80 == 0);
    }
    if ascii >= 6 {
        encode_groups::<3, true>(input, map, out)
    } else {
        encode_groups::<8, false>(input, map, out)
    }
}

// Continue after the first unmapped entry. Input with frequent NULs,
// unsupported characters or emoji would otherwise branch for every
// group. Keep one unit of lookahead to recognize pairs across groups.
#[inline(never)]
pub(super) fn with_replacements(
    input: &[u16],
    map: &[u8; 131072],
    out: &mut [u8],
    fallback: u8,
    big5: bool,
) -> (usize, usize) {
    const STEP: usize = 24;
    let (mut i, mut pos) = (0, 0);
    while let Some(chunk) = input[i..].first_chunk::<{ STEP + 1 }>() {
        let dst = &mut out[pos..pos + STEP * 2];
        // SAFETY: The last load reads units 17..25 of the checked chunk.
        // Each of the three groups writes 16 bytes and advances at most
        // 16. No part of a rejected chunk is committed.
        unsafe {
            let mut groups = [(vdupq_n_u8(0), 0usize); STEP / 8];
            let mut highest = vdupq_n_u16(0);
            for (k, result) in groups.iter_mut().enumerate() {
                let src = chunk[k * 8..].first_chunk::<8>().unwrap();
                let data = vld1q_u16(src.as_ptr());
                let next = vld1q_u16(chunk.as_ptr().add(k * 8 + 1));
                let high = vceqq_u16(vshrq_n_u16::<10>(data), vdupq_n_u16(0xd800 >> 10));
                highest = vmaxq_u16(highest, vandq_u16(high, data));
                let codes = vld1q_u16(lookup_eight::<false>(src, map).as_ptr());
                // An actual NUL still has a one-byte mapping of zero.
                let missing = vbicq_u16(vceqzq_u16(codes), vceqzq_u16(data));
                let fixed = vbslq_u16(missing, vdupq_n_u16(fallback.into()), codes);
                let (compact, skip) = crate::blocks::compact_pairs(fixed, high, next);
                let wide = vcgtq_u16(compact, vdupq_n_u16(255));
                let (indices, length) = crate::blocks::packing(wide);
                *result = (
                    vqtbl1q_u8(vreinterpretq_u8_u16(compact), indices),
                    length - skip,
                );
            }
            // Only Big5-HKSCS can have a mapping above the BMP, and
            // those characters start at U+20000. Let its table decide.
            if big5 && vmaxvq_u16(highest) >= 0xd840 {
                break;
            }
            let mut offset = 0;
            for (bytes, len) in groups {
                vst1q_u8(dst.as_mut_ptr().add(offset), bytes);
                offset += len;
            }
            pos += offset;
        }
        i += STEP;
    }
    (i, pos)
}

#[cfg(test)]
mod tests {
    use super::super::{GBK, TABLES};
    fn encode_groups<const N: usize, const RUNS: bool>(
        input: &[u16],
        map: &[u8; 131072],
        out: &mut [u8],
    ) -> (usize, usize) {
        // SAFETY: encode_groups only stores initialized bytes.
        super::encode_groups::<N, RUNS>(input, map, unsafe { crate::units::output_slots(out) })
    }

    fn check_groups<const N: usize, const RUNS: bool>() {
        let map = TABLES[GBK].encode;
        for mask in 0u8..=255 {
            let mut input = vec![0u16; N * 8];
            let mut expected = Vec::new();
            for (i, slot) in input.iter_mut().enumerate() {
                if mask.rotate_left((i / 8) as u32) & (1 << (i % 8)) != 0 {
                    *slot = 0x4e2d;
                    expected.extend_from_slice(&[0xd6, 0xd0]);
                } else {
                    let byte = 1 + ((i * 7 % 113) as u8);
                    *slot = u16::from(byte);
                    expected.push(byte);
                }
            }
            let mut dst = vec![0xaa; 2 * input.len() + 3];
            let (used, written) =
                encode_groups::<N, RUNS>(&input, map, &mut dst[1..1 + input.len() * 2]);
            assert_eq!((used, written), (input.len(), expected.len()));
            assert_eq!(&dst[1..1 + written], &expected);
            assert_eq!(dst[0], 0xaa);
            assert_eq!(&dst[1 + input.len() * 2..], &[0xaa; 2]);
        }
        // A missing mapping in any lane must roll back the whole group.
        for offset in 0..N * 8 {
            for bad in [0, 0xd800, 0xdc01, 0xffff] {
                let mut input = vec![0x4e2d; N * 16];
                input[N * 8 + offset] = bad;
                let mut output = vec![0; input.len() * 2];
                assert_eq!(
                    encode_groups::<N, RUNS>(&input, map, &mut output),
                    (N * 8, N * 16)
                );
            }
        }
    }

    #[test]
    fn interleaved_and_ascii_groups_check_every_lane() {
        check_groups::<3, true>();
        check_groups::<8, false>();
        let map = TABLES[GBK].encode;
        let mut input = [b'A' as u16; 24];
        for i in 0..24 {
            input[i] = 0x20ac;
            let mut out = [0; 48];
            assert_eq!(encode_groups::<3, true>(&input, map, &mut out), (0, 0));
            input[i] = b'A' as u16;
        }
    }
}
