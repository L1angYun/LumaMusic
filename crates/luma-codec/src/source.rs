//! MP4 and elementary DTS playback with lazy reads and sample-accurate seeking.
mod raw_dts;

use self::raw_dts::RawDts;
use crate::{
    AudioDecoder, CodecError, CodecKind, DecodeConfig, OutputMode, Packet, PcmBuffer, StreamInfo,
    ac4::Ac4Decoder,
    container::mp4::{self, Sample, Track},
    dts::{self, DtsUhdDecoder},
    probe,
};
use std::{
    io::{Read, Seek, SeekFrom},
    time::Duration,
};

pub struct PcmStream<R: Read + Seek> {
    reader: R,
    decoder: Box<dyn AudioDecoder>,
    info: StreamInfo,
    strict_crc: bool,
    // The owned index is converted once from media ticks to PCM frames.
    index: Vec<Sample>,
    // Present only while a progressive DTS stream still has unindexed data.
    raw: Option<RawDts>,
    stopped: bool,
    next_packet: usize,
    pending: Option<usize>,
    discard_until: u64,
    packet: Vec<u8>,
    pcm: PcmBuffer,
    cursor: usize,
    error: Option<CodecError>,
}

impl<R: Read + Seek> PcmStream<R> {
    /// Open a complete file. Only UnsupportedFormat is eligible for fallback.
    /// When supplied, byte_len must be the exact length of the file.
    pub fn open(
        mut reader: R,
        byte_len: Option<u64>,
        config: DecodeConfig,
    ) -> Result<Self, CodecError> {
        let len = match byte_len {
            Some(len) => len,
            None => reader.seek(SeekFrom::End(0))?,
        };
        Self::open_indexed(reader, Some(len), config, false)
    }

    /// Open an in-progress download. byte_len is the final content length
    /// when known, never the number of buffered bytes. For a trailing moov
    /// or fragmented index, retry with open once the download is complete.
    pub fn open_progressive(
        reader: R,
        byte_len: Option<u64>,
        config: DecodeConfig,
    ) -> Result<Self, CodecError> {
        Self::open_indexed(reader, byte_len, config, true)
    }

