//! AC-4 transport, configuration and channel-based decoding (ETSI TS 103 190-1/-2).

mod acpl;
mod asf;
mod aspx;
mod compand;
mod decoder;
mod downmix;
mod fs;
mod huffman;
mod imdct;
mod qmf;
mod resample;
mod sap;
mod selection;
mod swb;
mod tables;
pub use decoder::Ac4Decoder;
pub mod dsi;
pub mod sync;
pub mod toc;

#[cfg(test)]
mod synthetic;
#[cfg(test)]
mod tests;

use crate::{CodecError, bitstream::BitReader};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Program {
    pub id: u16,
    pub uuid: Option<[u8; 16]>,
}

fn program(bits: &mut BitReader<'_>) -> Result<Option<Program>, CodecError> {
    if !bits.read_bool()? {
        return Ok(None);
    }
    let id = bits.read_u32(16)? as u16;
    let uuid = if bits.read_bool()? {
        let mut bytes = [0; 16];
        for byte in &mut bytes {
            *byte = bits.read_u32(8)? as u8;
        }
        Some(bytes)
    } else {
        None
    };
    Ok(Some(Program { id, uuid }))
}

// Channel modes shared by the presentation DSI and the channel-coded TOC.
// The latter has already resolved the two IMS escape codewords.
fn channel_count(mode: u8) -> Option<u16> {
    [1, 2, 3, 5, 6].get(usize::from(mode)).copied()
}

fn sample_rate(fs_index: u8, frame_rate_index: u8) -> Result<u32, CodecError> {
    match (fs_index, frame_rate_index) {
        (0, 13) => Ok(44_100),
        (1, 0..=13) => Ok(48_000),
        _ => Err(CodecError::UnsupportedFeature(
            format!("AC-4 reserved frame rate index {frame_rate_index} for fs_index {fs_index}")
                .into(),
        )),
    }
}

fn skip_bytes(bits: &mut BitReader<'_>, count: u32) -> Result<(), CodecError> {
    bits.skip(
        (count as usize)
            .checked_mul(8)
            .ok_or(CodecError::InvalidData("AC-4 byte count overflow"))?,
    )
}

// Part 1 §4.3.3.8.6 applies to both DSI and complete TOC language tags.
// Serialized TOC tags use fixed two-byte fragments without a length field.
fn language_length(bits: &mut BitReader<'_>) -> Result<u32, CodecError> {
    match bits.read_u32(6)? {
        n @ 2..=42 => Ok(n),
        _ => Err(CodecError::InvalidData("reserved AC-4 language tag length")),
    }
}
