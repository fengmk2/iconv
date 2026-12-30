//! Synchronous interface for the optional Node string adapter.
//! Each symbol is versioned together with its signature and buffer contract.
//! No V8 calls are allowed while the adapter holds a borrowed string.
use super::{padded_length, write_default};
use crate::units::SHORT_LIMIT;

const INVALID: u32 = u32::MAX;

// SAFETY: The source contains n aligned, initialized units. For a short
// source the caller pads it with NULs through the next 16-unit boundary.
// The writable destination spans capacity bytes and is disjoint from the
// source. Both ranges are live only for this synchronous call.
#[no_mangle]
unsafe extern "C" fn iconv_write_utf16_v1(
    src: *const u16,
    n: usize,
    dst: *mut u8,
    capacity: usize,
    id: u32,
) -> u32 {
    if src.is_null()
        || !src.is_aligned()
        || dst.is_null()
        || capacity > isize::MAX as usize
        || n > (isize::MAX as usize).min(u32::MAX as usize) / 4
    {
        return INVALID;
    }
    let id = id as usize;
    let end = if n <= SHORT_LIMIT && !n.is_multiple_of(16) {
        padded_length(id, n, capacity)
    } else {
        n
    };
    // SAFETY: The short reader provides the additional zero lanes. Long
    // string views are never read beyond their exact length.
    let input = unsafe { std::slice::from_raw_parts(src, end) };
    let out = unsafe { std::slice::from_raw_parts_mut(dst, capacity) };
    match write_default(id, input, out) {
        Ok(bytes) => bytes - (end - n) as u32,
        Err(_) => INVALID,
    }
}

// SAFETY: The adapter supplies n initialized bytes on the stack or
// in a flat string borrowed for this call. The destination is disjoint.
#[no_mangle]
unsafe extern "C" fn iconv_write_latin1_v1(
    src: *const u8,
    n: usize,
    dst: *mut u8,
    capacity: usize,
    id: u32,
) -> u32 {
    if src.is_null() || dst.is_null() || n > SHORT_LIMIT || capacity > isize::MAX as usize {
        return INVALID;
    }
    // SAFETY: The adapter has validated the offset and remaining size.
    let input = unsafe { std::slice::from_raw_parts(src, n) };
    let out = unsafe { std::slice::from_raw_parts_mut(dst, capacity) };
    super::narrow::encode(input, out, id as usize).map_or(INVALID, |size| size as u32)
}

// SAFETY: The caller supplies n non-shared input bytes and n + 16
// disjoint scratch lanes. A nonnegative result counts initialized units.
// -2 allows a direct Latin-1 string, -1 delegates to the full decoder.
#[cfg(any(
    target_arch = "x86_64",
    all(target_arch = "aarch64", target_endian = "little")
))]
#[no_mangle]
unsafe extern "C" fn iconv_read_short_v1(
    src: *const u8,
    n: usize,
    dst: *mut std::mem::MaybeUninit<u16>,
    id: u32,
) -> i32 {
    let id = id as usize;
    if !(16..=128).contains(&n) || id > super::UTF8 {
        return -1;
    }
    // SAFETY: These views borrow the fixed storage described above.
    let input = unsafe { std::slice::from_raw_parts(src, n) };
    if input[0].is_ascii() && input.is_ascii() {
        return -2;
    }
    let out = unsafe { std::slice::from_raw_parts_mut(dst, n + 16) };
    let decoded = if id == super::UTF8 {
        crate::utf8::vector::into_slice(input, out)
    } else {
        super::pair_blocks::short(input, super::TABLES[id].simple, out)
    };
    decoded.map_or(-1, |units| units.len() as i32)
}

// SAFETY: The caller supplies n aligned initialized UTF-16 units and a
// disjoint, fresh malloc allocation of capacity bytes. The result gives
// the length of the prefix initialized here. Do not expose the tail.
#[cfg(all(target_arch = "aarch64", target_endian = "little"))]
#[no_mangle]
unsafe extern "C" fn iconv_write_new_v1(
    src: *const u16,
    n: usize,
    dst: *mut std::mem::MaybeUninit<u8>,
    capacity: usize,
    id: u32,
) -> u32 {
    let id = id as usize;
    if src.is_null()
        || !src.is_aligned()
        || dst.is_null()
        || n <= SHORT_LIMIT
        || n > u32::MAX as usize / 4
        || (id != super::UTF8 && (id >= super::TABLES.len() || id == super::GB18030))
    {
        return INVALID;
    }
    let width = if id == super::UTF8 { 3 } else { 2 };
    if capacity != n * width {
        return INVALID;
    }
    // SAFETY: The slices are live only during the synchronous call. The
    // lengths above fit isize, and the destination is write-only.
    let input = unsafe { std::slice::from_raw_parts(src, n) };
    let out = unsafe { std::slice::from_raw_parts_mut(dst, capacity) };
    #[cfg(target_os = "macos")]
    if let Some(size) = crate::parallel::encode(input, out, id) {
        return size as u32;
    }
    write_full(input, out, id) as u32
}

// The caller has already checked the table ID and the worst-case
// size of this region. Only default mappings with fixed bounds enter here.
#[cfg(all(target_arch = "aarch64", target_endian = "little"))]
pub(crate) fn write_full(input: &[u16], out: &mut [std::mem::MaybeUninit<u8>], id: usize) -> usize {
    let n = input.len();
    if id == super::UTF8 {
        return crate::utf8::encode::encode_slots(input, out);
    }
    let (i, written) = super::encode_blocks::encode_slots(input, super::TABLES[id].encode, out);
    if i == n {
        return written;
    }
    // Invalid, expanding and supplementary characters take the same
    // fallback as the ordinary Node-API writer.
    let tail = &input[i..];
    let rest = crate::units::zero_slots(&mut out[written..written + tail.len() * 2]);
    written + super::encode(tail, id, false, b'?', rest)
}
