//! Decode mixed ASCII and double-byte text eight input bytes at a time.
//! A byte with bit 7 set at a character boundary starts a candidate pair.
//! Pair lookups validate this assumption before committing any output.
//! The scalar decoder handles unmapped bytes, expansions and longer codes.
#[cfg(target_arch = "aarch64")]
use std::arch::aarch64::*;
#[cfg(target_arch = "x86_64")]
use std::arch::x86_64::*;
use std::mem::MaybeUninit;

#[derive(Clone, Copy)]
struct Plan {
    // Indices into the input bytes followed by four decoded UTF-16 values.
    merge: [u8; 16],
    // Gather the trail then the lead, so little-endian lanes contain the key.
    pairs: [u8; 8],
    count: usize,
}

const fn plans() -> [Plan; 512] {
    let mut result = [Plan {
        merge: [0xff; 16],
        pairs: [0xff; 8],
        count: 0,
    }; 512];
    let mut mask = 0;
    while mask < result.len() {
        let plan = &mut result[mask];
        // Adjacent plans share the same eight high bits. Bit zero
        // selects whether the previous group consumed the first byte.
        let mut start = mask & 1;
        let mut pair = 0;
        while start < 8 {
            let offset = plan.count * 2;
            if (mask >> 1) & (1 << start) == 0 {
                // An out-of-range second index gives a zero high byte.
                plan.merge[offset] = start as u8;
                start += 1;
            } else {
                plan.pairs[pair] = (start + 1) as u8;
                plan.pairs[pair + 1] = start as u8;
                plan.merge[offset] = (8 + pair) as u8;
                plan.merge[offset + 1] = (9 + pair) as u8;
                pair += 2;
                start += 2;
            }
            plan.count += 1;
        }
        // Duplicate a real pair in unused lanes for the validity check.
        // With no pairs, leave all indices outside the input.
        while pair < 8 {
            plan.pairs[pair] = plan.pairs[0];
            plan.pairs[pair + 1] = plan.pairs[1];
            pair += 2;
        }
        mask += 1;
    }
    result
}

static PLANS: [Plan; 512] = plans();
const HIGH: u64 = 0x8080_8080_8080_8080;

// Track the minimum mapped value on ARM64 (zero means invalid)
// and a movemask of invalid lanes on x64.
// Read the aggregate only after all lookups in a block have finished.
#[cfg(target_arch = "aarch64")]
type Errors = uint16x4_t;
#[cfg(target_arch = "x86_64")]
type Errors = i32;
const GROUPS: usize = if cfg!(target_arch = "aarch64") { 8 } else { 4 };
const STEP: usize = GROUPS * 8;

#[inline]
fn clear_errors() -> Errors {
    #[cfg(target_arch = "aarch64")]
    // SAFETY: NEON is part of the ARM64 target.
    unsafe {
        vdup_n_u16(u16::MAX)
    }
    #[cfg(target_arch = "x86_64")]
    {
        0
    }
}

#[inline]
fn any_error(flags: Errors) -> bool {
    #[cfg(target_arch = "aarch64")]
    // SAFETY: NEON reduction has no memory operands.
    unsafe {
        vminv_u16(flags) == 0
    }
    #[cfg(target_arch = "x86_64")]
    {
        flags != 0
    }
}

#[cfg(target_arch = "aarch64")]
#[inline]
fn group(chunk: &[u8; 16], plan: &Plan, table: &[u8; 65536], errors: &mut Errors) -> [u16; 8] {
    // SAFETY: All loads use arrays exactly as wide as their vectors.
    // TBL fills out-of-range indices with zero. All transmuted lanes
    // are integer types, with no padding or invalid bit patterns.
    unsafe {
        let input = vld1q_u8(chunk.as_ptr());
        // Both callers handle ASCII-only groups separately. Each plan
        // here has at least one real pair to duplicate in unused lanes.
        let index = vqtbl1_u8(input, vld1_u8(plan.pairs.as_ptr()));
        let words = super::gather_four(table, std::mem::transmute::<uint8x8_t, u64>(index));
        *errors = vmin_u16(*errors, words);
        let decoded = vcombine_u8(vget_low_u8(input), vreinterpret_u8_u16(words));
        let merged = vqtbl1q_u8(decoded, vld1q_u8(plan.merge.as_ptr()));
        std::mem::transmute::<uint8x16_t, [u16; 8]>(merged)
    }
}

#[cfg(target_arch = "x86_64")]
#[inline]
fn invalid_mask(words: __m128i) -> i32 {
    // SAFETY: SSE2 is part of the x86-64 baseline.
    unsafe {
        let missing = _mm_cmpeq_epi16(words, _mm_setzero_si128());
        _mm_movemask_epi8(missing)
    }
}

