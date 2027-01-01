//! Consecutive audio substreams form one presentation access unit. The
//! presentation format stays fixed across packets, while data indices,
//! independence flags, transform sizes and control data are read afresh.
use super::{
    acpl, asf, aspx, compand,
    downmix::Mix,
    imdct, qmf,
    resample::Resampler,
    selection::{self, Format, unsupported},
    sync, toc,
};
use crate::{
    AudioDecoder, CodecError, CodecKind, DecodeConfig, OutputMode, Packet, PcmBuffer,
    bitstream::BitReader,
};
use CodecError::{InvalidData, UnsupportedFeature};
use rustfft::num_complex::Complex32;
use std::collections::VecDeque;
const FULL_SCALE: f32 = 8_388_608.;
type Result<T> = std::result::Result<T, CodecError>;
type Slot = [Complex32; 64];

pub struct Ac4Decoder {
    format: Format,
    output: OutputMode,
    first_phase: u16,
    state: State,
}

#[derive(Default)]
struct State {
    clock: toc::Timing,
    transforms: Vec<imdct::Synthesis>,
    extended: Option<Box<Extended>>,
    codec: Option<u32>,
    resampler: Resampler,
    mix: Mix,
}

#[derive(Default)]
struct Extended {
    banks: Vec<qmf::Bank>,
    alignment: Vec<Vec<f32>>,
    bypass: Vec<Vec<Slot>>,
    controls: VecDeque<(compand::Control, Mix)>,
    extension: aspx::Extension,
    coupling: acpl::Coupling,
}

// The PCM delay can exceed a complete core frame. Keep the oldest
// sample first, even when only part of the delay line is consumed.
fn delay<T: Copy>(data: &mut [T], history: &mut [T]) {
    if data.len() >= history.len() {
        data.rotate_right(history.len());
        data[..history.len()].swap_with_slice(history);
    } else {
        history[..data.len()].swap_with_slice(data);
        history.rotate_left(data.len());
    }
}

fn audio(data: &[u8]) -> Result<BitReader<'_>> {
    // Part 2 §6.2.2.2. The length excludes both this prefix and metadata.
    let mut size = BitReader::new(data);
    let mut bytes = size.read_u32(15)? as u64;
    if size.read_bool()? {
        bytes += u64::from(size.variable_bits(7)?) << 15;
    }
    let len = usize::try_from(bytes).map_err(|_| CodecError::NeedMoreData)?;
    let payload = data[size.position() / 8..]
        .get(..len)
        .ok_or(CodecError::NeedMoreData)?;
    Ok(BitReader::new(payload))
}

impl Extended {
    fn process(
        &mut self,
        fmt: Format,
        pcm: &mut [Vec<f32>],
        count: usize,
        control: compand::Control,
        mix: Mix,
        coupled: bool,
    ) -> Result<Mix> {
        let t = fmt.timing;
        self.controls.push_back((control, mix));
        let (control, mix) = if self.controls.len() > t.d_ctrl {
            self.controls.pop_front().unwrap()
        } else {
            *self.controls.front().unwrap()
        };
        self.banks.resize_with(pcm.len(), qmf::Bank::default);
        self.alignment.resize_with(pcm.len(), || vec![0.; t.d_pcm]);
        let mut slots = Vec::with_capacity(pcm.len());
        for ((samples, history), bank) in
            pcm.iter_mut().zip(&mut self.alignment).zip(&mut self.banks)
        {
            delay(samples, history);
            slots.push(bank.analyze(samples));
        }
        self.extension.apply(
            &mut slots[..count],
            control.with_lower_band(self.coupling.lower_band()),
        )?;
        // Partial side tracks and LFE bypass both companding and A-SPX,
        // but still need the same QMF history as the extended channels.
        let lag = if t.base >= 1536 { 6 } else { 3 };
        self.bypass
            .resize_with(pcm.len() - count, || vec![[Complex32::ZERO; 64]; lag]);
        for (q, history) in slots[count..].iter_mut().zip(&mut self.bypass) {
            delay(q, history);
        }
        // Empirical full-scale calibration from the local broadcast captures.
        // Use Q15 levels on direct bands (including LFE), retaining the
        // original Q23 scale after nonlinear expansion. Convert once, before
        // coupling and synthesis, without any per-frame level normalization.
        for (ch, q) in slots.iter_mut().enumerate() {
            let direct = if ch >= count || !control.expands(ch) {
                64
            } else {
                self.coupling.lower_band()
            };
            if direct > 0 {
                for slot in q {
                    for value in &mut slot[..direct] {
                        *value *= FULL_SCALE / 32_768.;
                    }
                }
            }
        }
        if coupled {
            self.coupling.apply(&mut slots[..fmt.channels.min(5)])?;
        }
        for ((q, samples), bank) in slots.iter().zip(pcm).zip(&mut self.banks) {
            bank.synthesize(q, samples);
        }
        Ok(mix)
    }
}

