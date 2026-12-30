//! RFC 2152 and the modified UTF-7 used for IMAP mailbox names.
use napi::bindgen_prelude::*;
use napi::JsString;
use napi_derive::napi;

const BASE64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

fn direct(unit: u16, imap: bool) -> bool {
    if imap {
        (32..=126).contains(&unit)
    } else {
        matches!(unit, 9 | 10 | 13 | 32..=126) && !matches!(unit, 43 | 92 | 126)
    }
}

fn digit(byte: u8, imap: bool) -> Option<u8> {
    match byte {
        b'A'..=b'Z' => Some(byte - b'A'),
        b'a'..=b'z' => Some(byte - b'a' + 26),
        b'0'..=b'9' => Some(byte - b'0' + 52),
        b'+' => Some(62),
        b'/' => Some(63),
        b',' if imap => Some(63),
        _ => None,
    }
}

#[napi]
pub struct Utf7Encoder {
    imap: bool,
    shifted: bool,
    bits: u32,
    len: u8,
}

impl Utf7Encoder {
    fn symbol(&self, bits: u32) -> u8 {
        let byte = BASE64[(bits & 63) as usize];
        if self.imap && byte == b'/' {
            b','
        } else {
            byte
        }
    }

    fn close(&mut self, out: &mut Vec<u8>) {
        if self.shifted {
            if self.len != 0 {
                out.push(self.symbol(self.bits << (6 - self.len)));
            }
            out.push(b'-');
            self.shifted = false;
            self.bits = 0;
            self.len = 0;
        }
    }

    fn convert(&mut self, units: &[u16], finish: bool) -> Vec<u8> {
        let mut out = Vec::with_capacity(units.len() * 3 + 4);
        for (i, &unit) in units.iter().enumerate() {
            if direct(unit, self.imap) {
                self.close(&mut out);
                out.push(unit as u8);
                if self.imap && unit == 38 {
                    out.push(b'-');
                }
                continue;
            }
            if !self.shifted {
                out.push(if self.imap { b'&' } else { b'+' });
                // A lone plus uses "+-". A plus adjacent to other shifted
                // characters belongs to their single Base64 run.
                if !self.imap && unit == 43 && units.get(i + 1).is_none_or(|&c| direct(c, false)) {
                    out.push(b'-');
                    continue;
                }
                self.shifted = true;
            }
            self.bits = (self.bits << 16) | u32::from(unit);
            self.len += 16;
            while self.len >= 6 {
                self.len -= 6;
                out.push(self.symbol(self.bits >> self.len));
            }
        }
        if finish || !self.imap {
            self.close(&mut out);
        }
        out
    }
}

#[napi]
impl Utf7Encoder {
    #[napi(constructor)]
    pub fn new(imap: bool) -> Self {
        Self {
            imap,
            shifted: false,
            bits: 0,
            len: 0,
        }
    }

    // The IMAP encoder exposes its signed bit accumulator between writes.
    #[napi(getter)]
    pub fn in_base64(&self) -> bool {
        self.shifted
    }

    #[napi(getter)]
    pub fn bits(&self) -> i32 {
        self.bits as i32
    }

    #[napi(getter)]
    pub fn nbits(&self) -> u32 {
        u32::from(self.len)
    }

    #[napi]
    pub fn write<'env>(
        &mut self,
        env: &'env Env,
        text: Utf16String,
        finish: bool,
    ) -> Result<BufferSlice<'env>> {
        crate::units::copy_buffer(env, self.convert(&text, finish))
    }
}

#[napi]
pub struct Utf7Decoder {
    imap: bool,
    fatal: bool,
    shifted: bool,
    saw_digit: bool,
    bits: u64,
    len: u8,
    high: Option<u16>,
}

impl Utf7Decoder {
    fn invalid(&self, out: &mut Vec<u16>) -> Option<()> {
        if self.fatal {
            return None;
        }
        out.push(0xfffd);
        Some(())
    }

    // Eight Base64 digits give three complete UTF-16 units. Until that
    // boundary a partial group stays buffered, even across empty writes.
    fn drain(&mut self, out: &mut Vec<u16>) -> Option<()> {
        while self.len >= 16 {
            self.len -= 16;
            out.push((self.bits >> self.len) as u16);
        }
        let invalid = self.len > 4 || self.bits & ((1 << self.len) - 1) != 0;
        self.bits = 0;
        self.len = 0;
        if invalid {
            self.invalid(out)?;
        }
        Some(())
    }

    fn convert(&mut self, input: &[u8], finish: bool) -> Option<Vec<u16>> {
        let shift = if self.imap { b'&' } else { b'+' };
        let mut out = Vec::with_capacity(input.len() + 4);
        if let Some(high) = self.high.take() {
            out.push(high);
        }
        for &byte in input {
            if self.shifted {
                if let Some(value) = digit(byte, self.imap) {
                    self.saw_digit = true;
                    self.bits = (self.bits << 6) | u64::from(value);
                    self.len += 6;
                    if self.len == 48 {
                        self.drain(&mut out)?;
                    }
                    continue;
                }
                self.shifted = false;
                if self.saw_digit {
                    self.drain(&mut out)?;
                } else if byte == b'-' {
                    out.push(shift as u16);
                } else {
                    self.invalid(&mut out)?;
                }
                if byte == b'-' {
                    continue;
                }
            }
            if byte == shift {
                self.shifted = true;
                self.saw_digit = false;
            } else if byte.is_ascii() {
                out.push(byte as u16);
            } else {
                self.invalid(&mut out)?;
            }
        }
        if finish && self.shifted {
            self.shifted = false;
            if self.saw_digit {
                self.drain(&mut out)?;
            } else {
                self.invalid(&mut out)?;
            }
        }
        if self.fatal {
            if !finish && out.last().is_some_and(|&u| u & 0xfc00 == 0xd800) {
                self.high = out.pop();
            }
            if char::decode_utf16(out.iter().copied()).any(|c| c.is_err()) {
                return None;
            }
        }
        Some(out)
    }
}

