//! Inspect complete, seekable inputs. The index covers the full file, but
//! compressed data is fetched only for the first ten access units per track.
use crate::{CodecError, CodecKind, DecodeConfig, ac4, container::mp4, dts};
use std::io::{Cursor, Read, Seek, SeekFrom};
use std::ops::Range;

mod wave;

type Result<T> = std::result::Result<T, CodecError>;
const PREVIEW: usize = 10;

#[derive(Debug)]
pub struct Report {
    pub ftyp: Option<FileType>,
    pub fragmented: bool,
    pub tracks: Vec<TrackReport>,
}

#[derive(Debug)]
pub struct FileType {
    pub major: [u8; 4],
    pub minor: u32,
    pub compatible: Vec<[u8; 4]>,
}

#[derive(Debug)]
pub struct TrackReport {
    pub id: u32,
    pub timescale: u32,
    /// Unknown for raw streams, which are only scanned up to PREVIEW frames.
    pub sample_count: Option<usize>,
    /// Sum of sample durations, excluding timeline gaps and edit lists.
    pub duration_ticks: Option<u64>,
    pub descriptions: Vec<DescriptionReport>,
    pub frames: Vec<FrameReport>,
}

#[derive(Debug)]
pub struct DescriptionReport {
    pub fourcc: Option<[u8; 4]>,
    pub channels: Option<u16>,
    pub sample_rate: u32,
    pub codec: Option<CodecKind>,
    pub configs: Vec<ConfigReport>,
}

#[derive(Debug)]
pub struct ConfigReport {
    pub fourcc: [u8; 4],
    pub bytes: usize,
    pub fields: Configuration,
}

#[derive(Debug)]
pub enum Configuration {
    Ac4(ac4::dsi::Ac4Dsi),
    Dts(dts::dsi::DtsDsi),
}

#[derive(Debug)]
pub struct FrameReport {
    pub description_index: usize,
    pub offset: usize,
    pub bytes: usize,
    /// Both times use the track's timescale.
    pub pts: u64,
    pub duration: u32,
    pub keyframe: bool,
    /// At most 32 bytes for each of the first three samples.
    pub prefix: Vec<u8>,
    pub header: Header,
}

#[derive(Debug)]
pub enum Header {
    Ac4(ac4::toc::Ac4Toc),
    Dts(dts::sync::DtsHeader),
    DtsHd {
        core: dts::sync::DtsCoreHeader,
        extensions: Vec<dts::sync::ExssHeader>,
    },
    /// Preserve sample timing for unrelated audio such as AAC.
    Other,
}

pub fn inspect(data: &[u8]) -> Result<Report> {
    inspect_reader(&mut Cursor::new(data), Some(data.len() as u64))
}

/// If supplied, byte_len must be the exact length of the input. This method
/// seeks from byte zero and does not restore the caller's original position.
pub fn inspect_reader<R: Read + Seek>(reader: &mut R, byte_len: Option<u64>) -> Result<Report> {
    inspect_with_limit(reader, byte_len, DecodeConfig::default().max_packet_bytes)
}

pub(crate) enum Input {
    Mp4,
    RawAc4,
    /// Physical byte range. A WAV carrier may have metadata after its audio.
    RawDts {
        start: u64,
        end: Option<u64>,
    },
}

/// Check the signature and, for a possible DTS-CD, the WAV data prefix.
/// Do not seek to EOF on an active download.
pub(crate) fn identify<R: Read + Seek>(reader: &mut R, byte_len: Option<u64>) -> Result<Input> {
    reader.rewind()?;
    let mut magic = [0; 8];
    let start = &mut magic[..byte_len.unwrap_or(8).min(8) as usize];
    reader.read_exact(start)?;
    if matches!(start, [0xac, 0x40 | 0x41, ..]) {
        return Ok(Input::RawAc4);
    }
    if dts::sync::detect(start).is_some() {
        return Ok(Input::RawDts {
            start: 0,
            end: byte_len,
        });
    }
    if let [b'R', b'I', b'F', b'F', a, b, c, d] = *start {
        return match wave::identify(reader, u32::from_le_bytes([a, b, c, d]), byte_len) {
            // A short WAV prefix does not establish DTS. Preserve fallback
            // for other WAV readers, but propagate cancellation and I/O errors.
            Err(CodecError::Io(e)) if e.kind() == std::io::ErrorKind::UnexpectedEof => {
                Err(CodecError::UnsupportedFormat)
            }
            result => result,
        };
    }
    if start
        .get(4..8)
        .is_some_and(crate::container::protected_type)
    {
        return Err(CodecError::EncryptedStream);
    }
    if !matches!(
        start.get(4..8),
        Some(
            b"ftyp" | b"moov" | b"moof" | b"mdat" | b"free" | b"skip" | b"wide" | b"styp" | b"uuid"
        )
    ) {
        return Err(CodecError::UnsupportedFormat);
    }
    Ok(Input::Mp4)
}

