//! A-SPX source-band mapping and HF generation, TS 103 190-1 §5.7.6.
use super::{Bands, Frame, Slot};
use crate::CodecError;
use rustfft::num_complex::{Complex32, Complex64};

#[derive(Default)]
pub(super) struct Patcher {
    modes: [u8; 5],
    chirps: [f32; 5],
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct Patch {
    from: usize,
    to: usize,
    end: usize,
}

// Pseudocode 71. Each copied region must start on the same QMF parity as
// its destination. Both sampling rates aim for roughly 16 kHz.
fn patches(
    master: &[usize],
    sbx: usize,
    high_scale: bool,
    is_44100: bool,
) -> Result<Vec<Patch>, CodecError> {
    let low = if high_scale { 4 } else { 2 };
    let sba = master[0];
    let top = master[master.len() - 1];
    let target = if is_44100 { 46 } else { 43 };
    let mut goal = master
        .iter()
        .copied()
        .find(|&sb| sb >= target)
        .unwrap_or(top);
    let mut msb = sba;
    let mut to = sbx;
    let mut result = Vec::with_capacity(5);
    let invalid = CodecError::InvalidData("invalid A-SPX patch layout");
    while to < top {
        let parity = |sb: usize| (sb + sba) % 2;
        let Some(&end) = master
            .iter()
            .rev()
            .find(|&&sb| sb <= goal && sb + low + parity(sb) <= sba + msb)
        else {
            return Err(invalid);
        };
        let next_goal = if goal - end < 3 { top } else { goal };
        if end > to {
            if result.len() == 5 {
                return Err(invalid);
            }
            let from = sba - parity(end) - (end - to);
            result.push(Patch { from, to, end });
            to = end;
            msb = end;
        } else if msb != sbx || goal != next_goal {
            // If the first goal is below the crossover, retry at the top.
            msb = sbx;
        } else {
            return Err(invalid);
        }
        goal = next_goal;
    }
    if result.len() > 1 && result.last().is_some_and(|p| p.end - p.to < 3) {
        result.pop();
    }
    Ok(result)
}

// Pseudocodes 72–74. Prefer patch boundaries when adjacent borders are
// closer than 0.245 octaves, retaining both ends of the A-SPX range.
fn limiter_borders(low: &[usize], patches: &[Patch]) -> Vec<usize> {
    let mut borders = low.to_vec();
    borders.extend(patches.iter().skip(1).map(|p| p.to));
    borders.sort_unstable();
    borders.dedup();
    let fixed = |b| b == low[low.len() - 1] || patches.iter().any(|p| p.to == b);
    let mut i = 1;
    while i < borders.len() {
        let (left, right) = (borders[i - 1], borders[i]);
        if (right as f32 / left as f32).log2() >= 0.245 || fixed(left) && fixed(right) {
            i += 1;
        } else {
            borders.remove(if fixed(right) { i - 1 } else { i });
        }
    }
    borders
}

// Pseudocode 85. Project the dB envelope onto a cubic using orthogonal
// polynomials over equally spaced, centred band indices. The constant
// term is the mean and cancels in 1/gain_vec (pseudocode 89).
fn inverse_gains(input: &[Slot], count: usize) -> [f32; 64] {
    let mut energy = [0.0f64; 64];
    for slot in input {
        for (sum, value) in energy[..count].iter_mut().zip(slot) {
            *sum += f64::from(value.norm_sqr());
        }
    }
    let n = count as f64;
    let x2_mean = (n * n - 1.0) / 12.0;
    let x4_over_x2 = (3.0 * n * n - 7.0) / 20.0;
    let basis = |i: usize| {
        let x = i as f64 - (n - 1.0) * 0.5;
        [x, x * x - x2_mean, x * (x * x - x4_over_x2)]
    };
    let mut numer = [0.0; 3];
    let mut denom = [0.0; 3];
    for (i, &power) in energy[..count].iter().enumerate() {
        let db = 10.0 * (power / input.len() as f64 + 1.0).log10();
        for (j, v) in basis(i).into_iter().enumerate() {
            numer[j] += db * v;
            denom[j] += v * v;
        }
    }
    let [a, b, c] = std::array::from_fn(|j| numer[j] / denom[j]);
    let mut gains = [1.0; 64];
    for (i, gain) in gains[..count].iter_mut().enumerate() {
        let [x, y, z] = basis(i);
        *gain = 10.0f64.powf((a * x + b * y + c * z) / 20.0) as f32;
    }
    gains
}

// Pseudocodes 86–87. A near-tonal band can make the determinant tiny
// relative to the covariance products. Accumulate in double precision.
fn predictor(input: &[Slot], band: usize) -> [Complex32; 2] {
    let mut r01 = Complex64::default();
    let mut r02 = Complex64::default();
    let mut r12 = Complex64::default();
    let (mut r11, mut r22) = (0.0, 0.0);
    for window in input.windows(5).step_by(2) {
        let [x, y, z] = [4, 2, 0].map(|i| {
            let v = window[i][band];
            Complex64::new(v.re as f64, v.im as f64)
        });
        r01 += x * y.conj();
        r02 += x * z.conj();
        r12 += y * z.conj();
        r11 += y.norm_sqr();
        r22 += z.norm_sqr();
    }
    let det = r22 * r11 - r12.norm_sqr() / (1.0 + 1.0 / 1_048_576.0);
    let a1 = if det > 0.0 {
        (r01 * r12 - r02 * r11) / det
    } else {
        Complex64::default()
    };
    let a0 = if r11 > 0.0 {
        (a1 * r12.conj() - r01) / r11
    } else {
        Complex64::default()
    };
    if a0.norm_sqr() < 16.0 && a1.norm_sqr() < 16.0 {
        [a0, a1].map(|v| Complex32::new(v.re as f32, v.im as f32))
    } else {
        [Complex32::default(); 2]
    }
}

impl Patcher {
    fn update_chirps(&mut self, modes: &[u8]) {
        // Table 195, previous mode by current mode.
        const TARGET: [[f32; 4]; 4] = [
            [0.0, 0.60, 0.9, 0.98],
            [0.6, 0.75, 0.9, 0.98],
            [0.0, 0.75, 0.9, 0.98],
            [0.0, 0.75, 0.9, 0.98],
        ];
        for (i, &mode) in modes.iter().enumerate() {
            let target = TARGET[self.modes[i] as usize][mode as usize];
            let prev = self.chirps[i];
            let weight = if target < prev { 0.75 } else { 0.90625 };
            let next = prev + weight * (target - prev);
            self.chirps[i] = if next < 0.015625 { 0.0 } else { next };
            self.modes[i] = mode;
        }
    }

