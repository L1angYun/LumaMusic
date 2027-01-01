//! DTS-HD MA (ETSI TS 102 114 §§7.5 and 8). One output frame per AU.
//! XLL and the optional compatible Core must advance on the same PCM clock.
mod frame;
mod synthesis;

use super::{core::DtsCoreDecoder, core_layout::Layout, exss};
use crate::{
    AudioDecoder, CodecError, CodecKind, DecodeConfig, OutputMode, Packet, PcmBuffer,
    crc::crc16_ccitt,
};
use CodecError::{InvalidData, NeedMoreData, UnsupportedFeature};
use frame::{Buffers, Frame, SYNC};
type Result<T> = std::result::Result<T, CodecError>;

const PBR_MAX: usize = 240 << 10;

#[derive(Clone, Copy, PartialEq, Debug, Default)]
struct Format {
    rate: u32,
    bits: u32,
    storage: u32,
    mask: u32,
    samples: usize,
}

impl Format {
    fn bands(self) -> usize {
        if self.rate > 96000 { 2 } else { 1 }
    }
    fn band_rate(self) -> u32 {
        self.rate / self.bands() as u32
    }
    fn band_samples(self) -> usize {
        self.samples / self.bands()
    }

    // The Core and MA can name the same WAVE side position differently.
    fn accepts_first_header(self, actual: Self) -> bool {
        self.rate == actual.rate
            && self.samples == actual.samples
            && self.mask.count_ones() == actual.mask.count_ones()
            && normalized_mask(self.mask) == normalized_mask(actual.mask)
    }
}

fn normalized_mask(mask: u32) -> u32 {
    (mask & !0x600) | ((mask & 0x600) >> 6)
}

fn checked(bytes: &[u8], strict: bool) -> Result<&[u8]> {
    if bytes.len() < 2 {
        return Err(NeedMoreData);
    }
    if strict && crc16_ccitt(bytes) != 0 {
        return Err(CodecError::ChecksumMismatch);
    }
    Ok(&bytes[..bytes.len() - 2])
}

fn component<'a>(asset: &exss::Components<'a>) -> Result<&'a [u8]> {
    if asset.one_to_one == Some(false) {
        return Err(UnsupportedFeature("XLL non-speaker presentation".into()));
    }
    asset
        .xll
        .ok_or(UnsupportedFeature("DTS-HD without XLL".into()))
}

fn synchronized<'a>(data: &'a [u8], asset: &exss::Components<'_>) -> (&'a [u8], u32) {
    // A packet may start with the preceding frame's tail. Only try the
    // declared offset after sync failed, never search compressed payload.
    if data.starts_with(&SYNC) {
        return (data, 0);
    }
    if asset.xll_sync_present
        && let Some(offset) = asset.xll_sync_offset
    {
        return (&data[offset..], asset.xll_delay_frames);
    }
    (&[], 0)
}

fn has_fragment(tail: &[u8]) -> bool {
    tail.len() > 3 || tail.iter().any(|&byte| byte != 0)
}

struct Pbr {
    bytes: Vec<u8>,
    delay: u32,
}

impl Pbr {
    fn clear(&mut self) {
        self.bytes.clear();
        self.delay = 0;
    }

    fn append(&mut self, data: &[u8]) -> Result<()> {
        if data.len() > PBR_MAX - self.bytes.len() {
            return Err(InvalidData("XLL PBR overflow"));
        }
        self.bytes.extend_from_slice(data);
        Ok(())
    }

