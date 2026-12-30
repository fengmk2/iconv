//! Pack eight UTF-16 units into a variable-length UTF-8 block.
use napi::{bindgen_prelude::BufferSlice, Env, Error, JsString, Result};
use napi_derive::napi;

#[napi]
pub const NATIVE_UTF8_ENCODER: bool = cfg!(any(
    target_arch = "x86_64",
    all(target_arch = "aarch64", target_endian = "little")
));

#[napi]
pub fn encode_utf8_to(
    env: &Env,
    text: JsString,
    mut bytes: BufferSlice,
    offset: u32,
) -> Result<u32> {
    let out = bytes
        .get_mut(offset as usize..)
        .ok_or_else(|| Error::from_reason("Invalid offset"))?;
    crate::units::with_units(env, text, |input| {
        if input.len() > out.len() / 3 {
            return Err(Error::from_reason("Invalid output size"));
        }
        Ok(encode(input, &mut out[..input.len() * 3]) as u32)
    })
}

#[cfg(target_arch = "x86_64")]
#[path = "encode_x86.rs"]
mod x86;
pub(crate) fn encode(input: &[u16], out: &mut [u8]) -> usize {
    #[cfg(target_arch = "x86_64")]
    {
        if !is_x86_feature_detected!("ssse3") {
            return encoding_rs::mem::convert_utf16_to_utf8(input, out);
        }
        // SAFETY: Checked once before entering the SIMD loop.
        unsafe { run(input, out) }
    }
    #[cfg(all(target_arch = "aarch64", target_endian = "little"))]
    {
        // SAFETY: The encoder only stores initialized bytes.
        encode_slots(input, unsafe { crate::units::output_slots(out) })
    }
    #[cfg(not(any(
        target_arch = "x86_64",
        all(target_arch = "aarch64", target_endian = "little")
    )))]
    {
        run(input, out)
    }
}

// The fixed-width and variable-width loops only write their destinations.
// The scalar tail is usually shorter than a vector. Only malformed input
// can send a full batch through the repair path.
#[cfg(all(target_arch = "aarch64", target_endian = "little"))]
pub(crate) fn encode_slots(input: &[u16], out: &mut [std::mem::MaybeUninit<u8>]) -> usize {
    let (mut i, mut pos) = if input.len() >= 256 {
        vector::mixed(input, out)
    } else if input.len() <= crate::units::SHORT_LIMIT {
        let (units, bytes) = vector::short_prefix(input, out);
        if units == input.len() {
            return bytes;
        }
        (units, bytes)
    } else {
        (0, 0)
    };
    if input.len() - i >= 128 {
        let (n, k) = vector::wide(&input[i..], &mut out[pos..]);
        i += n;
        pos += k;
    }
    let (n, k) = vector::pack(&input[i..], &mut out[pos..]);
    let tail = &input[i + n..];
    let len = pos + k;
    if tail.is_empty() {
        return len;
    }
    let dst = crate::units::zero_slots(&mut out[len..len + 3 * tail.len()]);
    if tail.len() >= vector::MIN_REPAIR {
        len + vector::repair(tail, dst)
    } else {
        len + encoding_rs::mem::convert_utf16_to_utf8(tail, dst)
    }
}

#[cfg(not(all(target_arch = "aarch64", target_endian = "little")))]
#[cfg_attr(target_arch = "x86_64", target_feature(enable = "ssse3"))]
fn run(input: &[u16], out: &mut [u8]) -> usize {
    let (mut i, mut pos) = (0, 0);
    while i < input.len() {
        #[cfg(target_arch = "x86_64")]
        if let Some(units) = input[i..].first_chunk::<8>() {
            if let Some(block) = out[pos..].first_chunk_mut::<28>() {
                if let Some((n, len)) = x86::encode(units, block) {
                    i += n;
                    pos += len;
                    continue;
                }
            }
        }
        // Decode a surrogate pair as one scalar even across a group boundary.
        let end = input.len().min(i + 8);
        while i < end {
            let ch = char::decode_utf16(input[i..].iter().copied())
                .next()
                .unwrap()
                .unwrap_or(char::REPLACEMENT_CHARACTER);
            i += ch.len_utf16();
            pos += ch.encode_utf8(&mut out[pos..]).len();
        }
    }
    pos
}

