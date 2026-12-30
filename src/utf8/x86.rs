//! SSSE3 implementation of the shared UTF-8 block decoder.
use super::{BOTTOM, NEXT, PLANS, TOP};
use std::arch::x86_64::*;
use std::mem::MaybeUninit;

#[inline]
pub(super) fn initial() -> __m128i {
    // SAFETY: SSE2 is part of the x86-64 baseline.
    unsafe { _mm_setzero_si128() }
}

#[inline]
pub(super) fn invalid(bad: __m128i) -> bool {
    // SAFETY: SSE2 is part of the x86-64 baseline.
    unsafe { _mm_movemask_epi8(_mm_cmpeq_epi8(bad, _mm_setzero_si128())) != 0xffff }
}

#[inline]
#[target_feature(enable = "ssse3")]
fn group(data: __m128i, dst: &mut [MaybeUninit<u16>; 8], mask: usize, bad: &mut __m128i) -> usize {
    let plan = &PLANS[mask];
    // SAFETY: Plan fields hold eight bytes each. The output is exactly
    // eight initialized u16 lanes after the unaligned store.
    unsafe {
        let zero = _mm_setzero_si128();
        let min = _mm_loadl_epi64(plan.min.as_ptr().cast());
        let range = _mm_loadl_epi64(plan.range.as_ptr().cast());
        let excess = _mm_subs_epu8(_mm_sub_epi8(data, min), range);
        *bad = _mm_or_si128(*bad, _mm_unpacklo_epi64(excess, zero));

        let gather =
            |order: &[u8; 8]| _mm_shuffle_epi8(data, _mm_loadl_epi64(order.as_ptr().cast()));
        let last = _mm_and_si128(gather(&plan.last), _mm_set1_epi8(127));
        let middle = _mm_and_si128(gather(&plan.middle), _mm_set1_epi8(63));
        // Each pair contributes last + 64 * middle, always within 12 bits.
        let base = _mm_maddubs_epi16(_mm_unpacklo_epi8(last, middle), _mm_set1_epi16(0x4001));
        let first = _mm_unpacklo_epi8(gather(&plan.first), zero);
        let mut chars = _mm_or_si128(base, _mm_slli_epi16::<12>(first));
        if plan.supplementary {
            let kind = _mm_loadl_epi64(plan.surrogate.as_ptr().cast());
            let kind = _mm_unpacklo_epi8(kind, kind);
            let high = _mm_add_epi16(_mm_srli_epi16::<4>(chars), _mm_set1_epi16(0xd7c0u16 as i16));
            let low = _mm_or_si128(
                _mm_and_si128(chars, _mm_set1_epi16(1023)),
                _mm_set1_epi16(0xdc00u16 as i16),
            );
            chars = _mm_or_si128(
                _mm_and_si128(_mm_cmpeq_epi16(kind, zero), chars),
                _mm_or_si128(
                    _mm_and_si128(_mm_cmplt_epi16(kind, zero), high),
                    _mm_and_si128(_mm_cmpgt_epi16(kind, zero), low),
                ),
            );
        }
        _mm_storeu_si128(dst.as_mut_ptr().cast(), chars)
    }
    plan.count as usize
}

#[inline]
#[target_feature(enable = "ssse3")]
pub(super) fn block(
    input: &[u8; 24],
    dst: &mut [MaybeUninit<u16>; 16],
    bad: &mut __m128i,
) -> usize {
    // SAFETY: Input windows start at 0, 1 and 8. Each covers 16 bytes
    // inside a 24-byte block. The nibble tables all have 16 entries.
    unsafe {
        let data = _mm_loadu_si128(input.as_ptr().cast());
        let zero = _mm_setzero_si128();
        if _mm_movemask_epi8(data) == 0 {
            if input[16] & 0xc0 == 0x80 {
                *bad = _mm_set1_epi8(1);
            }
            _mm_storeu_si128(dst.as_mut_ptr().cast(), _mm_unpacklo_epi8(data, zero));
            _mm_storeu_si128(
                dst.as_mut_ptr().add(8).cast(),
                _mm_unpackhi_epi8(data, zero),
            );
            return 16;
        }

        let next = _mm_loadu_si128(input.as_ptr().add(1).cast());
        let lower = |v| _mm_and_si128(v, _mm_set1_epi8(15));
        let upper = |v| lower(_mm_srli_epi16::<4>(v));
        let top = _mm_shuffle_epi8(_mm_loadu_si128(TOP.as_ptr().cast()), upper(data));
        let bottom = _mm_shuffle_epi8(_mm_loadu_si128(BOTTOM.as_ptr().cast()), lower(data));
        let trail = _mm_shuffle_epi8(_mm_loadu_si128(NEXT.as_ptr().cast()), upper(next));
        *bad = _mm_or_si128(*bad, _mm_and_si128(trail, _mm_and_si128(top, bottom)));

        let other = _mm_loadu_si128(input.as_ptr().add(8).cast());
        let mask = |v| (_mm_movemask_epi8(_mm_cmplt_epi8(v, _mm_set1_epi8(-64))) as usize) & 0x7ff;
        let n = group(data, dst.first_chunk_mut().unwrap(), mask(data), bad);
        n + group(other, dst[n..].first_chunk_mut().unwrap(), mask(other), bad)
    }
}

// Decode eight consecutive three-byte sequences. Restricting headers to
// E1..EC excludes overlong forms and surrogates without a second-byte test.
#[inline]
#[target_feature(enable = "ssse3")]
pub(super) fn triples(input: &[u8; 24], dst: &mut [MaybeUninit<u16>; 8]) -> bool {
    // SAFETY: The two loads cover 0..16 and 8..24. A successful decode
    // initializes exactly eight u16 lanes.
    unsafe {
        let a = _mm_loadu_si128(input.as_ptr().cast());
        let b = _mm_loadu_si128(input.as_ptr().add(8).cast());
        let trails_a = _mm_shuffle_epi8(
            a,
            _mm_setr_epi8(2, 1, 5, 4, 8, 7, 11, 10, -1, -1, -1, -1, -1, -1, -1, -1),
        );
        let trails_b = _mm_shuffle_epi8(
            b,
            _mm_setr_epi8(6, 5, 9, 8, 12, 11, 15, 14, -1, -1, -1, -1, -1, -1, -1, -1),
        );
        let trails = _mm_unpacklo_epi64(trails_a, trails_b);
        if _mm_movemask_epi8(_mm_cmplt_epi8(trails, _mm_set1_epi8(-64))) != 0xffff {
            return false;
        }
        let lead_a = _mm_shuffle_epi8(
            a,
            _mm_setr_epi8(0, -1, 3, -1, 6, -1, 9, -1, -1, -1, -1, -1, -1, -1, -1, -1),
        );
        let lead_b = _mm_shuffle_epi8(
            b,
            _mm_setr_epi8(4, -1, 7, -1, 10, -1, 13, -1, -1, -1, -1, -1, -1, -1, -1, -1),
        );
        let lead = _mm_unpacklo_epi64(lead_a, lead_b);
        let offset = _mm_sub_epi16(lead, _mm_set1_epi16(0xe1));
        let bounded = _mm_subs_epu16(offset, _mm_set1_epi16(11));
        if invalid(bounded) {
            return false;
        }
        let base = _mm_maddubs_epi16(
            _mm_and_si128(trails, _mm_set1_epi8(63)),
            _mm_set1_epi16(0x4001),
        );
        _mm_storeu_si128(
            dst.as_mut_ptr().cast(),
            _mm_or_si128(base, _mm_slli_epi16::<12>(lead)),
        );
        true
    }
}
