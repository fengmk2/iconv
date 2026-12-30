#[cfg(target_arch = "aarch64")]
#[path = "arm64.rs"]
mod arch;
#[cfg(target_arch = "x86_64")]
#[path = "x86.rs"]
mod arch;

// A plan consumes eight bytes. The next three continuation flags give
// the length of any character that starts in this group. The shuffle index
// 0xff yields zero on both architectures, padding shorter sequences.
#[derive(Copy, Clone)]
#[repr(C, align(8))]
struct Plan {
    last: [u8; 8],
    middle: [u8; 8],
    first: [u8; 8],
    surrogate: [i8; 8],
    min: [u8; 8],
    range: [u8; 8],
    count: u8,
    supplementary: bool,
}

const fn plans() -> [Plan; 2048] {
    let blank = Plan {
        last: [255; 8],
        middle: [255; 8],
        first: [255; 8],
        surrogate: [0; 8],
        min: [0; 8],
        range: [0; 8],
        count: 0,
        supplementary: false,
    };
    let mut table = [blank; 2048];
    let mut mask = 0;
    while mask < table.len() {
        let plan = &mut table[mask];
        let mut i = 0u8;
        while i < 8 {
            let pattern = mask >> i;
            // The leading byte must agree with the number of continuation
            // bytes. Four consecutive continuations are always invalid.
            let (min, range) = match pattern & 15 {
                15 => (0, 0),
                n if n & 1 != 0 => (0x80, 0x3f),
                n if n & 2 == 0 => (0, 0x7f),
                n if n & 4 == 0 => (0xc2, 0x1d),
                n if n & 8 == 0 => (0xe0, 0x0f),
                _ => (0xf0, 4),
            };
            plan.min[i as usize] = min;
            plan.range[i as usize] = range;
            let lane = plan.count as usize;
            if pattern & 7 == 7 {
                // The first of three continuation bytes contributes
                // the low surrogate, possibly in the following group.
                plan.last[lane] = i + 2;
                plan.middle[lane] = i + 1;
                plan.surrogate[lane] = 1;
                plan.supplementary = true;
                plan.count += 1;
            } else if pattern & 1 == 0 {
                if pattern & 2 == 0 {
                    plan.last[lane] = i;
                } else if pattern & 4 == 0 {
                    plan.last[lane] = i + 1;
                    plan.middle[lane] = i;
                } else {
                    plan.last[lane] = i + 2;
                    plan.middle[lane] = i + 1;
                    plan.first[lane] = i;
                    if pattern & 8 != 0 {
                        plan.surrogate[lane] = -1;
                        plan.supplementary = true;
                    }
                }
                plan.count += 1;
            }
            i += 1;
        }
        mask += 1;
    }
    table
}
#[cfg(target_arch = "x86_64")]
static PLANS: [Plan; 2048] = plans();
// The continuation mask alone cannot rule out overlong forms, UTF-8
// encodings of surrogates, or values above U+10FFFF. Match forbidden
// pairs by the two nibbles of the header and the high nibble of its trail.
// Bits 0..3 stand for E0 8x/9x, ED Ax/Bx, F0 8x and F4 9x/Ax/Bx.
const TOP: [u8; 16] = [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 3, 12];
const BOTTOM: [u8; 16] = [5, 0, 0, 0, 8, 0, 0, 0, 0, 0, 0, 0, 0, 2, 0, 0];
const NEXT: [u8; 16] = [0, 0, 0, 0, 0, 0, 0, 0, 5, 9, 10, 10, 0, 0, 0, 0];

pub(super) fn decode(input: &[u8], out: &mut Vec<u16>) -> bool {
    out.reserve(input.len() + 16);
    let Some(prefix) = into_slice(input, out.spare_capacity_mut()) else {
        return false;
    };
    let n = prefix.len();
    // SAFETY: into_slice returned the initialized prefix of spare capacity.
    unsafe { out.set_len(out.len() + n) };
    true
}

// Short inputs use a stack array. Longer ones write directly into the spare
// capacity of the reusable vector. The extra 16 slots cover the padded tail.
#[inline]
pub(crate) fn into_slice<'a>(
    input: &[u8],
    dst: &'a mut [std::mem::MaybeUninit<u16>],
) -> Option<&'a [u16]> {
    let dst = dst.get_mut(..input.len() + 16)?;
    #[cfg(target_arch = "x86_64")]
    let n = {
        if !super::has_utf8_decoder() {
            return None;
        }
        // SAFETY: The CPU supports SSSE3.
        unsafe { run::<false>(input, dst)? }
    };
    #[cfg(target_arch = "aarch64")]
    let n = run::<false>(input, dst)?;
    // SAFETY: Each block initializes at least the units it commits.
    // run() returns a length only after validating every input byte.
    Some(unsafe { std::slice::from_raw_parts(dst[..n].as_ptr().cast(), n) })
}

