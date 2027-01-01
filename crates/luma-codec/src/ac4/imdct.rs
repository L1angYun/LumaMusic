//! AC-4 block synthesis and transform switching (TS 103 190-1 §5.5).

use crate::CodecError;
use rustfft::{Fft, FftPlanner, num_complex::Complex32};
use std::{
    f64::consts::PI,
    sync::{Arc, OnceLock},
};

struct Plan {
    inverse: Arc<dyn Fft<f32>>,
    rotation: Vec<Complex32>,
    kbd: Vec<f32>,
}

// Table 186. A 384-point transform, for instance, has a different KBD
// window at each of 48, 96 and 192 kHz. Cache by both size and rate.
const BASES: [usize; 15] = [
    128, 120, 96, 256, 240, 192, 512, 480, 384, 1024, 960, 768, 2048, 1920, 1536,
];
static PLANS: [[OnceLock<Plan>; 15]; 3] = [const { [const { OnceLock::new() }; 15] }; 3];

fn plan(n: usize, mult: usize) -> &'static Plan {
    let index = BASES
        .iter()
        .position(|&b| b * mult == n)
        .expect("validated block");
    PLANS[mult.ilog2() as usize][index].get_or_init(|| {
        let alpha = [6.0, 5.0, 4.5, 4.0, 3.0][index / 3];
        let rotation = (0..n / 2)
            .map(|k| {
                let angle = PI * (k as f64 + 0.125) / n as f64;
                let (s, c) = angle.sin_cos();
                Complex32::new(-c as f32, -s as f32)
            })
            .collect();
        Plan {
            inverse: FftPlanner::new().plan_fft_inverse(n / 2),
            rotation,
            kbd: kbd_half(n, alpha),
        }
    })
}

fn kbd_half(n: usize, alpha: f64) -> Vec<f32> {
    // Prefix sums of I0(πα sqrt(1 - x²)). The constant denominator
    // I0(πα) cancels when normalizing by the sum over all N+1 points.
    let mut total = 0.0;
    let mut sums = Vec::with_capacity(n);
    for p in 0..=n {
        let x = 2.0 * p as f64 / n as f64 - 1.0;
        let arg = (PI * alpha / 2.0).powi(2) * (1.0 - x * x);
        let mut term = 1.0;
        let mut kernel = 1.0;
        for k in 1..=64 {
            term *= arg / f64::from(k * k);
            kernel += term;
            if term <= f64::EPSILON * kernel {
                break;
            }
        }
        total += kernel;
        if p < n {
            sums.push(total);
        }
    }
    sums.into_iter()
        .map(|s| (s / total).sqrt() as f32)
        .collect()
}

/// One channel's overlap history and reusable transform buffers.
pub(super) struct Synthesis {
    mult: usize,
    previous: usize,
    overlap: Vec<f32>,
    time: Vec<f32>,
    fft: Vec<Complex32>,
    scratch: Vec<Complex32>,
}

impl Default for Synthesis {
    fn default() -> Self {
        Self::new(1)
    }
}

impl Synthesis {
    pub(super) fn new(mult: usize) -> Self {
        Self {
            mult,
            previous: 0,
            overlap: Vec::new(),
            time: Vec::new(),
            fft: Vec::new(),
            scratch: Vec::new(),
        }
    }

    pub(super) fn render(
        &mut self,
        spectrum: &[f32],
        windows: &[usize],
        pcm: &mut [f32],
    ) -> Result<(), CodecError> {
        let full = pcm.len();
        let invalid = CodecError::InvalidData("invalid AC-4 transform layout");
        if !matches!(self.mult, 1 | 2 | 4) || !full.is_multiple_of(self.mult) {
            return Err(invalid);
        }
        let max_parts = match full / self.mult {
            2048 | 1920 | 1536 => 16,
            1024 | 960 | 768 => 8,
            512 | 384 => 4,
            _ => return Err(invalid),
        };
        if spectrum.len() != full
            || (self.previous != 0 && self.overlap.len() != full)
            || windows.len() > max_parts
            || windows.iter().any(|&n| {
                n < full / max_parts || !full.is_multiple_of(n) || !(full / n).is_power_of_two()
            })
            || windows.iter().sum::<usize>() != full
        {
            return Err(invalid);
        }
        if self.previous == 0 {
            self.previous = full;
            self.overlap.resize(full, 0.0);
            self.time.resize(2 * full, 0.0);
            self.fft.resize(full / 2, Complex32::default());
        }
        let mut at = 0;
        for &n in windows {
            self.transform(&spectrum[at..at + n]);
            self.overlap_add(&mut pcm[at..at + n]);
            at += n;
        }
        Ok(())
    }