#[cfg(target_arch = "x86_64")]
#[inline]
#[target_feature(enable = "ssse3")]
fn group(chunk: &[u8; 16], plan: &Plan, table: &[u8; 65536], errors: &mut Errors) -> [u16; 8] {
    // SAFETY: The paired keys and mapped units use 8-byte loads. All
    // other loads are 16 bytes, and the lanes contain only integers.
    unsafe {
        let input = _mm_loadu_si128(chunk.as_ptr().cast());
        let indices = _mm_loadl_epi64(plan.pairs.as_ptr().cast());
        let pairs = _mm_shuffle_epi8(input, indices);
        let keys = std::mem::transmute::<i64, [u16; 4]>(_mm_cvtsi128_si64(pairs));
        let codes = keys.map(|key| super::lookup(table, key & 0x7fff));
        let words = _mm_loadl_epi64(codes.as_ptr().cast());
        *errors |= invalid_mask(words) & 0xff;
        let source = _mm_unpacklo_epi64(input, words);
        let merged = _mm_shuffle_epi8(source, _mm_loadu_si128(plan.merge.as_ptr().cast()));
        std::mem::transmute::<__m128i, [u16; 8]>(merged)
    }
}

// Skip the shuffle table for runs of two-byte characters. Short ASCII
// headers and separators can precede or interrupt a run.
#[inline(never)]
fn dense_prefix(input: &[u8], table: &[u8; 65536], out: &mut [MaybeUninit<u16>]) -> (usize, usize) {
    const PAIRS: usize = if cfg!(target_arch = "aarch64") { 16 } else { 8 };
    const LEADS: u64 = 0x0080_0080_0080_0080;
    let (mut i, mut pos) = (0, 0);
    'runs: while input.len() - i >= PAIRS * 2 {
        let cap = input.len().min(i + 16);
        while i < cap && input[i].is_ascii() {
            out[pos].write(u16::from(input[i]));
            i += 1;
            pos += 1;
        }
        let start = i;
        loop {
            let Some(strip) = input[i..].first_chunk::<{ PAIRS * 2 }>() else {
                break 'runs;
            };
            let words = strip.as_chunks::<8>().0;
            let check = words
                .iter()
                .fold(u64::MAX, |bits, word| bits & u64::from_le_bytes(*word));
            let pairs = strip.as_chunks::<2>().0;
            if check & LEADS != LEADS {
                // Leave short mixed runs to the general decoder. Finish
                // a longer run up to the next ASCII separator.
                if start == i
                    && words[..2]
                        .iter()
                        .any(|word| u64::from_le_bytes(*word) & LEADS != LEADS)
                {
                    break 'runs;
                }
                for &[first, second] in pairs {
                    if first.is_ascii() {
                        break;
                    }
                    let key = u16::from_be_bytes([first & 0x7f, second]);
                    let unit = super::lookup(table, key);
                    if unit == 0 {
                        break 'runs;
                    }
                    out[pos].write(unit);
                    i += 2;
                    pos += 1;
                }
                continue 'runs;
            }
            #[cfg(target_arch = "x86_64")]
            let codes = pairs
                .first_chunk::<PAIRS>()
                .unwrap()
                .map(|key| super::lookup(table, u16::from_be_bytes(key) & 0x7fff));
            #[cfg(target_arch = "aarch64")]
            let codes = {
                let mut codes = [0u16; PAIRS];
                for (src, dst) in words.iter().zip(codes.as_chunks_mut::<4>().0) {
                    // SAFETY: Load four complete pairs in big-endian
                    // order and store the four corresponding code units.
                    unsafe {
                        let index = vrev16_u8(vld1_u8(src.as_ptr()));
                        let keys = std::mem::transmute::<uint8x8_t, u64>(index);
                        vst1_u16(dst.as_mut_ptr(), super::gather_four(table, keys));
                    }
                }
                codes
            };
            // SAFETY: x64 reads one block of eight values. Each ARM64
            // load reads exactly eight values from a complete chunk.
            #[cfg(target_arch = "x86_64")]
            if invalid_mask(unsafe { _mm_loadu_si128(codes.as_ptr().cast()) }) != 0 {
                break 'runs;
            }
            #[cfg(target_arch = "aarch64")]
            unsafe {
                let mut valid = vdupq_n_u16(u16::MAX);
                for block in codes.as_chunks::<8>().0 {
                    valid = vminq_u16(valid, vld1q_u16(block.as_ptr()));
                }
                if vminvq_u16(valid) == 0 {
                    break 'runs;
                }
            }
            out[pos..pos + PAIRS].copy_from_slice(&codes.map(MaybeUninit::new));
            i += PAIRS * 2;
            pos += PAIRS;
        }
    }
    (i, pos)
}

#[inline]
fn widen(bytes: &[u8; 8]) -> [u16; 8] {
    #[cfg(target_arch = "aarch64")]
    // SAFETY: Widen an 8-byte load to eight u16 lanes.
    unsafe {
        std::mem::transmute::<uint16x8_t, [u16; 8]>(vmovl_u8(vld1_u8(bytes.as_ptr())))
    }
    #[cfg(target_arch = "x86_64")]
    {
        bytes.map(u16::from)
    }
}