pub(crate) fn inspect_with_limit<R: Read + Seek>(
    reader: &mut R,
    byte_len: Option<u64>,
    limit: usize,
) -> Result<Report> {
    let limit = limit.min(DecodeConfig::default().max_packet_bytes);
    if limit == 0 {
        return Err(CodecError::InvalidData("empty packet budget"));
    }
    let len = match byte_len {
        Some(len) => len,
        None => reader.seek(SeekFrom::End(0))?,
    };
    match identify(reader, Some(len))? {
        Input::RawAc4 => return elementary(reader, 0, len, true, limit),
        Input::RawDts { start, end } => {
            return elementary(reader, start, end.unwrap_or(len), false, limit);
        }
        Input::Mp4 => (),
    }
    let movie = mp4::parse_reader(reader, Some(len))?;
    let mut tracks = Vec::new();
    let mut buffer = Vec::new();
    // Bound retained parsed configurations and TOC trees as well as input bytes.
    let mut descriptions_left = 256usize;
    let mut preview_bytes = 64 * 1024 * 1024usize;
    for track in movie.tracks {
        for s in track.samples.iter().take(PREVIEW) {
            if s.range.len() > limit {
                return Err(CodecError::InvalidData("packet exceeds preview limit"));
            }
            preview_bytes = preview_bytes
                .checked_sub(s.range.len())
                .ok_or(CodecError::InvalidData("MP4 preview exceeds 64 MiB"))?;
        }
        descriptions_left = descriptions_left
            .checked_sub(track.descriptions.len())
            .ok_or(CodecError::InvalidData(
                "too many audio descriptions for preview",
            ))?;
        tracks.push(mp4_track(reader, track, &mut buffer)?);
    }
    Ok(Report {
        ftyp: Some(FileType {
            major: movie.major_brand,
            minor: movie.minor_version,
            compatible: movie.compatible_brands,
        }),
        fragmented: movie.fragmented,
        tracks,
    })
}

fn fetch<R: Read + Seek>(reader: &mut R, range: Range<usize>, buf: &mut Vec<u8>) -> Result<()> {
    if range.len() > DecodeConfig::default().max_packet_bytes {
        return Err(CodecError::InvalidData("packet exceeds preview limit"));
    }
    reader.seek(SeekFrom::Start(range.start as u64))?;
    buf.resize(range.len(), 0);
    reader.read_exact(buf)?;
    Ok(())
}

pub(crate) fn description<R: Read + Seek>(
    reader: &mut R,
    d: &mp4::Description,
    buf: &mut Vec<u8>,
) -> Result<DescriptionReport> {
    let declared = d.declared_codec();
    let mut configs = Vec::new();
    let mut codec = None;
    for c in &d.configs {
        fetch(reader, c.payload.clone(), buf)?;
        let (kind, fields) = match &c.fourcc {
            b"dac4" => (CodecKind::Ac4, Configuration::Ac4(ac4::dsi::parse(buf)?)),
            b"udts" | b"dtsx" | b"ddts" => {
                let dsi = dts::dsi::parse(c.fourcc, buf)?;
                // A retagged entry can say mp4a or dtsc while its configuration
                // and FTOC both identify DTS-UHD. Preserve both observations.
                let kind = match &dsi {
                    dts::dsi::DtsDsi::Uhd(_) => CodecKind::DtsUhd,
                    dts::dsi::DtsDsi::Dts(_) => match declared {
                        Some(
                            c @ (CodecKind::DtsHd
                            | CodecKind::DtsLossless
                            | CodecKind::DtsExpress
                            | CodecKind::DtsCore),
                        ) => c,
                        _ => CodecKind::DtsHd,
                    },
                };
                (kind, Configuration::Dts(dsi))
            }
            _ => continue,
        };
        if codec.replace(kind).is_some_and(|first| first != kind) {
            return Err(CodecError::InvalidData("conflicting codec configurations"));
        }
        configs.push(ConfigReport {
            fourcc: c.fourcc,
            bytes: buf.len(),
            fields,
        });
    }
    match (declared, codec) {
        // Some muxers omit ddts. These entries carry a self-identifying
        // access unit; the probe and decoder both validate its actual header.
        (Some(kind @ (CodecKind::DtsCore | CodecKind::DtsHd | CodecKind::DtsLossless)), None) => {
            codec = Some(kind);
        }
        (Some(_), None) => return Err(CodecError::InvalidData("missing codec configuration")),
        (Some(entry), Some(found)) if (entry == CodecKind::Ac4) != (found == CodecKind::Ac4) => {
            return Err(CodecError::InvalidData("conflicting codec configurations"));
        }
        _ => (),
    }
    // An AC-4 sample entry often advertises two channels for every layout.
    // Only override that hint when all DSI presentations agree. Playback
    // always resolves the selected presentation from the first packet.
    let channels = configs.iter().find_map(|config| {
        let Configuration::Ac4(dsi) = &config.fields else {
            return None;
        };
        let count = dsi.presentations.first()?.channel_count()?;
        dsi.presentations
            .iter()
            .all(|p| p.channel_count() == Some(count))
            .then_some(count)
    });
    Ok(DescriptionReport {
        fourcc: Some(d.fourcc),
        channels: Some(channels.unwrap_or(d.channels)),
        sample_rate: d.sample_rate,
        codec,
        configs,
    })
}