#[cfg(all(target_arch = "aarch64", target_endian = "little"))]
mod vector {
    use std::arch::aarch64::*;
    use std::mem::MaybeUninit;
    // A base-three digit for each lane contains the number of continuation
    // bytes. The low eight source bytes hold the headers, the next eight
    // hold middle bytes, and the last eight hold final bytes.
    #[derive(Copy, Clone)]
    // Each shuffle reads up to 25 bytes. Keep both loads and the
    // count in one cache line, with a power-of-two stride.
    #[repr(align(32))]
    struct Plan {
        order: [u8; 24],
        count: u8,
    }
    const fn plans<const N: usize>(radix: usize) -> [Plan; N] {
        let mut result = [Plan {
            order: [255; 24],
            count: 0,
        }; N];
        let mut idx = 0;
        while idx < result.len() {
            let plan = &mut result[idx];
            let mut bits = idx;
            let mut k = 0;
            let mut p = 0;
            while k < 8 {
                let extra = (bits % radix) * if radix == 2 { 2 } else { 1 };
                bits /= radix;
                plan.order[p] = k;
                p += 1;
                if extra == 2 {
                    plan.order[p] = k + 8;
                    p += 1;
                }
                if extra > 0 {
                    plan.order[p] = k + 16;
                    p += 1;
                }
                k += 1;
            }
            plan.count = p as u8;
            idx += 1;
        }
        result
    }
    static PLANS: [Plan; 6561] = plans(3);
    static MIXED: [Plan; 256] = plans(2);
    // Groups of eight binary digits select the two shuffles. Reduce
    // both halves of the vector in parallel before reading either mask.
    #[inline(always)]
    unsafe fn mixed_plans(mask: uint8x16_t) -> (&'static Plan, &'static Plan) {
        const BITS: [u8; 16] = [1, 2, 4, 8, 16, 32, 64, 128, 1, 2, 4, 8, 16, 32, 64, 128];
        let bits = vandq_u8(mask, vld1q_u8(BITS.as_ptr()));
        let pairs = vpaddq_u8(bits, bits);
        let quads = vpaddq_u8(pairs, pairs);
        let sums = vpaddq_u8(quads, quads);
        let key = vgetq_lane_u16::<0>(vreinterpretq_u16_u8(sums));
        (&MIXED[key as u8 as usize], &MIXED[(key >> 8) as usize])
    }

    // Each lane contains zero, one or two continuation bytes. Four base-3
    // digits fit in a byte, so dot products can do four reductions at once.
    #[inline(always)]
    unsafe fn general_plans(widths: uint8x16_t) -> (&'static Plan, &'static Plan) {
        #[cfg(target_feature = "dotprod")]
        {
            const WEIGHTS: [u8; 16] = [1, 3, 9, 27, 1, 3, 9, 27, 1, 3, 9, 27, 1, 3, 9, 27];
            let digits = vdotq_u32(vdupq_n_u32(0), widths, vld1q_u8(WEIGHTS.as_ptr()));
            let halves = vreinterpretq_u64_u32(digits);
            let plan = |pair: u64| {
                let low = pair as u32;
                let high = (pair >> 32) as u32;
                &PLANS[(low + high * 81) as usize]
            };
            (
                plan(vgetq_lane_u64::<0>(halves)),
                plan(vgetq_lane_u64::<1>(halves)),
            )
        }
        #[cfg(not(target_feature = "dotprod"))]
        {
            const WEIGHTS: [u16; 8] = [1, 3, 9, 27, 81, 243, 729, 2187];
            let weights = vld1q_u16(WEIGHTS.as_ptr());
            let plan = |d| &PLANS[vaddvq_u16(vmulq_u16(vmovl_u8(d), weights)) as usize];
            (plan(vget_low_u8(widths)), plan(vget_high_u8(widths)))
        }
    }

    // Set the leading two bits to 10 in one instruction, preserving
    // each lane's six payload bits.
    #[inline(always)]
    unsafe fn continuation(bytes: uint8x16_t) -> uint8x16_t {
        vsliq_n_u8::<6>(bytes, vdupq_n_u8(0b10))
    }

