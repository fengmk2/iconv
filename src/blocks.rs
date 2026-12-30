//! Pack a group of eight one- or two-byte codes into the output buffer.
//! Zero is reserved for entries that require the stateful path.

// musl's bytewise memcmp can dominate long comparisons. Reducing fixed
// blocks lets LLVM compare vectors while still checking every element.
#[cfg(any(target_env = "musl", test))]
fn same_blocks<T: PartialEq>(a: &[T], b: &[T]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let (left, tail_a) = a.as_chunks::<128>();
    let (right, tail_b) = b.as_chunks::<128>();
    for (x, y) in left.iter().zip(right) {
        let mut same = true;
        for i in 0..128 {
            same &= x[i] == y[i];
        }
        if !same {
            return false;
        }
    }
    tail_a == tail_b
}

#[inline]
fn same<T: PartialEq>(a: &[T], b: &[T]) -> bool {
    #[cfg(target_env = "musl")]
    {
        same_blocks(a, b)
    }
    #[cfg(not(target_env = "musl"))]
    {
        a == b
    }
}

#[napi_derive::napi]
pub const NATIVE_TEXT_COMPARISON: bool = cfg!(target_env = "musl");

#[napi_derive::napi]
pub fn has_text_period(env: &napi::Env, text: napi::JsString, width: u32) -> napi::Result<bool> {
    crate::units::with_units(env, text, |units| {
        let n = width as usize;
        Ok(n > 0
            && n < units.len()
            && units.len().is_multiple_of(n)
            && same(&units[n..], &units[..units.len() - n]))
    })
}

/// Probe at most one eighth of the input for a repeating block, then
/// compare every byte or UTF-16 unit before using the shorter conversion.
pub fn period<T: PartialEq>(input: &[T]) -> Option<usize> {
    if input.len() < 1024 {
        return None;
    }
    let prefix = input.first_chunk::<16>()?;
    let window = (input.len() / 8).min(128);
    let width = input[1..window]
        .windows(16)
        .position(|block| block == prefix)?
        + 1;
    (input.len().is_multiple_of(width) && same(&input[width..], &input[..input.len() - width]))
        .then_some(width)
}

/// Materialize the complete result by doubling the converted prefix.
pub fn repeat_units<T: Copy>(units: &mut Vec<T>, count: usize) {
    let size = units.len() * count;
    while units.len() < size {
        units.extend_from_within(..units.len().min(size - units.len()));
    }
}

#[cfg(target_arch = "aarch64")]
#[inline]
pub fn ascii_block(units: &[u16; 8], out: &mut [u8; 16]) -> bool {
    use std::arch::aarch64::*;
    // SAFETY: Read eight u16 lanes, then store eight bytes.
    unsafe {
        let chars = vld1q_u16(units.as_ptr());
        if vmaxvq_u16(chars) >= 128 {
            return false;
        }
        vst1_u8(out.as_mut_ptr(), vmovn_u16(chars));
        true
    }
}

#[cfg(target_arch = "x86_64")]
#[inline]
pub fn ascii_block(units: &[u16; 8], out: &mut [u8; 16]) -> bool {
    use std::arch::x86_64::*;
    // SAFETY: SSE2 is available on x86-64. Read 16 bytes and store eight.
    unsafe {
        let data = _mm_loadu_si128(units.as_ptr().cast());
        let upper = _mm_srli_epi16::<7>(data);
        if _mm_movemask_epi8(_mm_cmpeq_epi16(upper, _mm_setzero_si128())) != 0xffff {
            return false;
        }
        _mm_storel_epi64(out.as_mut_ptr().cast(), _mm_packus_epi16(data, data));
        true
    }
}

#[cfg(not(any(target_arch = "aarch64", target_arch = "x86_64")))]
#[inline]
pub fn ascii_block(units: &[u16; 8], out: &mut [u8; 16]) -> bool {
    if units.iter().copied().fold(0u16, |a, b| a | b) >= 128 {
        return false;
    }
    out[..8].copy_from_slice(&units.map(|u| u as u8));
    true
}