    fn open_indexed(
        mut reader: R,
        byte_len: Option<u64>,
        config: DecodeConfig,
        progressive: bool,
    ) -> Result<Self, CodecError> {
        if config.max_packet_bytes == 0 {
            return Err(CodecError::InvalidData("empty packet budget"));
        }
        match probe::identify(&mut reader, byte_len)? {
            probe::Input::Mp4 => (),
            probe::Input::RawDts { start, end } => {
                let mut stream = Self::open_raw_dts(reader, start, end, config, progressive)?;
                if progressive && stream.info.codec == CodecKind::DtsLossless {
                    // A PBR opening packet can be a small fragment. Use one
                    // native PCM frame as a size estimate for subsequent AUs.
                    let bytes = (stream.index[0].duration as usize)
                        .saturating_mul(usize::from(stream.info.source_channels) * size_of::<i32>())
                        .min(config.max_packet_bytes);
                    stream
                        .packet
                        .try_reserve_exact(bytes.saturating_sub(stream.packet.len()))
                        .map_err(|_| CodecError::InvalidData("XLL packet buffer too large"))?;
                }
                return Ok(stream);
            }
            probe::Input::RawAc4 => {
                if !progressive {
                    probe::inspect_with_limit(&mut reader, byte_len, config.max_packet_bytes)?;
                }
                return Err(CodecError::UnsupportedFeature("raw AC-4 playback".into()));
            }
        }
        let tracks = mp4::playback_tracks(&mut reader, byte_len, progressive)?;
        let mut unsupported = CodecError::UnsupportedFormat;
        let mut buf = Vec::new();
        let single_track = tracks.len() == 1;
        for mut track in tracks {
            let Some(first) = track.samples.first() else {
                continue;
            };
            let entry = track
                .descriptions
                .get(first.description_index)
                .ok_or(CodecError::InvalidData("missing sample description"))?;
            let desc = probe::description(&mut reader, entry, &mut buf)?;
            match desc.codec {
                Some(CodecKind::Ac4) => {
                    // Annex E: the sample entry can advertise stereo even for
                    // a 5.1 presentation. Resolve the first TOC before the
                    // sink is opened, without consuming any filter history.
                    if first.range.is_empty() || first.range.len() > config.max_packet_bytes {
                        return Err(CodecError::InvalidData("invalid AC-4 packet size"));
                    }
                    reader.seek(SeekFrom::Start(first.range.start as u64))?;
                    buf.resize(first.range.len(), 0);
                    reader.read_exact(&mut buf)?;
                    let raw = crate::ac4::sync::sample_payload(&buf)?;
                    let decoder = match Ac4Decoder::from_frame(raw, config) {
                        Ok(decoder) => decoder,
                        Err(err @ CodecError::UnsupportedFeature(_)) => {
                            unsupported = err;
                            continue;
                        }
                        Err(err) => return Err(err),
                    };
                    track.descriptions[first.description_index].channels =
                        decoder.source_channels();
                    return Self::with_decoder(reader, track, Box::new(decoder), config);
                }
                Some(CodecKind::DtsUhd) if single_track => {
                    let decoder = DtsUhdDecoder::new(&desc, config)?;
                    return Self::with_decoder(reader, track, Box::new(decoder), config);
                }
                Some(CodecKind::DtsCore | CodecKind::DtsHd | CodecKind::DtsLossless) => {
                    // ddts can describe the HD presentation, which can differ in
                    // both rate and channel count from its compatible Core.
                    if first.range.is_empty() || first.range.len() > config.max_packet_bytes {
                        return Err(CodecError::InvalidData("invalid DTS packet size"));
                    }
                    reader.seek(SeekFrom::Start(first.range.start as u64))?;
                    buf.resize(first.range.len(), 0);
                    reader.read_exact(&mut buf)?;
                    let decoder = match dts::playback(&buf, config) {
                        Ok(decoder) => decoder,
                        Err(err @ CodecError::UnsupportedFeature(_)) => {
                            unsupported = err;
                            continue;
                        }
                        Err(err) => return Err(err),
                    };
                    track.descriptions[first.description_index].channels = decoder.source_channels;
                    return Self::with_decoder(reader, track, decoder.decoder, config);
                }
                Some(CodecKind::DtsExpress) => {
                    unsupported = CodecError::UnsupportedFeature("DTS Express (LBR)".into())
                }
                Some(_) => {
                    unsupported =
                        CodecError::UnsupportedFeature("DTS profile or track layout".into())
                }
                None => (),
            }
        }
        Err(unsupported)
    }

