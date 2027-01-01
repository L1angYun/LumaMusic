//! Read-only ISO BMFF audio index. Media data and codec configuration stay in
//! the input slice. Timestamps are in the track's media timescale, before edits.
use super::{
    boxes::{Boxes, Cursor, FileBoxes, MAX_SAMPLES, Result},
    fragments::{self, Defaults},
    sample_table,
};
use crate::CodecError::{InvalidData, NeedCompleteStream, UnsupportedFeature, UnsupportedFormat};
use crate::CodecKind;
use std::{
    io::{Read, Seek},
    ops::Range,
};

#[derive(Debug)]
pub struct Movie {
    pub major_brand: [u8; 4],
    pub minor_version: u32,
    pub compatible_brands: Vec<[u8; 4]>,
    pub tracks: Vec<Track>,
    pub fragmented: bool,
}

#[derive(Debug)]
pub struct Track {
    pub id: u32,
    pub timescale: u32,
    pub descriptions: Vec<Description>,
    pub samples: Vec<Sample>,
}

impl Track {
    pub(super) fn push(&mut self, sample: Sample) -> Result<()> {
        // Grow only as samples pass their mdat checks, never from a count
        // declared in an untrusted stsz or trun.
        self.samples
            .try_reserve(1)
            .map_err(|_| InvalidData("MP4 sample index allocation failed"))?;
        self.samples.push(sample);
        Ok(())
    }
}

#[derive(Debug)]
pub struct Description {
    pub fourcc: [u8; 4],
    pub channels: u16,
    pub sample_rate: u32,
    pub configs: Vec<ConfigBox>,
}

impl Description {
    pub(crate) fn declared_codec(&self) -> Option<CodecKind> {
        match &self.fourcc {
            b"ac-4" => Some(CodecKind::Ac4),
            b"dtsc" => Some(CodecKind::DtsCore),
            b"dtsh" => Some(CodecKind::DtsHd),
            b"dtsl" => Some(CodecKind::DtsLossless),
            b"dtse" => Some(CodecKind::DtsExpress),
            b"dtsx" => Some(CodecKind::DtsUhd),
            b"dtsy" => Some(CodecKind::DtsUhd),
            _ => None,
        }
    }
}

#[derive(Debug)]
pub struct ConfigBox {
    pub fourcc: [u8; 4],
    pub payload: Range<usize>,
}

#[derive(Debug)]
pub struct Sample {
    pub range: Range<usize>,
    /// Presentation time in media ticks.
    pub pts: u64,
    pub duration: u32,
    /// Zero-based index into `Track::descriptions`.
    pub description_index: usize,
    pub is_keyframe: bool,
}

pub(super) struct TrackState {
    pub id: u32,
    pub track: Option<Track>,
    pub defaults: Option<Defaults>,
    pub next_dts: u64,
}

pub(super) struct Media {
    ranges: Vec<Range<usize>>,
    samples_left: usize,
    progressive: bool,
}

impl Media {
    // Charge all tracks and fragments to the same budget, including trun
    // records whose size and duration are both implicit.
    pub fn charge(&mut self, count: usize) -> Result<()> {
        self.samples_left = self
            .samples_left
            .checked_sub(count)
            .ok_or(InvalidData("too many MP4 samples"))?;
        Ok(())
    }

    pub fn sample(&self, offset: u64, size: u32) -> Result<Range<usize>> {
        let start =
            usize::try_from(offset).map_err(|_| InvalidData("MP4 sample offset overflow"))?;
        let end = start
            .checked_add(size as usize)
            .ok_or(InvalidData("MP4 sample size overflow"))?;
        let index = self.ranges.partition_point(|m| m.end <= start);
        if self.progressive && index == self.ranges.len() {
            // The sample may refer to a later mdat. Wait for the complete
            // file instead of seeking over the first media payload.
            return Err(NeedCompleteStream);
        }
        if size == 0
            || self
                .ranges
                .get(index)
                .is_none_or(|m| start < m.start || end > m.end)
        {
            return Err(InvalidData("MP4 sample outside mdat"));
        }
        Ok(start..end)
    }
}