// Compact remaining 16-bit codes after a high surrogate was suppressed.
// The second shuffle packs the remaining one- and two-byte codes.
#[cfg(all(target_arch = "aarch64", target_endian = "little"))]
const fn skip_indices() -> [[u8; 16]; 256] {
    let mut indices = [[255; 16]; 256];
    let mut mask = 0;
    while mask < 256 {
        let (mut src, mut pos) = (0, 0);
        while src < 8 {
            if mask & (1 << src) == 0 {
                indices[mask][pos] = 2 * src;
                indices[mask][pos + 1] = 2 * src + 1;
                pos += 2;
            }
            src += 1;
        }
        mask += 1;
    }
    indices
}

#[cfg(not(all(target_arch = "aarch64", target_endian = "little")))]
#[inline]
fn fill_missing(input: &[u16], codes: [u16; 8], fallback: u8) -> Option<[u16; 8]> {
    let input = input.first_chunk::<8>()?;
    if input.iter().any(|&ch| ch & 0xfc00 == 0xd800) {
        return None;
    }
    Some(std::array::from_fn(|i| {
        if codes[i] == 0 && input[i] != 0 {
            fallback.into()
        } else {
            codes[i]
        }
    }))
}

#[cfg(any(
    target_arch = "x86_64",
    all(target_arch = "aarch64", target_endian = "little")
))]
pub(crate) const fn shuffle_indices() -> [([u8; 16], u8); 256] {
    let mut result = [([0xff; 16], 0); 256];
    let mut mask = 0;
    while mask < 256 {
        let mut lane = 0;
        let mut pos = 0;
        while lane < 8 {
            if mask & (1 << lane) != 0 {
                result[mask].0[pos] = (lane * 2 + 1) as u8;
                pos += 1;
            }
            result[mask].0[pos] = (lane * 2) as u8;
            pos += 1;
            lane += 1;
        }
        result[mask].1 = pos as u8;
        mask += 1;
    }
    result
}

#[cfg(all(target_arch = "aarch64", target_endian = "little"))]
const WEIGHTS: [u16; 8] = [0x101, 0x102, 0x104, 0x108, 0x110, 0x120, 0x140, 0x180];

// Suppress the high half of each complete surrogate pair. The low
// half emits one fallback even when it begins the next group. The
// index and the number of suppressed lanes fit in one reduction.
#[cfg(all(target_arch = "aarch64", target_endian = "little"))]
#[inline(always)]
pub(crate) fn compact_pairs(
    values: std::arch::aarch64::uint16x8_t,
    high: std::arch::aarch64::uint16x8_t,
    after: std::arch::aarch64::uint16x8_t,
) -> (std::arch::aarch64::uint16x8_t, usize) {
    use std::arch::aarch64::*;
    static SKIP: [[u8; 16]; 256] = skip_indices();
    // SAFETY: Both arrays hold a full vector. The low eight bits
    // select a valid shuffle. Unused positions are filled with zero.
    unsafe {
        let low = vceqq_u16(vshrq_n_u16::<10>(after), vdupq_n_u16(0xdc00 >> 10));
        let paired = vandq_u16(high, low);
        let mask = vaddvq_u16(vandq_u16(paired, vld1q_u16(WEIGHTS.as_ptr())));
        let indices = vld1q_u8(SKIP[mask as u8 as usize].as_ptr());
        let compact = vqtbl1q_u8(vreinterpretq_u8_u16(values), indices);
        (vreinterpretq_u16_u8(compact), (mask >> 8) as usize)
    }
}

// The low byte selects the shuffle. The high byte is the number of
// encoded bytes. Each lane contributes one byte, plus a second byte
// and its bit in the mask when the comparison returned 0xffff (-1).
#[cfg(all(target_arch = "aarch64", target_endian = "little"))]
#[inline(always)]
pub(crate) fn packing(
    wide: std::arch::aarch64::uint16x8_t,
) -> (std::arch::aarch64::uint8x16_t, usize) {
    use std::arch::aarch64::*;
    // Contiguous vectors keep the hot lookup to a single 16-byte load.
    static SHUFFLE: [[u8; 16]; 256] = {
        let source = shuffle_indices();
        let mut lanes = [[0; 16]; 256];
        let mut i = 0;
        while i < lanes.len() {
            lanes[i] = source[i].0;
            i += 1;
        }
        lanes
    };
    // SAFETY: Both loads read complete 16-byte arrays. Eight comparison
    // lanes sum to at most 0x10ff, including the eight base bytes.
    unsafe {
        let spec = vaddvq_u16(vmlsq_u16(
            vdupq_n_u16(256),
            wide,
            vld1q_u16(WEIGHTS.as_ptr()),
        ));
        let indices = vld1q_u8(SHUFFLE[spec as u8 as usize].as_ptr());
        (indices, (spec >> 8) as usize)
    }
}

