//! ACE time/frequency reshaping and lapped synthesis (TS 103 491 §9.10.5).

use super::ace::EDGE;
use rustfft::{Fft, FftPlanner, num_complex::Complex32};
use std::{
    f64::consts::{FRAC_PI_2, PI},
    sync::{Arc, LazyLock},
};

const FRAME: usize = 1024;
const SHORT: usize = FRAME / 8;

struct Plan {
    inverse: Arc<dyn Fft<f32>>,
    rotation: Vec<Complex32>,
    window: Vec<f32>,
}

static PLANS: LazyLock<[Plan; 2]> = LazyLock::new(|| {
    let mut planner = FftPlanner::new();
    [FRAME, SHORT].map(|n| {
        let rotation = (0..n / 2)
            .map(|i| {
                let angle = PI * (i as f64 + 0.125) / n as f64;
                let (s, c) = angle.sin_cos();
                Complex32::new(c as f32, s as f32)
            })
            .collect();
        let window = (0..n)
            .map(|i| {
                let a = FRAC_PI_2 * (i as f64 + 0.5) / n as f64;
                (FRAC_PI_2 * a.sin().powi(2)).sin() as f32
            })
            .collect();
        Plan {
            inverse: planner.plan_fft_inverse(n / 2),
            rotation,
            window,
        }
    })
});

impl Plan {
    // One half-size complex FFT computes the even and mirrored odd
    // outputs of an orthonormal DCT-IV. Table 9-116 expects time in
    // folded order: -DCT4(X)[N-1-t]. Reversing the input instead would
    // modulate the signal by (-1)^t and put bass near Nyquist.
    fn transform(&self, data: &mut [f32]) {
        let n = data.len();
        let mut work = [Complex32::default(); FRAME / 2];
        let z = &mut work[..n / 2];
        for (k, sample) in z.iter_mut().enumerate() {
            *sample = Complex32::new(data[2 * k], -data[n - 1 - 2 * k]) * self.rotation[k];
        }
        let mut scratch = [Complex32::default(); FRAME / 2];
        if self.inverse.get_inplace_scratch_len() <= scratch.len() {
            self.inverse.process_with_scratch(z, &mut scratch);
        } else {
            self.inverse.process(z);
        }
        let scale = -(2.0 / n as f32).sqrt();
        for (k, (&sample, &rotation)) in z.iter().zip(&self.rotation).enumerate() {
            let y = sample * rotation * scale;
            data[n - 1 - 2 * k] = y.re;
            data[2 * k] = y.im;
        }
    }

    // Tables 9-112 and 9-116. Outside the common taper K=min(N1,N2)
    // the window has weights (1,0), so only K/2 pairs need rotation.
    fn overlap(&self, left: &mut [f32], right: &mut [f32]) {
        let n = self.window.len();
        let tail = left.len() - n / 2;
        for i in 0..n / 2 {
            let j = n / 2 - 1 - i;
            let (l, r) = (left[tail + i], right[j]);
            let (s, c) = (self.window[i], self.window[n - 1 - i]);
            left[tail + i] = c * l - s * r;
            right[j] = s * l + c * r;
        }
    }
}

/// Complete the previous time-domain frame and retain the current frame
/// for the next call. At the two stream ends the absent neighbour is zero.
pub(super) fn synthesize(
    previous: &mut [f32; FRAME],
    current: &mut [f32; FRAME],
    prev_short: bool,
    short: bool,
) {
    if short {
        // VQ, lognorm gains and THF operate on contiguous bands. Each
        // short DCT instead needs its own contiguous set of frequency bins.
        let mut ordered = [0.; FRAME];
        for edge in EDGE.windows(2) {
            let start = edge[0] / 8;
            let end = edge[1] / 8;
            for (i, band) in current[edge[0]..edge[1]]
                .chunks_exact(end - start)
                .enumerate()
            {
                ordered[i * SHORT + start..i * SHORT + end].copy_from_slice(band);
            }
        }
        *current = ordered;
    }
    let plan = &PLANS[usize::from(short)];
    for block in current.chunks_exact_mut(plan.window.len()) {
        plan.transform(block);
    }
    PLANS[usize::from(short || prev_short)].overlap(previous, current);
    if short {
        for i in 1..8 {
            let (left, right) = current.split_at_mut(i * SHORT);
            plan.overlap(left, right);
        }
    }
}

// Unnormalised Walsh-Hadamard transform. Table 9-120 orders its rows
// by sequency (bit reversal of the Gray code of the row index).
fn butterflies(v: &mut [f32]) {
    let mut half = 1;
    while half < v.len() {
        for group in v.chunks_exact_mut(2 * half) {
            let (a, b) = group.split_at_mut(half);
            for (x, y) in a.iter_mut().zip(b) {
                (*x, *y) = (*x + *y, *x - *y);
            }
        }
        half *= 2;
    }
}

