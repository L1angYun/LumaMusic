//! ETSI TS 102 114 E.2.2.3 and TS 103 491 B.2.2.3.
use crate::{CodecError, bitstream::BitReader};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DtsDsi {
    Dts(Ddts),
    Uhd(Udts),
}

impl DtsDsi {
    pub fn sample_rate(&self) -> u32 {
        match self {
            Self::Dts(d) => d.sample_rate,
            Self::Uhd(d) => d.sample_rate,
        }
    }

    /// Samples at the coded sample rate, not necessarily the MP4 time scale.
    pub fn duration_samples(&self) -> u32 {
        match self {
            Self::Dts(d) => d.duration_samples,
            Self::Uhd(d) => d.duration_samples,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ddts {
    pub sample_rate: u32,
    pub max_bitrate: u32,
    pub avg_bitrate: u32,
    pub pcm_sample_depth: u8,
    pub frame_duration_code: u8,
    pub duration_samples: u32,
    pub stream_construction: u8,
    pub core_lfe_present: bool,
    pub core_layout: u8,
    pub core_size: u16,
    pub stereo_downmix: bool,
    pub representation_type: u8,
    pub channel_layout: u16,
    pub multi_asset: bool,
    pub lbr_duration_mod: bool,
    pub reserved_box_present: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Udts {
    pub decoder_profile_code: u8,
    pub decoder_profile: u8,
    pub frame_duration_code: u8,
    pub max_payload_code: u8,
    pub max_payload_bytes: u32,
    pub num_presentations: u8,
    pub channel_mask: u32,
    pub base_sample_rate: u32,
    pub sample_rate_mod: u8,
    pub sample_rate: u32,
    pub duration_samples: u32,
    pub representation_type: u8,
    pub stream_index: u8,
    pub expansion_box_present: bool,
    pub presentation_ids: Vec<Option<[u8; 16]>>,
}

/// Parse a configuration **payload**, excluding its MP4 box header.
/// `dtsx` is normally the sample entry containing `udts`. Accept the same
/// configuration under that name as well, never as a whole AudioSampleEntry.
pub fn parse(fourcc: [u8; 4], data: &[u8]) -> Result<DtsDsi, CodecError> {
    let mut r = BitReader::new(data);
    let config = match &fourcc {
        b"ddts" => DtsDsi::Dts(ddts(&mut r)?),
        b"udts" | b"dtsx" | b"dtsy" => DtsDsi::Uhd(udts(&mut r)?),
        _ => return Err(CodecError::UnsupportedFormat),
    };
    let has_extensions = match &config {
        DtsDsi::Dts(d) => d.reserved_box_present,
        DtsDsi::Uhd(d) => d.expansion_box_present,
    };
    if has_extensions {
        let extensions = &data[r.position() / 8..];
        if extensions.is_empty() {
            return Err(CodecError::NeedMoreData);
        }
        crate::container::validate_extensions(extensions)?;
    } else if r.remaining() != 0 {
        return Err(CodecError::InvalidData("unexpected DTS configuration tail"));
    }
    Ok(config)
}

fn ddts(r: &mut BitReader<'_>) -> Result<Ddts, CodecError> {
    let sample_rate = r.read_u32(32)?;
    let max_bitrate = r.read_u32(32)?;
    let avg_bitrate = r.read_u32(32)?;
    let pcm_sample_depth = r.read_u32(8)? as u8;
    if !(1_000..=768_000).contains(&sample_rate) || !matches!(pcm_sample_depth, 16 | 24) {
        return Err(CodecError::InvalidData("invalid ddts rate or sample depth"));
    }
    let frame_duration_code = r.read_u32(2)? as u8;
    let stream_construction = r.read_u32(5)? as u8;
    let core_lfe_present = r.read_bool()?;
    let core_layout = r.read_u32(6)? as u8;
    let core_size = r.read_u32(14)? as u16;
    let stereo_downmix = r.read_bool()?;
    let representation_type = r.read_u32(3)? as u8;
    let channel_layout = r.read_u32(16)? as u16;
    let multi_asset = r.read_bool()?;
    let lbr_duration_mod = r.read_bool()?;
    let reserved_box_present = r.read_bool()?;
    if r.read_u32(5)? != 0 || stream_construction > 21 {
        return Err(CodecError::InvalidData("reserved ddts field"));
    }
    // LBR at 1/3 or 2/3 bandwidth increases the duration by 50%.
    let duration_samples = (if lbr_duration_mod { 768 } else { 512 }) << frame_duration_code;
    Ok(Ddts {
        sample_rate,
        max_bitrate,
        avg_bitrate,
        pcm_sample_depth,
        frame_duration_code,
        duration_samples,
        stream_construction,
        core_lfe_present,
        core_layout,
        core_size,
        stereo_downmix,
        representation_type,
        channel_layout,
        multi_asset,
        lbr_duration_mod,
        reserved_box_present,
    })
}

fn udts(r: &mut BitReader<'_>) -> Result<Udts, CodecError> {
    let decoder_profile_code = r.read_u32(6)? as u8;
    let frame_duration_code = r.read_u32(2)? as u8;
    let max_payload_code = r.read_u32(3)? as u8;
    if max_payload_code == 7 {
        return Err(CodecError::InvalidData("reserved udts maximum payload"));
    }
    let num_presentations = r.read_u32(5)? as u8 + 1;
    let channel_mask = r.read_u32(32)?;
    let base_sample_rate = if r.read_bool()? { 48_000 } else { 44_100 };
    let sample_rate_mod = r.read_u32(2)? as u8;
    let representation_type = r.read_u32(3)? as u8;
    // TS 103 491 B.2.2.3.2, table B-8: binaural presentations use
    // left/right only. Higher types do not signal a speaker layout.
    if (representation_type == 3 && channel_mask != 6)
        || (representation_type > 3 && channel_mask != 0)
    {
        return Err(CodecError::InvalidData("inconsistent udts channel mask"));
    }
    let stream_index = r.read_u32(3)? as u8;
    let expansion_box_present = r.read_bool()?;
    let flags = r.read_u32(u32::from(num_presentations))?;
    r.align()?;
    // The flags are packed first, then the tags in presentation order.
    let mut presentation_ids = Vec::with_capacity(usize::from(num_presentations));
    for bit in (0..num_presentations).rev() {
        let tag = if flags & (1 << bit) != 0 {
            let mut id = [0; 16];
            for byte in &mut id {
                *byte = r.read_u32(8)? as u8;
            }
            Some(id)
        } else {
            None
        };
        presentation_ids.push(tag);
    }
    Ok(Udts {
        decoder_profile_code,
        decoder_profile: decoder_profile_code + 2,
        frame_duration_code,
        max_payload_code,
        max_payload_bytes: 2048 << max_payload_code,
        num_presentations,
        channel_mask,
        base_sample_rate,
        sample_rate_mod,
        sample_rate: base_sample_rate << sample_rate_mod,
        duration_samples: 512 << (frame_duration_code + sample_rate_mod),
        representation_type,
        stream_index,
        expansion_box_present,
        presentation_ids,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn udts_profile_codes_decode_to_spec_profiles() {
        let cases = [
            ([0x01, 0x20, 0, 0, 0, 0x3f, 0x80, 0], 0, 2),
            ([0x05, 0x20, 0, 0, 0, 0x3f, 0x80, 0], 1, 3),
            ([0x09, 0x20, 0, 0, 0, 0x3f, 0x80, 0], 2, 4),
            ([0x0d, 0x20, 0, 0, 0, 0x3f, 0x80, 0], 3, 5),
        ];
        for (data, code, profile) in cases {
            for name in [*b"udts", *b"dtsx", *b"dtsy"] {
                let DtsDsi::Uhd(parsed) = parse(name, &data).unwrap() else {
                    panic!("expected a UHD DSI");
                };
                assert_eq!(
                    (parsed.decoder_profile_code, parsed.decoder_profile),
                    (code, profile)
                );
            }
        }
    }
}
