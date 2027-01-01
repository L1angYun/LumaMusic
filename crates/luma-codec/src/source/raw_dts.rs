//! Index only declared DTS access-unit boundaries. Never scan the compressed
//! payload for sync words, which also occur in extension data and padding.
use super::{PcmStream, Sample, pcm_duration};
use crate::{
    CodecError, DecodeConfig, PcmBuffer, StreamInfo,
    bitstream::BitReader,
    dts::sync::{self, DtsHeader, DtsSyncKind, ExssHeader},
    probe,
};
use std::{
    io::{Read, Seek, SeekFrom},
    ops::Range,
};

type Result<T> = std::result::Result<T, CodecError>;

pub(super) struct RawDts {
    offset: u64,
    end: Option<u64>,
    wave: bool,
    config: DecodeConfig,
}

struct Unit {
    range: Range<usize>,
    header: DtsHeader,
    hd: bool,
}

impl Unit {
    fn sample(self, pts: u64, rate: u32, fallback: u32) -> Result<Sample> {
        let duration = match (self.header.sample_rate(), self.header.duration_samples()) {
            (Some(clock), Some(count)) => {
                let scaled = u64::from(count) * u64::from(rate);
                if !scaled.is_multiple_of(u64::from(clock)) {
                    return Err(CodecError::UnsupportedFeature("DTS clock change".into()));
                }
                (scaled / u64::from(clock)) as u32
            }
            // ExSS can omit static fields on non-sync frames.
            _ => fallback,
        };
        Ok(Sample {
            range: self.range,
            pts,
            duration,
            description_index: 0,
            is_keyframe: !matches!(self.header, DtsHeader::Core(h) if h.hflag),
        })
    }
}

impl RawDts {
    /// Read just the sync word, allowing EOF only on an AU boundary.
    fn prefix(&self, reader: &mut (impl Read + Seek), offset: &mut u64) -> Result<Option<[u8; 4]>> {
        let mut bytes = [0; 4];
        loop {
            if self.end == Some(*offset) {
                return Ok(None);
            }
            reader.seek(SeekFrom::Start(*offset))?;
            if reader.read(&mut bytes[..1])? == 0 {
                return if self.end.is_none() {
                    Ok(None)
                } else {
                    Err(CodecError::NeedMoreData)
                };
            }
            if bytes[0] != 0 {
                break;
            }
            *offset = probe::skip_dts_padding(reader, *offset, self.end, self.wave)?;
        }
        if self.end.is_some_and(|end| end.saturating_sub(*offset) < 4) {
            return Err(CodecError::NeedMoreData);
        }
        reader.read_exact(&mut bytes[1..])?;
        Ok(Some(bytes))
    }

    /// The header length is 8 or 12 bits, so only 4 KiB of scratch is
    /// required even for a one-megabyte extension. Validate its CRC before
    /// using a declared frame length to seek.
    fn extension(&self, reader: &mut impl Read, pos: u64, prefix: [u8; 4]) -> Result<ExssHeader> {
        let mut header = [0; 4096];
        header[..4].copy_from_slice(&prefix);
        if self.end.is_some_and(|end| end.saturating_sub(pos) < 7) {
            return Err(CodecError::NeedMoreData);
        }
        reader.read_exact(&mut header[4..7])?;
        let mut bits = BitReader::new(&header[5..7]);
        bits.skip(2)?;
        let nbits = if bits.read_bool()? { 12 } else { 8 };
        let size = bits.read_u32(nbits)? as usize + 1;
        if size < 7
            || size > self.config.max_packet_bytes
            || self
                .end
                .is_some_and(|end| end.saturating_sub(pos) < size as u64)
        {
            return Err(CodecError::InvalidData("invalid DTS extension size"));
        }
        reader.read_exact(&mut header[7..size])?;
        sync::exss(&header[..size], self.config.strict_crc)
    }

    fn next(&mut self, reader: &mut (impl Read + Seek)) -> Result<Option<Unit>> {
        let mut start = self.offset;
        let Some(prefix) = self.prefix(reader, &mut start)? else {
            return Ok(None);
        };
        let header = match sync::detect(&prefix) {
            Some(DtsSyncKind::Exss) => DtsHeader::Exss(self.extension(reader, start, prefix)?),
            Some(
                DtsSyncKind::Core16Be
                | DtsSyncKind::Core16Le
                | DtsSyncKind::Core14Be
                | DtsSyncKind::Core14Le,
            ) => {
                // Includes the optional CPF field in either 14-bit packing.
                let mut bytes = [0; 18];
                if self
                    .end
                    .is_some_and(|end| end.saturating_sub(start) < bytes.len() as u64)
                {
                    return Err(CodecError::NeedMoreData);
                }
                bytes[..4].copy_from_slice(&prefix);
                reader.read_exact(&mut bytes[4..])?;
                sync::parse(&bytes)?
            }
            Some(_) => {
                return Err(CodecError::UnsupportedFeature(
                    "raw DTS component or UHD".into(),
                ));
            }
            None => return Err(CodecError::InvalidSync),
        };
        let advance = |pos: u64, size: usize| {
            pos.checked_add(size as u64)
                .filter(|&end| end - start <= self.config.max_packet_bytes as u64)
                .filter(|&end| self.end.is_none_or(|limit| end <= limit))
                .ok_or(CodecError::InvalidData(
                    "invalid raw DTS access-unit length",
                ))
        };
        let mut end = advance(start, header.frame_size().ok_or(CodecError::NeedMoreData)?)?;
        let mut last = match header {
            DtsHeader::Exss(ext) => Some(ext.index),
            _ => None,
        };
        // Core + its ExSS substreams share a single presentation timestamp.
        // A fresh standalone ExSS AU restarts the substream index.
        let mut next = end;
        while let Some(prefix) = self.prefix(reader, &mut next)? {
            if sync::detect(&prefix) != Some(DtsSyncKind::Exss) {
                break;
            }
            let ext = self.extension(reader, next, prefix)?;
            if last.is_some_and(|index| index >= ext.index) {
                if matches!(header, DtsHeader::Exss(_)) {
                    break;
                }
                return Err(CodecError::InvalidData("out-of-order DTS extension"));
            }
            last = Some(ext.index);
            end = advance(next, ext.frame_size)?;
            next = end;
        }
        self.offset = next;
        let range = usize::try_from(start)
            .map_err(|_| CodecError::InvalidData("DTS offset overflow"))?
            ..usize::try_from(end).map_err(|_| CodecError::InvalidData("DTS offset overflow"))?;
        Ok(Some(Unit {
            range,
            header,
            hd: last.is_some(),
        }))
    }
}