#[inline]
#[cfg_attr(target_arch = "x86_64", target_feature(enable = "ssse3"))]
fn part(
    chunk: &[u8; 16],
    table: &[u8; 65536],
    carry: usize,
    errors: &mut Errors,
) -> ([u16; 8], usize, usize) {
    let word = u64::from_le_bytes(*chunk.first_chunk().unwrap());
    // Multiply to collect the eight most significant bits into one byte.
    let mask = ((word & HIGH).wrapping_mul(0x0002_0408_1020_4081) >> 56) as u8;
    if mask as usize <= carry {
        let bytes = chunk[carry..].first_chunk::<8>().unwrap();
        return (widen(bytes), 8 - carry, 0);
    }
    let plan = &PLANS[(mask as usize) * 2 + carry];
    let units = group(chunk, plan, table, errors);
    // After a byte below 0x80 the next byte is always a new character.
    // An odd run of high bytes at the end consumes one more trail.
    // With eight high bytes the incoming alignment stays unchanged.
    // Count directly on the original word so the next group need not
    // wait for mask multiplication or the current group's table lookups.
    let ascii = !word & HIGH;
    let next = if ascii == 0 {
        carry
    } else {
        ((ascii.leading_zeros() / 8) & 1) as usize
    };
    (units, plan.count, next)
}

// The last 8..15 bytes are already inside the final full input vector.
// Shift them to the start and pad the rest with NULs. In every supported
// table NUL is ASCII and never a valid trail. Thus an incomplete pair
// still rejects the group and stays available to the streaming decoder.
#[inline]
#[cfg_attr(target_arch = "x86_64", target_feature(enable = "ssse3"))]
fn tail_groups(last: &[u8; 16], n: usize) -> ([u8; 16], [u8; 16]) {
    const SHIFT: [u8; 24] = [
        0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 255, 255, 255, 255, 255, 255, 255,
        255,
    ];
    let indices = SHIFT[16 - n..].first_chunk::<16>().unwrap();
    // SAFETY: Both loads use complete arrays. TBL and PSHUFB zero
    // lanes selected by 255. All result lanes are plain bytes.
    unsafe {
        #[cfg(target_arch = "aarch64")]
        {
            let a = vqtbl1q_u8(vld1q_u8(last.as_ptr()), vld1q_u8(indices.as_ptr()));
            let b = vextq_u8::<8>(a, vdupq_n_u8(0));
            (
                std::mem::transmute::<uint8x16_t, [u8; 16]>(a),
                std::mem::transmute::<uint8x16_t, [u8; 16]>(b),
            )
        }
        #[cfg(target_arch = "x86_64")]
        {
            let a = _mm_shuffle_epi8(
                _mm_loadu_si128(last.as_ptr().cast()),
                _mm_loadu_si128(indices.as_ptr().cast()),
            );
            let b = _mm_srli_si128::<8>(a);
            (
                std::mem::transmute::<__m128i, [u8; 16]>(a),
                std::mem::transmute::<__m128i, [u8; 16]>(b),
            )
        }
    }
}

// On a character boundary each high byte starts a candidate pair. After
// excluding the preceding block's trail, every run of high bytes starts
// with a lead and alternates. The pair table still validates every key.
#[cfg(target_arch = "aarch64")]
#[inline]
fn leads(high: u64, carry: usize) -> u64 {
    const ODD: u64 = 0xaaaa_aaaa_aaaa_aaaa;
    let bits = high & !(carry as u64);
    let starts = bits & !(bits << 1);
    // Adding the first bit of an odd-starting run clears all its high
    // bits. The carry ends at the following zero, which the AND removes.
    bits & (bits.wrapping_add(starts & ODD) ^ ODD)
}

#[cfg(target_arch = "aarch64")]
#[inline]
fn high_bits(block: &[u8; 64]) -> u64 {
    const WEIGHTS: [u8; 16] = [1, 2, 4, 8, 16, 32, 64, 128, 1, 2, 4, 8, 16, 32, 64, 128];
    // SAFETY: Four non-overlapping 16-byte loads cover the 64-byte
    // block. Each reduction sums distinct powers of two within a byte.
    unsafe {
        let weights = vld1q_u8(WEIGHTS.as_ptr());
        let read = |i| vandq_u8(vcltzq_s8(vld1q_s8(block.as_ptr().add(i).cast())), weights);
        let a = vpaddq_u8(read(0), read(16));
        let b = vpaddq_u8(read(32), read(48));
        let c = vpaddq_u8(a, b);
        let mask = vpadd_u8(vget_low_u8(c), vget_high_u8(c));
        vget_lane_u64::<0>(vreinterpret_u64_u8(mask))
    }
}

#[cfg(target_arch = "aarch64")]
#[inline]
fn byte_offsets(trails: u64) -> u64 {
    // Every non-trail produces one UTF-16 unit. Multiplication sums the
    // sizes of all preceding groups, in bytes, without a serial chain
    // of eight additions. No sum exceeds 64 * 2 or spills into a neighbor.
    // SAFETY: This operation uses only register values.
    let skipped = unsafe { vget_lane_u64::<0>(vreinterpret_u64_u8(vcnt_u8(vcreate_u8(trails)))) };
    (0x0808_0808_0808_0808 - skipped).wrapping_mul(0x0202_0202_0202_0202)
}