impl State {
    fn core(
        &mut self,
        fmt: Format,
        mut bits: BitReader<'_>,
        hs: Option<&mut BitReader<'_>>,
        seq: u16,
        iframe: bool,
        legacy: bool,
    ) -> Result<(Vec<Vec<f32>>, Mix)> {
        let t = fmt.timing;
        let mode = bits.read_u32([1, 2, 1, 3, 3][fmt.mode as usize])?;
        if mode > 4 {
            return Err(unsupported(
                fmt.id,
                format_args!("reserved 5_X codec mode {mode} for"),
            ));
        }
        if fmt.mult > 1 && mode != 0 {
            return Err(unsupported(
                fmt.id,
                "high sampling frequency with A-SPX for",
            ));
        }
        if legacy && mode >= 2 {
            return Err(unsupported(fmt.id, "legacy A-CPL"));
        }
        if let Some(previous) = self.codec.replace(mode)
            && previous != mode
        {
            if !iframe {
                return Err(InvalidData("AC-4 codec mode changed outside I-frame"));
            }
            // ACPL_1 and ACPL_2 share the same A-SPX masters. The queued
            // coupling configuration decides when the new side bands apply.
            if !matches!((previous, mode), (2 | 3, 2 | 3)) {
                self.extended = None;
            }
        }
        let coupled = mode >= 2;
        let count = match (fmt.mode, mode) {
            (_, 0) => 0,
            (_, 1) => fmt.channels.min(5),
            (1, _) => 1,
            (_, 4) => 2,
            _ => 3,
        };
        let extended = if mode != 0 {
            let ext = self.extended.get_or_insert_with(Box::default);
            if iframe {
                ext.extension.configure(&mut bits, fmt.rate == 44_100)?;
                if coupled {
                    ext.coupling.configure(&mut bits, fmt.mode, mode)?;
                }
            }
            Some(ext)
        } else {
            None
        };
        let lfe = if fmt.mode == 4 {
            Some(asf::lfe(&mut bits, seq, t.base, fmt.mult)?)
        } else {
            None
        };
        let control = if count > 0 {
            Some(compand::Control::read(&mut bits, count)?)
        } else {
            None
        };
        let spectra = asf::decode(&mut bits, seq, t.base, fmt.mult, fmt.mode, mode, hs).map_err(
            |e| match e {
                UnsupportedFeature(s) => unsupported(fmt.id, s.trim_start_matches("AC-4 ")),
                other => other,
            },
        )?;
        self.transforms
            .resize_with(fmt.channels, || imdct::Synthesis::new(fmt.mult));
        let mut pcm = vec![vec![0.; t.base * fmt.mult]; fmt.channels];
        for (ch, spec) in spectra
            .iter()
            .enumerate()
            .chain(lfe.as_ref().map(|s| (5, s)))
        {
            self.transforms[ch].render(&spec.lines, &spec.windows, &mut pcm[ch])?;
        }
        for (synthesis, channel) in self
            .transforms
            .iter_mut()
            .zip(&mut pcm)
            .take(fmt.channels.min(5))
            .skip(spectra.len())
        {
            synthesis.finish_side(channel);
        }
        let mut mix = self.mix;
        if let (Some(ext), Some(control)) = (extended, control) {
            ext.extension
                .read(&mut bits, iframe, t.base, count, t.d_ctrl)?;
            if coupled {
                ext.coupling.read(&mut bits, iframe, t.d_ctrl)?;
            }
            mix = ext.process(fmt, &mut pcm, count, control, mix, coupled)?;
        }
        Ok((pcm, mix))
    }
}

