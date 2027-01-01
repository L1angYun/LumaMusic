//! Channel-based DTS-UHD Profile 2. Convert ACE order (LFE, singleton,
//! pairs) to WAVE order FL FR FC LFE SL SR.
use super::{
    ace::Frame, ace_bits::Bits, ace_header, alloc, bands, dsi::DtsDsi, lfe::Lfe, lts, norm,
    transform,
};
use crate::{
    AudioDecoder, CodecError, CodecKind, DecodeConfig, OutputMode, Packet, PcmBuffer,
    probe::{Configuration, DescriptionReport},
};
use CodecError::{InvalidData, UnsupportedFeature};
use std::f32::consts::FRAC_1_SQRT_2;

type Result<T> = std::result::Result<T, CodecError>;
const N: usize = 1024;
const RATE: u32 = 48_000;
type Block = [f32; N];

struct Stream {
    previous: Option<Frame>,
    params: lts::Lts,
    deemphasis: bool,
    history: [lts::History; 2],
    pending: [Block; 2],
}

impl Default for Stream {
    fn default() -> Self {
        Self {
            previous: None,
            params: Default::default(),
            deemphasis: false,
            history: Default::default(),
            pending: [[0.; N]; 2],
        }
    }
}

impl Stream {
    // Table 9-38. Syntax restarts at sync; the previous transform still
    // needs the new frame for the overlap.
    fn decode(
        &mut self,
        input: &ace_header::Frame<'_>,
        index: usize,
        out: &mut [Block],
        seed: u32,
    ) -> Result<()> {
        let data = input.payload[index + 1];
        let mut bits = Bits::new(data);
        let prev = if input.sync {
            None
        } else {
            Some(self.previous.as_ref().ok_or(CodecError::InvalidSync)?)
        };
        let channels = out.len();
        let mut f = Frame::new(channels, [17, 19, 21, 22][input.bandwidth[index]]);
        f.seed = seed;
        let mode = bits.unary(4)?;
        if mode > 1 {
            return Err(UnsupportedFeature("ACE single-sided stereo".into()));
        }
        let params = lts::read(&mut bits, prev.map(|_| self.params))?;
        let mut spectrum = [[0.; N]; 2];
        if mode == 0 {
            f.highres = highres(&mut bits, data.len(), channels)?;
            f.short = bits.flag()?;
            f.shf = bits.flag()?;
            f.thf = f.short && bits.flag()?;
            norm::primary(&mut bits, &mut f, prev)?;
            alloc::read(&mut bits, &mut f, prev)?;
            norm::first(&mut bits, &mut f)?;
            bands::read(&mut bits, &mut f, &mut spectrum)?;
            norm::finish(&mut bits, &mut f, &mut spectrum)?;
        } else {
            f.coded = 0;
        }
        self.render(&mut spectrum, f.short, out);
        self.previous = Some(f);
        self.params = params;
        self.deemphasis = input.deemphasis;
        Ok(())
    }

    fn render(&mut self, current: &mut [Block; 2], short: bool, out: &mut [Block]) {
        let prev_short = self.previous.as_ref().map_or(short, |frame| frame.short);
        for (ch, samples) in out.iter_mut().enumerate() {
            transform::synthesize(&mut self.pending[ch], &mut current[ch], prev_short, short);
            std::mem::swap(samples, &mut self.pending[ch]);
            std::mem::swap(&mut self.pending[ch], &mut current[ch]);
            if self.previous.is_some() {
                self.history[ch].apply(samples, self.params, self.deemphasis);
            }
        }
    }

    fn flush(&mut self, out: &mut [Block]) {
        self.render(
            &mut [[0.; N]; 2],
            self.previous.as_ref().is_some_and(|p| p.short),
            out,
        );
        self.previous = None;
    }
}

// Table 9-42: the high-resolution flag is only present when the payload is at
// least 1360 bits per effective channel; otherwise the mode is forced off and
// no bit is consumed.
fn highres(bits: &mut Bits<'_>, payload_bytes: usize, channels: usize) -> Result<bool> {
    if payload_bytes.saturating_mul(8) < 1360 * channels {
        return Ok(false);
    }
    Ok(bits.flag()?)
}

#[derive(Default)]
struct State {
    headers: ace_header::Parser,
    lfe: Lfe,
    streams: [Stream; 3],
}