    fn read(
        &mut self,
        asset: &exss::Components<'_>,
        strict: bool,
        buffers: &mut Buffers,
    ) -> Result<Option<Frame>> {
        let slice = component(asset)?;
        let mut continuation = slice;
        if !self.bytes.is_empty()
            && let Some(offset) = asset.xll_sync_offset
            && slice[offset..].starts_with(&SYNC)
        {
            // Never use bytes of a confirmed new frame to fill a gap left
            // by a lost packet. A delayed *complete* frame stays queued.
            self.append(&slice[..offset])?;
            continuation = &slice[offset..];
            if !self.bytes.starts_with(&SYNC) || Frame::complete(&self.bytes, strict)?.is_none() {
                self.clear();
            }
        }
        if self.bytes.is_empty() {
            let (data, delay) = synchronized(slice, asset);
            if data.is_empty() {
                return Ok(None);
            }
            // The usual case needs neither a staging copy nor an allocation.
            if delay == 0
                && let Some(frame) = Frame::complete(data, strict)?
            {
                frame.read_data(data, buffers, strict)?;
                let tail = &data[frame.size..];
                if has_fragment(tail) {
                    self.append(tail)?;
                }
                return Ok(Some(frame));
            }
            self.append(data)?;
            self.delay = asset.xll_delay_frames;
            return Ok(None);
        } else {
            self.append(continuation)?;
            self.delay = self.delay.saturating_sub(1);
            // If the pending tail does not start a frame, resynchronize at
            // the new AU's signalled position instead of using stale bytes.
            if !self.bytes.starts_with(&SYNC) && self.bytes.len() >= 4 {
                self.clear();
                let (data, delay) = synchronized(slice, asset);
                if data.is_empty() {
                    return Ok(None);
                }
                self.append(data)?;
                self.delay = delay;
            }
        }
        if self.delay != 0 {
            return Ok(None);
        }
        let Some(frame) = Frame::complete(&self.bytes, strict)? else {
            return Ok(None);
        };
        frame.read_data(&self.bytes, buffers, strict)?;
        self.bytes.drain(..frame.size);
        if !has_fragment(&self.bytes) {
            self.bytes.clear();
        }
        Ok(Some(frame))
    }
}

/// Channel-based Master Audio with optional Core prediction and PBR delay.
pub struct DtsXllDecoder {
    config: DecodeConfig,
    format: Format,
    layout: Layout,
    core: Option<DtsCoreDecoder>,
    pbr: Pbr,
    stream_id: u32,
    previous: Box<Frame>,
    core_ready: bool,
    fragmented: bool,
    buffers: Box<Buffers>,
    scratch: Vec<i32>,
    planes: Vec<Vec<i32>>,
    pcm: Vec<Vec<f32>>,
}

impl DtsXllDecoder {
    pub fn new(first_packet: &[u8], config: DecodeConfig) -> Result<Self> {
        Self::from_unit(&exss::AccessUnit::read(first_packet, config)?, config)
    }

    pub(super) fn from_unit(au: &exss::AccessUnit<'_>, config: DecodeConfig) -> Result<Self> {
        if config.preferred_presentation.is_some_and(|i| i != 0) {
            return Err(UnsupportedFeature("DTS alternate presentation".into()));
        }
        if config.output_mode == OutputMode::BinauralHeadphone {
            return Err(UnsupportedFeature("DTS-HD binaural rendering".into()));
        }
        let asset = au
            .asset
            .as_ref()
            .ok_or(UnsupportedFeature("DTS-HD without an extension".into()))?;
        let raw = component(asset)?;
        let (data, delay) = synchronized(raw, asset);
        let frame = match Frame::parse(data, config.strict_crc) {
            Ok(frame) => Some(frame),
            Err(NeedMoreData) => None,
            Err(e) => return Err(e),
        };
        let incomplete = frame.as_ref().is_none_or(|f| f.size > data.len()) || delay != 0;
        let fragmented = incomplete
            || frame
                .as_ref()
                .is_some_and(|f| has_fragment(&data[f.size..]));
        if au.core.is_none() && (fragmented || asset.xll_delay_frames != 0) {
            return Err(UnsupportedFeature(
                "fragmented or delayed XLL without Core".into(),
            ));
        }
        if au.core.is_some_and(|(_, h)| h.lff == 1) {
            return Err(UnsupportedFeature("DTS fixed-point LFE with LFF=1".into()));
        }
        let core = au
            .core
            .map(|_| DtsCoreDecoder::from_unit(au, config))
            .transpose()?;
        let mut buffers = Box::<Buffers>::default();
        let format = if let Some(f) = &frame {
            if f.has_residual() && core.is_none() {
                return Err(UnsupportedFeature("XLL residual without Core".into()));
            }
            f.prepare(&mut buffers);
            f.format
        } else {
            // Before even the set headers are complete the only known
            // clock and channel layout are those of the compatible layer.
            let c = core.as_ref().ok_or(NeedMoreData)?;
            Format {
                rate: c.sample_rate(),
                samples: c.frame_samples() as usize,
                mask: c.speaker_mask(),
                bits: 0,
                storage: 0,
            }
        };
        if let Some((_, h)) = au.core
            && u64::from(h.sample_rate) * format.samples as u64
                != u64::from(h.nblks) * 32 * u64::from(format.rate)
        {
            return Err(UnsupportedFeature(
                "asynchronous XLL and Core frames".into(),
            ));
        }
        let layout = Layout::lossless(format.mask)?;
        let n = format.samples;
        let ch = layout.full;
        Ok(Self {
            config,
            format,
            layout,
            core,
            pbr: Pbr {
                bytes: Vec::with_capacity(if au.core.is_some() { PBR_MAX } else { 0 }),
                delay: 0,
            },
            stream_id: asset.hd_stream_id,
            previous: Box::default(),
            core_ready: false,
            fragmented,
            buffers,
            scratch: Vec::with_capacity(format.band_samples() + 8),
            planes: vec![vec![0; n]; ch],
            pcm: vec![vec![0.; n]; ch],
        })
    }