    // Runs of three-byte characters and four-byte scalars can use
    // fixed-width stores without consulting a shuffle table.
    #[inline(never)]
    pub(super) fn wide(input: &[u16], out: &mut [MaybeUninit<u8>]) -> (usize, usize) {
        let (mut i, mut pos) = (0, 0);
        while let Some(chars) = input[i..].first_chunk::<8>() {
            let dst = out[pos..].first_chunk_mut::<24>().unwrap();
            // SAFETY: Eight UTF-16 units use at most 24 bytes of output.
            unsafe {
                let data = vld1q_u16(chars.as_ptr());
                if vminvq_u16(data) < 2048 {
                    break;
                }
                let surrogate =
                    vceqq_u16(vandq_u16(data, vdupq_n_u16(0xf800)), vdupq_n_u16(0xd800));
                if vmaxvq_u16(surrogate) != 0 {
                    // Four complete surrogate pairs need no variable-length packing.
                    let pairs = vreinterpretq_u32_u16(data);
                    let valid = vceqq_u32(
                        vandq_u32(pairs, vdupq_n_u32(0xfc00fc00)),
                        vdupq_n_u32(0xdc00d800),
                    );
                    if vminvq_u32(valid) == 0 {
                        break;
                    }
                    let high = vandq_u32(vshlq_n_u32::<10>(pairs), vdupq_n_u32(0xffc00));
                    let low = vandq_u32(vshrq_n_u32::<16>(pairs), vdupq_n_u32(1023));
                    let cp = vaddq_u32(vorrq_u32(high, low), vdupq_n_u32(0x10000));
                    let x = vorrq_u32(vdupq_n_u32(0x808080f0), vshrq_n_u32::<18>(cp));
                    let y = vandq_u32(vshrq_n_u32::<4>(cp), vdupq_n_u32(0x3f00));
                    let z = vandq_u32(vshlq_n_u32::<10>(cp), vdupq_n_u32(0x3f0000));
                    let w = vandq_u32(vshlq_n_u32::<24>(cp), vdupq_n_u32(0x3f000000));
                    let bytes = vorrq_u32(vorrq_u32(x, y), vorrq_u32(z, w));
                    vst1q_u8(dst.as_mut_ptr().cast(), vreinterpretq_u8_u32(bytes));
                    pos += 16;
                } else {
                    let last = vsli_n_u8::<6>(vmovn_u16(data), vdup_n_u8(0b10));
                    let middle = vsli_n_u8::<6>(vshrn_n_u16::<6>(data), vdup_n_u8(0b10));
                    let high = vorr_u8(vmovn_u16(vshrq_n_u16::<12>(data)), vdup_n_u8(224));
                    vst3_u8(dst.as_mut_ptr().cast(), uint8x8x3_t(high, middle, last));
                    pos += 24;
                }
            }
            i += 8;
        }
        (i, pos)
    }

    // Write two eight-unit plans. Each plan consumes 24 shuffle indices
    // and places 8..24 bytes at the start of its 24-byte destination.
    #[inline(always)]
    unsafe fn emit(
        dst: *mut u8,
        first: &Plan,
        second: &Plan,
        head: uint8x16_t,
        middle: uint8x16_t,
        last: uint8x16_t,
    ) -> usize {
        let write = |dst: *mut u8, plan: &Plan, headers, tails| {
            let data = uint8x16x2_t(headers, tails);
            vst1q_u8(dst, vqtbl2q_u8(data, vld1q_u8(plan.order.as_ptr())));
            vst1_u8(
                dst.add(16),
                vqtbl2_u8(data, vld1_u8(plan.order.as_ptr().add(16))),
            );
        };
        write(
            dst,
            first,
            vcombine_u8(vget_low_u8(head), vget_low_u8(middle)),
            last,
        );
        write(
            dst.add(first.count as usize),
            second,
            vcombine_u8(vget_high_u8(head), vget_high_u8(middle)),
            vextq_u8::<8>(last, last),
        );
        first.count as usize + second.count as usize
    }

    // Each surrogate half has the same width as a two-byte character.
    // The caller adjusts its payload after the shuffle lookup.
    // SAFETY: All vector operations use registers. The width masks
    // represent at most two continuation bytes in each lane.
    #[inline(always)]
    unsafe fn prepare(
        lo: uint8x16_t,
        hi: uint8x16_t,
        wide: uint8x16_t,
        big: uint8x16_t,
    ) -> (&'static Plan, &'static Plan, uint8x16_t, uint8x16_t) {
        let widths = vsubq_u8(vdupq_n_u8(0), vaddq_u8(wide, big));
        let (first, second) = general_plans(widths);
        let mid = vsliq_n_u8::<2>(vshrq_n_u8::<6>(lo), hi);

        let large = vorrq_u8(vshrq_n_u8::<4>(hi), vdupq_n_u8(224));
        let head = vbslq_u8(
            wide,
            vbslq_u8(big, large, vorrq_u8(mid, vdupq_n_u8(192))),
            lo,
        );
        (first, second, head, mid)
    }