    /// Use a caller-configured decoder for one indexed, continuous MP4 track.
    /// Each access unit must yield exactly its declared number of PCM frames.
    /// The decoder owns presentation selection and downmixing.
    pub fn with_decoder(
        reader: R,
        mut track: Track,
        decoder: Box<dyn AudioDecoder>,
        config: DecodeConfig,
    ) -> Result<Self, CodecError> {
        let sample_rate = decoder.sample_rate();
        let channels = decoder.channels();
        if track.timescale == 0
            || !crate::valid_audio_format(sample_rate, channels)
            || (config.output_mode != OutputMode::MultichannelPassthrough && channels != 2)
        {
            return Err(CodecError::InvalidData("invalid PCM format"));
        }
        let first = track
            .samples
            .first()
            .ok_or(CodecError::NeedCompleteStream)?;
        let description = first.description_index;
        let desc = track
            .descriptions
            .get(description)
            .ok_or(CodecError::InvalidData("missing sample description"))?;
        if !(1..=32).contains(&desc.channels) {
            return Err(CodecError::InvalidData("invalid source channel count"));
        }
        let scale = |t: u64| {
            u64::try_from(u128::from(t) * u128::from(sample_rate) / u128::from(track.timescale))
                .map_err(|_| CodecError::InvalidData("PCM timestamp overflow"))
        };
        let mut end = first.pts;
        let start = scale(end)?;
        let mut pcm_end = start;
        let mut max_size = 0;
        let mut max_duration = 0;
        for (ordinal, s) in track.samples.iter_mut().enumerate() {
            if s.pts != end || s.description_index != description {
                return Err(CodecError::UnsupportedFeature(
                    "discontinuous audio track".into(),
                ));
            }
            if s.range.is_empty() || s.range.len() > config.max_packet_bytes {
                return Err(CodecError::InvalidData("invalid packet size"));
            }
            max_size = max_size.max(s.range.len());
            end = end
                .checked_add(u64::from(s.duration))
                .ok_or(CodecError::InvalidData("packet timestamp overflow"))?;
            // Keep validating the original media timestamps separately.
            // The codec may round at a different fractional phase than
            // the MP4 time origin, especially after a cut.
            let tick_end = scale(end)?;
            s.pts = pcm_end;
            pcm_end = match decoder.indexed_duration(ordinal, track.timescale, s.duration)? {
                Some(count) => pcm_end
                    .checked_add(u64::from(count))
                    .ok_or(CodecError::InvalidData("PCM timestamp overflow"))?,
                None => tick_end,
            };
            s.duration = pcm_end
                .checked_sub(s.pts)
                .and_then(|n| u32::try_from(n).ok())
                .filter(|n| *n != 0)
                .ok_or(CodecError::InvalidData("invalid PCM duration"))?;
            max_duration = max_duration.max(s.duration);
        }
        let frames = pcm_end - start;
        let duration = pcm_duration(frames, sample_rate);
        let info = StreamInfo {
            codec: decoder.codec(),
            sample_rate,
            output_channels: channels,
            source_channels: desc.channels,
            duration: Some(duration),
            encoder_delay_samples: 0,
            profile_label: String::from_utf8_lossy(&desc.fourcc).into_owned(),
        };
        let mut packet = Vec::new();
        packet
            .try_reserve_exact(max_size)
            .map_err(|_| CodecError::InvalidData("packet buffer too large"))?;
        // Reserve before playback, including the first packet. Container
        // timestamps are untrusted. Bound the initial reserve, even if
        // an unusually long XLL frame will require subsequent growth.
        let pcm_capacity = match info.codec {
            CodecKind::DtsCore | CodecKind::DtsHd | CodecKind::DtsLossless => {
                max_duration.min(8192) as usize * usize::from(channels)
            }
            _ => 0,
        };
        Ok(Self {
            reader,
            decoder,
            info,
            strict_crc: config.strict_crc,
            index: track.samples,
            raw: None,
            stopped: false,
            next_packet: 0,
            pending: None,
            discard_until: 0,
            packet,
            pcm: PcmBuffer {
                sample_rate,
                channels,
                samples: Vec::with_capacity(pcm_capacity),
            },
            cursor: 0,
            error: None,
        })
    }

    pub fn info(&self) -> &StreamInfo {
        &self.info
    }

    pub fn total_duration(&self) -> Option<Duration> {
        self.info.duration
    }

    /// Number of indexed access units, once the entire timeline is known.
    pub fn packet_count(&self) -> Option<usize> {
        self.raw.is_none().then_some(self.index.len())
    }

    /// Position relative to the first sample. Decode and discard keyframe
    /// pre-roll lazily on the next read, including any partial output packet.
    pub fn try_seek(&mut self, pos: Duration) -> Result<(), CodecError> {
        if self.info.duration.is_some_and(|d| pos > d) {
            return Err(CodecError::SeekFailed("past end of track"));
        }
        let offset = pos.as_nanos() * u128::from(self.info.sample_rate) / 1_000_000_000;
        let target = u64::try_from(offset)
            .ok()
            .and_then(|n| self.index[0].pts.checked_add(n))
            .ok_or(CodecError::SeekFailed("position overflow"))?;
        while self.raw.is_some() && self.indexed_end() <= target {
            self.append_raw()?;
        }
        if target > self.indexed_end() {
            return Err(CodecError::SeekFailed("past end of track"));
        }
        let landing = self
            .index
            .partition_point(|s| s.pts + u64::from(s.duration) <= target);
        self.next_packet = if landing == self.index.len() {
            landing
        } else {
            // AC-4 I-frames can restart entropy decoding, but their first
            // samples still use the preceding overlap. Pre-roll even when
            // the target itself is an I-frame, including all-sync MP4s.
            let before = match self.info.codec {
                CodecKind::Ac4 => landing.saturating_sub(self.decoder.seek_preroll()),
                // Include the 512-tap synthesis history, LFE interpolator
                // and prior predictor samples even on all-sync tracks.
                CodecKind::DtsCore | CodecKind::DtsHd | CodecKind::DtsLossless => {
                    landing.saturating_sub(4)
                }
                _ => landing,
            };
            let sync = self.index[..=before]
                .iter()
                .rposition(|s| s.is_keyframe)
                .unwrap_or(0);
            // ACE restarts its syntax at sync points. Prime the preceding
            // group as well for the lapped transform and recursive filters.
            if self.info.codec == CodecKind::DtsUhd && sync > 0 {
                self.index[..sync]
                    .iter()
                    .rposition(|s| s.is_keyframe)
                    .unwrap_or(0)
            } else {
                sync
            }
        };
        self.pending = None;
        self.discard_until = target;
        if let Some(packet) = self.index.get(self.next_packet) {
            let restart = self.decoder.reset_at_packet(self.next_packet, packet.pts);
            if restart < packet.pts {
                self.next_packet = self.index.partition_point(|s| s.pts < restart);
            }
        } else {
            self.decoder.reset();
        }
        self.pcm.samples.clear();
        self.cursor = 0;
        self.error = None;
        self.stopped = false;
        Ok(())
    }

