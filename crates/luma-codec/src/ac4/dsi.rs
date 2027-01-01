//! Parse the dac4 payload. TS 103 190-1 E.4 and TS 103 190-2 E.6–E.12.

use super::{Program, language_length, program, sample_rate, skip_bytes};
use crate::{CodecError, bitstream::BitReader};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ac4Dsi {
    pub ac4_dsi_version: u8,
    pub bitstream_version: u8,
    pub fs_index: u8,
    pub frame_rate_index: u8,
    pub sample_rate: u32,
    pub program: Option<Program>,
    pub bitrate: Option<Bitrate>,
    pub presentations: Vec<Presentation>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Bitrate {
    pub mode: u8,
    pub bits_per_second: u32,
    pub precision: u32,
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Presentation {
    pub version: u8,
    pub bytes: usize,
    /// Unknown presentation versions are length-delimited and have no parsed config.
    pub config: Option<u8>,
    pub id: Option<u16>,
    pub md_compat: Option<u8>,
    pub channel_mode: Option<u8>,
    /// A differing channel-coded core, mapped to the main mode numbering (E.14).
    pub core_channel_mode: Option<u8>,
    pub channel_mask: Option<u32>,
    pub group_count: u8,
    pub ajoc: bool,
    pub contains_objects: bool,
    pub pre_virtualized: bool,
    pub immersive_audio: Option<bool>,
    pub bitrate: Option<Bitrate>,
}

impl Presentation {
    /// The full presentation, never a substitute core or object bed.
    /// The decoder configures playback independently from the actual TOC.
    pub fn channel_count(&self) -> Option<u16> {
        if self.ajoc || self.contains_objects {
            return None;
        }
        super::channel_count(self.channel_mode?)
    }
}

pub fn parse(data: &[u8]) -> Result<Ac4Dsi, CodecError> {
    let mut bits = BitReader::new(data);
    let ac4_dsi_version = bits.read_u32(3)? as u8;
    if ac4_dsi_version > 1 {
        return Err(CodecError::UnsupportedFeature(
            format!("AC-4 DSI version {ac4_dsi_version}").into(),
        ));
    }
    let bitstream_version = bits.read_u32(7)? as u8;
    let fs_index = bits.read_u32(1)? as u8;
    let frame_rate_index = bits.read_u32(4)? as u8;
    let sample_rate = sample_rate(fs_index, frame_rate_index)?;
    let count = bits.read_u32(9)?;
    let program = if ac4_dsi_version == 1 && bitstream_version > 1 {
        program(&mut bits)?
    } else {
        None
    };
    let bitrate = if ac4_dsi_version == 1 {
        let value = read_bitrate(&mut bits)?;
        bits.align()?;
        Some(value)
    } else {
        None
    };
    let mut presentations = Vec::new();
    for _ in 0..count {
        let mut presentation = Presentation::default();
        if ac4_dsi_version == 0 {
            let start = bits.position();
            let single = bits.read_bool()?;
            let config = bits.read_u32(5)? as u8;
            presentation.version = bits.read_u32(5)? as u8;
            read_presentation(&mut bits, &mut presentation, config, single, false)?;
            presentation.bytes = (bits.position() - start) / 8;
        } else {
            presentation.version = bits.read_u32(8)? as u8;
            let mut size = bits.read_u32(8)?;
            if size == 255 {
                size += bits.read_u32(16)?;
            }
            presentation.bytes = size as usize;
            let start = bits.position() / 8;
            skip_bytes(&mut bits, size)?;
            // Limit the inner reader so a faulty length cannot borrow bits from
            // the next presentation. Unknown versions use the outer skip area.
            // Dolby AC-4 Online Delivery Kit: immersive stereo (version 2)
            // uses the same DSI syntax as version 1.
            if presentation.version <= 2 {
                let mut section = BitReader::new(&data[start..bits.position() / 8]);
                let config = section.read_u32(5)? as u8;
                read_presentation(&mut section, &mut presentation, config, config == 31, true)?;
            }
        }
        presentations.push(presentation);
    }
    // The DSI occupies the entire dac4 payload (Part 2 E.5). Its extension
    // areas are already accounted for by each presentation's byte count.
    if bits.remaining() != 0 {
        return Err(CodecError::InvalidData("trailing bytes in AC-4 DSI"));
    }
    Ok(Ac4Dsi {
        ac4_dsi_version,
        bitstream_version,
        fs_index,
        frame_rate_index,
        sample_rate,
        program,
        bitrate,
        presentations,
    })
}

fn read_bitrate(bits: &mut BitReader<'_>) -> Result<Bitrate, CodecError> {
    Ok(Bitrate {
        mode: bits.read_u32(2)? as u8,
        bits_per_second: bits.read_u32(32)?,
        precision: bits.read_u32(32)?,
    })
}

fn read_presentation(
    bits: &mut BitReader<'_>,
    pres: &mut Presentation,
    config: u8,
    single: bool,
    dsi_v1: bool,
) -> Result<(), CodecError> {
    pres.config = Some(config);
    let v1 = dsi_v1 && matches!(pres.version, 1 | 2);
    let mut add_emdf = config == 6;
    if !add_emdf {
        pres.md_compat = Some(bits.read_u32(3)? as u8);
        if bits.read_bool()? {
            pres.id = Some(bits.read_u32(5)? as u16);
        }
        bits.skip(if v1 { 4 } else { 2 })?; // frame rate multiplier and optional fraction
        bits.skip(5 + 10)?; // EMDF version and key id
        if dsi_v1 && (!v1 || bits.read_bool()?) {
            if v1 {
                let mode = bits.read_u32(5)? as u8;
                pres.channel_mode = Some(mode);
                if (11..=14).contains(&mode) {
                    bits.skip(3)?; // back channels and top channel pairs
                }
            }
            bits.skip(6)?;
            pres.channel_mask = Some(bits.read_u32(18)?);
        }
        if v1 {
            if bits.read_bool()? && bits.read_bool()? {
                pres.core_channel_mode = Some(3 + bits.read_u32(2)? as u8);
            }
            if bits.read_bool()? {
                bits.skip(1)?; // presentation enabled
                let filter_bytes = bits.read_u32(8)?;
                skip_bytes(bits, filter_bytes)?;
            }
        }
        pres.group_count = if single {
            1
        } else {
            bits.skip(1)?; // multi_pid (v1) or hsf_ext (v0)
            match config {
                0..=2 => 2,
                3..=4 => 3,
                5 if v1 => bits.read_u32(3)? as u8 + 2,
                5 => 1,
                _ => {
                    let skip = bits.read_u32(7)?;
                    skip_bytes(bits, skip)?;
                    0
                }
            }
        };
        for _ in 0..pres.group_count {
            if v1 {
                read_group(bits, pres)?;
            } else {
                let mode = bits.read_u32(5)? as u8;
                if single {
                    pres.channel_mode = Some(mode);
                }
                skip_stream_rate(bits)?;
                if (7..=10).contains(&mode) {
                    bits.skip(1)?;
                }
            }
            if bits.read_bool()? {
                bits.skip(3)?; // content classifier
                if bits.read_bool()? {
                    let tag_bytes = language_length(bits)?;
                    skip_bytes(bits, tag_bytes)?;
                }
            }
        }
        pres.pre_virtualized = bits.read_bool()?;
        add_emdf = bits.read_bool()?;
    }
    if add_emdf {
        let count = bits.read_u32(7)?;
        bits.skip(count as usize * 15)?;
    }
    if v1 {
        if bits.read_bool()? {
            pres.bitrate = Some(read_bitrate(bits)?);
        }
        if bits.read_bool()? {
            bits.align()?;
            let length = bits.read_u32(16)?;
            skip_bytes(bits, length)?;
            let targets = bits.read_u32(5)?;
            bits.skip(targets as usize * 11)?;
        }
    }
    bits.align()?;
    if v1 && bits.remaining() >= 8 {
        bits.skip(1)?; // dialogue enhancement
        pres.immersive_audio = Some(bits.read_bool()?);
        bits.skip(4)?;
        if bits.read_bool()? {
            pres.id = Some(bits.read_u32(9)? as u16);
        } else {
            bits.skip(1)?;
        }
    }
    Ok(())
}

fn skip_stream_rate(bits: &mut BitReader<'_>) -> Result<(), CodecError> {
    bits.skip(2)?;
    if bits.read_bool()? {
        bits.skip(5)?;
    }
    Ok(())
}

fn read_group(bits: &mut BitReader<'_>, pres: &mut Presentation) -> Result<(), CodecError> {
    bits.skip(2)?; // substreams present, high sample frequency extension
    let channel_coded = bits.read_bool()?;
    let count = bits.read_u32(8)?;
    for _ in 0..count {
        skip_stream_rate(bits)?;
        if channel_coded {
            bits.skip(24)?; // reserved and substream channel mask
        } else {
            pres.contains_objects = true;
            if bits.read_bool()? {
                pres.ajoc = true;
                if !bits.read_bool()? {
                    bits.skip(4)?; // dynamic downmix object count
                }
                bits.skip(6)?; // upmix object count
            }
            bits.skip(4)?; // bed, dynamic and ISF flags, reserved
        }
    }
    Ok(())
}