    // The padded short writer can finish a message in a few groups.
    // Defer all surrogate state to the full loop at the first candidate.
    #[inline(always)]
    pub(super) fn short_prefix(input: &[u16], out: &mut [MaybeUninit<u8>]) -> (usize, usize) {
        let (mut count, mut written) = (0, 0);
        for chunk in input.as_chunks::<16>().0 {
            let dst = out[written..]
                .first_chunk_mut::<48>()
                .unwrap()
                .as_mut_ptr()
                .cast();
            // SAFETY: Each pair of loads covers 16 UTF-16 units. Both
            // shuffle stores fit within the checked 48-byte block.
            unsafe {
                let a = vld1q_u16(chunk.as_ptr());
                let b = vld1q_u16(chunk.as_ptr().add(8));
                let lo = vuzp1q_u8(vreinterpretq_u8_u16(a), vreinterpretq_u8_u16(b));
                if vmaxvq_u16(vmaxq_u16(a, b)) < 128 {
                    vst1q_u8(dst, lo);
                    written += 16;
                    count += 16;
                    continue;
                }
                let hi = vuzp2q_u8(vreinterpretq_u8_u16(a), vreinterpretq_u8_u16(b));
                let big = vcgeq_u8(hi, vdupq_n_u8(8));
                let wide = vcgeq_u8(vorrq_u8(lo, vtstq_u8(hi, hi)), vdupq_n_u8(128));
                if vminvq_u8(vsubq_u8(hi, vdupq_n_u8(0xd8))) < 8 {
                    break;
                }
                let (first, second, head, mid) = prepare(lo, hi, wide, big);
                written += emit(
                    dst,
                    first,
                    second,
                    head,
                    continuation(mid),
                    continuation(lo),
                );
            }
            count += 16;
        }
        (count, written)
    }

    // Mixed ASCII and three-byte runs need just one bit per lane. Pack
    // two groups together to form the UTF-8 bytes in full-width vectors.
    #[inline(never)]
    pub(super) fn mixed(input: &[u16], out: &mut [MaybeUninit<u8>]) -> (usize, usize) {
        let (mut i, mut pos) = (0, 0);
        for chunk in input.as_chunks::<48>().0 {
            let mut target = 0;
            let block = out[pos..].first_chunk_mut::<144>().unwrap();
            // SAFETY: Each interleaved load covers exactly 16 input units.
            // Each of the six shuffles reads 24 indices from the plan and
            // writes at most 24 bytes into the 144-byte destination.
            unsafe {
                let mut distance = vdupq_n_u8(255);
                for units in chunk.as_chunks::<16>().0 {
                    let uint8x16x2_t(lo, hi) = vld2q_u8(units.as_ptr().cast());
                    let mask = vcgeq_u8(hi, vdupq_n_u8(8));
                    // ASCII gives zero. Two-byte characters give 1..7.
                    // Check for surrogates separately by their high byte.
                    let check = vorrq_u8(hi, vshrq_n_u8::<7>(lo));
                    let narrow = vsubq_u8(check, vdupq_n_u8(1));
                    let surrogate = vsubq_u8(hi, vdupq_n_u8(0xd8));
                    distance = vminq_u8(distance, vminq_u8(narrow, surrogate));
                    let head = vbslq_u8(mask, vorrq_u8(vshrq_n_u8::<4>(hi), vdupq_n_u8(224)), lo);
                    let middle = continuation(vsliq_n_u8::<2>(vshrq_n_u8::<6>(lo), hi));
                    let last = continuation(lo);
                    let (first, second) = mixed_plans(mask);
                    target += emit(
                        block.as_mut_ptr().cast::<u8>().add(target),
                        first,
                        second,
                        head,
                        middle,
                        last,
                    );
                }
                // Commit only complete groups with no two-byte characters
                // or surrogates. The conservative test leaves U+0800..U+087F
                // and uniform runs to the general or fixed-width encoder.
                if vminvq_u8(distance) < 8 || target == 48 || target == 144 {
                    break;
                }
            }
            pos += target;
            i += 48;
        }
        (i, pos)
    }

