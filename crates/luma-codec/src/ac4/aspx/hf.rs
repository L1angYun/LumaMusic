//! A-SPX high-frequency construction, TS 103 190-1 §§5.7.6.4–5.7.6.5.

use super::{Bands, Frame, Slot};
use crate::CodecError;
use rustfft::num_complex::Complex32;

mod noise;
mod patch;

const ZERO: Slot = [Complex32::new(0., 0.); 64];

#[derive(Default)]
pub(super) struct Generator {
    patcher: patch::Patcher,
    input: Vec<Slot>,
    high: Vec<Slot>,
    previous_tones: u64,
    previous_attack: bool,
    noise_idx: usize,
    tone_phase: usize,
}

/// Power quantities and amplitude multipliers for one QMF subband.
#[derive(Clone, Copy, Default)]
struct Gain {
    target: f32,
    estimate: f32,
    scale: f32,
    noise: f32,
    tone: f32,
}

// Pseudocodes 96–101. Limit the reconstructed signal and added noise
// together, then compensate for lost power within this limiter group.
fn limit(params: &mut [Gain], attack: bool) {
    let target = params.iter().map(|g| g.target).sum::<f32>();
    let energy = params.iter().map(|g| g.estimate).sum::<f32>();
    let ceiling = (1.41254 * (target / (energy + 1e-12)).sqrt()).min(1e5);
    let mut total = 1e-12;
    for g in &mut *params {
        if g.scale > ceiling {
            g.noise *= ceiling / g.scale;
            g.scale = ceiling;
        }
        total += g.estimate * g.scale * g.scale + g.tone * g.tone;
        if !attack && g.tone == 0. {
            total += g.noise * g.noise;
        }
    }
    let boost = ((target + 1e-12) / total).sqrt().min(1.584_893_2);
    for g in params {
        g.scale *= boost;
        g.tone *= boost;
        g.noise *= boost;
    }
}

