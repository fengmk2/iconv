//! UTF-32 works with scalar values. CESU-8 deliberately preserves individual
//! UTF-16 code units, including unpaired surrogates.
use napi::bindgen_prelude::*;
use napi::JsString;
use napi_derive::napi;

// Swap bytes while writing the result. Buffer.swap16() requires an
// intermediate copy on decode, since the input belongs to the caller.
#[napi]
pub fn encode_utf16_be(env: &Env, text: JsString, mut out: BufferSlice) -> Result<()> {
    crate::units::with_units(env, text, |units| {
        let slots = out.as_chunks_mut::<2>().0;
        if slots.len() != units.len() {
            return Err(Error::from_reason("Invalid output size"));
        }
        for (slot, unit) in slots.iter_mut().zip(units) {
            *slot = unit.to_be_bytes();
        }
        Ok(())
    })
}

#[napi]
pub fn decode_utf16_be<'env>(env: &'env Env, bytes: &[u8]) -> Result<JsString<'env>> {
    crate::units::with_scratch(bytes.len() / 2, |units| {
        units.extend(
            bytes
                .as_chunks::<2>()
                .0
                .iter()
                .copied()
                .map(u16::from_be_bytes),
        );
        env.create_string_utf16(units)
    })
}

#[napi]
pub fn encode_utf32(
    env: &Env,
    text: JsString,
    big_endian: bool,
    mut out: BufferSlice,
    offset: u32,
) -> Result<u32> {
    let out = out
        .get_mut(offset as usize..)
        .ok_or_else(|| Error::from_reason("Invalid offset"))?;
    crate::units::with_units(env, text, |input| {
        if out.len() / 4 < input.len() {
            return Err(Error::from_reason("Invalid output size"));
        }
        let bytes = |cp: u32| {
            if big_endian {
                cp.to_be_bytes()
            } else {
                cp.to_le_bytes()
            }
        };
        let slots = out.as_chunks_mut::<4>().0;
        let (mut i, mut pos) = (0, 0);
        while i < input.len() {
            if let Some(block) = input[i..].first_chunk::<8>() {
                if block.iter().all(|&u| u & 0xf800 != 0xd800) {
                    slots[pos..pos + 8].copy_from_slice(&block.map(|u| bytes(u as u32)));
                    pos += 8;
                    i += 8;
                    continue;
                }
            }
            let scalar = char::decode_utf16(input[i..].iter().copied())
                .next()
                .unwrap()
                .unwrap_or(char::REPLACEMENT_CHARACTER);
            slots[pos] = bytes(scalar as u32);
            pos += 1;
            i += scalar.len_utf16();
        }
        Ok((pos * 4) as u32)
    })
}

// Match the upstream auto-detector. A BOM decides immediately. Otherwise
// compare the plausibility of the first 100 code points in each byte order.
#[napi]
pub fn utf32_is_big_endian(input: &[u8]) -> bool {
    let score = |cp| match cp {
        0 | 0x10000..=0x10ffff => 0,
        1..=0xffff => 1,
        _ => -1,
    };
    let mut total = 0;
    for (i, &bytes) in input.as_chunks::<4>().0.iter().take(100).enumerate() {
        let le = u32::from_le_bytes(bytes);
        let be = u32::from_be_bytes(bytes);
        if i == 0 && (le == 0xfeff || be == 0xfeff) {
            return be == 0xfeff;
        }
        total += score(be) - score(le);
    }
    total > 0
}

#[napi]
pub fn decode_utf32<'env>(
    env: &'env Env,
    input: &[u8],
    big_endian: bool,
    replacement: Utf16String,
    fatal: bool,
) -> Result<Either<JsString<'env>, u32>> {
    crate::units::with_scratch(input.len() / 4, |units| {
        for &bytes in input.as_chunks::<4>().0 {
            let cp = if big_endian {
                u32::from_be_bytes(bytes)
            } else {
                u32::from_le_bytes(bytes)
            };
            match cp {
                0xd800..=0xdfff | 0x110000.. => {
                    if fatal {
                        return Ok(Either::B(cp));
                    }
                    units.extend_from_slice(&replacement);
                }
                0..=0xffff => units.push(cp as u16),
                _ => {
                    units.push(0xd800 | ((cp - 0x10000) >> 10) as u16);
                    units.push(0xdc00 | (cp & 1023) as u16);
                }
            }
        }
        env.create_string_utf16(units).map(Either::A)
    })
}

#[napi]
pub fn encode_cesu8(env: &Env, text: JsString, mut out: BufferSlice, offset: u32) -> Result<u32> {
    let out = out
        .get_mut(offset as usize..)
        .ok_or_else(|| Error::from_reason("Invalid offset"))?;
    crate::units::with_units(env, text, |input| {
        if out.len() / 3 < input.len() {
            return Err(Error::from_reason("Invalid output size"));
        }
        let mut pos = 0;
        for &c in input {
            if c < 0x80 {
                out[pos] = c as u8;
                pos += 1;
                continue;
            }
            if c < 0x800 {
                out[pos] = 0xc0 | (c >> 6) as u8;
            } else {
                out[pos] = 0xe0 | (c >> 12) as u8;
                pos += 1;
                out[pos] = 0x80 | ((c >> 6) & 63) as u8;
            }
            out[pos + 1] = 0x80 | (c & 63) as u8;
            pos += 2;
        }
        Ok(pos as u32)
    })
}

#[napi]
pub fn decode_cesu8<'env>(
    env: &'env Env,
    input: &[u8],
    replacement: Utf16String,
    fatal: bool,
) -> Result<Option<JsString<'env>>> {
    crate::units::with_scratch(input.len(), |out| {
        let mut i = 0;
        while i < input.len() {
            let byte = input[i];
            i += 1;
            if byte < 0x80 {
                out.push(byte as u16);
                continue;
            }
            let (mut code, remaining, min) = match byte {
                0xc0..=0xdf => ((byte & 31) as u16, 1, 0x80),
                0xe0..=0xef => ((byte & 15) as u16, 2, 0x800),
                _ => (0, 0, 1),
            };
            let end = i + remaining;
            while i < end && i < input.len() && input[i] & 0xc0 == 0x80 {
                code = (code << 6) | (input[i] & 63) as u16;
                i += 1;
            }
            // Modified UTF-8 permits the otherwise overlong encoding C0 80 of NUL.
            if i == end && (code >= min || (remaining == 1 && code == 0)) {
                out.push(code);
            } else if fatal {
                return Ok(None);
            } else {
                out.extend_from_slice(&replacement);
            }
        }
        env.create_string_utf16(out).map(Some)
    })
}
