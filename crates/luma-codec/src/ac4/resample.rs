//! Streaming rational sample rate conversion, TS 103 190-1 §6.2.15.
//! The 96-tap Blackman-windowed sinc has 48 input samples of latency.
//! No filtering or latency is introduced for either music rate (index 13).

use crate::CodecError;
use std::{f64::consts::PI, sync::LazyLock};

const TAPS: usize = 96;
type Kernel = [f32; TAPS];
const BAD: CodecError = CodecError::InvalidData("invalid AC-4 resampling interval");

fn kernels(num: usize, den: usize) -> Vec<Kernel> {
    // Leave a transition band just inside the lower Nyquist frequency.
    let cutoff = 0.94 * (num as f64 / den as f64).min(1.0);
    (0..num)
        .map(|phase| {
            let weights: [f64; TAPS] = std::array::from_fn(|i| {
                let x = i as f64 - (TAPS / 2 - 1) as f64 - phase as f64 / num as f64;
                if x == 0.0 {
                    return cutoff;
                }
                let angle = PI * x / (TAPS / 2) as f64;
                let window = 0.42 + 0.5 * angle.cos() + 0.08 * (2.0 * angle).cos();
                window * (PI * x * cutoff).sin() / (PI * x)
            });
            let sum: f64 = weights.iter().sum();
            weights.map(|w| (w / sum) as f32)
        })
        .collect()
}

static UP: LazyLock<Vec<Kernel>> = LazyLock::new(|| kernels(25, 24));
static DOWN: LazyLock<Vec<Kernel>> = LazyLock::new(|| kernels(15, 16));
static FRACTIONAL: LazyLock<Vec<Kernel>> = LazyLock::new(|| kernels(1001, 960));

fn filter(x: &[f32], kernel: &Kernel) -> f32 {
    // Independent accumulators keep the dot product vectorizable.
    let mut sum = [0.0; 8];
    for (samples, coeffs) in x.chunks_exact(8).zip(kernel.chunks_exact(8)) {
        for i in 0..8 {
            sum[i] += samples[i] * coeffs[i];
        }
    }
    sum.into_iter().sum()
}

#[derive(Default)]
pub(super) struct Resampler {
    history: Vec<Kernel>,
    scratch: Vec<f32>,
}