#[napi]
impl Utf7Decoder {
    // Reconstruct only the incomplete shift and any high surrogate. The
    // portable decoder keeps that surrogate private. One complete group
    // can also mark a run that has consumed digits but has none pending.
    // The caller discards all output from this one-time state transfer.
    #[napi]
    pub fn pending_bytes(&self) -> Buffer {
        let mut encoder = Utf7Encoder::new(self.imap);
        if self.shifted && self.saw_digit && self.len == 0 {
            let mut bytes = encoder.convert(&[0, 0, self.high.unwrap_or(0)], true);
            bytes.pop(); // Leave the run open.
            return bytes.into();
        }
        let mut bytes = self
            .high
            .map(|high| encoder.convert(&[high], true))
            .unwrap_or_default();
        if self.shifted {
            bytes.push(if self.imap { b'&' } else { b'+' });
            for digit in (0..self.len / 6).rev() {
                bytes.push(encoder.symbol((self.bits >> (digit * 6)) as u32));
            }
        }
        bytes.into()
    }

    #[napi(constructor)]
    pub fn new(imap: bool, fatal: bool) -> Self {
        Self {
            imap,
            fatal,
            shifted: false,
            saw_digit: false,
            bits: 0,
            len: 0,
            high: None,
        }
    }

    #[napi]
    pub fn write<'env>(
        &mut self,
        env: &'env Env,
        bytes: &[u8],
        finish: bool,
    ) -> Result<Option<JsString<'env>>> {
        self.convert(bytes, finish)
            .map(|out| env.create_string_utf16(out))
            .transpose()
    }
}

#[napi]
pub fn encode_utf7_to(
    env: &Env,
    text: JsString,
    out: BufferSlice,
    offset: u32,
    imap: bool,
) -> Result<u32> {
    crate::units::copy_encoded(env, text, out, offset, |units| {
        Utf7Encoder::new(imap).convert(units, true)
    })
}

#[napi]
pub fn encode_utf7<'env>(env: &'env Env, text: JsString, imap: bool) -> Result<BufferSlice<'env>> {
    crate::units::with_units(env, text, |units| {
        let mut encoder = Utf7Encoder::new(imap);
        if let Some(width) = crate::blocks::period(units) {
            // Two adjacent shifted runs must share a Base64 sequence.
            if direct(units[0], imap) || direct(units[width - 1], imap) {
                let mut bytes = encoder.convert(&units[..width], true);
                crate::blocks::repeat_units(&mut bytes, units.len() / width);
                return crate::units::copy_buffer(env, bytes);
            }
        }
        crate::units::copy_buffer(env, encoder.convert(units, true))
    })
}

#[napi]
pub fn decode_utf7<'env>(env: &'env Env, input: &[u8], imap: bool) -> Result<JsString<'env>> {
    let mut decoder = Utf7Decoder::new(imap, false);
    let width = crate::blocks::period(input).unwrap_or(input.len());
    let mut out = decoder.convert(&input[..width], false).unwrap();
    if width < input.len() {
        if decoder.shifted {
            out.extend(decoder.convert(&input[width..], false).unwrap());
        } else {
            crate::blocks::repeat_units(&mut out, input.len() / width);
        }
    }
    // StripBOM only sees characters returned from write(), never the tail
    // from end(). An unterminated Base64 run can supply its first unit there.
    let start = usize::from(out.first() == Some(&0xfeff));
    if decoder.shifted {
        out.extend(decoder.convert(&[], true).unwrap());
    }
    env.create_string_utf16(&out[start..])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn imap_round_trip_in_every_split() {
        let units: Vec<u16> = "~peter/mail/台北/日本語&😀".encode_utf16().collect();
        let encoded = Utf7Encoder::new(true).convert(&units, true);
        for i in 0..=units.len() {
            let mut encoder = Utf7Encoder::new(true);
            let mut bytes = encoder.convert(&units[..i], false);
            bytes.extend(encoder.convert(&units[i..], true));
            assert_eq!(bytes, encoded);
        }
        for i in 0..=encoded.len() {
            let mut decoder = Utf7Decoder::new(true, true);
            let mut decoded = decoder.convert(&encoded[..i], false).unwrap();
            decoded.extend(decoder.convert(&encoded[i..], true).unwrap());
            assert_eq!(decoded, units);
        }
    }

    #[test]
    fn reject_unfinished_shift_and_bad_padding() {
        for bytes in [b"+".as_slice(), b"+A-", b"+ABx-"] {
            assert!(Utf7Decoder::new(false, true).convert(bytes, true).is_none());
        }
    }
}
