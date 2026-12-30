//! Table encoders for a string that V8 stores in one byte per unit.
//! ASCII is unchanged. Map 0x80..0xff without widening the input to UTF-16.
use super::{GB18030, TABLES};
use crate::units;
use napi::{check_status, sys, Env, Error, JsString, JsValue, Result, Unknown};
use napi_derive::napi;

#[napi]
pub fn encode_narrow(
    env: &Env,
    text: JsString,
    id: u32,
    #[napi(ts_arg_type = "ArrayBuffer")] storage: Unknown,
) -> Result<u32> {
    let id = id as usize;
    if id >= TABLES.len() {
        return Err(Error::from_reason("Invalid codec"));
    }
    let len = text.utf16_len()?;
    // Include room for the terminating NUL in the borrowed u16 storage.
    units::with_scratch(len / 2 + 1, |scratch| {
        let ptr = scratch.as_mut_ptr().cast::<u8>();
        let mut written = 0;
        // SAFETY: The caller checked the representation. The capacity
        // holds len + 1 bytes even for an odd number of characters.
        unsafe {
            check_status!(sys::napi_get_value_string_latin1(
                env.raw(),
                text.raw(),
                ptr.cast(),
                len + 1,
                &mut written
            ))?;
        }
        if written != len {
            return Err(Error::from_reason("Incomplete Latin-1 input"));
        }
        // SAFETY: The completed copy initialized exactly this byte prefix.
        let input = unsafe { std::slice::from_raw_parts(ptr, len) };
        units::with_output(env, storage, |space| {
            encode(input, space, id)
                .map(|n| n as u32)
                .ok_or_else(|| Error::from_reason("Invalid output size"))
        })
    })
}

// The string adapter can supply Latin-1 directly, including for short
// strings. Check the same worst-case capacity as the UTF-16 writer.
pub(super) fn encode(input: &[u8], space: &mut [u8], id: usize) -> Option<usize> {
    let width = match id {
        GB18030 => 4,
        super::UTF8 => 3,
        _ if id < TABLES.len() => 2,
        crate::singlebyte::FIRST_ID.. => {
            let out = space.get_mut(..input.len())?;
            crate::singlebyte::write_latin1(id, input, out)?;
            return Some(input.len());
        }
        _ => return None,
    };
    let out = space.get_mut(..input.len().checked_mul(width)?)?;
    if input.is_ascii() {
        out[..input.len()].copy_from_slice(input);
        return Some(input.len());
    }
    Some(match id {
        GB18030 => encode_gb(input, out),
        super::UTF8 => latin1_utf8(input, out),
        _ => encode_pairs(input, out, id),
    })
}

// Each non-ASCII byte has exactly two UTF-8 bytes. Use the same
// high-byte-first packing as a double-byte code page.
fn latin1_utf8(input: &[u8], out: &mut [u8]) -> usize {
    let mut pos = 0;
    #[cfg(all(target_arch = "aarch64", target_endian = "little"))]
    let input = {
        use std::arch::aarch64::*;
        let (groups, tail) = input.as_chunks::<8>();
        for group in groups {
            let dst = out[pos..].first_chunk_mut::<16>().unwrap();
            // SAFETY: Each group contains eight bytes. Even if they all
            // expand, the sixteen-byte store fits the checked destination.
            unsafe {
                let bytes = vmovl_u8(vld1_u8(group.as_ptr()));
                let wide = vcgtq_u16(bytes, vdupq_n_u16(127));
                let (indices, size) = crate::blocks::packing(wide);
                let first = vshlq_n_u16::<2>(vandq_u16(bytes, vdupq_n_u16(0xc0)));
                let second = vandq_u16(bytes, vdupq_n_u16(63));
                let pair = vorrq_u16(vdupq_n_u16(0xc080), vorrq_u16(first, second));
                let words = vbslq_u16(wide, pair, bytes);
                vst1q_u8(
                    dst.as_mut_ptr(),
                    vqtbl1q_u8(vreinterpretq_u8_u16(words), indices),
                );
                pos += size;
            }
        }
        tail
    };
    for &byte in input {
        if byte.is_ascii() {
            out[pos] = byte;
            pos += 1;
        } else {
            out[pos] = 0xc0 | (byte >> 6);
            out[pos + 1] = 0x80 | (byte & 63);
            pos += 2;
        }
    }
    pos
}

// Latin-1 maps to one, two or four bytes under GB18030. Write a
// four-byte window, advancing only by the length of the actual code.
fn encode_gb(input: &[u8], out: &mut [u8]) -> usize {
    static CODES: [([u8; 4], u8); 256] = {
        let table = TABLES[GB18030].encode;
        let mut rows = [([0; 4], 0); 256];
        let mut i = 0;
        while i < rows.len() {
            let lo = table[i * 2];
            let hi = table[i * 2 + 1];
            rows[i] = if hi != 0 {
                ([hi, lo, 0, 0], 2)
            } else if lo != 0 || i == 0 {
                ([lo, 0, 0, 0], 1)
            } else {
                (super::gb18030::encode(i as u32), 4)
            };
            i += 1;
        }
        rows
    };
    let mut pos = 0;
    for &v in input {
        let (bytes, len) = CODES[v as usize];
        out[pos..pos + 4].copy_from_slice(&bytes);
        pos += len as usize;
    }
    pos
}