// Classify the following block while the current lookups are in flight.
// Carry the last lead across blocks, including across an all-high block.
#[cfg(target_arch = "aarch64")]
#[inline(never)]
fn mixed_prefix(
    input: &[u8],
    table: &[u8; 65536],
    out: &mut [MaybeUninit<u16>],
) -> (usize, usize, usize) {
    let Some(first) = input.first_chunk::<STEP>() else {
        return (0, 0, 0);
    };
    let mut prepared = leads(high_bits(first), 0);
    let (mut i, mut pos, mut carry) = (0, 0, 0);
    while let Some(block) = input[i..].first_chunk::<{ STEP + 8 }>() {
        let Some(dst) = out[pos..].first_chunk_mut::<STEP>() else {
            break;
        };
        let current = prepared;
        let trails = (current << 1) | carry as u64;
        let next = (current >> 63) as usize;
        prepared = input[i + STEP..]
            .first_chunk()
            .map_or(0, |chunk| leads(high_bits(chunk), next));
        if current == 0 && carry == 0 {
            for (chunk, slot) in block
                .as_chunks::<8>()
                .0
                .iter()
                .zip(dst.as_chunks_mut::<8>().0)
            {
                slot.copy_from_slice(&widen(chunk).map(MaybeUninit::new));
            }
            i += STEP;
            pos += STEP;
            continue;
        }
        let offsets = byte_offsets(trails);
        let mut errors = clear_errors();
        for k in 0..GROUPS {
            // Each nine-bit plan includes the previous lead and the
            // next eight. Read from current to retain the very last bit.
            let index = if k == 0 {
                trails & 511
            } else {
                (current >> (8 * k - 1)) & 511
            };
            let chunk = block[8 * k..].first_chunk::<16>().unwrap();
            let units = if (current >> (8 * k)) as u8 == 0 {
                // No lead in this group. Skip the prior group's trail,
                // if it had one, and widen the remaining ASCII directly.
                widen(chunk[(index as usize & 1)..].first_chunk().unwrap())
            } else {
                group(chunk, &PLANS[index as usize], table, &mut errors)
            };
            let offset = if k == 0 {
                0
            } else {
                (offsets >> (8 * (k - 1))) as u8
            };
            // SAFETY: Group k starts at byte 0..=16*k and stores 16
            // bytes within the 128-byte destination. Unused trailing
            // lanes and rejected blocks never contribute to the length.
            unsafe {
                dst.as_mut_ptr()
                    .cast::<u8>()
                    .add(offset as usize)
                    .cast::<[u16; 8]>()
                    .write_unaligned(units);
            }
        }
        if any_error(errors) {
            break;
        }
        carry = next;
        // The last byte is the total length in bytes. Convert to u16 slots.
        pos += (offsets >> 57) as usize;
        i += STEP;
    }
    (i, pos, carry)
}

