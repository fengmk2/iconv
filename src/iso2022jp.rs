//! https://encoding.spec.whatwg.org/#iso-2022-jp
use crate::multibyte::{jis_bytes, jis_unit};
use napi::bindgen_prelude::*;
use napi::JsString;
use napi_derive::napi;
use std::sync::LazyLock;

const ESC: u8 = 0x1b;

// https://encoding.spec.whatwg.org/#index-iso-2022-jp-katakana
static KANA: LazyLock<Vec<u16>> = LazyLock::new(|| {
    "。「」、・ヲァィゥェォャュョッーアイウエオカキクケコサシスセソタチツテトナニヌネノハヒフヘホマミムメモヤユヨラリルレロワン゛゜".encode_utf16().collect()
});

#[derive(Default, Clone, Copy, PartialEq)]
enum Mode {
    #[default]
    Ascii = 0,
    Roman = 1,
    Katakana = 2,
    Jis = 3,
}

#[napi]
pub struct JpEncoder {
    mode: Mode,
    fallback: u8,
    legacy: bool,
    high: u16,
}

// An ISO-2022-JP stream keeps the tables it was created with. A caller can
// change entries through getCodec() between writes, even in a partial pair.
// A one-shot conversion uses the compiled JIS table until public exposure.
fn mapped_bytes(unit: u16, table: Option<&[u16]>) -> Option<[u8; 2]> {
    let Some(table) = table else {
        return jis_bytes(unit);
    };
    let code = if unit == 0x2212 { 0xff0d } else { unit };
    let ptr = table.get(code as usize)?.checked_sub(1)?;
    Some([
        0x21u8.wrapping_add((ptr / 94) as u8),
        0x21 + (ptr % 94) as u8,
    ])
}

fn mapped_unit(lead: u8, trail: u8, table: Option<&[u16]>) -> Option<u16> {
    let Some(table) = table else {
        return jis_unit(lead, trail);
    };
    if !(0x21..=0x7e).contains(&trail) {
        return None;
    }
    let ptr = (lead as usize - 0x21) * 94 + (trail as usize - 0x21);
    table.get(ptr).copied().filter(|&value| value != 0)
}

impl JpEncoder {
    fn shift(&mut self, out: &mut Vec<u8>, mode: Mode) {
        if self.mode == mode {
            return;
        }
        out.extend_from_slice(match mode {
            Mode::Ascii => b"\x1b(B",
            Mode::Roman => b"\x1b(J",
            Mode::Katakana => b"\x1b(I",
            Mode::Jis => b"\x1b$B",
        });
        self.mode = mode;
    }

    fn ascii(&mut self, out: &mut Vec<u8>, byte: u8) {
        if self.mode != Mode::Roman || matches!(byte, b'\\' | b'~') {
            self.shift(out, Mode::Ascii);
        }
        out.push(byte);
    }

    fn convert(&mut self, text: &[u16], finish: bool, table: Option<&[u16]>) -> Vec<u8> {
        let mut out = Vec::with_capacity(text.len() * 2 + 4);
        for &unit in text {
            if self.high != 0 {
                self.high = 0;
                self.ascii(&mut out, self.fallback);
                if unit & 0xfc00 == 0xdc00 {
                    continue;
                }
            }
            match unit {
                0xd800..=0xdbff => self.high = unit,
                14 | 15 | 27 => self.ascii(&mut out, self.fallback),
                0..=127 => self.ascii(&mut out, unit as u8),
                0xa5 | 0x203e => {
                    self.shift(&mut out, Mode::Roman);
                    out.push(if unit == 0xa5 { b'\\' } else { b'~' });
                }
                0xff61..=0xff9f if self.legacy => {
                    self.shift(&mut out, Mode::Katakana);
                    out.push((unit - 0xff40) as u8);
                }
                _ => {
                    let mapped = if (0xff61..=0xff9f).contains(&unit) {
                        KANA[(unit - 0xff61) as usize]
                    } else {
                        unit
                    };
                    if let Some(bytes) = mapped_bytes(mapped, table) {
                        self.shift(&mut out, Mode::Jis);
                        out.extend_from_slice(&bytes);
                    } else {
                        self.ascii(&mut out, self.fallback);
                    }
                }
            }
        }
        if finish {
            if self.high != 0 {
                self.high = 0;
                self.ascii(&mut out, self.fallback);
            }
            self.shift(&mut out, Mode::Ascii);
        }
        out
    }
}

#[napi]
impl JpEncoder {
    #[napi(constructor)]
    pub fn new(fallback: u8, legacy: bool) -> Self {
        Self {
            mode: Mode::Ascii,
            fallback,
            legacy,
            high: 0,
        }
    }

    // Preserve the portable encoder's numeric states on a mid-stream handoff.
    #[napi(getter)]
    pub fn state(&self) -> u32 {
        self.mode as u32
    }