    const BATCH: usize = 1024;
    pub(super) const MIN_REPAIR: usize = 32;

    // The general loop stops at the start of a failed batch, including
    // any high surrogate held back from the preceding one. Repair just
    // this part, then go back to packing directly from the input.
    #[cold]
    pub(super) fn repair(mut input: &[u16], out: &mut [u8]) -> usize {
        let mut written = 0;
        while input.len() >= MIN_REPAIR {
            let mut end = input.len().min(BATCH);
            // Never separate a valid pair when making the temporary slice.
            if end < input.len() && input[end - 1] & 0xfc00 == 0xd800 {
                end -= 1;
            }
            let (broken, remaining) = input.split_at(end);

            let mut buf = [0u16; BATCH];
            let fixed = &mut buf[..end];
            fixed.copy_from_slice(broken);
            encoding_rs::mem::ensure_utf16_validity(fixed);
            // SAFETY: pack only stores initialized bytes.
            let (i, n) = pack(fixed, unsafe {
                crate::units::output_slots(&mut out[written..])
            });
            written += n;
            written += encoding_rs::mem::convert_utf16_to_utf8(&fixed[i..], &mut out[written..]);
            // SAFETY: pack only stores initialized bytes.
            let (i, n) = pack(remaining, unsafe {
                crate::units::output_slots(&mut out[written..])
            });
            input = &remaining[i..];
            written += n;
        }
        written + encoding_rs::mem::convert_utf16_to_utf8(input, &mut out[written..])
    }

    const SAMPLE: usize = 128;

    #[inline]
    fn frequent_pairs(sample: &[u16; SAMPLE]) -> bool {
        // SAFETY: Each load is an entire eight-unit chunk. Subtracting
        // a true lane (0xffff) adds one. The total is at most 128.
        unsafe {
            let mut count = vdupq_n_u16(0);
            for lane in sample.as_chunks::<8>().0 {
                let hi = vandq_u16(vld1q_u16(lane.as_ptr()), vdupq_n_u16(0xf800));
                count = vsubq_u16(count, vceqq_u16(hi, vdupq_n_u16(0xd800)));
            }
            vaddvq_u16(count) >= 8
        }
    }

    // On emoji-rich input, switching between ASCII and surrogate handling
    // on every vector can be hard to predict. Sample both ends so that a
    // heading alone cannot select that loop. Both loops validate every pair.
    #[inline]
    pub(super) fn pack(input: &[u16], out: &mut [MaybeUninit<u8>]) -> (usize, usize) {
        if input.len() >= 2 * SAMPLE
            && frequent_pairs(input.first_chunk().unwrap())
            && frequent_pairs(input.last_chunk().unwrap())
        {
            pack_batch::<true>(input, out)
        } else {
            pack_batch::<false>(input, out)
        }
    }

