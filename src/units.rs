//! Read UTF-16 code units without transcoding through UTF-8. A short string
//! fits entirely on the stack, including the N-API trailing NUL.
use napi::{
    bindgen_prelude::BufferSlice, check_status, sys, Env, Error, JsString, JsValue, Result,
};

const SCRATCH_LIMIT: usize = 65536;

// N-API copies UTF-16 when creating a JS string. Take ownership so reentrant
// calls get separate storage. Input readers can use the same pool.
pub fn with_scratch<T>(capacity: usize, f: impl FnOnce(&mut Vec<u16>) -> T) -> T {
    use std::cell::Cell;
    thread_local! { static POOL: Cell<Vec<u16>> = const { Cell::new(Vec::new()) }; }
    if capacity > SCRATCH_LIMIT {
        return f(&mut Vec::with_capacity(capacity));
    }
    let mut out = POOL.take();
    out.reserve(capacity);
    let result = f(&mut out);
    if out.capacity() <= SCRATCH_LIMIT {
        out.clear();
        POOL.set(out);
    }
    result
}

// Obtain a slice from the actual Buffer returned by Node. The napi_value
// handle itself is distinct from the data pointer of a Buffer.
pub fn copy_buffer<'env>(env: &'env Env, data: impl AsRef<[u8]>) -> Result<BufferSlice<'env>> {
    use napi::bindgen_prelude::FromNapiValue;
    let bytes = data.as_ref();
    let mut result = std::ptr::null_mut();
    // SAFETY: Node copies all bytes before returning. On success result
    // is a new Buffer in the current environment, with no other Rust loans.
    unsafe {
        check_status!(sys::napi_create_buffer_copy(
            env.raw(),
            bytes.len(),
            bytes.as_ptr().cast(),
            std::ptr::null_mut(),
            &mut result,
        ))?;
        BufferSlice::from_napi_value(env.raw(), result)
    }
}

// Stateful codecs build a variable-size result. For short inputs, write it
// into the caller's pool instead of creating another JS backing allocation.
pub fn copy_encoded(
    env: &Env,
    text: JsString,
    mut out: BufferSlice,
    offset: u32,
    encode: impl FnOnce(&[u16]) -> Vec<u8>,
) -> Result<u32> {
    with_units(env, text, |units| {
        let bytes = encode(units);
        let slot = out
            .get_mut(offset as usize..)
            .and_then(|dest| dest.get_mut(..bytes.len()))
            .ok_or_else(|| Error::from_reason("Invalid output size"))?;
        slot.copy_from_slice(&bytes);
        Ok(bytes.len() as u32)
    })
}

#[inline]
pub fn read_bytes<T>(
    env: &Env,
    bytes: napi::Unknown,
    read: impl FnOnce(&[u8]) -> Result<Option<T>>,
) -> Result<Option<T>> {
    let Some(view) = view_bytes(env, bytes)? else {
        return Ok(None);
    };
    // SAFETY: The non-shared view stays rooted throughout the synchronous
    // callback. No user code can run while the reader uses its bytes.
    read(unsafe { &*view })
}

#[inline]
pub fn remap_bytes(env: &Env, bytes: napi::Unknown, remap: impl FnOnce(&mut [u8])) -> Result<()> {
    let view =
        view_bytes(env, bytes)?.ok_or_else(|| Error::from_reason("Expected non-shared bytes"))?;
    // SAFETY: We exclusively write the given view during this synchronous call.
    // The converter makes no JS or Node-API calls while the view is borrowed.
    remap(unsafe { &mut *view });
    Ok(())
}

