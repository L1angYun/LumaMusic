//! ISO BMFF and DTS elementary stream playback. No external decoders.
#![forbid(unsafe_code)]

pub mod ac4;
pub mod bitstream;
pub mod container;
pub mod crc;
pub mod dts;
pub mod error;
pub mod probe;
mod report;
pub mod source;
pub use source::PcmStream;

#[cfg(test)]
mod probe_tests;

pub use error::CodecError;

use std::time::Duration;

/// Shared limits for container entries, decoders and the desktop PCM sink.
pub fn valid_audio_format(sample_rate: u32, channels: u16) -> bool {
    (1_000..=768_000).contains(&sample_rate) && (1..=32).contains(&channels)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CodecKind {
    Ac4,
    DtsCore,
    DtsHd,
    DtsLossless,
    DtsUhd,
    DtsExpress,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OutputMode {
    StereoDownmix,
    BinauralHeadphone,
    MultichannelPassthrough,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DecodeConfig {
    pub output_mode: OutputMode,
    pub preferred_presentation: Option<u16>,
    pub strict_crc: bool,
    pub max_packet_bytes: usize,
}

impl Default for DecodeConfig {
    fn default() -> Self {
        Self {
            output_mode: OutputMode::StereoDownmix,
            preferred_presentation: None,
            strict_crc: true,
            max_packet_bytes: 4 * 1024 * 1024,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StreamInfo {
    pub codec: CodecKind,
    pub sample_rate: u32,
    pub output_channels: u16,
    pub source_channels: u16,
    pub duration: Option<Duration>,
    pub encoder_delay_samples: u32,
    pub profile_label: String,
}

/// A borrowed access unit. Times are PCM frames per channel, not MP4 ticks.
#[derive(Debug)]
pub struct Packet<'a> {
    pub data: &'a [u8],
    pub pts_samples: u64,
    pub duration_samples: u32,
    pub is_keyframe: bool,
}

#[derive(Debug, Default)]
pub struct PcmBuffer {
    pub samples: Vec<f32>,
    pub sample_rate: u32,
    pub channels: u16,
}

pub trait AudioDecoder: Send {
    fn codec(&self) -> CodecKind;
    fn sample_rate(&self) -> u32;
    fn channels(&self) -> u16;
    /// Access units needed before a seek target for filter and control history.
    fn seek_preroll(&self) -> usize {
        2
    }
    /// A codec whose fractional sample clock is anchored to the stream
    /// may validate media ticks and specify its own per-packet PCM count.
    /// By default the source scales the two media timestamps directly.
    fn indexed_duration(
        &self,
        _ordinal: usize,
        _timescale: u32,
        _ticks: u32,
    ) -> Result<Option<u32>, CodecError> {
        Ok(None)
    }
    /// A lapped transform can require the next packet to finish this one.
    /// In this case the first call after reset yields nothing. Later calls
    /// yield the preceding packet, and flush emits the final one.
    fn needs_lookahead(&self) -> bool {
        false
    }
    fn flush(&mut self, _out: &mut PcmBuffer) -> Result<(), CodecError> {
        Ok(())
    }
    /// Append interleaved PCM to the caller's cleared buffer.
    fn decode_packet(&mut self, packet: &Packet<'_>, out: &mut PcmBuffer)
    -> Result<(), CodecError>;
    fn reset(&mut self);
    /// Reset before a seek. A decoder with additional long-lived state
    /// may request an earlier packet boundary to restore that state.
    fn reset_for_seek(&mut self, preroll_pts: u64) -> u64 {
        self.reset();
        preroll_pts
    }
    /// Restore a packet-indexed clock when restarting at a sync point.
    fn reset_at_packet(&mut self, _ordinal: usize, preroll_pts: u64) -> u64 {
        self.reset_for_seek(preroll_pts)
    }
}