    // Process two independent 8-unit plans at once. Surrogate pairs emit
    // two bytes per half. Verify every low surrogate against the preceding
    // high surrogate before committing any of the group's output.
    #[inline(never)]
    fn pack_batch<const DENSE: bool>(input: &[u16], out: &mut [MaybeUninit<u8>]) -> (usize, usize) {
        let (mut i, mut pos) = (0, 0);
        // Accumulate surrogate errors across a batch. On failure, the
        // fallback restarts at its first unit or the leading surrogate
        // in the previous batch. No tentative output is committed.
        // SAFETY: Every load uses 16 complete UTF-16 units. Each pair of
        // shuffles fits in 48 bytes. The caller reserves three bytes per unit.
        unsafe {
            let mut prev = vdupq_n_u8(0);
            let mut prev_high = prev;
            for units in input.chunks(BATCH) {
                let block = &mut out[pos..pos + units.len() * 3];
                let mut errors = vdupq_n_u8(0);
                let mut target = 0;
                for src in units.as_chunks::<16>().0 {
                    let a = vld1q_u16(src.as_ptr());
                    let b = vld1q_u16(src.as_ptr().add(8));
                    let lo = vuzp1q_u8(vreinterpretq_u8_u16(a), vreinterpretq_u8_u16(b));
                    if !DENSE && vmaxvq_u16(vmaxq_u16(a, b)) < 128 {
                        // A pending high surrogate cannot end in an ASCII lane.
                        errors = vorrq_u8(errors, vextq_u8::<15>(prev_high, vdupq_n_u8(0)));
                        prev_high = vdupq_n_u8(0);
                        prev = lo;
                        vst1q_u8(block.as_mut_ptr().cast::<u8>().add(target), lo);
                        target += 16;
                        continue;
                    }
                    let hi = vuzp2q_u8(vreinterpretq_u8_u16(a), vreinterpretq_u8_u16(b));
                    let wide = vcgeq_u8(vorrq_u8(lo, vtstq_u8(hi, hi)), vdupq_n_u8(128));
                    let surrogates = vcltq_u8(vsubq_u8(hi, vdupq_n_u8(0xd8)), vdupq_n_u8(8));
                    let big = vbicq_u8(vcgtq_u8(hi, vdupq_n_u8(7)), surrogates);
                    let (first, second, head, mid) = prepare(lo, hi, wide, big);
                    let middle = continuation(mid);
                    // A high surrogate contributes the top ten bits plus 0x40.
                    // Carry its two lowest bits into the following lane's header.
                    let (head, last, high) = if DENSE || vmaxvq_u8(surrogates) != 0 {
                        let mask = vshrq_n_u8::<2>(hi);
                        let high = vceqq_u8(mask, vdupq_n_u8(0xd8 >> 2));
                        let low = vceqq_u8(mask, vdupq_n_u8(0xdc >> 2));
                        errors = vorrq_u8(errors, veorq_u8(low, vextq_u8::<15>(prev_high, high)));
                        let h0 = vsubq_u8(
                            vaddq_u8(hi, vdupq_n_u8(0x18)),
                            vcgeq_u8(lo, vdupq_n_u8(192)),
                        );
                        let h1 = vshrq_n_u8::<2>(vaddq_u8(lo, vdupq_n_u8(64)));
                        // The third byte takes four bits from the low surrogate
                        // and two from the high surrogate in the preceding lane.
                        let l0 = continuation(vsliq_n_u8::<4>(mid, vextq_u8::<15>(prev, lo)));
                        let head = vbslq_u8(high, h0, vbslq_u8(low, l0, head));
                        let last = continuation(vbslq_u8(high, h1, lo));
                        (head, last, high)
                    } else {
                        errors = vorrq_u8(errors, vextq_u8::<15>(prev_high, vdupq_n_u8(0)));
                        (head, continuation(lo), vdupq_n_u8(0))
                    };
                    prev = lo;
                    prev_high = high;
                    target += emit(
                        block.as_mut_ptr().cast::<u8>().add(target),
                        first,
                        second,
                        head,
                        middle,
                        last,
                    );
                }
                if vmaxvq_u8(errors) != 0 {
                    break;
                }
                i += units.len() & !15;
                pos += target;
            }
        }
        // Reprocess a split pair or unmatched high surrogate with the tail.
        if i > 0 && input[i - 1] & 0xfc00 == 0xd800 {
            i -= 1;
            pos -= 2;
        }
        (i, pos)
    }
}

#[cfg(test)]
mod tests {
    use super::encode;

    fn check(input: &[u16]) {
        let mut out = vec![0x5a; input.len() * 3 + 8];
        let n = encode(input, &mut out[..input.len() * 3]);
        assert_eq!(&out[..n], String::from_utf16_lossy(input).as_bytes());
        assert_eq!(&out[input.len() * 3..], &[0x5a; 8]);
    }

    #[test]
    fn all_lane_lengths_and_truncated_groups() {
        for mut mask in 0..3u32.pow(8) {
            let units: [u16; 8] = std::array::from_fn(|i| {
                let base = [0x40, 0x700, 0x8000][(mask % 3) as usize];
                mask /= 3;
                base + i as u16
            });
            check(&units);
            // Exercise the plan in all four lanes of the ARM64 block.
            let mut block = [0x20; 64];
            for lane in 0..4 {
                let start = 32 + lane * 8;
                block[start..start + 8].copy_from_slice(&units);
            }
            check(&block);
            // Extra room also exercises the two overlapping SSSE3 stores.
            let mut extended = [0x41; 10];
            extended[..8].copy_from_slice(&units);
            check(&extended);
        }
        for pos in 0..24 {
            for a in [0xd7ff, 0xd800, 0xdbff, 0xdc00, 0xdfff, 0xe000] {
                for b in [0, 0x7f, 0x800, 0xd800, 0xdbff, 0xdc00, 0xdfff, 0xffff] {
                    let mut input = vec![0x3042; pos];
                    input.push(a);
                    check(&input);
                    input.push(b);
                    check(&input);
                    input.extend("x🌙₠💬cdМосква".encode_utf16());
                    check(&input);
                }
            }
        }
    }

