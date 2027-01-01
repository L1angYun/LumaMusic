//! DTS Core / X96 cosine-modulated synthesis (TS 102 114 C.3.6, 6.2).
use std::{f64::consts::PI, sync::LazyLock};

include!("qmf_tables.rs");

const DEPTH: usize = 16;

// Combining the adjacent even/odd cosine products in C.3.6 with
// cos(a)+cos(b) and cos(a)-cos(b) gives a single DCT-IV. Fold the
// interpolation gain and Q23 conversion into its basis coefficients.
fn basis<const N: usize>() -> [[f32; N]; N] {
    let scale = N as f64 * std::f64::consts::SQRT_2 / 8388608.;
    std::array::from_fn(|band| {
        let angle = (band as f64 + 0.5) * PI / N as f64;
        std::array::from_fn(|i| (((i as f64 + 0.5) * angle).cos() * scale) as f32)
    })
}

static CORE_BASIS: LazyLock<[[f32; 32]; 32]> = LazyLock::new(basis);
static X96_BASIS: LazyLock<[[f32; 64]; 64]> = LazyLock::new(basis);

/// Per-channel delay line. Each subband time slot produces one PCM block.
pub(super) struct Qmf {
    delay: [[f32; 64]; DEPTH],
    cursor: usize,
}

impl Default for Qmf {
    fn default() -> Self {
        Self {
            delay: [[0.; 64]; DEPTH],
            cursor: 0,
        }
    }
}

impl Qmf {
    pub(super) fn reset(&mut self) {
        *self = Self::default();
    }

    pub(super) fn synthesize(
        &mut self,
        bands: &[i32; 64],
        perfect: bool,
        x96: bool,
        output: &mut [f32],
    ) {
        if x96 {
            self.filter(bands, &X96_BASIS, &X96, output);
        } else {
            let fir = if perfect { &PR } else { &NPR };
            self.filter(bands, &CORE_BASIS, fir, output);
        }
    }

    fn filter<const N: usize>(
        &mut self,
        bands: &[i32; 64],
        cosine: &[[f32; N]; N],
        fir: &[f32],
        output: &mut [f32],
    ) {
        self.cursor = self.cursor.wrapping_sub(1) & (DEPTH - 1);
        let current = &mut self.delay[self.cursor][..N];
        current.fill(0.);
        for (&value, row) in bands.iter().zip(cosine) {
            if value != 0 {
                for (x, &basis) in current.iter_mut().zip(row) {
                    *x += value as f32 * basis;
                }
            }
        }

        // The odd polyphase output is delayed by one block. Reading the
        // preceding slot here avoids a separate overlap buffer.
        let pcm = &mut output[..N];
        pcm.fill(0.);
        for pair in 0..DEPTH / 2 {
            let start = 2 * pair;
            let even = &self.delay[(self.cursor + start) & (DEPTH - 1)];
            let odd = &self.delay[(self.cursor + start + 1) & (DEPTH - 1)];
            let taps = &fir[start * N..][..2 * N];
            for i in 0..N {
                let j = N - 1 - i;
                pcm[i] += (even[i] - even[j]) * taps[i] - (odd[i] + odd[j]) * taps[N + i];
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nonperfect_impulse_keeps_phase_gain_and_duration() {
        // Mono 5-level scalar pulse: D.1.1[55] * D.2.1[2], followed by silence.
        // Checked against dca with an independently packed, non-musical test frame.
        let mut qmf = Qmf::default();
        let mut input = [0; 64];
        let mut pcm = [0.; 17 * 32];
        input[0] = 1_412_538;
        for block in pcm.chunks_exact_mut(32) {
            qmf.synthesize(&input, false, false, block);
            input[0] = 0;
        }
        for (i, expected) in [
            (0, -1.0330581e-6),
            (31, 4.8456044e-5),
            (32, 5.597771e-5),
            (202, -0.001853438),
            (241, 0.1688708),
            (255, 0.13961941),
            (256, 0.13292871),
            (271, 0.0040774825),
            (511, -1.0850549e-6),
        ] {
            assert!((pcm[i] - expected).abs() < 1e-7, "sample {i}");
        }
        assert_eq!(&pcm[512..], &[0.; 32]);
    }

    #[test]
    fn perfect_bank_reconstructs_every_polyphase_impulse() {
        // For a paraunitary filter bank the matched analysis filters are
        // the transposed synthesis filters divided by the common energy.
        // Compute the analysis response directly in f64 for all 32 phases.
        let energy = PR.iter().map(|&x| f64::from(x).powi(2)).sum::<f64>() * 2. * 32. * 32.;
        for phase in 0..32 {
            let mut qmf = Qmf::default();
            for block in 0..31 {
                let mut input = [0; 64];
                if block < 16 {
                    let age = 15 - block;
                    let tap = f64::from(PR[age * 32 + phase]);
                    for (band, value) in input[..32].iter_mut().enumerate() {
                        let angle = std::f64::consts::PI * (band as f64 + 0.5) / 32.;
                        let left = (angle * (phase as f64 + 0.5)).cos();
                        let right = (angle * (31.5 - phase as f64)).cos();
                        let modulation = if age % 2 == 0 {
                            left - right
                        } else {
                            -left - right
                        };
                        let analysis = modulation * tap * 32. * std::f64::consts::SQRT_2 / energy;
                        *value = (analysis * 8388608.).round() as i32;
                    }
                }
                let mut out = [0.; 32];
                qmf.synthesize(&input, true, false, &mut out);
                for (i, &sample) in out.iter().enumerate() {
                    let expected = if block == 15 && i == phase { 1. } else { 0. };
                    assert!(
                        (sample - expected).abs() < 1e-5,
                        "{phase} {block} {i} {sample}"
                    );
                }
            }
        }
    }

    #[test]
    fn x96_top_band_reaches_nyquist_and_reset_clears_history() {
        let mut qmf = Qmf::default();
        let mut input = [0; 64];
        input[63] = 1 << 21;
        let mut pcm = [0.; 1024];
        for block in pcm.chunks_exact_mut(64) {
            qmf.synthesize(&input, false, true, block);
            input[63] = 0;
        }
        let amplitude = |frequency: f64| {
            let (mut re, mut im) = (0., 0.);
            for (i, &x) in pcm.iter().enumerate() {
                let angle = std::f64::consts::TAU * frequency * i as f64 / 96000.;
                re += f64::from(x) * angle.cos();
                im += f64::from(x) * angle.sin();
            }
            re.hypot(im)
        };
        assert!(amplitude(47625.) > 10.);
        assert!(amplitude(12000.) < 0.001);
        input[1] = 1 << 21;
        qmf.synthesize(&input, false, true, &mut pcm);
        qmf.reset();
        qmf.synthesize(&[0; 64], false, true, &mut pcm);
        assert_eq!(&pcm[..64], &[0.; 64]);
    }
}