#[inline]
#[cfg_attr(target_arch = "x86_64", target_feature(enable = "ssse3"))]
fn convert<const CHECK_ASCII: bool>(
    input: &[u8],
    table: &[u8; 65536],
    out: &mut [MaybeUninit<u16>],
) -> (usize, usize) {
    // On a short message the dense prefix scan costs more than
    // decoding the first few groups with the mixed loop.
    let (mut i, mut pos) = if input.len() >= 64 {
        dense_prefix(input, table, out)
    } else {
        (0, 0)
    };
    let mut carry = 0;
    #[cfg(target_arch = "aarch64")]
    if !CHECK_ASCII && input.len() - i >= STEP + 8 {
        let (used, written, next) = mixed_prefix(&input[i..], table, &mut out[pos..]);
        i += used;
        pos += written;
        carry = next;
    }
    while let Some(block) = input[i..].first_chunk::<{ STEP + 8 }>() {
        let dst = out[pos..].first_chunk_mut::<STEP>().unwrap();
        // Most mixed blocks have a non-ASCII byte in the first word.
        if u64::from_le_bytes(*block.first_chunk().unwrap()) & HIGH == 0
            && block[..STEP].is_ascii()
            && carry == 0
        {
            for (chunk, slot) in block
                .as_chunks::<8>()
                .0
                .iter()
                .zip(dst.as_chunks_mut::<8>().0)
            {
                slot.copy_from_slice(&widen(chunk).map(MaybeUninit::new));
            }
            pos += STEP;
            i += STEP;
            continue;
        }
        // A group may consume a ninth byte. Only publish all groups
        // together after every lookup and the final carry are known.
        let mut groups = [([0u16; 8], 0); GROUPS];
        let mut incoming = carry;
        let mut errors = clear_errors();
        for (k, result) in groups.iter_mut().enumerate() {
            let chunk = block[8 * k..].first_chunk().unwrap();
            let (units, count, next) = part(chunk, table, incoming, &mut errors);
            *result = (units, count);
            incoming = next;
        }
        if any_error(errors) {
            break;
        }
        carry = incoming;
        let mut offset = 0;
        for (words, len) in groups {
            // SAFETY: Each plan consumes at most eight output slots.
            // Before group k, offset <= 8*k, so a full store fits in
            // STEP slots. The local group cannot overlap the destination.
            // Only the first len initialized units contribute to pos.
            debug_assert!(len <= 8);
            unsafe {
                dst.get_unchecked_mut(offset..offset + 8)
                    .copy_from_slice(&words.map(MaybeUninit::new));
            }
            offset += len;
        }
        pos += offset;
        i += STEP;
    }
    // Drain a short tail or the complete groups before an invalid byte.
    while let Some(chunk) = input[i..].first_chunk::<16>() {
        let mut errors = clear_errors();
        let (units, n, next) = part(chunk, table, carry, &mut errors);
        if any_error(errors) {
            break;
        }
        out[pos..pos + 8].copy_from_slice(&units.map(MaybeUninit::new));
        pos += n;
        i += 8;
        carry = next;
    }
    let remaining = input.len() - i;
    if (8..16).contains(&remaining) && input.len() >= 16 {
        let (first, second) = tail_groups(input.last_chunk().unwrap(), remaining);
        let mut errors = clear_errors();
        let (a, left, incoming) = part(&first, table, carry, &mut errors);
        let (b, right, next) = part(&second, table, incoming, &mut errors);
        if !any_error(errors) && next == 0 {
            // The padded NULs contributed exactly one unit each. A full
            // store is safe only if the prior pairs have left enough room.
            let used = right - (16 - remaining);
            out[pos..pos + 8].copy_from_slice(&a.map(MaybeUninit::new));
            pos += left;
            if pos + 8 <= out.len() {
                out[pos..pos + 8].copy_from_slice(&b.map(MaybeUninit::new));
            } else {
                out[pos..pos + used].copy_from_slice(&b.map(MaybeUninit::new)[..used]);
            }
            return (input.len(), pos + used);
        }
    }
    (i + carry, pos)
}

// If fewer than one in four sample groups is ASCII, skip the per-group
// ASCII branch. Both paths validate all lookups, including after a change
// in the input's character distribution.
#[cfg(target_arch = "aarch64")]
fn frequent_pairs(input: &[u8]) -> bool {
    const SAMPLE: usize = 48;
    let Some(prefix) = input.first_chunk::<{ SAMPLE * 8 }>() else {
        return false;
    };
    prefix
        .as_chunks::<8>()
        .0
        .iter()
        .filter(|word| u64::from_le_bytes(**word) & HIGH == 0)
        .count()
        < SAMPLE / 4
}

// A complete short message can be converted straight into stack storage.
// Reject the entire attempt if a pair needs the state machine. This also
// handles high single bytes, Big5 expansions and longer GB18030 sequences.
#[inline]
pub(super) fn short<'a>(
    input: &[u8],
    table: &[u8; 65536],
    out: &'a mut [MaybeUninit<u16>],
) -> Option<&'a [u16]> {
    #[cfg(target_arch = "x86_64")]
    if !is_x86_feature_detected!("ssse3") {
        return None;
    }
    let dst = out.get_mut(..input.len())?;
    #[cfg(target_arch = "aarch64")]
    let (used, count) = convert::<true>(input, table, dst);
    #[cfg(target_arch = "x86_64")]
    // SAFETY: SSSE3 was checked above.
    let (used, count) = unsafe { convert::<true>(input, table, dst) };
    if used != input.len() {
        return None;
    }
    // SAFETY: convert reports the initialized prefix. A partial result
    // is always discarded before we form a slice of initialized units.
    Some(unsafe { std::slice::from_raw_parts(dst[..count].as_ptr().cast(), count) })
}

pub(super) fn decode(input: &[u8], table: &[u8; 65536], out: &mut Vec<u16>) -> usize {
    out.reserve(input.len());
    let dst = &mut out.spare_capacity_mut()[..input.len()];
    #[cfg(target_arch = "aarch64")]
    let (used, count) = if frequent_pairs(input) {
        convert::<false>(input, table, dst)
    } else {
        convert::<true>(input, table, dst)
    };
    #[cfg(target_arch = "x86_64")]
    let (used, count) = {
        if !is_x86_feature_detected!("ssse3") {
            return 0;
        }
        // SAFETY: Checked SSSE3 once for the full input.
        unsafe { convert::<true>(input, table, dst) }
    };
    // SAFETY: Every accepted group initializes at least count units in
    // total. A rejected group commits nothing. Its first byte may be the
    // final trail of the preceding group, already decoded there.
    unsafe { out.set_len(out.len() + count) };
    used
}