    fn refill(&mut self) -> Result<(), CodecError> {
        self.pcm.samples.clear();
        self.cursor = 0;
        loop {
            if self.next_packet == self.index.len() && self.raw.is_some() {
                self.append_raw()?;
            }
            let output_index = if let Some(s) = self.index.get(self.next_packet) {
                let index = self.next_packet;
                self.next_packet += 1;
                self.reader.seek(SeekFrom::Start(s.range.start as u64))?;
                self.packet.resize(s.range.len(), 0);
                self.reader.read_exact(&mut self.packet)?;
                let packet = Packet {
                    data: &self.packet,
                    pts_samples: s.pts,
                    duration_samples: s.duration,
                    is_keyframe: s.is_keyframe,
                };
                match self.decoder.decode_packet(&packet, &mut self.pcm) {
                    Err(CodecError::ChecksumMismatch | CodecError::InvalidData(_))
                        if !self.strict_crc =>
                    {
                        self.pcm.samples.clear();
                        // A skipped packet still consumed one step of the
                        // fractional clock, even if its successor is a splice.
                        if self.info.codec == CodecKind::Ac4
                            && let Some(next) = self.index.get(self.next_packet)
                        {
                            self.decoder.reset_at_packet(self.next_packet, next.pts);
                        } else {
                            self.decoder.reset();
                        }
                        self.pending = None;
                        // A predictive ACE packet cannot restore its own
                        // stream set after a CRC error discarded the setup.
                        if self.info.codec == CodecKind::DtsUhd {
                            while self
                                .index
                                .get(self.next_packet)
                                .is_some_and(|s| !s.is_keyframe)
                            {
                                self.next_packet += 1;
                            }
                        }
                        continue;
                    }
                    other => other?,
                }
                if self.decoder.needs_lookahead() {
                    let Some(previous) = self.pending.replace(index) else {
                        if !self.pcm.samples.is_empty() {
                            return Err(CodecError::InvalidData("unexpected PCM during lookahead"));
                        }
                        continue;
                    };
                    previous
                } else {
                    index
                }
            } else if let Some(index) = self.pending.take() {
                self.decoder.flush(&mut self.pcm)?;
                index
            } else {
                break;
            };
            let s = &self.index[output_index];
            let channels = usize::from(self.info.output_channels);
            if self.pcm.channels != self.info.output_channels
                || self.pcm.sample_rate != self.info.sample_rate
                || (s.duration as usize).checked_mul(channels) != Some(self.pcm.samples.len())
            {
                return Err(CodecError::InvalidData("unexpected PCM format or length"));
            }
            let skip = self.discard_until.saturating_sub(s.pts);
            if skip < u64::from(s.duration) {
                self.cursor = skip as usize * channels;
                break;
            }
            self.pcm.samples.clear();
        }
        Ok(())
    }

    /// Fallible alternative to iteration. Failures stop decoding until seek.
    pub fn try_next(&mut self) -> Result<Option<f32>, CodecError> {
        if self.stopped {
            return Ok(None);
        }
        if self.cursor == self.pcm.samples.len() {
            if let Err(err) = self.refill() {
                self.pcm.samples.clear();
                self.next_packet = self.index.len();
                self.pending = None;
                self.stopped = true;
                return Err(err);
            }
            if self.pcm.samples.is_empty() {
                return Ok(None);
            }
        }
        let value = self.pcm.samples[self.cursor];
        self.cursor += 1;
        Ok(Some(value))
    }