/// Tables 9-117..120. Composing the two normalised full-frame transforms
/// cancels their common stages. Each group of R adjacent bins becomes
/// R time slots, with the odd rows negated at odd absolute output bins.
/// The reverse mapping uses the transpose of the same orthogonal matrix.
pub(super) fn reshape(vector: &mut [f32], band_start: usize, old_blocks: usize, new_blocks: usize) {
    if old_blocks == new_blocks {
        return;
    }
    let few = old_blocks.min(new_blocks);
    let many = old_blocks.max(new_blocks);
    debug_assert!(few.is_power_of_two() && many.is_power_of_two() && many <= 16);
    debug_assert!(vector.len().is_multiple_of(many) && band_start.is_multiple_of(many));
    let ratio = many / few;
    let bins = vector.len() / many;
    let scale = (ratio as f32).sqrt().recip();
    let mut order = [0; 16];
    for (i, row) in order[..ratio].iter_mut().enumerate() {
        *row = (i ^ (i >> 1)).reverse_bits() >> (usize::BITS - ratio.ilog2());
    }
    // The largest 48 kHz band is the last one (Table 10-4).
    let mut result = [0.; EDGE[22] - EDGE[21]];
    let mut scratch = [0.; 16];
    let v = &mut scratch[..ratio];
    for group in vector.chunks_exact_mut(bins * ratio) {
        for bin in 0..bins {
            let odd = (band_start / many + bin) & 1;
            let weight = |q: usize| if q & odd == 0 { scale } else { -scale };
            let start = bin * ratio;
            if old_blocks < new_blocks {
                v.copy_from_slice(&group[start..start + ratio]);
                butterflies(v);
                for q in 0..ratio {
                    result[q * bins + bin] = v[order[q]] * weight(q);
                }
            } else {
                for q in 0..ratio {
                    v[order[q]] = group[q * bins + bin] * weight(q);
                }
                butterflies(v);
                result[start..start + ratio].copy_from_slice(v);
            }
        }
        group.copy_from_slice(&result[..group.len()]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Forward MDCT of unit impulses evaluated directly, independently
    // of the FFT and pair rotations.
    #[test]
    fn lapped_impulses_survive_long_short_switches() {
        let mode = [false, true, true, false, false, false];
        let impulses = [
            540usize, 771, 967, 1023, 1024, 1087, 1412, 1922, 2049, 2883, 3044, 3112, 3310, 4173,
            4532,
        ];
        let mut prev = [0.; FRAME];
        let mut prev_short = false;
        for (frame, short) in mode.into_iter().enumerate() {
            let size = |short| if short { SHORT } else { FRAME };
            let n = size(short);
            let mut coeffs = [0.; FRAME];
            for block in 0..FRAME / n {
                let left = if block == 0 { size(prev_short) } else { n };
                let right = if (block + 1) * n == FRAME && frame + 1 < mode.len() {
                    size(mode[frame + 1])
                } else {
                    n
                };
                for point in impulses {
                    let Some(t) = (point + n / 2).checked_sub(frame * FRAME + block * n) else {
                        continue;
                    };
                    if t >= 2 * n {
                        continue;
                    }
                    let (j, width) = if t < n {
                        (t, n.min(left))
                    } else {
                        (2 * n - 1 - t, n.min(right))
                    };
                    let pad = (n - width) / 2;
                    if j < pad {
                        continue;
                    }
                    let a = ((j - pad) as f64 + 0.5) / width as f64;
                    let w = (FRAC_PI_2 * (FRAC_PI_2 * a.min(1.)).sin().powi(2)).sin();
                    for k in 0..n {
                        let theta =
                            PI * (t as f64 + 0.5 + n as f64 / 2.) * (k as f64 + 0.5) / n as f64;
                        let idx = if short {
                            let b = EDGE.partition_point(|&edge| edge / 8 <= k) - 1;
                            EDGE[b] + block * ((EDGE[b + 1] - EDGE[b]) / 8) + k - EDGE[b] / 8
                        } else {
                            k
                        };
                        coeffs[idx] += (w * (2. / n as f64).sqrt() * theta.cos()) as f32;
                    }
                }
            }
            synthesize(&mut prev, &mut coeffs, prev_short, short);
            if frame != 0 {
                for (i, value) in prev.iter().enumerate() {
                    let t = (frame - 1) * FRAME + i;
                    let target = if impulses.contains(&t) { 1. } else { 0. };
                    assert!((value - target).abs() < 1e-6, "at {t}: {value}");
                }
            }
            prev = coeffs;
            prev_short = short;
        }
    }

    fn haar(n: usize, i: usize, j: usize) -> f32 {
        let m = n.ilog2();
        let mut sum = 0;
        for k in 0..m {
            sum += ((i >> k) * (j >> (m - k - 1))) & 1;
            if k > 0 {
                sum += ((i >> k) * (j >> (m - k))) & 1;
            }
        }
        let sign = if sum & 1 == 0 { 1. } else { -1. };
        sign / (n as f32).sqrt()
    }

    #[test]
    fn band_reshape_matches_zero_padded_haar_and_is_reversible() {
        for (start, width, old, new) in [
            (0, 8, 1, 8),
            (8, 8, 1, 8),
            (64, 16, 4, 8),
            (80, 16, 16, 1),
            (112, 32, 8, 2),
            (416, 96, 16, 8),
        ] {
            let mut band = vec![0.; width];
            let input = width / 3;
            band[input] = 1.;
            let original = band.clone();
            reshape(&mut band, start, old, new);
            let mut time = [0.; FRAME];
            let slot = input / (width / old);
            let bin = start / old + input % (width / old);
            let a = FRAME / old;
            for t in 0..a {
                time[slot * a + t] = haar(a, t, bin);
            }
            let b = FRAME / new;
            for (i, &x) in band.iter().enumerate() {
                let slot = i / (width / new);
                let bin = start / new + i % (width / new);
                let expected: f32 = (0..b).map(|t| time[slot * b + t] * haar(b, bin, t)).sum();
                assert!((x - expected).abs() < 1e-5, "{old}->{new}, {start}+{i}");
            }
            reshape(&mut band, start, new, old);
            for (&x, &y) in band.iter().zip(&original) {
                assert!((x - y).abs() < 1e-6);
            }
        }
    }
}