fn encode_pairs(input: &[u8], out: &mut [u8], id: usize) -> usize {
    let map = TABLES[id].encode;
    #[cfg(all(target_arch = "aarch64", target_endian = "little"))]
    let (start, mut pos) = arm64::pairs(input, out, id);
    #[cfg(not(all(target_arch = "aarch64", target_endian = "little")))]
    let (start, mut pos) = (0, 0);
    for &v in &input[start..] {
        let code = super::lookup(map, u16::from(v));
        let value = if code == 0 && v != 0 {
            u16::from(b'?')
        } else {
            code
        };
        pos = super::write_code(out, pos, value);
    }
    pos
}

#[cfg(all(target_arch = "aarch64", target_endian = "little"))]
mod arm64 {
    use super::TABLES;
    use std::arch::aarch64::*;

    // Keep the low and high halves of the packed codes in separate
    // vectors. A zero high half denotes a one-byte mapping. These tables
    // are built from the codec definitions at compile time.
    static PAIRS: [([u8; 128], [u8; 128]); TABLES.len()] = {
        let mut rows = [([0; 128], [0; 128]); TABLES.len()];
        let mut t = 0;
        while t < TABLES.len() {
            let map = TABLES[t].encode;
            let mut i = 0;
            while i < 128 {
                let j = 2 * (128 + i);
                let (lo, hi) = (map[j], map[j + 1]);
                rows[t].0[i] = if lo == 0 && hi == 0 { b'?' } else { lo };
                rows[t].1[i] = hi;
                i += 1;
            }
            t += 1;
        }
        rows
    };

    pub(super) fn pairs(input: &[u8], out: &mut [u8], id: usize) -> (usize, usize) {
        let (low, high) = &PAIRS[id];
        let mut done = 0;
        let mut pos = 0;
        // SAFETY: Each pair of four-vector loads covers one 128-byte row.
        // Each iteration reads 16 bytes and stores two groups of at most
        // 16 bytes. The checks here keep both stores inside the output.
        unsafe {
            let lo1 = vld1q_u8_x4(low.as_ptr());
            let lo2 = vld1q_u8_x4(low.as_ptr().add(64));
            let hi1 = vld1q_u8_x4(high.as_ptr());
            let hi2 = vld1q_u8_x4(high.as_ptr().add(64));
            for src in input.as_chunks::<16>().0 {
                let dst = out[pos..].first_chunk_mut::<32>().unwrap();
                let x = vld1q_u8(src.as_ptr());
                let a = vsubq_u8(x, vdupq_n_u8(128));
                let b = vsubq_u8(x, vdupq_n_u8(192));
                let lo = vqtbx4q_u8(vqtbx4q_u8(x, lo1, a), lo2, b);
                let hi = vqtbx4q_u8(vqtbl4q_u8(hi1, a), hi2, b);
                let wide = vcgtq_u8(hi, vdupq_n_u8(0));
                let (sel0, n0) =
                    crate::blocks::packing(vreinterpretq_u16_u8(vzip1q_u8(wide, wide)));
                let (sel1, n1) =
                    crate::blocks::packing(vreinterpretq_u16_u8(vzip2q_u8(wide, wide)));
                let d0 = vqtbl1q_u8(vzip1q_u8(lo, hi), sel0);
                let d1 = vqtbl1q_u8(vzip2q_u8(lo, hi), sel1);
                vst1q_u8(dst.as_mut_ptr(), d0);
                vst1q_u8(dst.as_mut_ptr().add(n0), d1);
                pos += n0 + n1;
                done += 16;
            }
        }
        (done, pos)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_latin1_widths_and_tails_match_utf8() {
        let mut data = [0u8; 31];
        for mask in 0..=u16::MAX {
            for (i, byte) in data.iter_mut().enumerate() {
                let high = (mask >> (i % 16)) as u8 & 1;
                *byte = (i as u8 * 3).wrapping_add(mask as u8) & 127 | (high << 7);
            }
            let n = 16 + usize::from(mask % 16);
            let input = &data[..n];
            let expected: String = input.iter().copied().map(char::from).collect();
            let mut bytes = [0x71; 96];
            let len = encode(input, &mut bytes[..3 * n], super::super::UTF8).unwrap();
            assert_eq!(&bytes[..len], expected.as_bytes());
            assert_eq!(bytes[3 * n], 0x71);
        }
    }

    #[test]
    fn every_low_byte_in_every_vector_lane_and_tail() {
        let mut input = std::array::from_fn::<u8, 272, _>(|i| i as u8);
        for id in 0..TABLES.len() {
            for n in 256..272 {
                let mut out = [0; 4 * 272];
                let mut reference = [0; 4 * 272];
                let units = input.map(u16::from);
                let expected = super::super::encode(&units[..n], id, false, b'?', &mut reference);
                let actual = if id == GB18030 {
                    encode_gb(&input[..n], &mut out[..4 * n])
                } else {
                    encode_pairs(&input[..n], &mut out[..2 * n], id)
                };
                assert_eq!(actual, expected);
                assert_eq!(out[..actual], reference[..expected]);
                assert!(out[actual..].iter().all(|x| *x == 0));
                input.rotate_left(1);
            }
        }
    }
}