// Verify the backing store before borrowing the view, including when the
// JS buffer property has been shadowed. Shared inputs require a snapshot.
#[inline]
fn view_bytes(env: &Env, bytes: napi::Unknown) -> Result<Option<*mut [u8]>> {
    let mut data = std::ptr::null_mut();
    let mut backing = std::ptr::null_mut();
    let mut length = 0;
    let mut is_array = false;
    // SAFETY: N-API returns the pointer at the view's byte offset and
    // its element count. No slice exists during the backing-store check.
    unsafe {
        check_status!(sys::napi_get_typedarray_info(
            env.raw(),
            bytes.raw(),
            std::ptr::null_mut(),
            &mut length,
            &mut data,
            &mut backing,
            std::ptr::null_mut()
        ))?;
        check_status!(sys::napi_is_arraybuffer(env.raw(), backing, &mut is_array))?;
    }
    if !is_array {
        return Ok(None);
    }
    if length == 0 {
        return Ok(Some(std::ptr::slice_from_raw_parts_mut(
            std::ptr::NonNull::dangling().as_ptr(),
            0,
        )));
    }
    if data.is_null() || length > isize::MAX as usize {
        return Err(Error::from_reason("Invalid byte view"));
    }
    // Elements are at least one byte wide even if the caller passed
    // another typed-array kind directly to the private function.
    Ok(Some(std::ptr::slice_from_raw_parts_mut(
        data.cast::<u8>(),
        length,
    )))
}

pub(crate) const SHORT_LIMIT: usize = 192;
// Read one extra unit to detect truncation, plus the trailing NUL.
type ShortInput = [std::mem::MaybeUninit<u16>; SHORT_LIMIT + 2];

#[inline]
fn read<'a>(
    env: &Env,
    text: &JsString,
    storage: &'a mut [std::mem::MaybeUninit<u16>],
) -> Result<&'a [u16]> {
    let mut written = 0;
    // SAFETY: N-API initializes the prefix and a NUL within storage.
    // The reported length excludes the terminator.
    unsafe {
        check_status!(sys::napi_get_value_string_utf16(
            env.raw(),
            text.raw(),
            storage.as_mut_ptr().cast(),
            storage.len(),
            &mut written,
        ))?;
        Ok(std::slice::from_raw_parts(
            storage[..written].as_ptr().cast(),
            written,
        ))
    }
}

#[inline]
pub fn with_units<T>(env: &Env, text: JsString, f: impl FnOnce(&[u16]) -> Result<T>) -> Result<T> {
    let mut stack: ShortInput = [std::mem::MaybeUninit::uninit(); SHORT_LIMIT + 2];
    let units = read(env, &text, &mut stack)?;
    if units.len() <= SHORT_LIMIT {
        return f(units);
    }
    if cfg!(target_env = "musl") {
        return with_scratch_units(env, text, f);
    }
    let len = text.utf16_len()? + 1;
    f(read(
        env,
        &text,
        Vec::<u16>::with_capacity(len).spare_capacity_mut(),
    )?)
}

#[inline]
pub fn with_scratch_units<T>(
    env: &Env,
    text: JsString,
    f: impl FnOnce(&[u16]) -> Result<T>,
) -> Result<T> {
    let len = text.utf16_len()? + 1;
    with_scratch(len, |heap| f(read(env, &text, heap.spare_capacity_mut())?))
}

#[inline]
pub fn with_output<T>(
    env: &Env,
    storage: napi::Unknown,
    write: impl FnOnce(&mut [u8]) -> Result<T>,
) -> Result<T> {
    let mut is_array = false;
    let mut data = std::ptr::null_mut();
    let mut capacity = 0;
    // SAFETY: These handles belong to this callback. Reject shared buffers
    // and acquire the pointer only after the input has been copied.
    unsafe {
        check_status!(sys::napi_is_arraybuffer(
            env.raw(),
            storage.raw(),
            &mut is_array
        ))?;
        if !is_array {
            return Err(Error::from_reason("Expected ArrayBuffer"));
        }
        check_status!(sys::napi_get_arraybuffer_info(
            env.raw(),
            storage.raw(),
            &mut data,
            &mut capacity
        ))?;
    }
    if data.is_null() || capacity > isize::MAX as usize {
        return Err(Error::from_reason("Invalid output size"));
    }
    // SAFETY: The non-shared buffer remains rooted for this synchronous call.
    // There are no JS or N-API calls while it is borrowed. The destination
    // cannot escape the writer or overlap the separate input copy.
    let bytes = unsafe { std::slice::from_raw_parts_mut(data.cast::<u8>(), capacity) };
    write(bytes)
}