    pub fn source_channels(&self) -> u16 {
        self.layout.channels as u16
    }
    pub fn frame_samples(&self) -> u32 {
        self.format.samples as u32
    }

    // Until the first XLL sync, FFmpeg selects its fixed Core output when
    // the ExSS advertises XLL. The fallback includes Core post-processing.
    fn waiting(&mut self, au: &exss::AccessUnit<'_>) -> Result<()> {
        let decoder = self
            .core
            .as_mut()
            .ok_or(UnsupportedFeature("XLL delay without Core".into()))?;
        let fixed = decoder.decode_fixed_fallback(au)?;
        if (fixed.rate, fixed.samples) != (self.format.rate, self.format.samples) {
            return Err(UnsupportedFeature(
                "XLL delay changes the Core output clock".into(),
            ));
        }
        for (&id, dst) in self.layout.speakers().iter().zip(&mut self.planes) {
            if let Some(src) = synthesis::core_plane(fixed, id) {
                for (x, &y) in dst.iter_mut().zip(src) {
                    *x = y << 8;
                }
            } else {
                dst.fill(0);
            }
        }
        self.core_ready = true;
        Ok(())
    }

    // Return the mask actually rendered. decode_i32 always requests all sets.
    fn reconstruct(&mut self, au: &exss::AccessUnit<'_>, native: bool) -> Result<u32> {
        let asset = au.asset.as_ref().ok_or(InvalidData("missing XLL asset"))?;
        if self.stream_id != asset.hd_stream_id {
            self.reset();
            self.stream_id = asset.hd_stream_id;
        }
        if au.core.is_none() && asset.xll_delay_frames != 0 {
            return Err(UnsupportedFeature("XLL delay without Core".into()));
        }
        let frame = match self
            .pbr
            .read(asset, self.config.strict_crc, &mut self.buffers)
        {
            Ok(f) => f,
            Err(e) => {
                self.reset();
                return Err(e);
            }
        };
        self.fragmented |= frame.is_none() || !self.pbr.bytes.is_empty();
        if au.core.is_none() && (frame.is_none() || !self.pbr.bytes.is_empty()) {
            self.reset();
            return Err(UnsupportedFeature("fragmented XLL without Core".into()));
        }
        let waiting = frame.is_none();
        if let Some(f) = frame {
            if self.format.storage == 0 && self.format.accepts_first_header(f.format) {
                self.layout = Layout::lossless(f.format.mask)?;
                self.format = f.format;
            }
            if f.format != self.format {
                self.reset();
                return Err(UnsupportedFeature("XLL stream format change".into()));
            }
            *self.previous = f;
        } else if self.previous.count == 0 {
            self.waiting(au)?;
            return Ok(self.format.mask);
        }
        let f = &self.previous;
        let fixed = match au.core {
            Some((_, h)) => {
                let force_x96 = f.format.band_rate() == 96000 && h.sample_rate == 48000;
                let decoder = self
                    .core
                    .as_mut()
                    .ok_or(UnsupportedFeature("new XLL Core layer".into()))?;
                Some(decoder.decode_fixed(au, force_x96)?)
            }
            None => None,
        };
        // dcadec.c marks RESIDUAL for any packet whose Core was filtered
        // in fixed mode. A cold multi-set stream first renders a recovery AU.
        let recovery =
            waiting || (!self.core_ready && fixed.is_some() && f.count > 1 && f.has_residual());
        self.core_ready = fixed.is_some();
        // Without an embedded mix every set carries independent speakers.
        let active = if native || f.sets[1..f.count].iter().any(|s| !s.mix.embedded) {
            f.count
        } else {
            1
        };
        f.synthesize(
            &mut self.buffers,
            fixed,
            recovery,
            active,
            &mut self.planes,
            &mut self.scratch,
        )?;
        let mask = if native || active > 1 {
            f.format.mask
        } else if f.stereo_matrix(&mut self.planes) {
            6
        } else {
            f.sets[0].mask
        };
        for &id in self.layout.speakers() {
            if mask & (1 << id) != 0 {
                for value in &mut self.planes[self.format.plane(id)] {
                    *value = self.format.left_align(*value);
                }
            }
        }
        Ok(mask)
    }