impl<R: Read + Seek> PcmStream<R> {
    pub(super) fn open_raw_dts(
        mut reader: R,
        start: u64,
        end: Option<u64>,
        config: DecodeConfig,
        progressive: bool,
    ) -> Result<Self> {
        let mut raw = RawDts {
            offset: start,
            end,
            wave: start != 0,
            config,
        };
        let first = raw.next(&mut reader)?.ok_or(CodecError::NeedMoreData)?;
        // Leave room for VBR fluctuations without reserving the (potentially
        // multi-megabyte) maximum packet size on every open.
        let size = first.range.len();
        let mut packet = Vec::with_capacity(
            size.checked_next_power_of_two()
                .unwrap_or(size)
                .min(config.max_packet_bytes),
        );
        packet.resize(size, 0);
        reader.seek(SeekFrom::Start(first.range.start as u64))?;
        reader.read_exact(&mut packet)?;
        let crate::dts::Playback {
            decoder,
            source_channels,
            frame_samples,
        } = crate::dts::playback(&packet, config)?;
        let sample_rate = decoder.sample_rate();
        let channels = decoder.channels();
        let info = StreamInfo {
            codec: decoder.codec(),
            sample_rate,
            output_channels: channels,
            source_channels,
            duration: None,
            encoder_delay_samples: 0,
            profile_label: if decoder.codec() == crate::CodecKind::DtsLossless {
                "dtsl"
            } else if first.hd {
                "dtsh"
            } else {
                "dtsc"
            }
            .into(),
        };
        let first = first.sample(0, sample_rate, frame_samples)?;
        // Estimate from the first packet when the byte length is known.
        // Otherwise start with about 30 seconds of index space. Neither
        // estimate is trusted for seeking or used as a limit on playback.
        let estimate = match end {
            Some(end) => (end - start).div_ceil(size as u64).clamp(1, 32_768) as usize,
            None => (30 * sample_rate.div_ceil(first.duration)).clamp(1, 4096) as usize,
        };
        let mut index = Vec::with_capacity(estimate);
        let pcm = PcmBuffer {
            sample_rate,
            channels,
            samples: Vec::with_capacity(first.duration as usize * usize::from(channels)),
        };
        index.push(first);
        let mut stream = Self {
            reader,
            decoder,
            info,
            strict_crc: config.strict_crc,
            index,
            raw: Some(raw),
            stopped: false,
            next_packet: 0,
            pending: None,
            discard_until: 0,
            packet,
            pcm,
            cursor: 0,
            error: None,
        };
        if !progressive {
            while stream.raw.is_some() {
                stream.append_raw()?;
            }
        }
        Ok(stream)
    }

    pub(super) fn indexed_end(&self) -> u64 {
        let last = self.index.last().expect("an opened stream has a packet");
        last.pts + u64::from(last.duration)
    }

    pub(super) fn append_raw(&mut self) -> Result<()> {
        let pts = self.indexed_end();
        let Some(raw) = self.raw.as_mut() else {
            return Ok(());
        };
        let Some(unit) = raw.next(&mut self.reader)? else {
            self.raw = None;
            self.info.duration = Some(pcm_duration(pts, self.info.sample_rate));
            return Ok(());
        };
        if self.index.len() >= 2_000_000 {
            return Err(CodecError::InvalidData("too many DTS packets"));
        }
        let sample = unit.sample(pts, self.info.sample_rate, self.index[0].duration)?;
        self.index
            .try_reserve(1)
            .map_err(|_| CodecError::InvalidData("DTS index allocation failed"))?;
        self.packet
            .reserve(sample.range.len().saturating_sub(self.packet.len()));
        self.pcm.samples.reserve(
            (sample.duration as usize * usize::from(self.info.output_channels))
                .saturating_sub(self.pcm.samples.len()),
        );
        self.index.push(sample);
        Ok(())
    }
}
