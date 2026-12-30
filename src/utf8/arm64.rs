//! NEON implementation of the shared UTF-8 block decoder.
use super::{BOTTOM, NEXT, TOP};
use std::arch::aarch64::*;
use std::mem::MaybeUninit;

#[inline]
pub(super) fn initial() -> uint8x8_t {
    // SAFETY: Initializing the flag vector has no memory operands.
    unsafe { vdup_n_u8(0) }
}

#[inline]
pub(super) fn invalid(bad: uint8x8_t) -> bool {
    // SAFETY: Reducing the flags has no memory operands.
    unsafe { vmaxv_u8(bad) != 0 }
}

const HIGH: u64 = 0x8080_8080_8080_8080;

#[inline]
fn continuations(word: u64) -> usize {
    let flags = word & !(word << 1) & HIGH;
    (flags.wrapping_mul(0x0002_0408_1020_4081) >> 56) as usize
}

// A single plan fits in 64 bytes. The first shuffle interleaves the
// last two UTF-8 bytes of each character into little-endian words.
// The second shuffle contributes only its low nibble after SLI #12.
#[derive(Clone, Copy)]
#[repr(C, align(64))]
struct Plan {
    pairs: [u8; 16],
    first: [u8; 16],
    adjust: [u16; 8],
    min: [u8; 8],
    range: [u8; 8],
}

static PLANS: [Plan; 2048] = {
    let source = super::plans();
    let mut packed = [Plan {
        pairs: [255; 16],
        first: [255; 16],
        adjust: [0; 8],
        min: [0; 8],
        range: [0; 8],
    }; 2048];
    let mut mask = 0;
    while mask < source.len() {
        let from = &source[mask];
        let to = &mut packed[mask];
        to.min = from.min;
        to.range = from.range;
        let mut lane = 0;
        while lane < 8 {
            to.pairs[2 * lane] = from.last[lane];
            to.pairs[2 * lane + 1] = from.middle[lane];
            to.first[2 * lane] = from.first[lane];
            // USHL uses the low byte as a signed shift count. The
            // high byte supplies the UTF-16 surrogate prefix.
            to.adjust[lane] = match from.surrogate[lane] {
                -1 => 0xd8fc, // shift right four, subtract 64, set D800
                1 => 0xdc00,  // low ten bits with DC00
                _ => 0,
            };
            lane += 1;
        }
        mask += 1;
    }
    packed
};

// Keep counts separate to load them directly into integer registers.
static COUNT: [u8; 2048] = {
    let p = super::plans();
    let mut c = [0; 2048];
    let mut i = 0;
    while i < 2048 {
        c[i] = p[i].count;
        i += 1
    }
    c
};
#[inline(always)]
fn group(
    input: &[u8; 16],
    dst: &mut [MaybeUninit<u16>; 8],
    mask: usize,
    bad: &mut uint8x8_t,
) -> usize {
    let plan = &PLANS[mask];
    // SAFETY: The source, destination and all control arrays match
    // the width of the corresponding load or store.
    unsafe {
        let v = vld1q_u8(input.as_ptr());
        let offsets = vsub_u8(vget_low_u8(v), vld1_u8(plan.min.as_ptr()));
        *bad = vorr_u8(*bad, vcgt_u8(offsets, vld1_u8(plan.range.as_ptr())));
        let pair = vreinterpretq_u16_u8(vqtbl1q_u8(v, vld1q_u8(plan.pairs.as_ptr())));
        let first = vreinterpretq_u16_u8(vqtbl1q_u8(v, vld1q_u8(plan.first.as_ptr())));
        // ASCII keeps seven bits. A continuation already has bit 6
        // clear. SLI replaces the high nibble, including any header bits.
        let last = vandq_u16(pair, vdupq_n_u16(127));
        let middle = vbicq_u16(vshrq_n_u16::<2>(pair), vdupq_n_u16(63));
        let chars = vsliq_n_u16::<12>(vorrq_u16(last, middle), first);

        // A four-byte scalar occupies two lanes, possibly on opposite
        // sides of a block boundary. Its high lane holds scalar >> 6.
        // The high lane after USHL is 0x40..0x43f. Adding 0xd8fc * 16
        // modulo 2^16 gives 0x9000..0x93ff. OR with 0xd800 yields the
        // correct high surrogate. The low lane has at most 12 bits.
        // Adding 0xdc00 * 16 preserves its low 10 bits and OR with
        // 0xdc00 sets the remaining six. Normal lanes add and OR zero.
        let adjust = vld1q_u16(plan.adjust.as_ptr());
        let shifted = vshlq_u16(chars, vreinterpretq_s16_u16(adjust));
        let mut base = shifted;
        std::arch::asm!("mla {b:v}.8h, {a:v}.8h, {k:v}.8h",b=inout(vreg)base,a=in(vreg)adjust,k=in(vreg)vdupq_n_u16(16),options(pure,nomem,nostack,preserves_flags));
        let chars = vorrq_u16(base, vandq_u16(adjust, vdupq_n_u16(0xff00)));
        vst1q_u16(dst.as_mut_ptr().cast(), chars);
    }
    COUNT[mask] as usize
}