// Choose a boundary near the requested byte count. Count pairs without
// doing the table lookups. A final lead consumes the next byte as well.
// Callers leave at least one byte after the requested boundary.
#[cfg(all(target_arch = "aarch64", target_os = "macos"))]
pub(crate) fn segment_size(input: &[u8], target: usize) -> (usize, usize) {
    debug_assert!(target < input.len());
    let mut carry = 0;
    let mut pairs = 0;
    let (groups, rest) = input[..target].as_chunks::<256>();
    for group in groups {
        // Compute four independent lead masks. A carry from the preceding
        // block removes one lead only when the first high run is odd.
        // A full block of high bytes preserves the incoming parity.
        for block in group.as_chunks::<64>().0 {
            let high = high_bits(block);
            let mask = leads(high, 0);
            pairs += mask.count_ones() as usize - (high.trailing_ones() as usize & 1 & carry);
            if high != u64::MAX {
                carry = (mask >> 63) as usize;
            }
        }
    }
    let used = target - rest.len() + carry;
    (used, used - pairs)
}

// Each helper may write only its assigned UTF-16 units. Near a split,
// stage full-width stores on the stack and copy only initialized units.
// A mapping outside the simple table requires the ordinary state machine.
#[cfg(all(target_arch = "aarch64", target_os = "macos"))]
pub(crate) fn segment(
    input: &[u8],
    table: &[u8; 65536],
    out: &mut [MaybeUninit<u16>],
) -> Option<usize> {
    if out.len() >= input.len() {
        let (used, len) = convert::<false>(input, table, out);
        return finish_segment(&input[used..], table, out, len);
    }
    let (used, len, carry) = mixed_prefix(input, table, out);
    let tail = &input[used + carry..];
    if tail.is_empty() {
        return Some(len);
    }
    // Fewer than STEP output lanes remain on a valid prefix. Each
    // remaining lane consumes one or two bytes.
    let mut rest = [MaybeUninit::uninit(); STEP * 2];
    if tail.len() > rest.len() {
        return None;
    }
    let (consumed, n) = convert::<true>(tail, table, &mut rest);
    out.get_mut(len..len + n)?.copy_from_slice(&rest[..n]);
    finish_segment(&tail[consumed..], table, out, len + n)
}

// Dense blocks can leave a final fragment too small for a SIMD load.
#[cfg(all(target_arch = "aarch64", target_os = "macos"))]
#[inline]
fn finish_segment(
    mut tail: &[u8],
    table: &[u8; 65536],
    out: &mut [MaybeUninit<u16>],
    mut n: usize,
) -> Option<usize> {
    if tail.len() >= 16 {
        return None;
    }
    while let Some((&first, rest)) = tail.split_first() {
        tail = rest;
        let ch = if first.is_ascii() {
            u16::from(first)
        } else {
            let (&trail, more) = rest.split_first()?;
            tail = more;
            let ch = super::lookup(table, u16::from_be_bytes([first & 127, trail]));
            if ch == 0 {
                return None;
            }
            ch
        };
        out.get_mut(n)?.write(ch);
        n += 1;
    }
    Some(n)
}

#[cfg(test)]
mod tests {
    use super::super::{lookup, GBK, TABLES};
    use super::{decode, STEP};

    #[cfg(all(target_arch = "aarch64", target_os = "macos"))]
    #[test]
    fn segment_width_matches_scalar_across_boundaries() {
        for start in 0..=65 {
            for end in 0..=65 {
                let mut input = [b'x'; 1025];
                input[start..1024 - end].fill(0x81);
                for target in [256, 324, 768, 1024] {
                    let mut i = 0;
                    let mut glyphs = 0;
                    while i < target & !255 {
                        i += if input[i].is_ascii() { 1 } else { 2 };
                        glyphs += 1;
                    }
                    assert_eq!(super::segment_size(&input, target), (i, glyphs));
                }
            }
        }
    }

    #[test]
    fn bounded_counts_and_unused_lanes() {
        for (index, plan) in super::PLANS.iter().enumerate() {
            assert!((4..=8).contains(&plan.count));
            if (index >> 1) <= (index & 1) {
                assert_eq!(plan.pairs, [0xff; 8]);
            }
        }
        for table in TABLES {
            assert_ne!(lookup(table.simple, 0x60e0), 0);
        }
    }

    #[test]
    fn abandon_the_block_at_the_invalid_pair() {
        #[cfg(target_arch = "x86_64")]
        if !is_x86_feature_detected!("ssse3") {
            return;
        }
        let table = TABLES[GBK].simple;
        for offset in 0..=STEP * 2 {
            // Include pairs on both sides of each block boundary.
            let mut input = [0x41; STEP * 2 + 24];
            for pair in input[..offset].as_chunks_mut::<2>().0 {
                pair.copy_from_slice(&[0x81, 0x41]);
            }
            input[offset..offset + 2].copy_from_slice(&[0x81, 0x00]);
            let mut out = vec![0xfee1];
            let used = decode(&input, table, &mut out);
            assert!(used <= offset);
            assert_eq!(out[0], 0xfee1);
            assert_eq!(out.len() - 1, used.div_ceil(2));
            for (i, word) in out[1..].iter().enumerate() {
                assert_eq!(
                    *word,
                    if offset % 2 == 1 && i * 2 == offset - 1 {
                        0x41
                    } else {
                        lookup(table, 0x0141)
                    }
                );
            }
        }
    }