    // Pseudocodes 60–63. RustFFT's unnormalised inverse matches step 3,
    // leaving the 1/N gain for the post-rotation.
    fn transform(&mut self, x: &[f32]) {
        let n = x.len();
        let p = plan(n, self.mult);
        let h = n / 2;
        let q = n / 4;
        let z = &mut self.fft[..h];
        for (k, v) in z.iter_mut().enumerate() {
            *v = Complex32::new(x[n - 1 - 2 * k], x[2 * k]) * p.rotation[k];
        }
        let required = p.inverse.get_inplace_scratch_len();
        if self.scratch.len() < required {
            self.scratch.resize(required, Complex32::default());
        }
        p.inverse.process_with_scratch(z, &mut self.scratch);
        for (v, r) in z.iter_mut().zip(&p.rotation) {
            *v = *v * *r * (1.0 / n as f32);
        }
        let (left, right) = self.time[..2 * n].split_at_mut(n);
        for k in 0..q {
            let i = 2 * k;
            left[i] = z[q + k].im;
            left[i + 1] = -z[q - 1 - k].re;
            right[i] = z[q + k].re;
            right[i + 1] = -z[q - 1 - k].im;
            // Antisymmetric left half, symmetric right half.
            left[n - 1 - i] = -left[i];
            left[n - 2 - i] = -left[i + 1];
            right[n - 1 - i] = right[i];
            right[n - 2 - i] = right[i + 1];
        }
    }

    /// A previously transmitted side can disappear at an I-frame. Flush
    /// its last window as if followed by a silent full-length transform.
    pub(super) fn finish_side(&mut self, pcm: &mut [f32]) {
        if self.previous != 0 {
            self.time.fill(0.);
            self.overlap_add(pcm);
            self.previous = 0;
        }
    }

