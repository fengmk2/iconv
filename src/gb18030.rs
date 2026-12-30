//! Four-byte GB18030 mappings. The ordinary one- and two-byte tables
//! always take precedence. Only unassigned characters reach this encoder.
use super::{GB_DECODE_OFFSETS, GB_DECODE_PAGES, GB_ENCODE_OFFSETS, GB_ENCODE_PAGES};

const BMP_END: u32 = 39_420;
const SUPPLEMENTARY: u32 = 189_000;

#[inline]
const fn bmp_pointer(unit: u16) -> u32 {
    let page = GB_ENCODE_PAGES[unit as usize >> 4] as usize;
    (unit - GB_ENCODE_OFFSETS[page][unit as usize & 15]) as u32
}

#[inline]
fn bmp_unit(pointer: u32) -> u16 {
    let page = GB_DECODE_PAGES[pointer as usize >> 4] as usize;
    pointer as u16 + GB_DECODE_OFFSETS[page][pointer as usize & 15]
}

#[inline]
const fn bytes(p: u32) -> [u8; 4] {
    [
        0x81 + (p / 12600) as u8,
        0x30 + (p / 1260 % 10) as u8,
        0x81 + (p / 10 % 126) as u8,
        0x30 + (p % 10) as u8,
    ]
}

#[inline]
pub(super) const fn encode(cp: u32) -> [u8; 4] {
    bytes(if cp >= 0x10000 {
        SUPPLEMENTARY + cp - 0x10000
    } else {
        bmp_pointer(cp as u16)
    })
}

// The first four table entries are zero. NUL, U+E5E5 and unmatched
// surrogates still need the ordinary encoder. For homogeneous input
// we can compute four independent pointers at once.
#[inline]
pub(super) fn encode_group(block: &[u16; 8], out: &mut [u8; 16]) -> Option<usize> {
    let pairs = block.as_chunks::<2>().0.first_chunk::<4>().unwrap();
    if pairs
        .iter()
        .all(|[hi, lo]| hi & 0xfc00 == 0xd800 && lo & 0xfc00 == 0xdc00)
    {
        let packed = pairs.map(|[hi, lo]| {
            bytes(SUPPLEMENTARY + (u32::from(hi & 1023) << 10) + u32::from(lo & 1023))
        });
        out.copy_from_slice(packed.as_flattened());
        return Some(8);
    }
    let units = block.first_chunk::<4>().unwrap();
    if units
        .iter()
        .all(|&u| u >= 128 && u & 0xf800 != 0xd800 && u != 0xe5e5)
    {
        let packed = units.map(|u| bytes(bmp_pointer(u)));
        out.copy_from_slice(packed.as_flattened());
        return Some(4);
    }
    None
}

#[inline]
fn valid([a, b, c, d]: [u8; 4]) -> bool {
    (a.wrapping_sub(0x81) < 126)
        & b.is_ascii_digit()
        & (c.wrapping_sub(0x81) < 126)
        & d.is_ascii_digit()
}

#[inline]
fn pointer([a, b, c, d]: [u8; 4]) -> u32 {
    u32::from(a - 0x81) * 12600
        + u32::from(b - 0x30) * 1260
        + u32::from(c - 0x81) * 10
        + u32::from(d - 0x30)
}

#[inline]
pub(super) fn scalar(p: u32) -> Option<u32> {
    match p {
        0..BMP_END => Some(u32::from(bmp_unit(p))),
        SUPPLEMENTARY..=1_237_575 => Some(0x10000 + p - SUPPLEMENTARY),
        _ => None,
    }
}

#[inline]
pub(super) fn decode(bytes: [u8; 4]) -> Option<u32> {
    scalar(pointer(bytes))
}

#[inline]
fn surrogates(value: u32) -> [u16; 2] {
    [
        0xd800 | (value >> 10) as u16,
        0xdc00 | (value & 1023) as u16,
    ]
}