#[inline(always)]
fn forbidden(input: &[u8; 24]) -> uint8x8_t {
    // SAFETY: The overlapping input loads read bytes 0..16 and 1..17.
    // Both table loads read exactly their backing array's length.
    unsafe {
        let head = vld1q_u8(input.as_ptr());
        let next = vld1q_u8(input.as_ptr().add(1));
        // Headers below E0 cannot form a forbidden pair. Subtracting E0
        // maps those bytes outside the table, where TBL returns zero.
        const HEADERS: [u8; 32] = {
            let mut values = [0; 32];
            let mut i = 0;
            while i < values.len() {
                values[i] = TOP[14 + (i >> 4)] & BOTTOM[i & 15];
                i += 1;
            }
            values
        };
        let initial = vqtbl2q_u8(
            vld1q_u8_x2(HEADERS.as_ptr()),
            vsubq_u8(head, vdupq_n_u8(0xe0)),
        );
        let trail = vqtbl1q_u8(vld1q_u8(NEXT.as_ptr()), vshrq_n_u8::<4>(next));
        let invalid = vandq_u8(initial, trail);
        vorr_u8(vget_low_u8(invalid), vget_high_u8(invalid))
    }
}

// A run of three-byte sequences in the E1..EC range cannot contain
// an overlong form or a surrogate. Check both continuation bytes.
#[inline]
pub(super) fn triples(input: &[u8; 24], dst: &mut [MaybeUninit<u16>; 8]) -> bool {
    // SAFETY: One interleaved 24-byte load and one 8-unit store.
    unsafe {
        let data = vld3_u8(input.as_ptr());
        let headers = vclt_u8(vsub_u8(data.0, vdup_n_u8(0xe1)), vdup_n_u8(12));
        let trails = vorr_u8(
            vsub_u8(data.1, vdup_n_u8(128)),
            vsub_u8(data.2, vdup_n_u8(128)),
        );
        if vminv_u8(vand_u8(headers, vclt_u8(trails, vdup_n_u8(64)))) == 0 {
            return false;
        }
        let a = vmovl_u8(vand_u8(data.2, vdup_n_u8(63)));
        let b = vshll_n_u8::<6>(vand_u8(data.1, vdup_n_u8(63)));
        let h = vshlq_n_u16::<12>(vmovl_u8(data.0));
        vst1q_u16(dst.as_mut_ptr().cast(), vorrq_u16(a, vorrq_u16(b, h)));
        true
    }
}

#[inline(always)]
pub(super) fn block(
    input: &[u8; 24],
    dst: &mut [MaybeUninit<u16>; 16],
    bad: &mut uint8x8_t,
) -> usize {
    let a = u64::from_le_bytes(*input.first_chunk().unwrap());
    let b = u64::from_le_bytes(*input[8..].first_chunk().unwrap());
    if (a | b) & HIGH == 0 {
        // SAFETY: The unaligned 16-byte load and two 8-lane stores fit
        // input and dst. A continuation after ASCII has no header.
        unsafe {
            if input[16] & 0xc0 == 0x80 {
                *bad = vdup_n_u8(1);
            }
            let bytes = vld1q_u8(input.as_ptr());
            vst1q_u16(dst.as_mut_ptr().cast(), vmovl_u8(vget_low_u8(bytes)));
            vst1q_u16(dst.as_mut_ptr().add(8).cast(), vmovl_high_u8(bytes));
        }
        return 16;
    }
    let head = continuations(a);
    let middle = continuations(b);
    let tail = continuations(u64::from_le_bytes(*input.last_chunk().unwrap()));
    // SAFETY: Bitwise aggregation has no memory operands.
    *bad = unsafe { vorr_u8(*bad, forbidden(input)) };
    let n = group(
        input.first_chunk().unwrap(),
        dst.first_chunk_mut().unwrap(),
        head | ((middle & 7) << 8),
        bad,
    );
    n + group(
        input.last_chunk().unwrap(),
        dst[n.min(8)..].first_chunk_mut().unwrap(),
        middle | ((tail & 7) << 8),
        bad,
    )
}

