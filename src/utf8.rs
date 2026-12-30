//! Fused UTF-8 validation and decoding for one-shot conversions.
//! Streaming decode leaves malformed and incomplete sequences to TextDecoder.
use napi::{bindgen_prelude::Either, Env, JsString, Result};
use napi_derive::napi;

#[napi]
pub fn has_utf8_decoder() -> bool {
    #[cfg(target_arch = "x86_64")]
    {
        is_x86_feature_detected!("ssse3")
    }
    #[cfg(not(target_arch = "x86_64"))]
    {
        cfg!(all(target_arch = "aarch64", target_endian = "little"))
    }
}

#[cfg(any(
    target_arch = "x86_64",
    all(target_arch = "aarch64", target_endian = "little")
))]
// A long ASCII header does not determine the rest of the document.
// Inspect a bounded sample at the beginning, middle and end.
fn wide_sample(input: &[u8]) -> bool {
    let wide = |part: &[u8; 64]| part.iter().copied().max().unwrap() >= 0xe0;
    let middle = input.len() / 2;
    wide(input.first_chunk().unwrap())
        || wide(input[middle..].first_chunk().unwrap())
        || wide(input.last_chunk().unwrap())
}

#[napi]
pub fn decode_utf8<'env>(
    env: &'env Env,
    #[napi(ts_arg_type = "Uint8Array")] input: napi::Unknown,
) -> Result<Option<JsString<'env>>> {
    crate::units::read_bytes(env, input, |bytes| decode(env, bytes, false))
}

// Keep ASCII, record boundary checks and conversion in the same call.
// A numeric width denotes a complete, valid UTF-8 substring, while null
// asks JS to use Buffer.toString() on a non-shared snapshot.
#[napi]
pub fn decode_utf8_lossy<'env>(
    env: &'env Env,
    #[napi(ts_arg_type = "Uint8Array")] input: napi::Unknown,
) -> Result<Option<Either<JsString<'env>, u32>>> {
    crate::units::read_bytes(env, input, |bytes| {
        if bytes.len() >= 256 {
            if bytes[0].is_ascii() && bytes.is_ascii() {
                return env.create_string_latin1(bytes).map(|s| Some(Either::A(s)));
            }
            if let Some(width) = crate::blocks::period(bytes) {
                if std::str::from_utf8(&bytes[..width]).is_ok() {
                    return Ok(Some(Either::B(width as u32)));
                }
            }
        }
        Ok(decode(env, bytes, true)?.map(Either::A))
    })
}

fn decode<'env>(env: &'env Env, input: &[u8], lossy: bool) -> Result<Option<JsString<'env>>> {
    #[cfg(any(
        target_arch = "x86_64",
        all(target_arch = "aarch64", target_endian = "little")
    ))]
    {
        if input.len() < 256 && input.first().is_some_and(u8::is_ascii) && input.is_ascii() {
            return env.create_string_latin1(input).map(Some);
        }
        // Buffer.toString() is efficient on long ASCII and Latin text.
        // Sample a bounded set of bytes. This decision affects speed alone.
        if input.len() >= 256 && !wide_sample(input) {
            return Ok(None);
        }
        if input.len() <= 128 {
            let mut stack = [std::mem::MaybeUninit::uninit(); 128 + 16];
            if let Some(units) = vector::into_slice(input, &mut stack) {
                return env.create_string_utf16(units).map(Some);
            }
            if !lossy {
                return Ok(None);
            }
            return crate::units::with_scratch(input.len(), |units| {
                vector::replace_invalid(input, units);
                env.create_string_utf16(units).map(Some)
            });
        }
        crate::units::with_scratch(input.len() + 16, |units| {
            #[cfg(all(target_arch = "aarch64", target_os = "macos"))]
            let valid =
                crate::parallel::utf8(input, units).unwrap_or_else(|| vector::decode(input, units));
            #[cfg(not(all(target_arch = "aarch64", target_os = "macos")))]
            let valid = vector::decode(input, units);
            if valid {
                env.create_string_utf16(units).map(Some)
            } else if lossy {
                vector::replace_invalid(input, units);
                env.create_string_utf16(units).map(Some)
            } else {
                Ok(None)
            }
        })
    }
    #[cfg(not(any(
        target_arch = "x86_64",
        all(target_arch = "aarch64", target_endian = "little")
    )))]
    {
        let _ = (env, input, lossy);
        Ok(None)
    }
}

pub mod encode;
#[cfg(any(
    target_arch = "x86_64",
    all(target_arch = "aarch64", target_endian = "little")
))]
pub(crate) mod vector;

#[cfg(all(
    test,
    any(
        target_arch = "x86_64",
        all(target_arch = "aarch64", target_endian = "little")
    )
))]
mod tests {
    use super::vector::decode;