impl Ac4Decoder {
    /// Configure from one raw access unit without advancing synthesis state.
    /// As required by Annex E, the TOC takes precedence over container hints.
    pub fn from_frame(raw: &[u8], config: DecodeConfig) -> Result<Self> {
        let preferred = config.preferred_presentation.map(u32::from);
        let frame = selection::parse(raw, preferred)?;
        let first_phase = frame.header.sequence_counter % 5;
        let fresh = |format| Self {
            format,
            output: config.output_mode,
            first_phase,
            state: State::default(),
        };
        let format = frame.select(preferred, config.output_mode, |candidate| {
            let duration = candidate.timing.samples_scaled(first_phase, candidate.mult);
            fresh(candidate)
                .render_frame(raw, &frame, first_phase, duration)
                .map(drop)
        })?;
        Ok(fresh(format))
    }

    fn phase_at(&self, ordinal: usize) -> u16 {
        (self.first_phase + (ordinal % 5) as u16) % 5
    }

    pub(crate) fn source_channels(&self) -> u16 {
        self.format.channels as u16
    }
    fn render(&mut self, data: &[u8], duration: usize) -> Result<Vec<Vec<f32>>> {
        let fmt = self.format;
        let mut frame = selection::parse(data, Some(fmt.id))?;
        let phase = self.state.clock.advance(&mut frame.header);
        self.render_frame(data, &frame, phase, duration)
    }

    fn render_frame(
        &mut self,
        data: &[u8],
        frame: &toc::Ac4Toc,
        phase: u16,
        duration: usize,
    ) -> Result<Vec<Vec<f32>>> {
        let fmt = self.format;
        let choice = frame.selected(fmt.id, fmt.implicit_id)?;
        if choice.format != fmt {
            return Err(unsupported(
                fmt.id,
                "in-stream layout or frame rate change for",
            ));
        }
        if fmt.timing.samples_scaled(phase, fmt.mult) != duration {
            return Err(InvalidData(
                "AC-4 packet duration does not match frame rate and sequence phase",
            ));
        }
        let stream = choice.stream;
        let substream = |i: usize| -> Result<&[u8]> {
            let range = frame
                .substreams
                .get(i)
                .ok_or(InvalidData("missing AC-4 substream"))?;
            data.get(range.clone()).ok_or(CodecError::NeedMoreData)
        };
        if self.output == OutputMode::StereoDownmix
            && fmt.mode >= 2
            && let Some(index) = choice.presentation.metadata_index
        {
            self.state.mix.read_presentation(
                substream(index as usize)?,
                fmt.mode,
                choice.presentation.alternative,
            )?;
        }
        let mut pcm: Vec<Vec<f32>> =
            vec![
                Vec::with_capacity(fmt.timing.base * fmt.mult * fmt.factor);
                self.channels() as usize
            ];
        let first = stream
            .index
            .ok_or(InvalidData("missing AC-4 audio substream"))? as usize;
        // The HSF index addresses its own payload (§4.3.3.10.1).
        // Advance through the byte-aligned Table 17 blocks with the
        // same cursor, including when multiple cores share a packet.
        let mut hs = stream
            .hsf_index
            .map(|i| substream(i as usize).map(BitReader::new))
            .transpose()?;
        for n in 0..fmt.factor {
            let iframe = stream.iframe_flags & (1 << (fmt.factor - 1 - n)) != 0;
            let bits = audio(substream(first + n)?)?;
            let (core, mix) = self.state.core(
                fmt,
                bits,
                hs.as_mut(),
                frame.header.sequence_counter,
                iframe,
                frame.header.bitstream_version < 2,
            )?;
            if self.output == OutputMode::StereoDownmix && core.len() != 2 {
                let mut sample = [0.; 6];
                for i in 0..core[0].len() {
                    for (dst, ch) in sample.iter_mut().zip(&core) {
                        *dst = ch[i];
                    }
                    let [l, r] = mix.stereo(&sample[..core.len()]);
                    pcm[0].push(l);
                    pcm[1].push(r);
                }
            } else {
                // Canonical WAVE order: FL FR FC LFE SL SR.
                for (i, ch) in pcm.iter_mut().enumerate() {
                    let src = if fmt.channels == 6 {
                        [0, 1, 2, 5, 3, 4][i]
                    } else {
                        i
                    };
                    ch.extend_from_slice(&core[src]);
                }
            }
        }
        self.state
            .resampler
            .process(&mut pcm, fmt.timing.ratio, duration, phase)?;
        if !pcm.iter().flatten().all(|x| x.is_finite()) {
            return Err(InvalidData("non-finite AC-4 synthesis result"));
        }
        Ok(pcm)
    }
}

