//! QMF reconstruction, ETSI TS 103 190-1 §5.7.7.3 and §§5.7.7.5–6.

use super::{Complex32, Config, Data, Decorrelator, Layout, Parameters, Slot};
use std::f32::consts::SQRT_2;

/// Evaluate the expression at each endpoint first. In particular, a product
/// of two interpolated gains is not the interpolated product of those gains.
#[derive(Clone, Copy)]
struct Blend<'a> {
    from: &'a Parameters,
    to: &'a Parameters,
    weight: f32,
}

impl Blend<'_> {
    fn value(self, f: impl Fn(&Parameters) -> f32) -> f32 {
        if self.weight == 1. {
            return f(self.to);
        }
        let start = f(self.from);
        start + self.weight * (f(self.to) - start)
    }

    // Pseudocode 119. Pairs 0 and 1 have their own decorrelated signals.
    fn module2(self, i: usize, x: [Complex32; 2], y: Complex32) -> [Complex32; 2] {
        let mut sum = Complex32::ZERO;
        let mut diff = y * self.value(|p| p.beta[i]);
        for (j, sample) in x.into_iter().enumerate() {
            let k = 2 * i + j;
            sum += sample * self.value(|p| p.gamma[k]);
            diff += sample * self.value(|p| p.gamma[k] * p.alpha[i]);
        }
        [(sum + diff) * 0.5, (sum - diff) * 0.5]
    }

    fn module3(self, i: usize, z: [Complex32; 2], y: Complex32) -> [Complex32; 2] {
        let b = self.value(|p| p.beta3);
        let ba = self.value(|p| p.beta3 * p.alpha[i]);
        [z[0] + y * (0.25 * (b + ba)), z[1] + y * (0.25 * (b - ba))]
    }

    fn transform(self, i: usize, x: [Complex32; 2]) -> Complex32 {
        x[0] * self.value(|p| p.gamma[2 * i]) + x[1] * self.value(|p| p.gamma[2 * i + 1])
    }
}

pub(super) struct Control<'a> {
    data: &'a Data,
    previous: &'a [Parameters; 64],
    cfg: &'a Config,
    slots: usize,
}

impl<'a> Control<'a> {
    pub(super) fn new(
        data: &'a Data,
        previous: &'a [Parameters; 64],
        cfg: &'a Config,
        slots: usize,
    ) -> Self {
        Self {
            data,
            previous,
            cfg,
            slots,
        }
    }

    // Pseudocode 109. The longer half of an odd frame belongs to set two.
    fn at(&self, t: usize, sb: usize) -> Blend<'_> {
        let pb = self.cfg.map[sb];
        let sets = &self.data.sets;
        let prev = &self.previous[sb];
        if let Some(changes) = self.data.changes {
            let count = changes[..sets.len()].partition_point(|&ts| ts <= t);
            let p = if count == 0 {
                prev
            } else {
                &sets[count - 1][pb]
            };
            return Blend {
                from: p,
                to: p,
                weight: 1.,
            };
        }
        let edge = self.slots / sets.len();
        if t < edge {
            Blend {
                from: prev,
                to: &sets[0][pb],
                weight: (t + 1) as f32 / edge as f32,
            }
        } else {
            Blend {
                from: &sets[0][pb],
                to: &sets[1][pb],
                weight: (t + 1 - edge) as f32 / (self.slots - edge) as f32,
            }
        }
    }

    // Pseudocodes 115–117. The partial mode carries a real side signal
    // below the split, whereas full mode uses the predictor in all bands.
    pub(super) fn pair(&self, q: &mut [Vec<Slot>], i: usize, filter: &mut Decorrelator) {
        let (other, gain) = if self.cfg.layout == Layout::Stereo {
            (1, 1.)
        } else {
            (i + 3, SQRT_2)
        };
        let input: Vec<_> = q[i].iter().map(|slot| slot.map(|x| x * 2.)).collect();
        let decorrelated = filter.process(&input, i, &self.cfg.map);
        for (t, y) in decorrelated.iter().enumerate() {
            for (sb, &noise) in y.iter().enumerate() {
                let mid = q[i][t][sb];
                let side = if sb < self.cfg.split {
                    q[other][t][sb]
                } else {
                    let blend = self.at(t, sb);
                    mid * blend.value(|p| p.alpha[0]) + noise * (0.5 * blend.value(|p| p.beta[0]))
                };
                q[i][t][sb] = mid + side;
                q[other][t][sb] = (mid - side) * gain;
            }
        }
    }

    // Pseudocode 118. Transform is linear, so the third filter sees the
    // sum of the three transforms. The centre branch has alpha=1, beta=0,
    // and negative beta3. Its unused second output is identically zero.
    pub(super) fn matrix(&self, q: &mut [Vec<Slot>], filters: &mut [Decorrelator]) {
        let mut signals: [Vec<Slot>; 3] =
            std::array::from_fn(|_| vec![[Complex32::ZERO; 64]; self.slots]);
        let input = |q: &[Vec<Slot>], t: usize, sb: usize| {
            [q[0][t][sb], q[1][t][sb]].map(|x| x * (1. + SQRT_2))
        };
        for t in 0..self.slots {
            for sb in 0..64 {
                let blend = self.at(t, sb);
                let x = input(q, t, sb);
                let [l, r, c] = [0, 1, 2].map(|i| blend.transform(i, x));
                signals[0][t][sb] = l;
                signals[1][t][sb] = r;
                signals[2][t][sb] = l + r + c;
            }
        }
        for (i, signal) in signals.iter_mut().enumerate() {
            *signal = filters[i].process(signal, i, &self.cfg.map);
        }
        for t in 0..self.slots {
            for sb in 0..64 {
                let blend = self.at(t, sb);
                let x = input(q, t, sb);
                let y2 = signals[2][t][sb];
                for i in 0..2 {
                    let z = blend.module2(i, x, signals[i][t][sb]);
                    let [front, surround] = blend.module3(i, z, y2);
                    q[i][t][sb] = front;
                    q[i + 3][t][sb] = surround * SQRT_2;
                }
                q[2][t][sb] =
                    (blend.transform(2, x) - y2 * (0.5 * blend.value(|p| p.beta3))) * SQRT_2;
            }
        }
    }
}