/// One channel-based ACE stream set, with a one-packet synthesis delay.
pub struct DtsUhdDecoder {
    channels: u16,
    max_bytes: usize,
    state: Box<State>,
}

impl DtsUhdDecoder {
    pub(crate) fn new(desc: &DescriptionReport, config: DecodeConfig) -> Result<Self> {
        let Some(dsi) = desc.configs.iter().find_map(|c| match &c.fields {
            Configuration::Dts(DtsDsi::Uhd(d)) if matches!(&c.fourcc, b"udts" | b"dtsx") => Some(d),
            _ => None,
        }) else {
            return Err(UnsupportedFeature("DTS-UHD sample description".into()));
        };
        // TS 103 491 table B-1 and Annex F: Profile 2 is `dtsx` (DSI
        // decoder profile code 0), Profile 3 is `dtsy` (code 1). Other
        // decoder profile codes name profiles the specification leaves
        // undefined.
        if desc.fourcc == Some(*b"dtsy") || dsi.decoder_profile == 3 {
            return Err(UnsupportedFeature(
                "DTS-UHD Profile 3 (dtsy) is not supported yet".into(),
            ));
        }
        if dsi.decoder_profile != 2 {
            return Err(UnsupportedFeature(
                format!(
                    "DTS-UHD undefined decoder profile {} (DSI code {})",
                    dsi.decoder_profile, dsi.decoder_profile_code
                )
                .into(),
            ));
        }
        if desc.fourcc != Some(*b"dtsx") {
            return Err(UnsupportedFeature(
                "DTS-UHD Profile 2 requires the dtsx sample entry".into(),
            ));
        }
        if dsi.base_sample_rate != RATE || dsi.sample_rate != RATE || desc.sample_rate != RATE {
            return Err(UnsupportedFeature(
                "DTS-UHD sample rate other than 48 kHz (44.1 kHz requires Profile 3)".into(),
            ));
        }
        if dsi.duration_samples != N as u32 {
            return Err(UnsupportedFeature(
                format!(
                    "DTS-UHD frame duration of {} samples (only 1024 is supported)",
                    dsi.duration_samples
                )
                .into(),
            ));
        }
        if dsi.num_presentations != 1 || config.preferred_presentation.is_some_and(|id| id != 0) {
            return Err(UnsupportedFeature("DTS-UHD multiple presentations".into()));
        }
        if dsi.channel_mask != 0x3f || desc.channels != Some(6) {
            return Err(UnsupportedFeature(
                "DTS-UHD Profile 2 requires a 5.1 channel mask".into(),
            ));
        }
        if dsi.representation_type != 0 || dsi.stream_index != 0 {
            return Err(UnsupportedFeature(
                "DTS-UHD representation type or stream index".into(),
            ));
        }
        let channels = match config.output_mode {
            OutputMode::StereoDownmix => 2,
            OutputMode::MultichannelPassthrough => 6,
            OutputMode::BinauralHeadphone => {
                return Err(UnsupportedFeature("DTS-UHD binaural rendering".into()));
            }
        };
        Ok(Self {
            channels,
            max_bytes: dsi.max_payload_bytes as usize,
            state: Box::default(),
        })
    }
}

// (first WAVE channel, channel count) for C, L/R and Ls/Rs.
const ROUTES: [(usize, usize); 3] = [(2, 1), (0, 2), (4, 2)];

// Annex F specifies the stereo output requirement. Use a Lo/Ro fold:
// -3 dB for centre and same-side surround, -10 dB for bass. Fixed gain
// leaves headroom for coherent signals without pumping on packet edges.
fn downmix([l, r, c, lfe, ls, rs]: [f32; 6]) -> [f32; 2] {
    let common = FRAC_1_SQRT_2 * c + 0.316_227_76 * lfe;
    [
        (l + common + FRAC_1_SQRT_2 * ls) / 3.,
        (r + common + FRAC_1_SQRT_2 * rs) / 3.,
    ]
}

