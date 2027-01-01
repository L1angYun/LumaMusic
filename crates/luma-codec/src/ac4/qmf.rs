//! Complex 64-band filter bank, ETSI TS 103 190-1 §§5.7.3–5.7.4.
//! The analysis/synthesis pair delays PCM by 577 samples. Frame alignment
//! and the six slots of A-SPX history belong to the caller.

use rustfft::{Fft, FftPlanner, num_complex::Complex32};
use std::{
    f64::consts::PI,
    sync::{Arc, LazyLock},
};

#[path = "qmf_window.rs"]
mod window;
use window::QWIN;

type Slot = [Complex32; 64];

// Both modulation matrices factor into a diagonal phase rotation, an
// unnormalised 128-point inverse FFT, and a second diagonal rotation.
struct Modulation {
    fft: Arc<dyn Fft<f32>>,
    phase: [Complex32; 128],
    analysis: Slot,
    synthesis: Slot,
}

static MODULATION: LazyLock<Modulation> = LazyLock::new(|| {
    let phase = |x: f64| {
        let (s, c) = (PI / 128.0 * x).sin_cos();
        Complex32::new(c as f32, s as f32)
    };
    Modulation {
        fft: FftPlanner::new().plan_fft_inverse(128),
        phase: std::array::from_fn(|n| phase(n as f64)),
        analysis: std::array::from_fn(|k| phase(-(k as f64 + 0.5))),
        synthesis: std::array::from_fn(|k| phase(-255.0 * (k as f64 + 0.5)) / 64.0),
    }
});

/// One channel's independent delay lines. The newest block occupies index 0.
pub(super) struct Bank {
    input: [f32; 640],
    output: [f32; 1280],
    scratch: Vec<Complex32>,
}

impl Default for Bank {
    fn default() -> Self {
        Self {
            input: [0.0; 640],
            output: [0.0; 1280],
            scratch: vec![Complex32::ZERO; MODULATION.fft.get_inplace_scratch_len()],
        }
    }
}

impl Bank {
    /// Pseudocode 65. A slot contains complex subbands in ascending frequency.
    pub(super) fn analyze(&mut self, pcm: &[f32]) -> Vec<Slot> {
        debug_assert!(pcm.len().is_multiple_of(64));
        let m = &*MODULATION;
        let mut slots = Vec::with_capacity(pcm.len() / 64);
        for block in pcm.chunks_exact(64) {
            self.input.copy_within(..576, 64);
            for (dst, &src) in self.input[..64].iter_mut().zip(block.iter().rev()) {
                *dst = src;
            }
            let mut u = [0.0; 128];
            for (x, w) in self.input.chunks_exact(128).zip(QWIN.chunks_exact(128)) {
                for i in 0..128 {
                    u[i] += x[i] * w[i];
                }
            }
            let mut bins: [Complex32; 128] = std::array::from_fn(|n| m.phase[n] * u[n]);
            m.fft.process_with_scratch(&mut bins, &mut self.scratch);
            slots.push(std::array::from_fn(|k| bins[k] * m.analysis[k]));
        }
        slots
    }

    /// Pseudocode 66. Fold the synthesis history into the window sum directly.
    pub(super) fn synthesize(&mut self, slots: &[Slot], pcm: &mut [f32]) {
        debug_assert_eq!(pcm.len(), slots.len() * 64);
        let m = &*MODULATION;
        for (slot, block) in slots.iter().zip(pcm.chunks_exact_mut(64)) {
            let mut bins = [Complex32::ZERO; 128];
            for k in 0..64 {
                bins[k] = slot[k] * m.synthesis[k];
            }
            m.fft.process_with_scratch(&mut bins, &mut self.scratch);
            self.output.copy_within(..1152, 128);
            for (n, bin) in bins.iter().enumerate() {
                self.output[n] = (*bin * m.phase[n]).re;
            }
            block.fill(0.0);
            for (x, w) in self.output.chunks_exact(256).zip(QWIN.chunks_exact(128)) {
                for i in 0..64 {
                    block[i] += x[i] * w[i] + x[192 + i] * w[64 + i];
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn analysis_matches_complex_modulation() {
        // Check sign and phase directly. A matching pair of modulation errors
        // could otherwise cancel during the round trip.
        let mut bank = Bank::default();
        let input: Vec<_> = (0..640).map(|n| (n as f32 * 0.53).sin()).collect();
        let slots = bank.analyze(&input);
        for (k, actual) in slots[9].iter().enumerate() {
            let mut re = 0.0;
            let mut im = 0.0;
            for i in 0..640 {
                let phase = PI / 128.0 * (k as f64 + 0.5) * (2.0 * (i % 128) as f64 - 1.0);
                let value = f64::from(input[639 - i]) * f64::from(QWIN[i]);
                re += phase.cos() * value;
                im += phase.sin() * value;
            }
            let expected = Complex32::new(re as f32, im as f32);
            assert!((*actual - expected).norm() < 1e-5, "subband {k}");
        }
    }

    #[test]
    fn synthesis_matches_all_ten_window_phases() {
        let mut bank = Bank::default();
        let slots: [Slot; 10] = std::array::from_fn(|t| {
            std::array::from_fn(|k| Complex32::from_polar(1.0, (64 * t + k) as f32 * 0.13))
        });
        let mut output = [0.0; 640];
        bank.synthesize(&slots, &mut output);
        for i in 0..64 {
            let mut sum = 0.0;
            for t in 0..10 {
                let n = i + (t % 2) * 64;
                for (k, z) in slots[9 - t].iter().enumerate() {
                    let angle = PI / 128.0 * (k as f64 + 0.5) * (2.0 * n as f64 - 255.0);
                    let v = f64::from(z.re) * angle.cos() - f64::from(z.im) * angle.sin();
                    sum += v * f64::from(QWIN[64 * t + i]) / 64.0;
                }
            }
            assert!((output[576 + i] - sum as f32).abs() < 1e-6, "sample {i}");
        }
    }

    #[test]
    fn impulse_preserves_gain_and_delay_across_frames() {
        let mut bank = Bank::default();
        let mut input = [0.0; 2048];
        input[1984] = 1.0;
        let mut output = [0.0; 4096];
        let first = bank.analyze(&input);
        bank.synthesize(&first, &mut output[..2048]);
        let second = bank.analyze(&[0.0; 2048]);
        bank.synthesize(&second, &mut output[2048..]);
        let peak = 1984 + 577;
        assert!((output[peak] - 1.0).abs() < 1e-5);
        output[peak] -= 1.0;
        // Table D.3 is a near-perfect reconstruction prototype.
        let rms = (output.iter().map(|x| x * x).sum::<f32>() / output.len() as f32).sqrt();
        assert!(rms < 1e-5, "residual RMS {rms}");
    }
}
