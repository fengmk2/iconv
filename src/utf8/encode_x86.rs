//! Pack two independent four-unit groups using SSSE3 byte shuffles.
use std::arch::x86_64::*;

#[derive(Clone, Copy)]
struct Plan {
    order: [u8; 16],
    size: u8,
}

const fn plans() -> [Plan; 81] {
    let mut result = [Plan {
        order: [0xff; 16],
        size: 0,
    }; 81];
    let mut i = 0;
    while i < result.len() {
        let mut digits = i;
        let plan = &mut result[i];
        let mut j = 0;
        while j < 4 {
            let extra = digits % 3;
            digits /= 3;
            plan.order[plan.size as usize] = 4 * j;
            plan.size += 1;
            if extra == 2 {
                plan.order[plan.size as usize] = 4 * j + 1;
                plan.size += 1;
            }
            if extra > 0 {
                plan.order[plan.size as usize] = 4 * j + 2;
                plan.size += 1;
            }
            j += 1;
        }
        i += 1;
    }
    result
}
static PLANS: [Plan; 81] = plans();

#[inline]
#[target_feature(enable = "ssse3")]
pub(super) fn encode(input: &[u16; 8], out: &mut [u8; 28]) -> Option<(usize, usize)> {
    // SAFETY: The two 16-byte stores start at 0 and at most 12. Each
    // index table and the UTF-16 source hold exactly one register.
    unsafe {
        let zero = _mm_setzero_si128();
        let data = _mm_loadu_si128(input.as_ptr().cast());
        let splat = |v: u16| _mm_set1_epi16(v as i16);
        let select =
            |cond, yes, no| _mm_or_si128(_mm_and_si128(cond, yes), _mm_andnot_si128(cond, no));
        let narrow = _mm_cmpeq_epi16(_mm_srli_epi16::<7>(data), zero);
        if _mm_movemask_epi8(narrow) == 0xffff {
            _mm_storel_epi64(out.as_mut_ptr().cast(), _mm_packus_epi16(data, data));
            return Some((8, 8));
        }
        let surrogate = _mm_cmpeq_epi16(_mm_and_si128(data, splat(0xf800)), splat(0xd800));
        let small = _mm_cmpeq_epi16(_mm_srli_epi16::<11>(data), zero);
        let mut last = _mm_or_si128(splat(0x80), _mm_and_si128(data, splat(63)));
        let shifted = _mm_srli_epi16::<6>(data);
        let middle = _mm_or_si128(splat(0x80), _mm_and_si128(shifted, splat(63)));
        let large = _mm_or_si128(splat(0xe0), _mm_srli_epi16::<12>(data));
        let mut first = select(
            narrow,
            data,
            select(small, _mm_or_si128(splat(0xc0), shifted), large),
        );
        let mut partial = 0;
        if _mm_movemask_epi8(surrogate) != 0 {
            let high = _mm_cmpeq_epi16(_mm_and_si128(data, splat(0xfc00)), splat(0xd800));
            let low = _mm_andnot_si128(high, surrogate);
            let expected = _mm_slli_si128::<2>(high);
            if _mm_movemask_epi8(_mm_xor_si128(expected, low)) != 0 {
                return None;
            }
            partial = (_mm_movemask_epi8(high) >> 15) as usize;
            let upper = _mm_add_epi16(data, splat(64));
            let h0 = _mm_add_epi16(_mm_srli_epi16::<8>(upper), splat(0x18));
            let h1 = _mm_or_si128(
                splat(128),
                _mm_and_si128(_mm_srli_epi16::<2>(upper), splat(63)),
            );
            let carry = _mm_and_si128(_mm_slli_epi16::<4>(_mm_slli_si128::<2>(data)), splat(48));
            let l0 = _mm_or_si128(carry, _mm_and_si128(middle, splat(143)));
            first = select(high, h0, select(low, l0, first));
            last = select(high, h1, last);
        }
        // The two halves of a surrogate pair each supply two bytes.
        let extra = _mm_sub_epi16(
            _mm_sub_epi16(splat(2), _mm_and_si128(narrow, splat(1))),
            _mm_and_si128(_mm_or_si128(small, surrogate), splat(1)),
        );
        let weights = _mm_setr_epi16(1, 3, 9, 27, 1, 3, 9, 27);
        let digits = _mm_madd_epi16(extra, weights);
        let indexes = _mm_hadd_epi32(digits, digits);
        let a = &PLANS[_mm_cvtsi128_si32(indexes) as usize];
        let b = &PLANS[_mm_cvtsi128_si32(_mm_srli_si128::<4>(indexes)) as usize];
        let parts = _mm_or_si128(first, _mm_slli_epi16::<8>(middle));
        let pack =
            |data, plan: &Plan| _mm_shuffle_epi8(data, _mm_loadu_si128(plan.order.as_ptr().cast()));
        let dst = out.as_mut_ptr();
        _mm_storeu_si128(dst.cast(), pack(_mm_unpacklo_epi16(parts, last), a));
        _mm_storeu_si128(
            dst.add(a.size as usize).cast(),
            pack(_mm_unpackhi_epi16(parts, last), b),
        );
        Some((8 - partial, usize::from(a.size + b.size) - 2 * partial))
    }
}