pub(super) fn time(dts: &mut u64, duration: u32, offset: i64) -> Result<u64> {
    if duration == 0 {
        return Err(InvalidData("zero MP4 sample duration"));
    }
    let pts = dts
        .checked_add_signed(offset)
        .ok_or(InvalidData("MP4 presentation time overflow"))?;
    pts.checked_add(u64::from(duration))
        .ok_or(InvalidData("MP4 presentation end overflow"))?;
    *dts = dts
        .checked_add(u64::from(duration))
        .ok_or(InvalidData("MP4 decode time overflow"))?;
    Ok(pts)
}

/// Parse a complete file, including any movie fragments following `moov`.
/// Reject protected tracks even when an unprotected audio track is available.
pub fn parse(data: &[u8]) -> Result<Movie> {
    let top = Boxes::scan(
        Cursor {
            bytes: data,
            offset: 0,
        },
        true,
    )?;
    parse_boxes(top, IndexMode::Inspect)
}

/// Index a seekable file without reading media data. If provided, `byte_len`
/// is the exact length of the source; otherwise seek to the end to measure it.
/// All returned byte ranges are absolute, regardless of the initial position.
pub fn parse_reader<R: Read + Seek>(reader: &mut R, byte_len: Option<u64>) -> Result<Movie> {
    let file = FileBoxes::read(reader, byte_len, false)?;
    parse_boxes(file.view()?, IndexMode::Inspect)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum IndexMode {
    Inspect,
    Playback,
    Progressive,
}

/// Playback validates protection in every track but only needs the sample
/// tables of AC-4/DTS tracks. The general probe continues to index all audio.
pub(crate) fn playback_tracks<R: Read + Seek>(
    reader: &mut R,
    byte_len: Option<u64>,
    progressive: bool,
) -> Result<Vec<Track>> {
    let file = FileBoxes::read(reader, byte_len, progressive)?;
    let mode = if progressive {
        IndexMode::Progressive
    } else {
        IndexMode::Playback
    };
    Ok(parse_boxes(file.view()?, mode)?.tracks)
}

fn parse_boxes(top: Boxes<'_>, mode: IndexMode) -> Result<Movie> {
    if mode == IndexMode::Progressive && top.get(b"moov")?.is_none() {
        return Err(NeedCompleteStream);
    }
    let mut ftyp = top.get(b"ftyp")?.ok_or(UnsupportedFormat)?;
    let major_brand = ftyp.read()?;
    let minor_version = ftyp.u32()?;
    if !ftyp.bytes.len().is_multiple_of(4) {
        return Err(InvalidData("invalid compatible brands"));
    }
    let mut compatible_brands = Vec::new();
    while !ftyp.bytes.is_empty() {
        compatible_brands.push(ftyp.read()?);
    }
    let moov = top.get(b"moov")?.ok_or(NeedCompleteStream)?.children()?;
    let mut media = Media {
        ranges: top.all(b"mdat").map(|a| a.data.offset..a.end).collect(),
        samples_left: MAX_SAMPLES,
        progressive: mode == IndexMode::Progressive,
    };
    let mvex = moov.get(b"mvex")?;
    let fragmented = mvex.is_some() || top.all(b"moof").next().is_some();
    if fragmented && media.progressive {
        return Err(NeedCompleteStream);
    }
    let mut states = Vec::new();
    for trak in moov.all(b"trak") {
        if states.len() == 128 {
            return Err(InvalidData("too many MP4 tracks"));
        }
        let state = parse_track(trak.data.children()?, fragmented, &mut media, mode)?;
        if states.iter().any(|other: &TrackState| other.id == state.id) {
            return Err(InvalidData("duplicate MP4 track id"));
        }
        states.push(state);
    }
    if let Some(mvex) = mvex {
        fragments::defaults(mvex.children()?, &mut states)?;
    }
    for moof in top.all(b"moof") {
        fragments::append(moof, &mut states, &mut media)?;
    }
    let tracks: Vec<_> = states.into_iter().filter_map(|s| s.track).collect();
    if tracks.is_empty() {
        return Err(UnsupportedFormat);
    }
    if tracks.iter().all(|t| t.samples.is_empty()) {
        return Err(NeedCompleteStream);
    }
    Ok(Movie {
        major_brand,
        minor_version,
        compatible_brands,
        tracks,
        fragmented,
    })
}

fn after_creation_dates(mut header: Cursor<'_>) -> Result<u32> {
    let (version, _) = header.full(1)?;
    header.take(if version == 1 { 16 } else { 8 })?;
    header.u32()
}

fn parse_track(
    trak: Boxes<'_>,
    fragmented: bool,
    media: &mut Media,
    mode: IndexMode,
) -> Result<TrackState> {
    let id = after_creation_dates(trak.need(b"tkhd")?)?;
    let mdia = trak.need(b"mdia")?.children()?;
    let mut hdlr = mdia.need(b"hdlr")?;
    hdlr.full(0)?;
    hdlr.take(4)?;
    let handler = hdlr.read::<4>()?;
    let minf = mdia.need(b"minf")?.children()?;
    let stbl = minf.need(b"stbl")?.children()?;
    let descriptions = descriptions(stbl.need(b"stsd")?, &handler)?;
    if id == 0 {
        return Err(InvalidData("zero MP4 track id"));
    }
    let mut state = TrackState {
        id,
        track: None,
        defaults: None,
        next_dts: 0,
    };
    let wanted = mode == IndexMode::Inspect
        || descriptions
            .iter()
            .any(|d| d.declared_codec().is_some() || !d.configs.is_empty());
    if &handler == b"soun" && wanted {
        if descriptions
            .iter()
            .any(|d| !crate::valid_audio_format(d.sample_rate, d.channels))
        {
            return Err(InvalidData("MP4 channel count or sample rate out of range"));
        }
        let timescale = after_creation_dates(mdia.need(b"mdhd")?)?;
        if timescale == 0 {
            return Err(InvalidData("zero MP4 timescale"));
        }
        let mut track = Track {
            id,
            timescale,
            descriptions,
            samples: Vec::new(),
        };
        state.next_dts = sample_table::index(&stbl, &mut track, fragmented, media)?;
        state.track = Some(track);
    }
    Ok(state)
}

fn descriptions(mut stsd: Cursor<'_>, handler: &[u8; 4]) -> Result<Vec<Description>> {
    stsd.full(0)?;
    let count = stsd.u32()? as usize;
    let entries = stsd.children()?;
    if !(1..=64).contains(&count) || entries.0.len() != count {
        return Err(InvalidData("invalid stsd entry count"));
    }
    let mut result = Vec::new();
    for entry in entries.0 {
        let mut data = entry.data;
        if handler == b"vide" {
            data.take(78)?;
            data.children()?; // Check visual sample entries for protection boxes too.
            continue;
        }
        if handler != b"soun" {
            continue;
        }
        data.take(8)?; // SampleEntry reserved fields and data_reference_index.
        let version = u16::from_be_bytes(data.read()?);
        data.take(6)?;
        let mut channels = u16::from_be_bytes(data.read()?);
        data.take(6)?;
        let mut sample_rate = data.u32()? >> 16;
        match version {
            0 => (),
            1 => {
                data.take(16)?;
            }
            2 => {
                data.take(4)?;
                sample_rate = f64::from_bits(data.u64()?) as u32;
                channels =
                    u16::try_from(data.u32()?).map_err(|_| InvalidData("invalid channel count"))?;
                data.take(20)?;
            }
            _ => return Err(UnsupportedFeature("MP4 audio sample entry version".into())),
        }
        let children = data.children()?;
        if let Some(mut srat) = children.get(b"srat")? {
            srat.full(0)?;
            sample_rate = srat.u32()?;
            srat.finish()?;
        }
        let mut configs = Vec::new();
        for child in children.0 {
            if matches!(&child.kind, b"dac4" | b"ddts" | b"udts" | b"dtsx") {
                if configs.iter().any(|c: &ConfigBox| c.fourcc == child.kind) {
                    return Err(InvalidData("duplicate MP4 codec configuration"));
                }
                configs.push(ConfigBox {
                    fourcc: child.kind,
                    payload: child.data.offset..child.data.offset + child.data.bytes.len(),
                });
            } else if &child.kind == b"wave" {
                child.data.children()?; // Reject wrapped protection metadata.
            }
        }
        result.push(Description {
            fourcc: entry.kind,
            channels,
            sample_rate,
            configs,
        });
    }
    Ok(result)
}