impl Generator {
    /// `slots` includes three delayed A-SPX slots. The caller retains
    /// variable interval tails for the next frame (Table 192).
    pub(super) fn apply(
        &mut self,
        bands: &Bands,
        frame: &Frame,
        slots: &mut [Slot],
        stride: usize,
    ) -> Result<(), CodecError> {
        let count = slots.len().saturating_sub(3 * stride);
        if !matches!(
            (count, stride),
            (6 | 8 | 12 | 15 | 16, 1) | (24 | 30 | 32, 2)
        ) || frame.tic.len() * stride != slots.len()
        {
            return Err(CodecError::InvalidData("A-SPX QMF slot count"));
        }
        let start = bands.high[0];
        let stop = bands.high[bands.high.len() - 1];
        // Pseudocode 86: save the four samples of Q_low immediately
        // before the overlap. The predictor always uses QMF lags 2 and 4.
        self.input.resize(slots.len() + 4, ZERO);
        self.input.copy_within(count..count + 4, 0);
        self.input[4..].copy_from_slice(slots);
        self.high.clear();
        self.high.resize(slots.len(), ZERO);
        if frame.iframe {
            // Anchor state that can outlive a complete pre-roll interval.
            self.patcher = patch::Patcher::default();
            self.previous_tones = 0;
            self.previous_attack = false;
            self.noise_idx = frame.signal[0] * stride * (stop - start) % 512;
        }
        let limiter = self
            .patcher
            .generate(bands, frame, &self.input, &mut self.high, stride)?;
        let mut tones = 0;
        for (env, border) in frame.signal.windows(2).enumerate() {
            let range = stride * border[0]..stride * border[1];
            let attack = frame.pointer == env as i32 || (self.previous_attack && env == 0);
            let mut gains = [Gain::default(); 64];

            // P92. The tone location always uses the high resolution grid.
            tones = 0;
            for (i, band) in bands.high.windows(2).enumerate() {
                let center = (band[0] + band[1]) / 2;
                let bit = 1u64 << center;
                if frame.harmonic[i]
                    && (env as i32 >= frame.pointer
                        || self.previous_attack
                        || self.previous_tones & bit != 0)
                {
                    tones |= bit;
                }
            }
            let grid = if frame.high_res[env] {
                &bands.high
            } else {
                &bands.low
            };
            let noise_env = frame.noise.partition_point(|&t| t <= border[0]) - 1;
            // P90–95. Measure complex power over the actual envelope and
            // convert the decoded signal and noise floors into amplitudes.
            for (i, band) in grid.windows(2).enumerate() {
                let bins = band[0]..band[1];
                let mut group_power = 0.;
                let mut has_tone = false;
                for sb in bins.clone() {
                    let power = self.high[range.clone()]
                        .iter()
                        .map(|q| q[sb].norm_sqr())
                        .sum::<f32>()
                        / (border[1] - border[0]) as f32;
                    gains[sb].estimate = power;
                    group_power += power;
                    has_tone |= (tones >> sb) & 1 != 0;
                }
                let mean = group_power / bins.len() as f32;
                for sb in bins {
                    let g = &mut gains[sb];
                    g.target = frame.signal_scf[env][i];
                    if !bands.interpolate {
                        g.estimate = mean;
                    }
                    let noise_group = bands.noise.partition_point(|&b| b <= sb) - 1;
                    let floor = frame.noise_scf[noise_env][noise_group];
                    let signal = g.target / (1. + floor);
                    g.noise = (signal * floor).sqrt();
                    if (tones >> sb) & 1 != 0 {
                        g.tone = signal.sqrt();
                    }
                    let power = if has_tone {
                        signal * floor
                    } else if attack {
                        g.target
                    } else {
                        signal
                    };
                    g.scale = (power / (1. + g.estimate)).sqrt();
                }
            }
            if bands.limiter {
                for group in limiter.windows(2) {
                    limit(&mut gains[group[0]..group[1]], attack);
                }
            }
            // P102–108 and §5.7.6.5. A time-coded waveform replaces the
            // whole high band. A frequency-coded waveform is only added
            // where the transmitted tone does not take precedence.
            for ts in range {
                let slot = &mut slots[ts];
                let mut group = 0;
                for sb in start..stop {
                    if sb == bands.high[group + 1] {
                        group += 1;
                    }
                    self.noise_idx = (self.noise_idx + 1) % 512;
                    if frame.tic[ts / stride] {
                        continue;
                    }
                    let g = &gains[sb];
                    let (re, im) = noise::NOISE[self.noise_idx];
                    let mut v = self.high[ts][sb] * g.scale + Complex32::new(re, im) * g.noise;
                    if g.tone != 0. {
                        // P105 starts at phase 1. A frame of 6, 15 or 30
                        // QMF slots ends partway through the four-step cycle.
                        let sign = if sb % 2 == 0 { 1. } else { -1. };
                        match (self.tone_phase + ts) % 4 {
                            0 => v.im += sign * g.tone,
                            1 => v.re -= g.tone,
                            2 => v.im -= sign * g.tone,
                            _ => v.re += g.tone,
                        }
                    } else if frame.fic[group] {
                        v += slot[sb];
                    }
                    slot[sb] = v;
                }
                slot[stop..].fill(Complex32::default());
            }
        }
        self.previous_tones = tones;
        self.previous_attack = frame.pointer == frame.high_res.len() as i32;
        self.tone_phase = (self.tone_phase + count) % 4;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn annex_d_noise_is_unit_energy() {
        for (r, i) in noise::NOISE {
            assert!((r * r + i * i - 1.0).abs() < 2e-6);
        }
    }

    #[test]
    fn predictor_history_and_tone_phase_follow_the_qmf_clock() {
        let bands = Bands {
            master: vec![40, 42, 44, 47, 50, 53, 56],
            high: vec![53, 56],
            low: vec![53, 56],
            noise: vec![53, 56],
            high_scale: true,
            interpolate: true,
            ..Bands::default()
        };
        for (count, stride) in [
            (6, 1),
            (8, 1),
            (12, 1),
            (15, 1),
            (16, 1),
            (24, 2),
            (30, 2),
            (32, 2),
        ] {
            let end = count / stride;
            let mut frame = Frame {
                iframe: true,
                signal: vec![0, end],
                noise: vec![0, end],
                high_res: vec![true],
                pointer: -1,
                tna: vec![0],
                harmonic: vec![true],
                fic: vec![false],
                tic: vec![false; end + 3],
                signal_scf: vec![vec![64.]],
                noise_scf: vec![vec![0.]],
                ..Frame::default()
            };
            frame.tic[1] = true;
            let mut generator = Generator::default();
            let mut slots = vec![ZERO; count + 3 * stride];
            for (t, slot) in slots.iter_mut().enumerate() {
                slot[0].re = t as f32;
            }
            generator.apply(&bands, &frame, &mut slots, stride).unwrap();
            assert_eq!(slots[0][54], Complex32::new(0., 8.));
            assert!(
                slots[stride..2 * stride]
                    .iter()
                    .all(|s| s[54] == Complex32::default())
            );
            assert!(slots[count..].iter().all(|s| s[54] == Complex32::default()));
            frame.iframe = false;
            slots.fill(ZERO);
            generator.apply(&bands, &frame, &mut slots, stride).unwrap();
            assert_eq!(
                slots[0][54],
                Complex32::new(0., 1.).powu((count + 1) as u32) * 8.
            );
            for t in 0..4 {
                assert_eq!(generator.input[t][0].re, (count - 4 + t) as f32);
            }
        }
    }

    #[test]
    fn gain_limiter_reduces_outliers_and_conserves_group_energy() {
        let mut params = [
            Gain {
                target: 100.,
                estimate: 1.,
                scale: 10.,
                ..Gain::default()
            },
            Gain {
                target: 100.,
                estimate: 100.,
                scale: 1.,
                ..Gain::default()
            },
        ];
        limit(&mut params, false);
        assert!(params[0].scale < 3.);
        assert!(params[1].scale > 1.);
        let energy = params
            .iter()
            .map(|p| p.estimate * p.scale.powi(2))
            .sum::<f32>();
        assert!((energy - 200.).abs() < 0.001);
    }

    #[test]
    fn interleaving_prioritizes_time_then_tone_then_frequency() {
        let bands = Bands {
            master: vec![40, 42, 44, 47, 50, 53, 56],
            high: vec![53, 56],
            low: vec![53, 56],
            noise: vec![53, 56],
            high_scale: true,
            interpolate: true,
            ..Bands::default()
        };
        let mut frame = Frame {
            iframe: true,
            signal: vec![0, 16],
            noise: vec![0, 16],
            high_res: vec![true],
            pointer: -1,
            tna: vec![0],
            harmonic: vec![true],
            fic: vec![true],
            tic: vec![false; 19],
            signal_scf: vec![vec![64.]],
            noise_scf: vec![vec![0.]],
            ..Frame::default()
        };
        frame.tic[1] = true;
        let wave = Complex32::new(3., 5.);
        let mut slots = vec![[wave; 64]; 38];
        let mut generator = Generator::default();
        generator.apply(&bands, &frame, &mut slots, 2).unwrap();
        assert_eq!(slots[0][53], wave);
        assert_eq!(slots[0][54], Complex32::new(0., 8.));
        assert_eq!(slots[1][54], Complex32::new(-8., 0.));
        assert_eq!(slots[2][54], wave);
        assert_eq!(slots[3][54], wave);
        assert_eq!(slots[4][54], Complex32::new(0., 8.));
        assert_eq!(slots[0][56], Complex32::default());
        assert_eq!(slots[32], [wave; 64], "do not consume unused delay slots");

        frame.harmonic[0] = false;
        frame.fic[0] = false;
        generator.apply(&bands, &frame, &mut slots, 2).unwrap();
        // P90 averages by the A-SPX interval length (two QMF slots per step).
        let expected = wave * (64.0 / (1.0 + 2.0 * wave.norm_sqr())).sqrt();
        assert!((slots[0][53] - expected).norm() < 1e-5);
        assert_eq!(slots[0][52], wave);

        // A shifted interval skips the preceding tail and can use the
        // time-coded waveform of the next frame's first three A-SPX slots.
        frame.signal = vec![2, 19];
        frame.noise = vec![2, 19];
        frame.tic[18] = true;
        slots.fill([wave; 64]);
        generator.apply(&bands, &frame, &mut slots, 2).unwrap();
        assert_eq!(slots[3][53], wave);
        assert!((slots[4][53] - expected).norm() < 1e-5);
        assert!((slots[35][53] - expected).norm() < 1e-5);
        assert_eq!(slots[36][53], wave);
        assert_eq!(slots[37][53], wave);
    }
}