    #[napi(getter)]
    pub fn lead_surrogate(&self) -> i32 {
        if self.high == 0 {
            -1
        } else {
            i32::from(self.high)
        }
    }

    #[napi]
    pub fn write<'env>(
        &mut self,
        env: &'env Env,
        text: Utf16String,
        finish: bool,
        table: &[u16],
    ) -> Result<BufferSlice<'env>> {
        crate::units::copy_buffer(env, self.convert(&text, finish, Some(table)))
    }
}

#[napi]
pub fn encode_jp_to(env: &Env, text: JsString, out: BufferSlice, offset: u32) -> Result<u32> {
    crate::units::copy_encoded(env, text, out, offset, |units| {
        JpEncoder::new(b'?', false).convert(units, true, None)
    })
}

// Whole strings do not need a persistent N-API object or a second call to end().
#[napi]
pub fn encode_jp<'env>(env: &'env Env, text: JsString) -> Result<BufferSlice<'env>> {
    crate::units::with_units(env, text, |units| {
        let mut encoder = JpEncoder::new(b'?', false);
        if let Some(width) = crate::blocks::period(units) {
            let mut bytes = encoder.convert(&units[..width], false, None);
            if encoder.mode == Mode::Ascii && encoder.high == 0 {
                crate::blocks::repeat_units(&mut bytes, units.len() / width);
            } else {
                bytes.extend(encoder.convert(&units[width..], true, None));
            }
            return crate::units::copy_buffer(env, bytes);
        }
        crate::units::copy_buffer(env, encoder.convert(units, true, None))
    })
}

#[derive(Default)]
enum Pending {
    #[default]
    Empty,
    Lead(u8),
    Escape,
    Introducer(u8),
}

#[napi]
#[derive(Default)]
pub struct JpDecoder {
    mode: Mode,
    pending: Pending,
    shifted: bool,
    fatal: bool,
    replacement: Option<Utf16String>,
    scratch: Vec<u16>,
}

impl JpDecoder {
    fn invalid(&self, out: &mut Vec<u16>) -> Option<()> {
        if self.fatal {
            return None;
        }
        out.extend_from_slice(self.replacement.as_deref().unwrap_or(&[0xfffd]));
        Some(())
    }

    fn accept(&mut self, byte: u8, out: &mut Vec<u16>, table: Option<&[u16]>) -> Option<()> {
        match std::mem::take(&mut self.pending) {
            Pending::Lead(lead) => {
                if byte == ESC {
                    self.pending = Pending::Escape;
                } else if let Some(unit) = mapped_unit(lead, byte, table) {
                    out.push(unit);
                    return Some(());
                }
                return self.invalid(out);
            }
            Pending::Escape if matches!(byte, b'(' | b'$') => {
                self.pending = Pending::Introducer(byte);
                return Some(());
            }
            Pending::Escape => {
                self.invalid(out)?;
                self.shifted = false;
            }
            Pending::Introducer(prefix) => {
                let next = match (prefix, byte) {
                    (b'(', b'B') => Some(Mode::Ascii),
                    (b'(', b'J') => Some(Mode::Roman),
                    (b'(', b'I') => Some(Mode::Katakana),
                    (b'$', b'@' | b'B') => Some(Mode::Jis),
                    _ => None,
                };
                if let Some(mode) = next {
                    self.mode = mode;
                    if self.shifted {
                        self.invalid(out)?;
                    }
                    self.shifted = true;
                    return Some(());
                }
                // An invalid escape consumes just ESC. Replay the two
                // following bytes in the previous character set.
                self.invalid(out)?;
                self.shifted = false;
                self.accept(prefix, out, table)?;
                return self.accept(byte, out, table);
            }
            Pending::Empty => {}
        }
        if byte == ESC {
            self.pending = Pending::Escape;
            return Some(());
        }
        self.shifted = false;
        match self.mode {
            Mode::Jis if (0x21..=0x7e).contains(&byte) => self.pending = Pending::Lead(byte),
            Mode::Katakana if (0x21..=0x5f).contains(&byte) => out.push(0xff40 + byte as u16),
            Mode::Roman if byte == b'\\' => out.push(0xa5),
            Mode::Roman if byte == b'~' => out.push(0x203e),
            Mode::Ascii | Mode::Roman if byte < 128 && !matches!(byte, 14 | 15) => {
                out.push(byte as u16)
            }
            _ => self.invalid(out)?,
        }
        Some(())
    }

    fn run(&mut self, mut input: &[u8], out: &mut Vec<u16>, table: Option<&[u16]>) -> Option<()> {
        while let Some((&byte, rest)) = input.split_first() {
            if matches!(self.pending, Pending::Empty) {
                if self.mode == Mode::Jis && (0x21..=0x7e).contains(&byte) {
                    if let Some((&trail, after)) = rest.split_first() {
                        if let Some(unit) = mapped_unit(byte, trail, table) {
                            out.push(unit);
                            self.shifted = false;
                            input = after;
                            continue;
                        }
                    }
                } else if self.mode == Mode::Ascii {
                    if let Some(block) = input.first_chunk::<8>() {
                        if block
                            .iter()
                            .all(|&b| b < 128 && !matches!(b, ESC | 14 | 15))
                        {
                            out.extend_from_slice(&block.map(u16::from));
                            self.shifted = false;
                            input = &input[8..];
                            continue;
                        }
                    }
                }
            }
            self.accept(byte, out, table)?;
            input = rest;
        }
        Some(())
    }