// JS reserves the first eight bytes of its slab. The little-endian word
// at the start carries the codec number and absolute byte offset together.
// Both are untrusted. Validate the destination before invoking the writer.
#[inline]
pub fn write_short(
    env: &Env,
    text: JsString,
    storage: napi::Unknown,
    padded_length: impl FnOnce(usize, usize, usize) -> usize,
    write: impl FnOnce(usize, &[u16], &mut [u8]) -> Result<u32>,
) -> Result<u32> {
    // Leave one full group available for a fixed-size zero store.
    let mut stack = [std::mem::MaybeUninit::uninit(); SHORT_LIMIT + 16];
    let len = read(env, &text, &mut stack)?.len();
    if len > SHORT_LIMIT {
        return Err(Error::from_reason("Short input exceeds 192 UTF-16 units"));
    }
    with_output(env, storage, |bytes| {
        let capacity = bytes.len();
        let header = bytes
            .first_chunk_mut::<4>()
            .ok_or_else(|| Error::from_reason("Invalid output size"))?;
        let word = u32::from_le_bytes(*header);
        *header = [0; 4];
        let offset = (word >> 8) as usize;
        if offset < 8 || offset > capacity {
            return Err(Error::from_reason("Invalid output size"));
        }
        let id = (word & 255) as usize;
        let out = &mut bytes[offset..];
        let end = if len.is_multiple_of(16) {
            len
        } else {
            padded_length(id, len, out.len())
        };
        if end != len {
            debug_assert!(end > len && end - len < 16);
            stack[len..len + 16].fill(std::mem::MaybeUninit::new(0));
        }
        // SAFETY: read() initialized the first len units. If requested,
        // padding initialized every additional unit up to end.
        let input = unsafe { std::slice::from_raw_parts(stack.as_ptr().cast::<u16>(), end) };
        let written = write(id, input, out)?;
        // The selected encoders emit one byte per trailing NUL.
        Ok(written - (end - len) as u32)
    })
}

// Use the same vector stores on initialized JS buffers and on new
// allocation slots. The caller must only write initialized bytes to this
// view, and may not move uninitialized bytes into any part of the slice.
#[cfg(all(target_arch = "aarch64", target_endian = "little"))]
#[inline]
pub(crate) unsafe fn output_slots(bytes: &mut [u8]) -> &mut [std::mem::MaybeUninit<u8>] {
    // SAFETY: MaybeUninit<u8> has the same size and alignment as u8.
    unsafe { std::slice::from_raw_parts_mut(bytes.as_mut_ptr().cast(), bytes.len()) }
}

// Scalar fallbacks accept an initialized destination. Initialize only
// the remaining capacity needed for those units.
#[cfg(all(target_arch = "aarch64", target_endian = "little"))]
#[inline]
pub(crate) fn zero_slots(slots: &mut [std::mem::MaybeUninit<u8>]) -> &mut [u8] {
    slots.fill(std::mem::MaybeUninit::new(0));
    // SAFETY: The fill initialized all slots and every bit pattern is a byte.
    unsafe { std::slice::from_raw_parts_mut(slots.as_mut_ptr().cast(), slots.len()) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scratch_is_private_to_each_call() {
        with_scratch(128, |outer| {
            outer.extend_from_slice(&[7, 9]);
            with_scratch(128, |nested| {
                assert!(nested.is_empty());
                nested.push(11);
            });
            assert_eq!(outer.as_slice(), &[7, 9]);
        });
        with_scratch(4, |next| {
            assert!(next.is_empty());
            next.reserve(131072);
        });
        with_scratch(32, |after| {
            assert!(after.capacity() >= 32);
            assert!(after.capacity() <= SCRATCH_LIMIT);
        });
    }
}