#[cfg(all(target_arch = "aarch64", target_endian = "little"))]
#[inline]
pub fn pack(
    codes: [u16; 8],
    out: &mut [u8; 16],
    replacements: Option<(&[u16], u8)>,
) -> Option<usize> {
    use std::arch::aarch64::*;

    // SAFETY: AArch64 NEON loads and stores are unaligned. Each array has
    // exactly 16 bytes. A full group produces at most 16 bytes.
    unsafe {
        let mut values = vld1q_u16(codes.as_ptr());
        let mut skip = 0;
        if vminvq_u16(values) == 0 {
            let (input, fallback) = replacements?;
            let block = input.first_chunk::<8>()?;
            let units = vld1q_u16(block.as_ptr());
            let missing = vbicq_u16(vceqzq_u16(values), vceqzq_u16(units));
            values = vbslq_u16(missing, vdupq_n_u16(u16::from(fallback)), values);

            let tag = vdupq_n_u16(0xfc00);
            let high = vceqq_u16(vandq_u16(units, tag), vdupq_n_u16(0xd800));
            if vmaxvq_u16(high) != 0 {
                // Plane 1 never maps in these two-byte codecs. Later
                // planes can contain Big5-HKSCS entries, so defer them.
                if vmaxvq_u16(vandq_u16(high, units)) >= 0xd840 {
                    return None;
                }
                // Suppress the high surrogate of each complete pair.
                // The low surrogate supplies the single replacement,
                // even when it is the first unit of the next block.
                let next = input.get(8).copied().unwrap_or(0);
                let after = vextq_u16::<1>(units, vdupq_n_u16(next));
                (values, skip) = compact_pairs(values, high, after);
            }
        }
        let wide = vcgtq_u16(values, vdupq_n_u16(255));
        let (indices, length) = packing(wide);
        vst1q_u8(
            out.as_mut_ptr(),
            vqtbl1q_u8(vreinterpretq_u8_u16(values), indices),
        );
        Some(length - skip)
    }
}

#[cfg(target_arch = "x86_64")]
#[inline]
#[target_feature(enable = "ssse3")]
pub(crate) fn pack_ssse3(
    codes: [u16; 8],
    out: &mut [u8; 16],
    replacements: Option<(&[u16], u8)>,
) -> Option<usize> {
    use std::arch::x86_64::*;
    static INDEX: [([u8; 16], u8); 256] = shuffle_indices();
    // SAFETY: All unaligned loads and stores are exactly 16 bytes.
    unsafe {
        let mut words = _mm_loadu_si128(codes.as_ptr().cast());
        let zero = _mm_setzero_si128();
        if _mm_movemask_epi8(_mm_cmpeq_epi16(words, zero)) != 0 {
            let (input, fallback) = replacements?;
            let resolved = fill_missing(input, codes, fallback)?;
            words = _mm_loadu_si128(resolved.as_ptr().cast());
        }
        let narrow = _mm_cmpeq_epi16(_mm_srli_epi16::<8>(words), zero);
        let mask = !_mm_movemask_epi8(_mm_packs_epi16(narrow, narrow)) as u8;
        let indices = _mm_loadu_si128(INDEX[mask as usize].0.as_ptr().cast());
        _mm_storeu_si128(out.as_mut_ptr().cast(), _mm_shuffle_epi8(words, indices));
        Some(INDEX[mask as usize].1 as usize)
    }
}

#[cfg(not(all(target_arch = "aarch64", target_endian = "little")))]
#[inline]
pub fn pack(
    codes: [u16; 8],
    out: &mut [u8; 16],
    replacements: Option<(&[u16], u8)>,
) -> Option<usize> {
    #[cfg(target_arch = "x86_64")]
    if is_x86_feature_detected!("ssse3") {
        // SAFETY: Checked the shuffle instruction set at runtime.
        return unsafe { pack_ssse3(codes, out, replacements) };
    }
    if let Some((block, fallback)) = replacements {
        if codes.contains(&0) {
            return pack_scalar(fill_missing(block, codes, fallback)?, out);
        }
    }
    pack_scalar(codes, out)
}