impl AudioDecoder for Ac4Decoder {
    fn codec(&self) -> CodecKind {
        CodecKind::Ac4
    }
    fn channels(&self) -> u16 {
        if self.output == OutputMode::MultichannelPassthrough {
            self.source_channels()
        } else {
            2
        }
    }
    fn sample_rate(&self) -> u32 {
        self.format.rate
    }
    fn reset(&mut self) {
        self.state = State::default();
    }
    fn indexed_duration(&self, ordinal: usize, timescale: u32, ticks: u32) -> Result<Option<u32>> {
        self.format.timing.indexed_duration(
            self.phase_at(ordinal),
            self.format.mult,
            timescale,
            ticks,
        )
    }
    fn reset_at_packet(&mut self, ordinal: usize, preroll_pts: u64) -> u64 {
        self.reset();
        // A zero counter inherits the preceding frame's phase. When a
        // seek starts at this splice marker there is no previous header.
        self.state.clock = toc::Timing::at_phase(self.phase_at(ordinal));
        preroll_pts
    }
    fn seek_preroll(&self) -> usize {
        // Include the overlap and the residual QMF/filter history. A short
        // core may span less than a third of the PCM alignment delay.
        let t = self.format.timing;
        let warm = (t.d_pcm + 2 * 640 + 384 + 96).div_ceil(t.base);
        (1 + warm.max(t.d_ctrl)).div_ceil(self.format.factor)
    }
    fn decode_packet(&mut self, packet: &Packet<'_>, out: &mut PcmBuffer) -> Result<()> {
        let duration = packet.duration_samples as usize;
        let pcm = self.render(sync::sample_payload(packet.data)?, duration)?;
        out.channels = self.channels();
        out.sample_rate = self.sample_rate();
        out.samples.reserve(pcm.len() * duration);
        for i in 0..duration {
            for channel in &pcm {
                out.samples.push((channel[i] / FULL_SCALE).clamp(-1., 1.));
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn alignment_survives_multi_frame_delays() {
        for (length, lag) in [
            (2048, 352),
            (1536, 96),
            (1024, 1056),
            (960, 960),
            (512, 1312),
            (384, 864),
        ] {
            let mut history = vec![0; lag];
            let mut samples: Vec<usize> = (1..=7 * length).collect();
            for chunk in samples.chunks_mut(length) {
                delay(chunk, &mut history);
            }
            for (i, &x) in samples.iter().enumerate() {
                assert_eq!(x, (i + 1).saturating_sub(lag));
            }
        }
    }
}