#[cfg_attr(target_arch = "x86_64", target_feature(enable = "ssse3"))]
pub(crate) fn run<const BOUNDED: bool>(
    input: &[u8],
    dst: &mut [std::mem::MaybeUninit<u16>],
) -> Option<usize> {
    let (mut i, mut j) = (0, 0);
    while let Some(c) = input[i..].first_chunk::<24>() {
        let Some(block) = dst[j..].first_chunk_mut() else {
            break;
        };
        if !arch::triples(c, block) {
            break;
        }
        i += 24;
        j += 8;
    }
    #[cfg(target_arch = "aarch64")]
    if input.len() - i >= 256 {
        let (bytes, units) = arch::mixed(&input[i..], &mut dst[j..]);
        i += bytes;
        j += units;
    }
    if input.get(i).is_some_and(|b| b & 0xc0 == 0x80) {
        return None;
    }
    let mut bad = arch::initial();
    while let Some(c) = input[i..].first_chunk::<24>() {
        let Some(block) = dst[j..].first_chunk_mut() else {
            break;
        };
        j += arch::block(c, block, &mut bad);
        i += 16;
    }
    // Padding with ASCII ensures an incomplete header fails validation.
    let rest = &input[i..];
    if !rest.is_empty() {
        // For an exactly sized segment, space for the last vector can
        // run out before the input does. Fewer than 16 UTF-16 units
        // plus 3 leading continuation bytes occupy at most 48 bytes.
        // Malformed inputs can exceed that bound. Keep eight bytes
        // reserved for lookahead beyond the last 16-byte block.
        let mut tail = [0u8; 48 + 8];
        tail[..48].get_mut(..rest.len())?.copy_from_slice(rest);
        let mut scratch = [std::mem::MaybeUninit::uninit(); 48];
        let output: &mut [_] = if BOUNDED { &mut scratch } else { &mut dst[j..] };
        let mut written = 0;
        for start in (0..rest.len()).step_by(16) {
            written += arch::block(
                tail[start..].first_chunk()?,
                output[written..].first_chunk_mut()?,
                &mut bad,
            );
        }
        written = written.checked_sub(rest.len().next_multiple_of(16) - rest.len())?;
        if BOUNDED {
            dst.get_mut(j..j + written)?
                .copy_from_slice(&scratch[..written]);
        }
        j += written;
    }
    if arch::invalid(bad) {
        return None;
    }
    Some(j)
}

#[cold]
pub(super) fn replace_invalid(input: &[u8], units: &mut Vec<u16>) {
    // Long messages often have only one malformed sequence. Retry the valid
    // regions in blocks, extending each through any trailing continuation bytes.
    // Switch entirely to scalar handling when errors are frequent.
    let mut rest = input;
    let mut previous_error = false;
    while rest.len() > 256 {
        let mut end = 256;
        while end < rest.len() && rest[end] & 0xc0 == 0x80 {
            end += 1;
        }
        let (part, tail) = rest.split_at(end);
        let error = !decode(part, units);
        if error {
            if previous_error {
                break;
            }
            replace_part(part, units);
        }
        previous_error = error;
        rest = tail;
    }
    replace_part(rest, units);
}

fn replace_part(input: &[u8], units: &mut Vec<u16>) {
    // Preserve the maximal valid prefix of an incomplete sequence.
    // Reprocess its first non-continuation as the next header.
    let mut i = 0;
    while i < input.len() {
        let a = input[i];
        i += 1;
        if a < 128 {
            units.push(a as u16);
            continue;
        }
        if !(0xc2..=0xf4).contains(&a) || i == input.len() {
            units.push(0xfffd);
            continue;
        }
        let b = input[i];
        if b & 0xc0 != 0x80
            || (a == 0xe0 && b < 0xa0)
            || (a == 0xed && b >= 0xa0)
            || (a == 0xf0 && b < 0x90)
            || (a == 0xf4 && b >= 0x90)
        {
            units.push(0xfffd);
            continue;
        }
        i += 1;
        if a < 0xe0 {
            units.push(((a as u16 & 31) << 6) | (b as u16 & 63));
            continue;
        }
        if i == input.len() || input[i] & 0xc0 != 0x80 {
            units.push(0xfffd);
            continue;
        }
        let c = input[i];
        i += 1;
        let value = ((a as u16 & 15) << 12) | ((b as u16 & 63) << 6) | (c as u16 & 63);
        if a < 0xf0 {
            units.push(value);
            continue;
        }
        if i == input.len() || input[i] & 0xc0 != 0x80 {
            units.push(0xfffd);
            continue;
        }
        units.push(0xd7c0 + (value >> 4));
        units.push(0xdc00 | ((value & 15) << 6) | (input[i] as u16 & 63));
        i += 1;
    }
}