    #[test]
    fn dense_runs_with_separators_stop_before_every_invalid_or_expanding_pair() {
        #[cfg(target_arch = "x86_64")]
        if !is_x86_feature_detected!("ssse3") {
            return;
        }
        let table = TABLES[super::super::BIG5_ID].simple;
        // 0x8862 expands to two UTF-16 units in Big5-HKSCS.
        assert_eq!(lookup(table, 0x0862), 0);
        assert_eq!(lookup(table, 0x2440), 0x4e00);
        assert_eq!(lookup(table, 0x24a4), 0x4e2d);
        for header in [0, 1, 7, 8, 15, 16, 17, 64] {
            let mut bytes = vec![b'#'; header];
            let mut units = vec![u16::from(b'#'); header];
            let mut starts = Vec::new();
            for n in [65, 15, 16, 17, 32, 8, 7, 64] {
                for i in 0..n {
                    starts.push((bytes.len(), units.len()));
                    if i % 2 == 0 {
                        bytes.extend([0xa4, 0x40]);
                        units.push(0x4e00);
                    } else {
                        bytes.extend([0xa4, 0xa4]);
                        units.push(0x4e2d);
                    }
                }
                bytes.push(b'|');
                units.push(u16::from(b'|'));
            }
            let mut out = vec![0xfeed];
            let used = decode(&bytes, table, &mut out);
            assert!(used + 16 >= bytes.len());
            assert_eq!(&out[1..], &units[..out.len() - 1]);
            for (i, j) in starts {
                let saved = [bytes[i], bytes[i + 1]];
                for pair in [[0x88, 0x62], [0xa4, 0]] {
                    bytes[i..i + 2].copy_from_slice(&pair);
                    out.truncate(1);
                    let used = decode(&bytes, table, &mut out);
                    assert!(used <= i);
                    assert!(out.len() <= j + 1);
                    assert_eq!(out[0], 0xfeed);
                    assert_eq!(&out[1..], &units[..out.len() - 1]);
                }
                bytes[i..i + 2].copy_from_slice(&saved);
            }
        }
    }

    #[cfg(target_arch = "aarch64")]
    #[test]
    fn changing_ascii_density() {
        let table = TABLES[GBK].simple;
        let pair = lookup(table, 0x0141);
        for dense in [false, true] {
            let mut input = vec![];
            let mut expected = Vec::new();
            for mixed in [dense, !dense] {
                for _ in 0..64 {
                    if mixed {
                        input.extend([0x81, 0x41]);
                        expected.push(pair);
                    } else {
                        input.extend([0x41; 2]);
                        expected.extend([0x41; 2]);
                    }
                    input.extend([0x41; 6]);
                    expected.extend([0x41; 6]);
                }
            }
            assert_eq!(super::frequent_pairs(&input), dense);
            for end in 0..=STEP * 2 {
                let offset = 512 + end;
                // The first byte of a group may be the preceding trail.
                if !dense && end % 8 == 1 {
                    continue;
                }
                let saved = [input[offset], input[offset + 1]];
                input[offset..offset + 2].copy_from_slice(&[0x81, 0]);
                let mut out = vec![];
                let used = decode(&input, table, &mut out);
                assert!(used <= offset && used + 16 >= offset);
                assert_eq!(out, expected[..out.len()]);
                input[offset..offset + 2].copy_from_slice(&saved);
            }
            let mut out = vec![];
            let used = decode(&input, table, &mut out);
            assert!(used + 16 >= input.len());
            assert_eq!(out, expected[..out.len()]);
        }
    }

    #[test]
    fn final_groups_preserve_ascii_and_leave_incomplete_pairs() {
        #[cfg(target_arch = "x86_64")]
        if !is_x86_feature_detected!("ssse3") {
            return;
        }
        // The vector tail uses NUL for padding. It must not convert a
        // dangling lead into a valid pair, even in another codec.
        for table in TABLES {
            for lead in 0..128 {
                assert_eq!(lookup(table.simple, lead << 8), 0);
            }
        }
        let table = TABLES[GBK].simple;
        let mut actual = Vec::with_capacity(24);
        let mut bytes = [0x41; 24];
        let mut expected = [0u16; 24];
        for n in 16..24 {
            // Include bit 7, which can make byte 8 the previous trail.
            for mask in 0..1u32 << (n - 7) {
                for (i, byte) in bytes[7..n].iter_mut().enumerate() {
                    *byte = if mask & (1 << i) == 0 { 0x41 } else { 0x81 };
                }
                let (mut offset, mut count) = (0, 0);
                while offset < n {
                    if bytes[offset] == 0x81 {
                        if offset + 1 == n {
                            break;
                        }
                        expected[count] = lookup(table, 0x100 | u16::from(bytes[offset + 1]));
                        offset += 2;
                    } else {
                        expected[count] = u16::from(bytes[offset]);
                        offset += 1;
                    }
                    count += 1;
                }
                actual.clear();
                actual.push(0xfeed);
                let used = decode(&bytes[..n], table, &mut actual);
                assert_eq!(actual[0], 0xfeed);
                if offset == n {
                    assert_eq!(used, n);
                    assert_eq!(actual.len(), count + 1);
                } else {
                    assert!(used <= offset);
                }
                assert_eq!(actual[1..], expected[..actual.len() - 1]);
            }
        }
    }