// Commit only complete groups of four BMP or four supplementary
// characters. Leave the first mixed or malformed group untouched so
// that the caller can report the exact error or carry a partial input.
#[inline(never)]
fn decode_groups(input: &[u8], out: &mut Vec<u16>) -> usize {
    let mut consumed = 0;
    for block in input.as_chunks::<16>().0 {
        let chars = block.as_chunks::<4>().0.first_chunk::<4>().unwrap();
        if !chars.iter().copied().all(valid) {
            break;
        }
        let ptrs = chars.map(pointer);
        if ptrs.iter().copied().max().unwrap() < BMP_END {
            out.extend_from_slice(&ptrs.map(bmp_unit));
        } else if ptrs
            .iter()
            .map(|p| p.wrapping_sub(SUPPLEMENTARY))
            .max()
            .unwrap()
            < 0x100000
        {
            let units = ptrs.map(|p| surrogates(p - SUPPLEMENTARY));
            out.extend_from_slice(units.as_flattened());
        } else {
            break;
        }
        consumed += 16;
    }
    consumed
}

// Return zero for a different encoding width, or an error for a
// well-formed four-byte code in a reserved range.
#[inline]
pub(super) fn decode_prefix(input: &[u8], out: &mut Vec<u16>) -> Option<usize> {
    let Some(&first) = input.first_chunk::<4>() else {
        return Some(0);
    };
    if !valid(first) {
        return Some(0);
    }
    // Probe digit positions before attempting a run. Each group
    // independently checks all sixteen bytes before it commits.
    if let Some(bytes) = input.first_chunk::<16>() {
        if bytes[5].is_ascii_digit() & bytes[9].is_ascii_digit() & bytes[13].is_ascii_digit() {
            let n = decode_groups(input, out);
            if n != 0 {
                return Some(n);
            }
        }
    }
    let cp = decode(first)?;
    if cp < 0x10000 {
        out.push(cp as u16);
    } else {
        out.extend_from_slice(&surrogates(cp - 0x10000));
    }
    Some(4)
}

#[cfg(test)]
mod tests {
    use super::super::GB_RANGES;
    use super::*;

    #[test]
    fn offsets_match_every_range_entry() {
        for cp in 128..=0xffffu32 {
            let index = GB_RANGES.partition_point(|&(start, _)| start <= cp) - 1;
            let (start, p) = GB_RANGES[index];
            let expected = if cp == 0xe7c7 { 7457 } else { p + cp - start };
            assert_eq!(bmp_pointer(cp as u16), expected);
        }
        for p in 0..BMP_END {
            let index = GB_RANGES.partition_point(|&(_, start)| start <= p) - 1;
            let (cp, start) = GB_RANGES[index];
            let expected = if p == 7457 { 0xe7c7 } else { cp + p - start };
            assert_eq!(scalar(p), Some(expected));
        }
    }

    #[test]
    fn invalid_or_mixed_groups_leave_no_partial_output() {
        let first = [0, 7457, 128, BMP_END - 1].map(bytes);
        let second = [SUPPLEMENTARY, SUPPLEMENTARY + 1, 1_000_000, 1_237_575].map(bytes);
        let mut input = [first.as_flattened(), second.as_flattened()].concat();
        let mut expected = Vec::new();
        assert_eq!(decode_groups(&input, &mut expected), 32);
        assert_eq!(expected.len(), 12);
        for (lane, original) in second.iter().enumerate() {
            let start = 16 + lane * 4;
            for invalid in [
                bytes(0),
                bytes(BMP_END),
                bytes(SUPPLEMENTARY - 1),
                bytes(1_237_576),
                [0x80, 0x31, 0x81, 0x32],
                [0x81, 0x3a, 0x81, 0x32],
                [0xfe, 0x31, 0xff, 0x32],
                [0xfe, 0x31, 0x81, 0x2f],
            ] {
                input[start..start + 4].copy_from_slice(&invalid);
                let mut out = Vec::new();
                assert_eq!(decode_groups(&input, &mut out), 16);
                assert_eq!(out, expected[..4]);
            }
            input[start..start + 4].copy_from_slice(original);
        }
    }
}
