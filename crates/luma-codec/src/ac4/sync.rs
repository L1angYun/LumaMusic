//! AC-4 sync frame transport, TS 103 190-1 Annex G.

use crate::{CodecError, crc::ac4_crc16};

fn bounds(data: &[u8]) -> Result<(usize, usize, bool), CodecError> {
    let [0xac, kind @ (0x40 | 0x41), hi, lo, rest @ ..] = data else {
        return Err(if data.len() < 4 {
            CodecError::NeedMoreData
        } else {
            CodecError::InvalidSync
        });
    };
    let size = u16::from_be_bytes([*hi, *lo]);
    let (start, size) = if size == 0xffff {
        let [a, b, c, ..] = rest else {
            return Err(CodecError::NeedMoreData);
        };
        (7, u32::from_be_bytes([0, *a, *b, *c]) as usize)
    } else {
        (4, usize::from(size))
    };
    // A 24-bit size plus the 7-byte header and optional CRC fits in usize.
    Ok((start, start + size, *kind == 0x41))
}

/// Return the raw frame and the number of transport bytes consumed, including any CRC.
pub fn parse(data: &[u8]) -> Result<(&[u8], usize), CodecError> {
    let (start, end, crc) = bounds(data)?;
    if start == end {
        return Err(CodecError::InvalidData("empty AC-4 sync frame"));
    }
    let total = end + if crc { 2 } else { 0 };
    let frame = data.get(..total).ok_or(CodecError::NeedMoreData)?;
    // Annex G.4.2 specifies a zero residual over size, raw frame and transmitted CRC.
    if crc && ac4_crc16(&frame[2..]) != 0 {
        return Err(CodecError::ChecksumMismatch);
    }
    Ok((&frame[start..end], total))
}

/// MP4 usually contains a raw frame. Only interpret a coincidental sync pattern as
/// a transport header if the entire sample size also agrees with that header.
pub fn sample_payload(data: &[u8]) -> Result<&[u8], CodecError> {
    if let Ok((_, end, crc)) = bounds(data)
        && end + if crc { 2 } else { 0 } == data.len()
    {
        return parse(data).map(|(raw, _)| raw);
    }
    Ok(data)
}