struct RawFrame {
    header: Header,
    bytes: usize,
    rate: u32,
    duration: u32,
    keyframe: bool,
    kind: CodecKind,
}

#[test]
fn self_describing_dts_does_not_mask_an_invalid_configuration() {
    let mut entry = mp4::Description {
        fourcc: *b"dtsc",
        channels: 2,
        sample_rate: 48_000,
        configs: Vec::new(),
    };
    let mut input = Cursor::new([0x20, 0xba, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
    let mut buf = Vec::new();
    assert_eq!(
        description(&mut input, &entry, &mut buf).unwrap().codec,
        Some(CodecKind::DtsCore)
    );
    entry.configs.push(mp4::ConfigBox {
        fourcc: *b"ddts",
        payload: 0..12,
    });
    assert!(description(&mut input, &entry, &mut buf).is_err());
    entry.configs[0].fourcc = *b"dac4";
    assert!(description(&mut input, &entry, &mut buf).is_err());
    entry.configs.clear();
    entry.fourcc = *b"ac-4";
    assert!(description(&mut input, &entry, &mut buf).is_err());
}

#[derive(Default)]
struct Headers {
    ac4: ac4::toc::Timing,
    dts: dts::sync::Parser,
}

impl Headers {
    fn ac4(&mut self, raw: &[u8]) -> Result<ac4::toc::Ac4Toc> {
        let mut toc = ac4::toc::parse(raw)?;
        self.ac4.update(&mut toc.header);
        Ok(toc)
    }

    fn raw(&mut self, is_ac4: bool, data: &[u8], limit: usize) -> Result<RawFrame> {
        use dts::sync::{DtsHeader, DtsSyncKind};
        if is_ac4 {
            let (raw, bytes) = ac4::sync::parse(data)?;
            let toc = self.ac4(raw)?;
            return Ok(RawFrame {
                bytes,
                rate: toc.header.sample_rate,
                duration: toc.header.duration_samples,
                keyframe: toc.header.iframe_global,
                kind: CodecKind::Ac4,
                header: Header::Ac4(toc),
            });
        }
        let h = self.dts.parse(data)?;
        let (Some(bytes), Some(rate), Some(duration)) =
            (h.frame_size(), h.sample_rate(), h.duration_samples())
        else {
            return Err(CodecError::UnsupportedFeature(
                "DTS frame needs previous sync state".into(),
            ));
        };
        let (header, bytes, kind) = match h {
            DtsHeader::Core(core) => {
                let (header, size) = core_unit(core, data, limit)?;
                let kind = if size > bytes {
                    CodecKind::DtsHd
                } else {
                    CodecKind::DtsCore
                };
                (header, size, kind)
            }
            DtsHeader::Exss(_) => (Header::Dts(h), bytes, CodecKind::DtsHd),
            DtsHeader::Uhd(_) => (Header::Dts(h), bytes, CodecKind::DtsUhd),
        };
        Ok(RawFrame {
            header,
            bytes,
            rate,
            duration,
            kind,
            keyframe: h.kind() != DtsSyncKind::UhdNonSyncFrame,
        })
    }

    fn sample(&mut self, codec: Option<CodecKind>, data: &[u8]) -> Result<Header> {
        match codec {
            None => Ok(Header::Other),
            Some(CodecKind::Ac4) => Ok(Header::Ac4(self.ac4(ac4::sync::sample_payload(data)?)?)),
            Some(codec) => {
                let h = self.dts.parse(data)?;
                let uhd = matches!(h, dts::sync::DtsHeader::Uhd(_));
                if uhd != (codec == CodecKind::DtsUhd) {
                    return Err(CodecError::InvalidData(
                        "DTS header disagrees with configuration",
                    ));
                }
                // A Core may be followed by ExSS. UHD uses exactly one frame per sample.
                if let Some(n) = h.frame_size()
                    && (n > data.len() || (uhd && n != data.len()))
                {
                    return Err(CodecError::InvalidData(
                        "DTS frame size disagrees with sample",
                    ));
                }
                if let dts::sync::DtsHeader::Core(core) = h {
                    return core_unit(core, data, data.len()).map(|(header, _)| header);
                }
                Ok(Header::Dts(h))
            }
        }
    }
}

// A DTS-HD Core and the following extension substreams share one clock tick.
// Scan only the declared boundary and optional 32-bit alignment padding.
// For raw streams 'data' may be a partial read of the available bytes.
fn core_unit(
    core: dts::sync::DtsCoreHeader,
    data: &[u8],
    available: usize,
) -> Result<(Header, usize)> {
    use dts::sync::{self, DtsHeader, DtsSyncKind};
    let mut end = core.frame_size;
    let mut extensions = Vec::new();
    while end + 4 <= available {
        let mut start = end;
        let tail = data.get(start..start + 4).ok_or(CodecError::NeedMoreData)?;
        if sync::detect(tail) != Some(DtsSyncKind::Exss) {
            let padding = end.next_multiple_of(4) - end;
            if padding == 0
                || start + padding + 4 > available
                || tail[..padding].iter().any(|b| *b != 0)
            {
                break;
            }
            start += padding;
            let tail = data.get(start..start + 4).ok_or(CodecError::NeedMoreData)?;
            if sync::detect(tail) != Some(DtsSyncKind::Exss) {
                break;
            }
        }
        let DtsHeader::Exss(ext) = sync::parse(&data[start..])? else {
            return Err(CodecError::InvalidSync);
        };
        if extensions
            .last()
            .is_some_and(|p: &sync::ExssHeader| p.index >= ext.index)
        {
            return Err(CodecError::InvalidData("out-of-order DTS extension"));
        }
        end = start + ext.frame_size;
        if end > available {
            return Err(CodecError::InvalidData("DTS extension outside access unit"));
        }
        extensions.push(ext);
    }
    let header = if extensions.is_empty() {
        Header::Dts(DtsHeader::Core(core))
    } else {
        Header::DtsHd { core, extensions }
    };
    Ok((header, end))
}

fn prefix(frame: usize, data: &[u8]) -> Vec<u8> {
    if frame < 3 {
        data[..data.len().min(32)].to_vec()
    } else {
        Vec::new()
    }
}

fn mp4_track<R: Read + Seek>(
    reader: &mut R,
    t: mp4::Track,
    buf: &mut Vec<u8>,
) -> Result<TrackReport> {
    let descriptions = t
        .descriptions
        .iter()
        .map(|d| description(reader, d, buf))
        .collect::<Result<Vec<_>>>()?;
    let mut frames = Vec::new();
    let mut headers = Headers::default();
    let mut previous = None;
    for s in t.samples.iter().take(PREVIEW) {
        let desc = descriptions
            .get(s.description_index)
            .ok_or(CodecError::InvalidData("missing stsd entry"))?;
        if previous.replace(s.description_index) != Some(s.description_index) {
            headers = Headers::default();
        }
        fetch(reader, s.range.clone(), buf)?;
        let header = headers.sample(desc.codec, buf)?;
        frames.push(FrameReport {
            description_index: s.description_index,
            offset: s.range.start,
            bytes: buf.len(),
            pts: s.pts,
            duration: s.duration,
            keyframe: s.is_keyframe,
            prefix: prefix(frames.len(), buf),
            header,
        });
    }
    // The MP4 index caps the total sample count at 2,000,000.
    let duration = t.samples.iter().map(|s| u64::from(s.duration)).sum();
    Ok(TrackReport {
        id: t.id,
        timescale: t.timescale,
        sample_count: Some(t.samples.len()),
        duration_ticks: Some(duration),
        descriptions,
        frames,
    })
}

/// Called on a zero prefix at an access-unit boundary. Ignore at most three
/// alignment bytes, or bounded silence closing a WAV data chunk. Never scan
/// through a damaged packet in search of a later sync word.
pub(crate) fn skip_dts_padding(
    reader: &mut (impl Read + Seek),
    offset: u64,
    end: Option<u64>,
    wave: bool,
) -> Result<u64> {
    let remaining = end
        .unwrap_or(u64::MAX)
        .checked_sub(offset)
        .ok_or(CodecError::InvalidData("DTS offset past end"))?;
    reader.seek(SeekFrom::Start(offset))?;
    let mut byte = [0];
    for i in 0..remaining.min(4) {
        match reader.read_exact(&mut byte) {
            Err(e) if end.is_none() && e.kind() == std::io::ErrorKind::UnexpectedEof => {
                return Ok(offset + i);
            }
            Err(e) => return Err(e.into()),
            Ok(()) if byte[0] != 0 && i == 0 => return Err(CodecError::InvalidSync),
            Ok(()) if byte[0] != 0 => return Ok(offset + i),
            Ok(()) => (),
        }
    }
    if remaining > 3 {
        if !wave || remaining > 4096 {
            return Err(CodecError::InvalidData("excessive DTS padding"));
        }
        let mut tail = [0; 4096];
        reader.read_exact(&mut tail[..remaining as usize - 4])?;
        if tail.iter().any(|&b| b != 0) {
            return Err(CodecError::InvalidData("invalid DTS WAV padding"));
        }
    }
    Ok(offset + remaining)
}

fn elementary<R: Read + Seek>(
    reader: &mut R,
    start: u64,
    len: u64,
    ac4: bool,
    packet_limit: usize,
) -> Result<Report> {
    let mut headers = Headers::default();
    let mut frames = Vec::new();
    let mut buf = Vec::new();
    let mut offset = usize::try_from(start)
        .map_err(|_| CodecError::InvalidData("raw stream offset overflow"))?;
    let mut pts = 0;
    let mut timescale = 0;
    let mut codec = None;
    'frames: while frames.len() < PREVIEW && (offset as u64) < len {
        // Grow the header window only if needed. Never allocate from a declared
        // raw frame length before checking it against the remaining input.
        let limit = (len - offset as u64).min(packet_limit as u64) as usize;
        reader.seek(SeekFrom::Start(offset as u64))?;
        buf.clear();
        let mut n = limit.min(32);
        let RawFrame {
            header,
            bytes,
            rate,
            duration,
            keyframe,
            kind,
        } = loop {
            let old = buf.len();
            buf.resize(n, 0);
            reader.read_exact(&mut buf[old..])?;
            if !ac4 && !frames.is_empty() && buf[0] == 0 {
                let next = skip_dts_padding(reader, offset as u64, Some(len), start != 0)?;
                offset = usize::try_from(next)
                    .map_err(|_| CodecError::InvalidData("DTS offset overflow"))?;
                continue 'frames;
            }
            match headers.raw(ac4, &buf, limit) {
                Ok(frame) => break frame,
                Err(CodecError::NeedMoreData) if n < limit => n = (n * 2).min(limit),
                Err(e) => return Err(e),
            }
        };
        if bytes == 0 || bytes > limit {
            return Err(CodecError::InvalidData("invalid raw frame length"));
        }
        if timescale != 0 && rate != timescale {
            return Err(CodecError::UnsupportedFeature(
                "raw stream changes time base".into(),
            ));
        }
        timescale = rate;
        codec.get_or_insert(kind);
        frames.push(FrameReport {
            description_index: 0,
            offset,
            bytes,
            pts,
            duration,
            keyframe,
            prefix: prefix(frames.len(), &buf[..bytes.min(buf.len())]),
            header,
        });
        pts += u64::from(duration);
        offset += bytes;
    }
    let description = DescriptionReport {
        fourcc: None,
        channels: None,
        sample_rate: timescale,
        codec,
        configs: Vec::new(),
    };
    let track = TrackReport {
        id: 1,
        timescale,
        sample_count: None,
        duration_ticks: None,
        descriptions: vec![description],
        frames,
    };
    Ok(Report {
        ftyp: None,
        fragmented: false,
        tracks: vec![track],
    })
}
