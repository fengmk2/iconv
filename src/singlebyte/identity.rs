//! Determine whether the current input already contains the Latin-1
//! output. The build checks that the same bytes map to themselves in
//! both directions for every ASCII-compatible single-byte codec.
use super::ByteCode;

// The 128 high bytes form an 8 by 16 grid. Each column has a set bit
// for every row where the codec changes the byte. ASCII is identical
// in the codecs that reach this check.
#[cfg(any(target_arch = "aarch64", target_arch = "x86_64"))]
const ROWS: [u8; 16] = [0, 0, 0, 0, 0, 0, 0, 0, 1, 2, 4, 8, 16, 32, 64, 128];

pub(super) fn unchanged(input: &[u8], table: &ByteCode) -> bool {
    if table.diff == [0; 16] {
        return true;
    }
    let same = |&v: &u8| table.decode[v as usize] == u16::from(v);
    // Avoid a full pass over a large Latin-1 prefix or suffix.
    if input.first().is_some_and(|v| !same(v)) || input.last().is_some_and(|v| !same(v)) {
        return false;
    }
    // Code pages can leave the whole upper region unchanged. For
    // strings that stay there or in ASCII, a signed minimum suffices.
    if input.len() >= 2048 {
        let rows = table.diff.iter().copied().fold(0u8, |x, y| x | y);
        if rows < 128 {
            let first_same = (-(16 * rows.leading_zeros() as i32)) as i8;
            let (blocks, tail) = input.as_chunks::<128>();
            let high = blocks
                .iter()
                .all(|b| b.iter().copied().map(|v| v as i8).min().unwrap() >= first_same);
            if high {
                return tail.iter().all(same);
            }
        }
    }
    #[cfg(target_arch = "aarch64")]
    {
        let (blocks, tail) = input.as_chunks::<128>();
        scan(blocks, &table.diff) && tail.iter().all(same)
    }
    #[cfg(target_arch = "x86_64")]
    if is_x86_feature_detected!("ssse3") {
        let (blocks, tail) = input.as_chunks::<128>();
        // SAFETY: Checked before calling the SSSE3 implementation.
        return unsafe { scan(blocks, &table.diff) } && tail.iter().all(same);
    }
    #[cfg(not(target_arch = "aarch64"))]
    input.iter().all(same)
}

// The last full block is often near a non-Latin-1 suffix.
#[cfg(any(target_arch = "aarch64", target_arch = "x86_64"))]
fn edges_first(blocks: &[[u8; 128]]) -> impl Iterator<Item = &[u8; 128]> {
    blocks
        .last()
        .into_iter()
        .chain(blocks.iter().take(blocks.len().saturating_sub(1)))
}

#[cfg(target_arch = "aarch64")]
fn scan(blocks: &[[u8; 128]], diff: &[u8; 16]) -> bool {
    use std::arch::aarch64::*;
    // SAFETY: Both tables and each chunk hold exactly 16 bytes.
    unsafe {
        let columns = vld1q_u8(diff.as_ptr());
        let rows = vld1q_u8(ROWS.as_ptr());
        for block in edges_first(blocks) {
            let mut mask = vdupq_n_u8(0);
            for bytes in block.as_chunks::<16>().0 {
                let v = vld1q_u8(bytes.as_ptr());
                let changed = vqtbl1q_u8(columns, vandq_u8(v, vdupq_n_u8(15)));
                let bit = vqtbl1q_u8(rows, vshrq_n_u8::<4>(v));
                mask = vorrq_u8(mask, vandq_u8(changed, bit));
            }
            if vmaxvq_u8(mask) != 0 {
                return false;
            }
        }
        true
    }
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "ssse3")]
unsafe fn scan(blocks: &[[u8; 128]], diff: &[u8; 16]) -> bool {
    use std::arch::x86_64::*;
    // SAFETY: Both tables and each chunk hold exactly 16 bytes.
    let columns = _mm_loadu_si128(diff.as_ptr().cast());
    let rows = _mm_loadu_si128(ROWS.as_ptr().cast());
    for block in edges_first(blocks) {
        let mut mask = _mm_setzero_si128();
        for bytes in block.as_chunks::<16>().0 {
            let v = _mm_loadu_si128(bytes.as_ptr().cast());
            let changed = _mm_shuffle_epi8(columns, _mm_and_si128(v, _mm_set1_epi8(15)));
            let bit = _mm_shuffle_epi8(
                rows,
                _mm_and_si128(_mm_srli_epi16::<4>(v), _mm_set1_epi8(15)),
            );
            mask = _mm_or_si128(mask, _mm_and_si128(changed, bit));
        }
        if _mm_movemask_epi8(_mm_cmpeq_epi8(mask, _mm_setzero_si128())) != 0xffff {
            return false;
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::{super::MAPS, unchanged};
    #[test]
    fn every_byte_in_each_input_region() {
        for table in MAPS.iter().filter(|map| map.ascii) {
            for n in [128, 129, 257, 515, 2048, 2063] {
                let mut bytes = vec![b'A'; n];
                for v in 0..=255u8 {
                    let same = table.decode[v as usize] == u16::from(v);
                    for pos in [0, 1, v as usize % n, n / 2, n - 2, n - 1] {
                        bytes[pos] = v;
                        assert_eq!(
                            unchanged(&bytes, table),
                            same,
                            "byte {v} in lane {pos} of {n}"
                        );
                        bytes[pos] = b'A';
                    }
                }
                for (j, x) in bytes.iter_mut().enumerate() {
                    let v = (j * 137) as u8;
                    if table.decode[v as usize] == u16::from(v) {
                        *x = v;
                    }
                }
                assert!(unchanged(&bytes, table));
            }
        }
    }
}
