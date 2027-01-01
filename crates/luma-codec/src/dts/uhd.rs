//! DTS-UHD frame table of contents (ETSI TS 103 491 §6.4). Probes can
//! stop after navigation. Playback borrows the bounded ACE audio chunk.
use super::sync::clock_rate;
use crate::{CodecError, bitstream::BitReader, crc::crc16_ccitt};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct UhdHeader {
    pub sync_frame: bool,
    pub ftoc_size: usize,
    pub frame_size: Option<usize>,
    pub sample_rate: Option<u32>,
    pub duration_samples: Option<u32>,
    pub version: Option<(u8, u8)>,
    pub full_channel_mix: Option<bool>,
    pub audio_chunks: Option<u8>,
    pub metadata_chunks: Option<u8>,
}

#[derive(Clone)]
pub(super) struct State {
    version: (u8, u8),
    full: bool,
    rate: u32,
    duration: u32,
    presentations: usize,
    explicit_lists: [u8; 32],
    chunk_ids: [Option<u8>; 256],
    metadata_bytes: usize,
}

// Prefixes 0, 10, 110 and 111 select successive, disjoint ranges (§5.2.3.1).
fn variable(r: &mut BitReader<'_>, widths: [u32; 4]) -> Result<u32, CodecError> {
    let mut base = 0u32;
    for &width in &widths[..3] {
        if !r.read_bool()? {
            return Ok(base + r.read_u32(width)?);
        }
        base += 1 << width;
    }
    base.checked_add(r.read_u32(widths[3])?)
        .ok_or(CodecError::InvalidData("DTS-UHD variable field overflow"))
}

fn chunk_code(r: &mut BitReader<'_>) -> Result<u8, CodecError> {
    variable(r, [2, 4, 6, 8])?
        .try_into()
        .map_err(|_| CodecError::InvalidData("DTS-UHD chunk code exceeds 255"))
}

fn stream_params(r: &mut BitReader<'_>) -> Result<State, CodecError> {
    let full = r.read_bool()?;
    let version = if full {
        (2, 0)
    } else {
        let width = if r.read_bool()? { 3 } else { 6 };
        (r.read_u32(width)? as u8 + 2, r.read_u32(width)? as u8)
    };
    let base = match r.read_u32(2)? {
        0 => 512,
        1 => 480,
        2 => 384,
        _ => return Err(CodecError::InvalidData("reserved DTS-UHD duration")),
    };
    let ticks = base * (r.read_u32(3)? + 1);
    let clock = clock_rate(r.read_u32(2)?)?;
    if r.read_bool()? {
        r.skip(36)?; // Optional time code.
    }
    let multiplier = 1 << r.read_u32(2)?;
    let presentations = if full {
        1
    } else {
        r.skip(2)?; // reserved and interactivity flags
        variable(r, [0, 2, 4, 5])? as usize + 1
    };
    if presentations > 32 {
        return Err(CodecError::InvalidData("too many DTS-UHD presentations"));
    }
    Ok(State {
        version,
        full,
        rate: clock * multiplier,
        duration: ticks * multiplier,
        presentations,
        explicit_lists: [0; 32],
        chunk_ids: [None; 256],
        metadata_bytes: 0,
    })
}

// Only the count of explicit object lists is needed to traverse the next
// non-sync header. No per-object or per-presentation allocation.
fn presentations(r: &mut BitReader<'_>, state: &mut State, sync: bool) -> Result<(), CodecError> {
    if state.full {
        return Ok(());
    }
    for (i, lists) in state.explicit_lists[..state.presentations]
        .iter_mut()
        .enumerate()
    {
        if sync && r.read_bool()? {
            let dependencies = r.read_u32(i as u32)?;
            *lists = r.read_u32(dependencies.count_ones())?.count_ones() as u8;
        }
        for _ in 0..*lists {
            if sync || r.read_bool()? {
                variable(r, [4, 8, 16, 32])?;
            }
        }
    }
    Ok(())
}

fn navigation(
    r: &mut BitReader<'_>,
    state: &mut State,
    sync: bool,
) -> Result<(u8, u8, usize), CodecError> {
    let num_metadata = if state.full {
        u8::from(sync)
    } else {
        chunk_code(r)?
    };
    // At most 255 chunks per type. Even the widest of these variable
    // lengths (16 data bits plus the prefix bias) fits the sum in 32 bits.
    let mut bytes = 0;
    for _ in 0..num_metadata {
        bytes += variable(r, [6, 9, 12, 15])? as usize;
        if !state.full {
            r.skip(1)?;
        } // MD CRC flag
    }
    state.metadata_bytes = bytes;
    let num_audio = if state.full { 1 } else { chunk_code(r)? };
    let mut ids = [None; 256];
    for _ in 0..num_audio {
        let index = if state.full {
            0
        } else {
            usize::from(chunk_code(r)?)
        };
        if ids[index].is_some() {
            return Err(CodecError::InvalidData("duplicate DTS-UHD audio chunk"));
        }
        let id = if sync || (!state.full && r.read_bool()?) {
            chunk_code(r)?
        } else {
            state.chunk_ids[index].ok_or(CodecError::InvalidData("missing DTS-UHD chunk ID"))?
        };
        ids[index] = Some(id);
        if id != 0 {
            bytes += variable(r, [9, 11, 13, 16])? as usize;
        }
    }
    state.chunk_ids = ids;
    Ok((num_metadata, num_audio, bytes))
}