    /// Retrieve a terminal failure observed via `Iterator::next`.
    pub fn take_error(&mut self) -> Option<CodecError> {
        self.error.take()
    }
}

fn pcm_duration(frames: u64, sample_rate: u32) -> Duration {
    let rate = u64::from(sample_rate);
    Duration::new(
        frames / rate,
        ((frames % rate * 1_000_000_000).div_ceil(rate)) as u32,
    )
}

impl<R: Read + Seek> Iterator for PcmStream<R> {
    type Item = f32;

    fn next(&mut self) -> Option<f32> {
        match self.try_next() {
            Ok(value) => value,
            Err(err) => {
                self.error = Some(err);
                None
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{CodecKind, container::mp4::Description};
    use std::io::Cursor;

    // Differential stereo fixture. Missing a reset or the previous keyframe
    // changes the samples returned after a seek.
    struct Deltas(u8);

    impl AudioDecoder for Deltas {
        fn codec(&self) -> CodecKind {
            CodecKind::Ac4
        }
        fn sample_rate(&self) -> u32 {
            2000
        }
        fn channels(&self) -> u16 {
            2
        }
        fn reset(&mut self) {
            self.0 = 0;
        }
        fn decode_packet(
            &mut self,
            packet: &Packet<'_>,
            out: &mut PcmBuffer,
        ) -> Result<(), CodecError> {
            assert!(out.samples.is_empty());
            assert_eq!(packet.duration_samples, 2);
            assert_eq!(packet.pts_samples, if packet.is_keyframe { 20 } else { 22 });
            for &byte in packet.data {
                if byte == 255 {
                    return Err(CodecError::ChecksumMismatch);
                }
                self.0 += byte;
                let sample = f32::from(self.0) / 16.0;
                out.samples.extend([sample, -sample]);
            }
            Ok(())
        }
    }

    fn track() -> Track {
        Track {
            id: 1,
            timescale: 1000,
            descriptions: vec![Description {
                fourcc: *b"ac-4",
                channels: 6,
                sample_rate: 2000,
                configs: vec![],
            }],
            samples: vec![
                Sample {
                    range: 1..3,
                    pts: 10,
                    duration: 1,
                    description_index: 0,
                    is_keyframe: true,
                },
                Sample {
                    range: 4..6,
                    pts: 11,
                    duration: 1,
                    description_index: 0,
                    is_keyframe: false,
                },
            ],
        }
    }

    fn stream(data: &[u8]) -> PcmStream<Cursor<&[u8]>> {
        PcmStream::with_decoder(
            Cursor::new(data),
            track(),
            Box::new(Deltas(0)),
            DecodeConfig {
                strict_crc: true,
                ..DecodeConfig::default()
            },
        )
        .unwrap()
    }

    #[test]
    fn progressive_core_reuses_packet_pcm_and_index_storage() {
        let audio = crate::probe_tests::dts_core_pcm::frame().repeat(64);
        for len in [Some(audio.len() as u64), None] {
            let mut stream =
                PcmStream::open_progressive(Cursor::new(&audio), len, DecodeConfig::default())
                    .unwrap();
            let capacities = |s: &PcmStream<Cursor<&Vec<u8>>>| {
                (
                    s.packet.capacity(),
                    s.pcm.samples.capacity(),
                    s.index.capacity(),
                )
            };
            let initial = capacities(&stream);
            assert_eq!(stream.by_ref().count(), 64 * 512 * 2);
            assert!(stream.take_error().is_none());
            assert_eq!(capacities(&stream), initial);
        }
    }

    #[test]
    fn open_distinguishes_fallback_protection_and_missing_dsp() {
        fn open(data: &[u8]) -> Result<(), CodecError> {
            PcmStream::open(
                Cursor::new(data),
                Some(data.len() as u64),
                DecodeConfig::default(),
            )
            .map(|_| ())
        }

        assert!(matches!(
            open(b"fLaC\x80\0\0\0"),
            Err(CodecError::UnsupportedFormat)
        ));
        let mut protected = b"\0\0\0\x10ftypisom\0\0\0\0\0\0\0\x20pssh".to_vec();
        protected.extend([0; 24]);
        assert!(matches!(open(&protected), Err(CodecError::EncryptedStream)));

        let ac4 = [0xac, 0x40, 0, 5, 0x80, 7, 0x60, 0x80, 0];
        assert!(matches!(open(&ac4), Err(CodecError::UnsupportedFeature(_))));
        let small = DecodeConfig {
            max_packet_bytes: 4,
            ..DecodeConfig::default()
        };
        assert!(matches!(
            PcmStream::open(Cursor::new(ac4), None, small),
            Err(CodecError::InvalidData(_) | CodecError::NeedMoreData)
        ));
    }

    #[test]
    fn interleaving_timescale_and_keyframe_seek() {
        let mut pcm = stream(&[0, 1, 1, 0, 2, 4]);
        assert_eq!(pcm.total_duration(), Some(Duration::from_millis(2)));
        assert_eq!(pcm.info().source_channels, 6);
        assert_eq!(pcm.next(), Some(0.0625));
        pcm.try_seek(Duration::from_micros(1500)).unwrap();
        assert_eq!(pcm.by_ref().collect::<Vec<_>>(), [0.5, -0.5]);
        pcm.try_seek(Duration::ZERO).unwrap();
        assert!(pcm.try_seek(Duration::from_secs(1)).is_err());
        assert_eq!(
            pcm.by_ref().collect::<Vec<_>>(),
            [0.0625, -0.0625, 0.125, -0.125, 0.25, -0.25, 0.5, -0.5]
        );
        assert!(pcm.take_error().is_none());
    }

    #[test]
    fn ac4_seek_warms_overlap_even_on_a_sync_sample() {
        let mut indexed = track();
        for n in 2..8 {
            indexed.samples.push(Sample {
                range: 1..3,
                pts: 10 + n,
                duration: 1,
                description_index: 0,
                is_keyframe: n == 4,
            });
        }
        let mut pcm = PcmStream::with_decoder(
            Cursor::new([]),
            indexed,
            Box::new(Deltas(0)),
            DecodeConfig::default(),
        )
        .unwrap();
        for (ms, expected) in [(4, 0), (5, 0), (6, 4), (8, 8)] {
            pcm.try_seek(Duration::from_millis(ms)).unwrap();
            assert_eq!(pcm.next_packet, expected);
            assert_eq!(pcm.discard_until, 20 + 2 * ms);
        }
        for sample in &mut pcm.index {
            sample.is_keyframe = true;
        }
        pcm.try_seek(Duration::from_micros(6500)).unwrap();
        assert_eq!(pcm.next_packet, 4);
        assert_eq!(pcm.discard_until, 33);
    }

    #[test]
    fn io_and_decode_failures_are_distinct_from_eof() {
        let mut pcm = stream(&[0, 1, 1, 0]);
        assert_eq!(pcm.by_ref().count(), 4);
        assert!(matches!(pcm.take_error(), Some(CodecError::Io(_))));
        assert_eq!(pcm.next(), None);
        let mut pcm = stream(&[0, 1, 255, 0, 2, 4]);
        assert!(matches!(pcm.try_next(), Err(CodecError::ChecksumMismatch)));
        assert_eq!(pcm.next(), None, "never emit a partially decoded packet");
    }

    #[test]
    fn relaxed_crc_discards_partial_output_and_resets_predictor() {
        let mut pcm = PcmStream::with_decoder(
            Cursor::new([0, 1, 255, 0, 2, 4]),
            track(),
            Box::new(Deltas(0)),
            DecodeConfig {
                strict_crc: false,
                ..DecodeConfig::default()
            },
        )
        .unwrap();
        assert_eq!(
            pcm.by_ref().collect::<Vec<_>>(),
            [0.125, -0.125, 0.375, -0.375]
        );
        assert!(pcm.take_error().is_none());
    }

    #[test]
    fn invalid_dimensions_fail_before_packet_allocation() {
        let open = |track| {
            PcmStream::with_decoder(
                Cursor::new(&[]),
                track,
                Box::new(Deltas(0)),
                DecodeConfig::default(),
            )
        };
        let mut oversized = track();
        oversized.samples[0].range = 0..usize::MAX;
        assert!(open(oversized).is_err());
        let mut overflow = track();
        overflow.samples[0].pts = u64::MAX;
        assert!(open(overflow).is_err());
        let mut invalid = track();
        invalid.timescale = 0;
        assert!(open(invalid).is_err());
        let mut invalid = track();
        invalid.descriptions[0].channels = 0;
        assert!(open(invalid).is_err());
    }
}