    fn overlap_add(&mut self, pcm: &mut [f32]) {
        // Pseudocode 64. Both windows are centred on the full frame.
        // Before the common taper only history contributes, after it
        // only the new block does. Keep the right half unwindowed until
        // the length of the following block is known.
        let n = pcm.len();
        let width = n.min(self.previous);
        let w = &plan(width, self.mult).kbd;
        let skip = (self.overlap.len() - n) / 2;
        let start = (n - width) / 2;
        let overlap = &mut self.overlap[skip..skip + n];
        for i in 0..width {
            let j = start + i;
            overlap[j] = overlap[j] * w[width - 1 - i] + self.time[j] * w[i];
        }
        overlap[start + width..].copy_from_slice(&self.time[start + width..n]);
        pcm.copy_from_slice(&self.overlap[..n]);
        self.overlap.copy_within(n..n + skip, 0);
        self.overlap[skip..skip + n].copy_from_slice(&self.time[n..2 * n]);
        self.previous = n;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const FULL: usize = 2048;

    #[test]
    fn missing_side_flushes_overlap_once_before_returning_to_partial_coupling() {
        let mut synthesis = Synthesis::default();
        let mut reference = Synthesis::default();
        let mut pcm = vec![0.; FULL];
        let mut expected = pcm.clone();
        for present in [true, false, false, true] {
            let mut lines = vec![0.; FULL];
            if present {
                lines[3] = 20.;
                synthesis.render(&lines, &[FULL], &mut pcm).unwrap();
            } else {
                pcm.fill(0.);
                synthesis.finish_side(&mut pcm);
            }
            reference.render(&lines, &[FULL], &mut expected).unwrap();
            assert_eq!(pcm, expected);
        }
    }

    #[test]
    fn every_frame_size_accepts_short_and_long_windows() {
        for (base, minimum) in [
            (2048, 128),
            (1920, 120),
            (1536, 96),
            (1024, 128),
            (960, 120),
            (768, 96),
            (512, 128),
            (384, 96),
        ] {
            for mult in [1, 2, 4] {
                let mut state = Synthesis::new(mult);
                let full = base * mult;
                let mut pcm = vec![0.; full];
                let coeffs = vec![0.; full];
                for windows in [vec![full], vec![minimum * mult; base / minimum], vec![full]] {
                    state.render(&coeffs, &windows, &mut pcm).unwrap();
                    assert!(pcm.iter().all(|&v| v == 0.));
                }
            }
        }
    }

    #[test]
    fn all_transform_sizes_match_direct_imdct() {
        // Two spectral lines of opposite signs and parity catch a swap of
        // real/imaginary inputs, missing scale or wrong unfolding.
        for mult in [1, 2, 4] {
            for base in [2048, 1920, 1536] {
                let full = base * mult;
                let mut state = Synthesis::new(mult);
                let mut pcm = vec![0.; full];
                for blocks in [1, 2, 4, 8, 16] {
                    let n = full / blocks;
                    let mut coeffs = vec![0.; full];
                    coeffs[full - n + 2] = 0.75 * n as f32;
                    coeffs[full - 1] = -0.25 * n as f32;
                    state.render(&coeffs, &vec![n; blocks], &mut pcm).unwrap();
                    for (t, &sample) in state.time[..2 * n].iter().enumerate() {
                        let theta = PI * (t as f64 + 0.5 + n as f64 / 2.0) / n as f64;
                        let expected =
                            0.75 * (theta * 2.5).cos() - 0.25 * (theta * (n as f64 - 0.5)).cos();
                        assert!((sample as f64 - expected).abs() < 1e-6, "n={n}, t={t}");
                    }
                }
            }
        }
    }

    #[test]
    fn kbd_matches_table_186_and_power_complementarity() {
        // Independently evaluated W[p] sums at n/4 distinguish the
        // prescribed alpha values even if analysis and synthesis agree.
        for (n, expected) in [128, 256, 512, 1024, 2048]
            .into_iter()
            .zip([0.11390933, 0.14152116, 0.15846029, 0.17882238, 0.23110016])
        {
            let w = &plan(n, 1).kbd;
            assert!((w[w.len() / 4] - expected).abs() < 1e-7);
            for (&a, &b) in w.iter().zip(w.iter().rev()) {
                assert!((a * a + b * b - 1.0).abs() < 2e-7);
            }
        }
        for (mult, expected) in [(1, 0.15896903), (2, 0.14053749), (4, 0.11029398)] {
            assert!((plan(384, mult).kbd[96] - expected).abs() < 1e-7);
        }
    }

    #[test]
    fn mixed_blocks_reconstruct_impulses_across_frame_boundaries() {
        // Direct forward MDCT of isolated impulses. Check the sign, 1/N
        // normalization, absolute alignment and time-domain alias cancellation.
        let frames: &[&[usize]] = &[
            &[2048],
            &[128, 128, 128, 128, 128, 128, 128, 128, 1024],
            &[512, 512, 256, 256, 256, 256],
            &[2048],
        ];
        let blocks: Vec<_> = frames.iter().flat_map(|f| f.iter().copied()).collect();
        let impulses = [2051, 2887, 3070, 3200, 4168, 5217, 6100, 7168, 8134];
        let mut synth = Synthesis::default();
        let mut block = 0_usize;
        for (frame, &windows) in frames.iter().enumerate() {
            let mut coeffs = vec![0.0; FULL];
            let mut base = 0;
            for &n in windows {
                let start = frame * FULL + base + (FULL - n) / 2;
                for point in impulses {
                    if !(start..start + 2 * n).contains(&point) {
                        continue;
                    }
                    let t = point - start;
                    let (j, neighbor) = if t < n {
                        (t, blocks[block.saturating_sub(1)])
                    } else {
                        (2 * n - t - 1, blocks.get(block + 1).copied().unwrap_or(n))
                    };
                    let width = n.min(neighbor);
                    let pad = (n - width) / 2;
                    if j < pad {
                        continue;
                    }
                    let weight = plan(width, 1).kbd.get(j - pad).copied().unwrap_or(1.0);
                    let theta = PI * (t as f64 + 0.5 + n as f64 / 2.0) / n as f64;
                    for k in 0..n {
                        coeffs[base + k] += 2.0 * weight * (theta * (k as f64 + 0.5)).cos() as f32;
                    }
                }
                base += n;
                block += 1;
            }
            let mut pcm = vec![0.0; FULL];
            synth.render(&coeffs, windows, &mut pcm).unwrap();
            for (i, sample) in pcm.iter().enumerate() {
                let t = frame * FULL + i;
                let target = if impulses.contains(&t) { 1.0 } else { 0.0 };
                assert!((sample - target).abs() < 1e-5, "at {t}: {sample}");
            }
        }
    }

    #[test]
    fn invalid_transform_sizes_do_not_corrupt_overlap() {
        let mut state = Synthesis::default();
        let mut pcm = vec![0.0; FULL];
        let mut x = vec![0.0; FULL];
        x[0] = FULL as f32;
        for windows in [&[1024, 768, 256][..], &[usize::MAX], &[128], &[]] {
            assert!(state.render(&x, windows, &mut pcm).is_err());
        }
        x.fill(0.0);
        state.render(&x, &[FULL], &mut pcm).unwrap();
        assert!(pcm.iter().all(|s| *s == 0.0));
    }
}