    pub(super) fn generate(
        &mut self,
        bands: &Bands,
        frame: &Frame,
        input: &[Slot],
        hf: &mut [Slot],
        stride: usize,
    ) -> Result<Vec<usize>, CodecError> {
        let start = stride * frame.signal[0];
        let end = stride * frame.signal[frame.signal.len() - 1];
        if start >= end
            || end > hf.len()
            || input.len() != hf.len() + 4
            || frame.tna.len() + 1 != bands.noise.len()
            || frame.tna.len() > self.chirps.len()
            || frame.tna.iter().any(|&m| m > 3)
        {
            return Err(CodecError::InvalidData(
                "invalid A-SPX generator parameters",
            ));
        }
        let sbx = bands.high[0];
        let regions = patches(&bands.master, sbx, bands.high_scale, bands.is_44100)?;
        self.update_chirps(&frame.tna);
        let gains = if bands.preflat {
            inverse_gains(&input[start + 4..end + 4], sbx)
        } else {
            [1.0; 64]
        };
        let mut group = 0;
        for patch in &regions {
            for dest in patch.to..patch.end {
                if dest == bands.noise[group + 1] {
                    group += 1;
                }
                let src = patch.from + dest - patch.to;
                let chirp = self.chirps[group];
                let [a0, a1] = if chirp == 0.0 {
                    [Complex32::default(); 2]
                } else {
                    predictor(input, src)
                };
                let c0 = a0 * chirp;
                let c1 = a1 * (chirp * chirp);
                for t in start..end {
                    hf[t][dest] = (input[t + 4][src] + c0 * input[t + 2][src] + c1 * input[t][src])
                        * gains[src];
                }
            }
        }
        Ok(limiter_borders(&bands.low, &regions))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn patch_sources_and_limiter_preserve_boundaries() {
        let master = [40, 42, 44, 47, 50, 53, 56];
        let p = patches(&master, 40, true, false).unwrap();
        assert_eq!(
            p,
            [
                Patch {
                    from: 36,
                    to: 40,
                    end: 44
                },
                Patch {
                    from: 28,
                    to: 44,
                    end: 56
                }
            ]
        );
        assert_eq!(limiter_borders(&[40, 44, 50, 56], &p), [40, 44, 56]);
        let at_44100 = patches(&master, 40, true, true).unwrap();
        assert_eq!(
            at_44100[0],
            Patch {
                from: 32,
                to: 40,
                end: 47
            }
        );
        let narrow = patches(&master, 53, true, false).unwrap();
        assert_eq!(
            narrow,
            [Patch {
                from: 37,
                to: 53,
                end: 56
            }]
        );
        assert_eq!(limiter_borders(&[53, 56], &narrow), [53, 56]);
    }

    #[test]
    fn predictor_uses_even_slots_and_preserves_complex_phase() {
        let mut input = vec![[Complex32::default(); 64]; 42];
        assert_eq!(predictor(&input, 0), [Complex32::default(); 2]);
        // A rotating phasor advances by +i in each pair of QMF slots.
        for (i, slot) in input.iter_mut().enumerate() {
            slot[0] = if i % 2 == 0 {
                Complex32::new(0., 1.).powu((i / 2) as u32)
            } else {
                Complex32::new(i as f32, 0.)
            };
        }
        let [first, second] = predictor(&input, 0);
        assert_eq!(first, Complex32::new(0., -1.));
        assert_eq!(second, Complex32::default());
    }

    #[test]
    fn preflattening_fits_constant_and_linear_db_envelopes() {
        let input = vec![[Complex32::new(0.0, 0.0); 64]; 42];
        assert_eq!(inverse_gains(&input, 40), [1.0; 64]);
        let mut flat = vec![[Complex32::new(3.0, -4.0); 64]; 42];
        assert_eq!(inverse_gains(&flat, 40), [1.0; 64]);
        for slot in &mut flat {
            for (i, sample) in slot.iter_mut().enumerate() {
                sample.re = (10.0_f32.powf(i as f32 * 0.1) - 1.0).sqrt();
                sample.im = 0.0;
            }
        }
        for (i, gain) in inverse_gains(&flat, 40)[..40].iter().enumerate() {
            assert!((20.0 * gain.log10() - (i as f32 - 19.5)).abs() < 1e-4);
        }
    }

    #[test]
    fn chirp_uses_previous_mode_and_decays_to_zero() {
        let mut p = Patcher::default();
        p.update_chirps(&[1]);
        assert_eq!(p.chirps[0], 0.90625 * 0.6);
        p.update_chirps(&[0]);
        assert!(p.chirps[0] > 0.55);
        for _ in 0..3 {
            p.update_chirps(&[0]);
        }
        assert_eq!(p.chirps[0], 0.0);
    }
}