    #[test]
    fn mixed_groups_and_fallback_across_block_boundaries() {
        let mut text = [0x41; 337];
        for pattern in 0u16..=255 {
            for (i, unit) in text.iter_mut().enumerate() {
                *unit = if pattern & (1 << (i % 8)) == 0 {
                    i as u16 & 127
                } else {
                    0x900 + i as u16
                };
            }
            check(&text);
        }
        for (i, unit) in text.iter_mut().enumerate() {
            *unit = if i % 3 == 0 { 0x8060 } else { 0x41 };
        }
        for i in 0..text.len() - 1 {
            let old = [text[i], text[i + 1]];
            for unit in [
                0x80, 0x7ff, 0x800, 0x87f, 0x880, 0xd7ff, 0xd800, 0xdfff, 0xe000, 0xffff,
            ] {
                text[i] = unit;
                check(&text);
            }
            text[i..i + 2].copy_from_slice(&[0xd801, 0xdc00]);
            check(&text);
            text[i..i + 2].copy_from_slice(&old);
        }
    }

    #[test]
    fn pairs_and_errors_across_validation_batches() {
        // Begin with mixed widths to enter the general packer directly.
        let mut units: Vec<u16> = [0x41, 0x7ff, 0x800, 0x4f60].repeat(1040);
        for boundary in [16, 32, 256, 512, 1024, 2048, 3072, 4096] {
            for start in boundary - 2..=boundary + 1 {
                let saved = [units[start], units[start + 1]];
                for pair in [
                    [0xd800, 0xdc00],
                    [0xdbff, 0xdfff],
                    [0xd800, 0xd800],
                    [0xdbff, 0x61],
                    [0x61, 0xdc00],
                    [0xdfff, 0xd800],
                ] {
                    units[start..start + 2].copy_from_slice(&pair);
                    check(&units);
                    check(&units[..start + 1]);
                }
                units[start..start + 2].copy_from_slice(&saved);
            }
        }
    }

    #[test]
    fn resume_after_multiple_unpaired_surrogates() {
        // Exercise both sides of the sampling threshold. One of the
        // intact pairs straddles the end of the recovery window.
        for count in [0, 3, 4, 5, 32] {
            let mut data = [0x41, 0x7ff, 0x800, 0x4f60].repeat(1500);
            for pair in data[2..].as_chunks_mut::<2>().0.iter_mut().take(count) {
                pair.copy_from_slice(&[0xd83d, 0xde00]);
            }
            for pair in data[5900..].as_chunks_mut::<2>().0.iter_mut().take(count) {
                pair.copy_from_slice(&[0xd800, 0xdc00]);
            }
            data[2048..3072].fill(0x20);
            check(&data);
            for offset in [129, 1022, 1023, 1024, 1025] {
                let mut text = data.clone();
                text[offset] = 0xdfff;
                text[offset + 1] = 0xd800;
                for at in [2047, 3070, 4095, 5119] {
                    text[at..at + 2].copy_from_slice(&[0xdbff, 0xdfff]);
                }
                text[3210] = 0xdc00;
                text[4521] = 0xd800;
                check(&text);
            }
        }
        check(&[0xd800; 8193]);
        check(&[0xdfff; 8192]);
    }

    #[test]
    fn mixed_width_classification() {
        // The mixed loop uses the high byte and bit 7 of the low byte.
        // Vary both across two independent packing masks.
        let mut units = [b'X' as u16; 320];
        for index in (0..units.len()).step_by(3) {
            units[index] = 0x4f60;
        }
        for top in 0..=255 {
            for low in [0, 0x7f, 0x80, 0xff] {
                let pos = 48 + (top as usize & 15);
                let old = units[pos];
                units[pos] = top << 8 | low;
                check(&units);
                units[pos] = old;
            }
        }
    }

    #[test]
    fn every_supplementary_character() {
        let mut units = Vec::new();
        for scalar in 0x10000..=0x10ffff {
            units.extend_from_slice(char::from_u32(scalar).unwrap().encode_utf16(&mut [0; 2]));
            if scalar % 11 == 0 {
                units.push(0);
            }
        }
        check(&units);
    }
}