#[derive(Clone, Copy)]
#[repr(C, align(32))]
struct Keep {
    lanes: [u8; 16],
    count: u8,
}

// The bit at each continuation byte is set. Keep the UTF-16 lane at the
// first byte of each character, dropping all the continuation lanes.
static KEEP: [Keep; 256] = {
    // The lookup combines separate low and high byte vectors. Adding
    // eight selects the second group. Padding stays outside both vectors.
    let mut keep = [Keep {
        lanes: [64; 16],
        count: 0,
    }; 256];
    let mut mask = 0;
    while mask < keep.len() {
        let plan = &mut keep[mask];
        let mut i = 0;
        while i < 8 {
            if mask & (1 << i) == 0 {
                plan.lanes[plan.count as usize * 2] = i;
                plan.lanes[plan.count as usize * 2 + 1] = i + 16;
                plan.count += 1;
            }
            i += 1;
        }
        mask += 1;
    }
    keep
};

// Decode an arbitrary mix of ASCII and common three-byte sequences. The
// general decoder takes over at two- or four-byte sequences, E0, ED or the
// first failed check. A lead owns both following bytes across block edges.
#[inline(never)]
pub(super) fn mixed(input: &[u8], dst: &mut [MaybeUninit<u16>]) -> (usize, usize) {
    const STEP: usize = 128;
    // With E0 and ED excluded, every continuation value is legal.
    // Out-of-range TBL indices also return zero.
    const LEADS: [u8; 16] = [
        0, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 0, 255, 255,
    ];
    let (mut i, mut j) = (0, 0);
    // SAFETY: Initializing an empty lead mask has no memory operands.
    let mut previous = unsafe { vdupq_n_u8(0) };
    while let Some(chunk) = input[i..].first_chunk::<{ STEP + 2 }>() {
        let Some(block) = dst[j..].first_chunk_mut::<STEP>() else {
            break;
        };
        let mut count = 0;
        // SAFETY: Each group reads 16 bytes and two bytes of lookahead.
        // Eight UTF-16 lanes fit in each store. Each store advances by at
        // most eight units, so all writes fit in the STEP-unit destination.
        unsafe {
            let mut bad = vdupq_n_u8(0);
            for group in 0..STEP / 16 {
                let src = chunk.as_ptr().add(group * 16);
                let bytes = vld1q_u8(src);
                let second = vld1q_u8(src.add(1));
                let third = vld1q_u8(src.add(2));
                let lead = vcgeq_u8(bytes, vdupq_n_u8(0xc0));
                let expected = vorrq_u8(
                    vextq_u8::<15>(previous, lead),
                    vextq_u8::<14>(previous, lead),
                );
                previous = lead;
                // A continuation byte has a signed value from -128 through -65.
                let actual = vcltq_s8(vreinterpretq_s8_u8(bytes), vdupq_n_s8(-64));
                let allowed =
                    vqtbl1q_u8(vld1q_u8(LEADS.as_ptr()), vsubq_u8(bytes, vdupq_n_u8(0xe0)));
                bad = vorrq_u8(
                    bad,
                    vorrq_u8(veorq_u8(actual, expected), veorq_u8(lead, allowed)),
                );

                let low = vbslq_u8(lead, vsliq_n_u8::<6>(third, second), bytes);
                let high = vandq_u8(lead, vsliq_n_u8::<4>(vshrq_n_u8::<2>(second), bytes));
                let mut write = |word: u64, lane_offset| {
                    let plan = &KEEP[continuations(word)];
                    let chars = vqtbl2q_u8(
                        uint8x16x2_t(low, high),
                        vaddq_u8(vld1q_u8(plan.lanes.as_ptr()), vdupq_n_u8(lane_offset)),
                    );
                    vst1q_u8(block.as_mut_ptr().add(count).cast(), chars);
                    count += plan.count as usize;
                };
                // Both continuation masks use the bytes already in the vector.
                let words = vreinterpretq_u64_u8(bytes);
                write(vgetq_lane_u64::<0>(words), 0);
                write(vgetq_lane_u64::<1>(words), 8);
            }
            if vmaxvq_u8(bad) != 0 {
                break;
            }
        }
        i += STEP;
        j += count;
        if count == STEP {
            break;
        }
    }
    // The final one or two bytes of an accepted character could be in the
    // lookahead. Verify those too before publishing the prefix.
    if i != 0 {
        let tail = if input[i - 1] >= 0xc0 {
            2
        } else {
            usize::from(input[i - 2] >= 0xc0)
        };
        if input[i..i + tail].iter().any(|&b| b & 0xc0 != 0x80) {
            return (0, 0);
        }
        i += tail;
    }
    (i, j)
}