    fn check(input: &[u8]) {
        if !super::has_utf8_decoder() {
            return;
        }
        let mut out = vec![1, 2, 3];
        let expected = std::str::from_utf8(input);
        assert_eq!(
            decode(input, &mut out),
            expected.is_ok(),
            "input {input:x?}"
        );
        assert_eq!(&out[..3], &[1, 2, 3]);
        match expected {
            Ok(text) => assert!(text.encode_utf16().eq(out[3..].iter().copied())),
            Err(_) => {
                assert_eq!(out.len(), 3);
                super::vector::replace_invalid(input, &mut out);
                assert!(String::from_utf8_lossy(input)
                    .encode_utf16()
                    .eq(out[3..].iter().copied()));
            }
        }
    }

    #[test]
    fn continuation_patterns_in_the_middle_of_a_string() {
        // Eight input bytes plus three bytes of lookahead define a plan.
        // A run starting in the previous group may include the low half
        // of a surrogate pair. Include all such runs and malformed ones.
        for pattern in 0..2048u16 {
            for high in [false, true] {
                let mut input = b"abc1234".to_vec();
                for bit in 0..=11 {
                    let rest = (pattern << 1) >> bit;
                    let byte = if rest & 1 != 0 {
                        if high {
                            0xbf
                        } else {
                            0x80
                        }
                    } else {
                        match (rest >> 1).trailing_ones() {
                            0 => b'&',
                            1 => {
                                if high {
                                    0xdf
                                } else {
                                    0xc2
                                }
                            }
                            2 => {
                                if high {
                                    0xef
                                } else {
                                    0xe1
                                }
                            }
                            _ => {
                                if high {
                                    0xf3
                                } else {
                                    0xf1
                                }
                            }
                        }
                    };
                    input.push(byte);
                }
                input.extend_from_slice("🙂a㍿☆".as_bytes());
                check(&input);
            }
        }
    }

    #[test]
    fn all_unicode_scalars() {
        let text: String = (0..=0x10ffff).filter_map(char::from_u32).collect();
        check(text.as_bytes());
    }

    #[test]
    fn every_header_and_next_byte_across_group_boundaries() {
        for start in [7, 15] {
            for first in 0..=u8::MAX {
                let mut bytes = [b'!'; 32];
                bytes[start] = first;
                // Finish three- and four-byte forms so a missing restriction
                // on the second byte cannot be hidden by a truncated tail.
                if first >= 0xe0 {
                    bytes[start + 2] = 0x80;
                }
                if first >= 0xf0 {
                    bytes[start + 3] = 0x80;
                }
                for second in 0..=u8::MAX {
                    bytes[start + 1] = second;
                    check(&bytes);
                }
            }
        }
    }

    #[test]
    fn mixed_headers_and_continuations_at_every_offset() {
        // The lead can sit at the last or penultimate byte of a block.
        // Include adjacent ASCII, invalid bytes, overlong forms and
        // surrogate encodings, both in the vector loop and in the tail.
        let base = "a中≠Ｂ/xy日本語".repeat(18).into_bytes();
        for shift in 0..3 {
            let mut bytes = vec![b'x'; shift];
            bytes.extend_from_slice(&base);
            for i in 0..bytes.len() {
                let original = bytes[i];
                for byte in [0, 127, 128, 191, 192, 194, 224, 225, 237, 239, 240, 255] {
                    bytes[i] = byte;
                    check(&bytes);
                }
                bytes[i] = original;
                if i >= 256 {
                    check(&bytes[..i]);
                }
            }
        }
    }

    #[test]
    fn invalid_headers_and_partial_characters_at_block_boundaries() {
        // Exercise both the ASCII and three-byte prefixes before mixed blocks.
        let cases: &[&[u8]] = &[
            b"\x80",
            b"\xbf",
            b"\xc0\x80",
            b"\xc1\xbf",
            b"\xc2\x80",
            b"\xdf\xbf",
            b"\xe0\x9f\xbf",
            b"\xe0\xa0\x80",
            b"\xed\x9f\xbf",
            b"\xed\xa0\x80",
            b"\xee\x80\x80",
            b"\xef\xbf\xbf",
            b"\xf0\x8f\xbf\xbf",
            b"\xf0\x90\x80\x80",
            b"\xf4\x8f\xbf\xbf",
            b"\xf4\x90\x80\x80",
            b"\xf5\x80\x80\x80",
            b"\xff",
            b"\xc2\x80\x80",
            b"\xf0\x80\x80\x80\x80",
        ];
        for prefix in ["", "1234567890abcdef", "汉字日本語한글音", "a🌐é"] {
            for pos in 0..32 {
                for &value in cases {
                    let mut input = prefix.as_bytes().to_vec();
                    input.extend(0..pos);
                    for len in 0..=value.len() {
                        let mut data = input.clone();
                        data.extend_from_slice(&value[..len]);
                        check(&data);
                        data.extend_from_slice("ab🌐é한글ABC0123456789!".as_bytes());
                        check(&data);
                    }
                }
            }
        }
    }
}