fn emit(blocks: &[Block; 6], channels: u16, out: &mut PcmBuffer) -> Result<()> {
    out.channels = channels;
    out.sample_rate = RATE;
    out.samples.reserve(N * channels as usize);
    for i in 0..N {
        let mut frame = std::array::from_fn::<_, 6, _>(|ch| blocks[ch][i]);
        for (ch, v) in frame.iter_mut().enumerate() {
            // The folded MDCT convention in transform.rs has the opposite
            // polarity to ACE. Main channels use 16-bit amplitude units;
            // the interpolated LFE is already in linear full-scale units.
            if ch != 3 {
                *v *= -1. / 32768.;
            }
            if !v.is_finite() {
                return Err(InvalidData("non-finite DTS-UHD synthesis"));
            }
        }
        if channels == 2 {
            let pair = downmix(frame);
            frame[..2].copy_from_slice(&pair);
        } else {
            // Preserve all six relative levels, with 3 dB of common
            // headroom for synthesis peaks above nominal full scale.
            for v in &mut frame {
                *v *= FRAC_1_SQRT_2;
            }
        }
        for &v in &frame[..channels as usize] {
            out.samples.push(v.clamp(-1., 1.));
        }
    }
    Ok(())
}

impl AudioDecoder for DtsUhdDecoder {
    fn codec(&self) -> CodecKind {
        CodecKind::DtsUhd
    }
    fn sample_rate(&self) -> u32 {
        RATE
    }
    fn channels(&self) -> u16 {
        self.channels
    }
    fn needs_lookahead(&self) -> bool {
        true
    }
    fn reset(&mut self) {
        self.state = Box::default();
    }
    fn decode_packet(&mut self, packet: &Packet<'_>, out: &mut PcmBuffer) -> Result<()> {
        if packet.duration_samples != N as u32 || packet.data.len() > self.max_bytes {
            return Err(InvalidData("DTS-UHD sample duration or size"));
        }
        let state = &mut *self.state;
        let frame = state.headers.parse(packet.data)?;
        let ready = state.streams[0].previous.is_some();
        let mut blocks = [[0.; N]; 6];
        blocks[3] = state.lfe.decode(frame.payload[0], frame.sync)?;
        for (i, (start, n)) in ROUTES.into_iter().enumerate() {
            let seed = (packet.pts_samples as u32)
                .wrapping_add(1 + i as u32)
                .wrapping_mul(0x9e3779b9);
            state.streams[i].decode(&frame, i, &mut blocks[start..start + n], seed)?;
        }
        if ready {
            emit(&blocks, self.channels, out)?;
        }
        Ok(())
    }
    fn flush(&mut self, out: &mut PcmBuffer) -> Result<()> {
        if self.state.streams[0].previous.is_none() {
            return Ok(());
        }
        let mut blocks = [[0.; N]; 6];
        blocks[3] = self.state.lfe.flush();
        for (stream, (start, n)) in self.state.streams.iter_mut().zip(ROUTES) {
            stream.flush(&mut blocks[start..start + n]);
        }
        emit(&blocks, self.channels, out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::probe::ConfigReport;

    const PROFILE_2: [u8; 8] = [0x01, 0x20, 0, 0, 0, 0x3f, 0x80, 0];

    fn report(fourcc: [u8; 4], dsi: &[u8]) -> DescriptionReport {
        let parsed = crate::dts::dsi::parse(*b"udts", dsi).unwrap();
        DescriptionReport {
            fourcc: Some(fourcc),
            channels: Some(6),
            sample_rate: 48_000,
            codec: Some(CodecKind::DtsUhd),
            configs: vec![ConfigReport {
                fourcc: *b"udts",
                bytes: dsi.len(),
                fields: Configuration::Dts(parsed),
            }],
        }
    }

    #[test]
    fn stereo_fold_preserves_side_and_relative_polarity() {
        let coefficients = [
            [1., 0.],
            [0., 1.],
            [FRAC_1_SQRT_2; 2],
            [0.316_227_76; 2],
            [FRAC_1_SQRT_2, 0.],
            [0., FRAC_1_SQRT_2],
        ];
        for (i, pair) in coefficients.into_iter().enumerate() {
            let mut frame = [0.; 6];
            frame[i] = 1.;
            assert_eq!(downmix(frame), pair.map(|v| v / 3.));
        }
        let [l, r] = downmix([1.; 6]);
        assert!(l == r && (0.9..1.).contains(&r));
    }

    #[test]
    fn highres_flag_requires_1360_bits_per_effective_channel() {
        // 169 bytes = 1352 bits < 1360: forced low resolution, bit untouched.
        let below = [0x80; 169];
        let mut bits = Bits::new(&below);
        assert!(!highres(&mut bits, below.len(), 1).unwrap());
        assert_eq!(bits.position(), 0);

        // 339 bytes = 2712 bits < 2720 for a stereo stream.
        let below = [0x80; 339];
        let mut bits = Bits::new(&below);
        assert!(!highres(&mut bits, below.len(), 2).unwrap());
        assert_eq!(bits.position(), 0);

        // Exactly 1360 bits per channel: the first payload bit is the flag.
        for channels in [1usize, 2] {
            let bytes = 170 * channels;
            for (first, expected) in [(0x80, true), (0x00, false)] {
                let mut payload = vec![0u8; bytes];
                payload[0] = first;
                let mut bits = Bits::new(&payload);
                assert_eq!(highres(&mut bits, bytes, channels).unwrap(), expected);
                assert_eq!(bits.position(), 1);
            }
        }
    }

    #[test]
    fn late_refinement_reserves_bits_only_for_highres_frames() {
        for (enabled, expected) in [(false, 0), (true, 1)] {
            let mut frame = Frame::new(1, 1);
            frame.highres = enabled;
            frame.alloc[0] = 1; // Not enough to encode a single pulse.
            let mut bits = Bits::new(&[0xff]);
            let mut spectrum = [[0.; N]; 2];
            bands::read(&mut bits, &mut frame, &mut spectrum).unwrap();
            assert_eq!(bits.position(), 0);
            assert_eq!(frame.saved[0], expected);
        }
    }

    #[test]
    fn profile_3_and_undefined_profiles_are_rejected_before_profile_2_rules() {
        let config = DecodeConfig::default();
        let mut profile_3 = PROFILE_2;
        profile_3[0] = 0x05; // DecoderProfileCode 1, FrameDurationCode 1.
        for (fourcc, dsi) in [
            (*b"dtsy", &profile_3),
            (*b"dtsx", &profile_3),
            (*b"dtsy", &PROFILE_2),
        ] {
            let Err(err) = DtsUhdDecoder::new(&report(fourcc, dsi), config) else {
                panic!("DTS-UHD Profile 3 was accepted");
            };
            assert!(
                matches!(&err, UnsupportedFeature(message) if message.contains("Profile 3")),
                "unexpected error: {err}"
            );
            assert!(err.to_string().contains("Profile 3"), "{err}");
        }
        for (code, profile) in [(2u8, "profile 4"), (3, "profile 5")] {
            let mut undefined = PROFILE_2;
            undefined[0] = (code << 2) | 1;
            let Err(err) = DtsUhdDecoder::new(&report(*b"dtsx", &undefined), config) else {
                panic!("undefined DTS-UHD profile was accepted");
            };
            assert!(
                matches!(
                    &err,
                    UnsupportedFeature(message)
                        if message.contains("undefined decoder profile") && message.contains(profile)
                ),
                "unexpected error: {err}"
            );
        }
        // Profile 2 is still accepted on the existing dtsx path.
        assert!(DtsUhdDecoder::new(&report(*b"dtsx", &PROFILE_2), config).is_ok());
    }

    #[test]
    fn profile_2_rejects_44p1_khz_and_other_frame_durations_distinctly() {
        let config = DecodeConfig::default();
        let mut rate = PROFILE_2;
        rate[6] = 0x00; // BaseSamplingFreqCode 0 = 44.1 kHz.
        let Err(err) = DtsUhdDecoder::new(&report(*b"dtsx", &rate), config) else {
            panic!("44.1 kHz was accepted");
        };
        assert!(
            matches!(&err, UnsupportedFeature(message) if message.contains("sample rate") && message.contains("44.1")),
            "unexpected error: {err}"
        );

        let mut duration = PROFILE_2;
        duration[0] = 0x02; // DecoderProfileCode 0, FrameDurationCode 2 = 2048 samples.
        let Err(err) = DtsUhdDecoder::new(&report(*b"dtsx", &duration), config) else {
            panic!("2048-sample frames were accepted");
        };
        assert!(
            matches!(&err, UnsupportedFeature(message) if message.contains("frame duration") && message.contains("2048")),
            "unexpected error: {err}"
        );
    }
}