impl Resampler {
    /// Call once on all cores of the packet, in presentation order. The
    /// phase comes from the stream clock (including its splice rule), so
    /// random access does not depend on a running floating-point counter.
    pub(super) fn process(
        &mut self,
        pcm: &mut [Vec<f32>],
        ratio: (usize, usize),
        output_len: usize,
        phase: u16,
    ) -> Result<(), CodecError> {
        let len = pcm.first().ok_or(BAD)?.len();
        if len > 8192 || pcm.iter().any(|ch| ch.len() != len) {
            return Err(BAD);
        }
        let bank = match ratio {
            (1, 1) if output_len == len => return Ok(()),
            (25, 24) => &*UP,
            (15, 16) => &*DOWN,
            (1001, 960) => &*FRACTIONAL,
            _ => return Err(BAD),
        };
        let (num, den) = ratio;
        // The next output sample can lie just before this packet's first
        // input sample. Part 2 table 47 gives this remainder in output
        // samples. In 1/num input units it is an exact integer.
        let remainder = usize::from(phase % 5) * len * num % den;
        if len < TAPS || remainder > num || output_len != (len * num + remainder) / den {
            return Err(BAD);
        }
        self.history.resize(pcm.len(), [0.0; TAPS]);
        for (ch, history) in pcm.iter_mut().zip(&mut self.history) {
            self.scratch.clear();
            self.scratch.extend_from_slice(history);
            self.scratch.extend_from_slice(ch);
            history.copy_from_slice(&ch[len - TAPS..]);
            ch.clear();
            ch.reserve(output_len);
            let mut position = num - remainder;
            for _ in 0..output_len {
                let start = position / num;
                ch.push(filter(
                    &self.scratch[start..start + TAPS],
                    &bank[position % num],
                ));
                position += den;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::super::fs::Timing;
    use super::*;
    use std::f64::consts::TAU;

    #[test]
    fn identity_is_bit_exact_and_wrong_durations_fail() {
        let mut r = Resampler::default();
        let mut pcm = [vec![0.0, -0.0, 1.25, -0.025], vec![f32::MIN_POSITIVE; 4]];
        let original = pcm.clone();
        r.process(&mut pcm, (1, 1), 4, 0).unwrap();
        for (a, b) in pcm.iter().flatten().zip(original.iter().flatten()) {
            assert_eq!(a.to_bits(), b.to_bits());
        }
        assert!(r.process(&mut pcm, (1, 1), 3, 0).is_err());
        assert!(
            r.process(&mut [vec![0.0; 1536]], (1001, 960), 1602, 0)
                .is_err()
        );
    }

    #[test]
    fn all_phases_preserve_dc_and_channel_isolation() {
        for fri in [0, 1, 2, 3, 8, 11] {
            let mut r = Resampler::default();
            let t = Timing::new(fri, 1).unwrap();
            for seq in 0..6 {
                let mut pcm = [vec![1.0; t.base], vec![0.0; t.base]];
                r.process(&mut pcm, t.ratio, t.samples(seq), seq).unwrap();
                assert_eq!(pcm[0].len(), t.samples(seq));
                let discard = if seq == 0 { 110 } else { 0 };
                assert!(pcm[0][discard..].iter().all(|&x| (x - 1.0).abs() < 1e-6));
                assert!(pcm[1].iter().all(|&x| x == 0.0));
            }
        }
    }

    #[test]
    fn passband_and_phase_are_continuous_across_packets_after_seek() {
        for (fri, internal_rate, first_output) in [
            (1, 46080.0, 6000),
            (2, 51200.0, 5760),
            (3, 48000.0 * 960.0 / 1001.0, 4804),
            (11, 48000.0 * 960.0 / 1001.0, 1201),
        ] {
            let t = Timing::new(fri, 1).unwrap();
            let mut r = Resampler::default();
            let mut start = first_output;
            let tone = |time: f64| (TAU * 20000.0 * time).sin() as f32;
            for seq in 3..9 {
                let x: Vec<_> = (0..t.base)
                    .map(|n| tone((usize::from(seq) * t.base + n) as f64 / internal_rate))
                    .collect();
                let mut pcm = [x];
                r.process(&mut pcm, t.ratio, t.samples(seq), seq).unwrap();
                for (n, &y) in pcm[0].iter().enumerate() {
                    if seq == 3 && n < 110 {
                        continue;
                    }
                    let target = tone((start + n) as f64 / 48000.0 - 48.0 / internal_rate);
                    assert!(
                        (y - target).abs() < 0.005,
                        "index {fri}, seq {seq}, n {n}: {y} vs {target}"
                    );
                }
                start += pcm[0].len();
            }
        }
    }

    #[test]
    fn downconversion_rejects_energy_above_the_external_nyquist_frequency() {
        // At 25 fps a 2048-point core runs at 51.2 kHz. A 25 kHz tone
        // must not fold down to 23 kHz when converted to 48 kHz.
        let mut r = Resampler::default();
        let mut pcm = [(0..2048)
            .map(|n| (TAU * 25_000.0 * n as f64 / 51_200.0).sin() as f32)
            .collect()];
        r.process(&mut pcm, (15, 16), 1920, 0).unwrap();
        assert!(pcm[0][100..].iter().all(|v| v.abs() < 0.001));
    }

    #[test]
    fn fractional_high_rates_round_after_the_frequency_multiplier() {
        for (multiplier, expected) in [
            (2, [3203, 3203, 3203, 3203, 3204]),
            (4, [6406, 6406, 6407, 6406, 6407]),
        ] {
            let mut r = Resampler::default();
            for (phase, len) in expected.into_iter().enumerate() {
                let mut pcm = [vec![0.25; 1536 * multiplier]];
                r.process(&mut pcm, (1001, 960), len, phase as u16).unwrap();
                assert_eq!(pcm[0].len(), len);
                assert!(pcm[0][110..].iter().all(|&v| (v - 0.25).abs() < 1e-6));
            }
        }
    }

    #[test]
    fn band_limited_impulse_energy_survives_a_packet_boundary() {
        // A binomial pulse has negligible energy in the rejected Nyquist band.
        // Integrate squared amplitude in seconds rather than per sample.
        for fri in [1, 2, 3] {
            let t = Timing::new(fri, 1).unwrap();
            let mut r = Resampler::default();
            let pulse: [f32; 7] = [1., 6., 15., 20., 15., 6., 1.];
            let mut energy = 0.0;
            for seq in 0..2 {
                let mut pcm = [vec![0.0; t.base]];
                if seq == 0 {
                    pcm[0][t.base - 7..].copy_from_slice(&pulse);
                }
                r.process(&mut pcm, t.ratio, t.samples(seq), seq).unwrap();
                energy += pcm[0].iter().map(|x| x * x).sum::<f32>();
            }
            let reference = 924.0 * t.ratio.0 as f32 / t.ratio.1 as f32;
            assert!((10.0 * (energy / reference).log10()).abs() < 0.1);
        }
    }
}