pub(super) fn parse(
    data: &[u8],
    sync: bool,
    previous: &mut Option<State>,
) -> Result<UhdHeader, CodecError> {
    let mut prefix = BitReader::new(data);
    prefix.skip(32)?;
    let ftoc_size = variable(&mut prefix, [5, 8, 10, 12])? as usize + 1;
    if ftoc_size * 8 < prefix.position() {
        return Err(CodecError::InvalidData("DTS-UHD FTOC shorter than prefix"));
    }
    let ftoc = data.get(..ftoc_size).ok_or(CodecError::NeedMoreData)?;
    // A non-sync frame alone does not identify whether a CRC is present.
    if !sync && previous.is_none() {
        return Ok(UhdHeader {
            sync_frame: false,
            ftoc_size,
            frame_size: None,
            sample_rate: None,
            duration_samples: None,
            version: None,
            full_channel_mix: None,
            audio_chunks: None,
            metadata_chunks: None,
        });
    }
    let fields = if sync || previous.as_ref().is_some_and(|s| !s.full) {
        if crc16_ccitt(ftoc) != 0 {
            return Err(CodecError::ChecksumMismatch);
        }
        &ftoc[..ftoc_size - 2]
    } else {
        ftoc
    };
    let mut r = BitReader::new(fields);
    r.skip(prefix.position())?;
    // Publish state only after verifying all navigation fields. A truncated
    // or corrupt header must not alter how the following packet is parsed.
    let mut state = if sync {
        stream_params(&mut r)?
    } else {
        previous.clone().ok_or(CodecError::InvalidSync)?
    };
    presentations(&mut r, &mut state, sync)?;
    let (metadata, audio, bytes) = navigation(&mut r, &mut state, sync)?;
    let header = UhdHeader {
        sync_frame: sync,
        ftoc_size,
        frame_size: Some(ftoc_size + bytes),
        sample_rate: Some(state.rate),
        duration_samples: Some(state.duration),
        version: Some(state.version),
        full_channel_mix: Some(state.full),
        audio_chunks: Some(audio),
        metadata_chunks: Some(metadata),
    };
    *previous = Some(state);
    Ok(header)
}

/// Profile 2 carries a complete channel mix in a single type-1 audio
/// chunk (§4.4, Annex F). Never hand metadata or a following packet to ACE.
pub(super) fn ace_chunk<'a>(
    data: &'a [u8],
    previous: &mut Option<State>,
) -> Result<(bool, &'a [u8]), CodecError> {
    use super::sync::{DtsSyncKind, detect};
    let sync = match detect(data) {
        Some(DtsSyncKind::UhdSyncFrame) => true,
        Some(DtsSyncKind::UhdNonSyncFrame) if previous.is_some() => false,
        _ => return Err(CodecError::InvalidSync),
    };
    let header = parse(data, sync, previous)?;
    let state = previous.as_ref().ok_or(CodecError::InvalidSync)?;
    if !state.full || state.chunk_ids[0] != Some(1) {
        return Err(CodecError::UnsupportedFeature(
            "DTS-UHD audio chunk layout".into(),
        ));
    }
    if state.duration != 1024 {
        return Err(CodecError::UnsupportedFeature(
            format!("DTS-UHD frame duration of {} samples", state.duration).into(),
        ));
    }
    if state.rate != 48_000 {
        return Err(CodecError::UnsupportedFeature(
            format!("DTS-UHD sample rate of {} Hz", state.rate).into(),
        ));
    }
    if header.frame_size != Some(data.len()) {
        return Err(CodecError::InvalidData("DTS-UHD packet size mismatch"));
    }
    Ok((sync, &data[header.ftoc_size + state.metadata_bytes..]))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pack(fields: &str) -> Vec<u8> {
        let mut s = fields.split_whitespace().collect::<String>();
        while !s.len().is_multiple_of(8) {
            s.push('0');
        }
        (0..s.len())
            .step_by(8)
            .map(|i| u8::from_str_radix(&s[i..i + 8], 2).unwrap())
            .collect()
    }

    // One full mix stream set, one metadata chunk and one audio chunk with
    // ID 1. Only the duration ticks and reference clock vary.
    fn header(ticks: &str, clock: &str) -> Vec<u8> {
        let mut bytes = 0x40411bf2u32.to_be_bytes().to_vec();
        bytes.extend(pack(&format!(
            "001010 1 00 {ticks} {clock} 0 00 0000010 001 {:010b}",
            11u32
        )));
        bytes.extend(crc16_ccitt(&bytes).to_be_bytes());
        bytes
    }

    #[test]
    fn ace_chunk_reports_non_profile_2_timing_distinctly() {
        let duration = header("011", "10");
        let mut previous = None;
        let parsed = parse(&duration, true, &mut previous).unwrap();
        assert_eq!(parsed.duration_samples, Some(2048));
        assert_eq!(parsed.sample_rate, Some(48_000));
        let err = ace_chunk(&duration, &mut None).unwrap_err();
        assert!(
            matches!(&err, CodecError::UnsupportedFeature(message)
                if message.contains("frame duration") && message.contains("2048")),
            "unexpected error: {err}"
        );

        let rate = header("001", "01");
        let mut previous = None;
        let parsed = parse(&rate, true, &mut previous).unwrap();
        assert_eq!(parsed.duration_samples, Some(1024));
        assert_eq!(parsed.sample_rate, Some(44_100));
        let err = ace_chunk(&rate, &mut None).unwrap_err();
        assert!(
            matches!(&err, CodecError::UnsupportedFeature(message)
                if message.contains("sample rate") && message.contains("44100")),
            "unexpected error: {err}"
        );
    }
}