#[cfg(any(test, not(all(target_arch = "aarch64", target_endian = "little"))))]
#[inline]
pub fn pack_scalar(codes: [u16; 8], out: &mut [u8; 16]) -> Option<usize> {
    if codes.contains(&0) {
        return None;
    }
    let mut pos = 0;
    for code in codes {
        let [hi, lo] = code.to_be_bytes();
        out[pos] = hi;
        pos += usize::from(hi != 0);
        out[pos] = lo;
        pos += 1;
    }
    Some(pos)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_lane_widths() {
        for mask in 0..=255 {
            let codes = std::array::from_fn(|idx| {
                let hi = if mask & (1 << idx) != 0 {
                    0x81 + idx as u8
                } else {
                    0
                };
                u16::from_be_bytes([hi, 0x41 + idx as u8])
            });
            let mut expected = Vec::new();
            for code in codes {
                let [hi, lo] = code.to_be_bytes();
                if hi != 0 {
                    expected.push(hi);
                }
                expected.push(lo);
            }
            let mut bytes = [0; 16];
            let len = pack(codes, &mut bytes, None).unwrap();
            assert_eq!(&bytes[..len], expected, "mask {mask}");
            let len = pack_scalar(codes, &mut bytes).unwrap();
            assert_eq!(&bytes[..len], expected, "scalar mask {mask}");
        }
    }

    #[cfg(all(target_arch = "aarch64", target_endian = "little"))]
    #[test]
    fn mixed_widths_and_pairs_at_every_offset() {
        // Four possible lane types and a lookahead that can complete
        // the final pair. A NUL fallback must still produce one byte.
        for pattern in 0..=u16::MAX {
            for next in [0, 0xdc00] {
                let mut input = [0u16; 9];
                let mut codes = [0u16; 8];
                input[8] = next;
                for i in 0..8 {
                    (input[i], codes[i]) = match (pattern >> (2 * i)) & 3 {
                        0 => (0x41, 0x41),
                        1 => (0x5929, 0xccec),
                        2 => (0xd83e, 0),
                        _ => (0xdc01, 0),
                    };
                }
                let mut expected = Vec::new();
                for i in 0..8 {
                    match input[i] {
                        0x41 => expected.push(b'A'),
                        0x5929 => expected.extend_from_slice(&[0xcc, 0xec]),
                        0xd83e if input[i + 1] & 0xfc00 == 0xdc00 => {}
                        _ => expected.push(0),
                    }
                }
                let mut bytes = [0xab; 16];
                let len = pack(codes, &mut bytes, Some((&input, 0))).unwrap();
                assert_eq!(&bytes[..len], expected);
            }
        }
        // A supplementary Big5 mapping must reach the scalar encoder.
        let mut input = [0; 8];
        input[6] = 0xd840;
        input[7] = 0xdc8a;
        assert_eq!(pack([0; 8], &mut [0; 16], Some((&input, b'?'))), None);
    }

    #[test]
    fn zero_requires_scalar_path() {
        for i in 0..8 {
            let mut codes = [0x8134; 8];
            codes[i] = 0;
            assert_eq!(pack(codes, &mut [0; 16], None), None);
            assert_eq!(pack_scalar(codes, &mut [0; 16]), None);
        }
    }

    #[test]
    fn block_comparison_checks_every_offset() {
        let a = [0x78u8; 385];
        let b = [0x9aefu16; 385];
        assert!(same_blocks(&a, &a));
        assert!(same_blocks(&b, &b));
        assert!(!same_blocks(&b[1..], &b));
        for i in 0..a.len() {
            let mut x = a;
            let mut y = b;
            x[i] ^= 128;
            y[i] ^= 0x8000;
            assert!(!same_blocks(&a, &x));
            assert!(!same_blocks(&b, &y));
        }
    }

    #[test]
    fn inspect_entire_record() {
        let mut data = b"0123456789abcd".repeat(500);
        assert_eq!(period(&data), Some(14));
        *data.last_mut().unwrap() = 0;
        assert_eq!(period(&data), None);
    }
}