    #[cfg(target_arch = "aarch64")]
    #[test]
    fn prefix_counts_match_scalar_boundaries_for_both_incoming_states() {
        for pattern in 0..=u16::MAX {
            let bits = u64::from(pattern) * 0x0001_0001_0001_0001;
            let block = std::array::from_fn(|i| if (bits >> i) & 1 != 0 { 0x81 } else { 0x40 });
            assert_eq!(super::high_bits(&block), bits);
            for carry in [0usize, 1] {
                let leads = super::leads(bits, carry);
                let offsets = super::byte_offsets((leads << 1) | carry as u64).to_le_bytes();
                let mut trail = carry == 1;
                let mut size = 0;
                for (i, &byte) in block.iter().enumerate() {
                    let lead = !trail && !byte.is_ascii();
                    assert_eq!((leads >> i) & 1, u64::from(lead));
                    if !trail {
                        size += 2
                    }
                    trail = lead;
                    if i % 8 == 7 {
                        assert_eq!(offsets[i / 8], size);
                    }
                }
            }
        }
    }

    #[cfg(target_arch = "aarch64")]
    #[test]
    fn last_lead_crosses_full_blocks_and_invalid_trails_roll_back() {
        let table = TABLES[GBK].simple;
        for first in 0..STEP {
            let mut input = [0x81; STEP * 4 + 8];
            input[..first].fill(0x41);
            let mut dst = [std::mem::MaybeUninit::new(0xfeed); STEP * 4 + 2];
            let (used, count, carry) = super::mixed_prefix(&input, table, &mut dst[1..]);
            assert_eq!(used, STEP * 4);
            assert_eq!(carry, first % 2);
            assert_eq!(count, first + (used - first).div_ceil(2));
            for (i, unit) in dst[1..=count].iter().enumerate() {
                let expected = if i < first {
                    0x41
                } else {
                    lookup(table, 0x0181)
                };
                // SAFETY: The accepted prefix is initialized. The whole
                // array also started with an initialized sentinel.
                assert_eq!(unsafe { unit.assume_init() }, expected);
            }
            for position in [0, STEP * 4 + 1] {
                assert_eq!(unsafe { dst[position].assume_init() }, 0xfeed);
            }
            for lead in (first..STEP * 4).step_by(2) {
                input[lead + 1] = 0;
                let (used, count, carry) = super::mixed_prefix(&input, table, &mut dst[1..]);
                assert_eq!(used, lead / STEP * STEP);
                assert!(used + carry <= lead);
                assert_eq!(
                    count,
                    used.min(first) + used.saturating_sub(first).div_ceil(2)
                );
                input[lead + 1] = 0x81;
            }
        }
    }

    #[test]
    fn every_two_group_pattern() {
        #[cfg(target_arch = "x86_64")]
        if !is_x86_feature_detected!("ssse3") {
            return;
        }
        let table = TABLES[GBK].simple;
        for mask in 0..=u16::MAX {
            let mut input = [0x41; STEP + 8];
            for (i, byte) in input[..16].iter_mut().enumerate() {
                *byte = if mask & (1 << i) == 0 {
                    0x41 + i as u8
                } else {
                    0x81
                };
            }
            let mut units = vec![0xfeed];
            let used = decode(&input, table, &mut units);
            assert!(used >= 16);
            assert_eq!(units[0], 0xfeed);
            #[cfg(target_arch = "aarch64")]
            {
                let mut mixed = [std::mem::MaybeUninit::uninit(); STEP + 8];
                let (bytes, count) = super::convert::<false>(&input, table, &mut mixed);
                assert_eq!((bytes, count), (used, units.len() - 1));
                for (slot, value) in mixed[..count].iter().zip(&units[1..]) {
                    // SAFETY: convert initialized exactly this accepted prefix.
                    assert_eq!(unsafe { slot.assume_init() }, *value);
                }
            }
            let mut i = 0;
            for &actual in &units[1..] {
                let expected = if input[i] < 128 {
                    i += 1;
                    u16::from(input[i - 1])
                } else {
                    let key = u16::from_be_bytes([input[i] & 0x7f, input[i + 1]]);
                    i += 2;
                    lookup(table, key)
                };
                assert_eq!(actual, expected, "mask {mask:#x} at {i}");
            }
            assert_eq!(i, used, "mask {mask:#x}");
        }
    }
}