    fn flush(&mut self, out: &mut Vec<u16>) -> Option<()> {
        loop {
            match std::mem::take(&mut self.pending) {
                Pending::Empty => return Some(()),
                Pending::Introducer(lead) => {
                    self.invalid(out)?;
                    self.accept(lead, out, None)?;
                }
                _ => return self.invalid(out),
            }
        }
    }
}

// The portable decoder tracks the selected character set separately
// while it waits for a trail byte or an escape sequence.
#[napi(object, object_from_js = false)]
pub struct JpDecoderState {
    pub state: u32,
    pub output_state: u32,
    pub lead: u8,
    pub output: bool,
}

#[napi]
impl JpDecoder {
    #[napi]
    pub fn snapshot(&self) -> JpDecoderState {
        let output_state = self.mode as u32;
        let (state, lead) = match self.pending {
            Pending::Empty => (output_state, 0),
            Pending::Lead(byte) => (4, byte),
            Pending::Escape => (5, 0),
            Pending::Introducer(byte) => (6, byte),
        };
        JpDecoderState {
            state,
            output_state,
            lead,
            output: self.shifted,
        }
    }

    #[napi(constructor)]
    pub fn new(replacement: Utf16String, fatal: bool) -> Self {
        Self {
            replacement: Some(replacement),
            fatal,
            ..Self::default()
        }
    }

    #[napi]
    pub fn write<'env>(
        &mut self,
        env: &'env Env,
        input: &[u8],
        table: &[u16],
    ) -> Result<Option<JsString<'env>>> {
        let mut out = std::mem::take(&mut self.scratch);
        out.clear();
        out.reserve(input.len() + 2);
        if self.run(input, &mut out, Some(table)).is_none() {
            return Ok(None);
        }
        let result = env.create_string_utf16(&out).map(Some);
        if out.capacity() <= 8192 {
            self.scratch = out;
        }
        result
    }

    #[napi]
    pub fn end<'env>(
        &mut self,
        env: &'env Env,
    ) -> Result<Either3<JsString<'env>, Null, Undefined>> {
        let mut out = Vec::new();
        let empty = matches!(self.pending, Pending::Empty);
        let result = self.flush(&mut out);
        self.mode = Mode::Ascii;
        self.pending = Pending::Empty;
        self.shifted = false;
        if empty {
            return Ok(Either3::C(()));
        }
        if result.is_none() {
            return Ok(Either3::B(Null));
        }
        env.create_string_utf16(out).map(Either3::A)
    }
}

#[napi]
pub fn decode_jp<'env>(env: &'env Env, input: &[u8]) -> Result<JsString<'env>> {
    let mut decoder = JpDecoder::default();
    crate::units::with_scratch(input.len(), |out| {
        // Repeating an escape sequence is safe only when the decoder has
        // returned to its initial state, including the consecutive-shift flag.
        let width = crate::blocks::period(input).unwrap_or(input.len());
        decoder.run(&input[..width], out, None);
        if width < input.len() {
            if decoder.mode == Mode::Ascii
                && matches!(decoder.pending, Pending::Empty)
                && !decoder.shifted
            {
                crate::blocks::repeat_units(out, input.len() / width);
            } else {
                decoder.run(&input[width..], out, None);
            }
        }
        decoder.flush(out);
        env.create_string_utf16(out)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn switch_modes_and_return_to_ascii() {
        let units: Vec<u16> = "A¥‾ｶ日本".encode_utf16().collect();
        let mut encoder = JpEncoder::new(b'?', true);
        let mut bytes = Vec::new();
        for unit in &units {
            bytes.extend(encoder.convert(&[*unit], false, None));
        }
        bytes.extend(encoder.convert(&[], true, None));
        assert!(bytes.ends_with(b"\x1b(B"));
        let mut decoder = JpDecoder::new(String::from("?").into(), true);
        let mut result = Vec::new();
        for byte in bytes {
            decoder.accept(byte, &mut result, None).unwrap();
        }
        decoder.flush(&mut result).unwrap();
        assert_eq!(result, units);
    }

    #[test]
    fn invalid_escape_replays_trailing_ascii() {
        let mut decoder = JpDecoder::new(String::from("!").into(), false);
        let mut result = Vec::new();
        for &byte in b"\x1b(X\x1b$" {
            decoder.accept(byte, &mut result, None).unwrap();
        }
        decoder.flush(&mut result).unwrap();
        assert_eq!(String::from_utf16(&result).unwrap(), "!(X!$");
    }
}