    /// Append native interleaved PCM, left aligned as in FFmpeg pcm_s32le.
    /// A 24-bit source leaves the low eight bits zero. No downmix is applied.
    pub fn decode_i32(&mut self, packet: &Packet<'_>, dst: &mut Vec<i32>) -> Result<()> {
        self.reconstruct(&exss::AccessUnit::read(packet.data, self.config)?, true)?;
        dst.reserve(self.format.samples * self.layout.channels);
        for i in 0..self.format.samples {
            for &ch in self.layout.native_order() {
                dst.push(self.planes[ch][i]);
            }
        }
        Ok(())
    }
}

impl AudioDecoder for DtsXllDecoder {
    fn codec(&self) -> CodecKind {
        CodecKind::DtsLossless
    }
    fn sample_rate(&self) -> u32 {
        self.format.rate
    }
    fn channels(&self) -> u16 {
        if self.config.output_mode == OutputMode::MultichannelPassthrough {
            self.source_channels()
        } else {
            2
        }
    }

    fn reset(&mut self) {
        self.pbr.clear();
        *self.previous = Frame::default();
        self.core_ready = false;
        if let Some(c) = &mut self.core {
            c.reset();
        }
        // Segment zero always supplies fresh entropy and predictor parameters.
        // No partial segment or decimator history may survive a discontinuity.
        for band in self.buffers.iter_mut().flatten() {
            band.reset();
        }
    }

    fn reset_for_seek(&mut self, preroll_pts: u64) -> u64 {
        self.reset();
        // The source indexes AU boundaries, not XLL offsets. Rebuild a
        // known PBR sequence from its beginning for sample-accurate seeking.
        if self.fragmented { 0 } else { preroll_pts }
    }

    fn flush(&mut self, _out: &mut PcmBuffer) -> Result<()> {
        self.reset();
        Ok(())
    }

    fn decode_packet(&mut self, packet: &Packet<'_>, out: &mut PcmBuffer) -> Result<()> {
        let native = self.config.output_mode == OutputMode::MultichannelPassthrough;
        let au = exss::AccessUnit::read(packet.data, self.config)?;
        // A stream opened on an unmarked continuation has no MA header
        // yet. Preserve the legacy stereo Core rendering until sync. As
        // soon as a PBR fragment is identified, use the fixed bank above.
        if !native
            && self.previous.count == 0
            && self.pbr.bytes.is_empty()
            && let Some(asset) = &au.asset
            && !asset.xll_sync_present
            && !component(asset)?.starts_with(&SYNC)
            && let Some(core) = &mut self.core
        {
            core.decode_compatible(&au, packet.pts_samples, out)?;
            self.core_ready = true;
            self.fragmented = true;
            return Ok(());
        }
        let mask = self.reconstruct(&au, native)?;
        let layout = if mask == self.format.mask {
            self.layout
        } else {
            Layout::lossless(mask)?
        };
        for (&id, dst) in layout.speakers().iter().zip(&mut self.pcm) {
            for (y, &x) in dst.iter_mut().zip(&self.planes[self.format.plane(id)]) {
                *y = x as f32 * (1. / 2147483648.);
            }
        }
        out.sample_rate = self.sample_rate();
        out.channels = self.channels();
        layout.write(&self.pcm, self.format.samples, native, &mut out.samples);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn provisional_core_layout_accepts_equivalent_side_speakers_only() {
        let core = Format {
            rate: 48000,
            samples: 512,
            mask: 0x3f,
            ..Format::default()
        };
        let xll = Format {
            mask: 0x627,
            bits: 20,
            storage: 24,
            ..core
        };
        assert!(core.accepts_first_header(xll));
        assert!(!core.accepts_first_header(Format { mask: 0x1a7, ..xll }));
        assert!(!core.accepts_first_header(Format { rate: 96000, ..xll }));
    }
}
