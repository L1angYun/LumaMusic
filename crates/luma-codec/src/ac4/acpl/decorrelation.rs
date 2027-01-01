//! Advanced coupling decorrelation and transient control (TS 103 190-1 §5.7.7.4).

use super::Slot;
use rustfft::num_complex::Complex32;

// Tables 199–201. The numerator is the reverse of each denominator.
const LOW: [[f32; 8]; 3] = [
    [1., 0.5306, -0.4533, -0.6248, 0.0424, 0.4237, 0.4311, 0.1688],
    [
        1., -0.4178, 0.1082, -0.2368, -0.1014, -0.1052, -0.3528, 0.4665,
    ],
    [
        1., 0.4007, 0.4747, 0.2611, -0.1211, -0.4248, -0.2989, -0.1932,
    ],
];
const MID: [[f32; 5]; 3] = [
    [1., 0.5561, -0.3039, -0.5024, -0.1850],
    [1., 0.0425, 0.3235, -0.1556, 0.4958],
    [1., -0.4361, 0.0345, 0.5215, -0.4178],
];
const HIGH: [[f32; 3]; 3] = [
    [1., 0.5773, 0.3321],
    [1., 0.2327, -0.3901],
    [1., -0.6057, 0.3804],
];

pub(super) struct Decorrelator {
    delay: Box<[Slot; 12]>,
    next: usize,
    state: Box<[[Complex32; 7]; 64]>,
    ducker: [Ducker; 15],
}

impl Default for Decorrelator {
    fn default() -> Self {
        Self {
            delay: Box::new([[Complex32::ZERO; 64]; 12]),
            next: 0,
            state: Box::new([[Complex32::ZERO; 7]; 64]),
            ducker: Default::default(),
        }
    }
}

impl Decorrelator {
    fn filter(&mut self, input: &Slot, index: usize) -> Slot {
        let mut output = [Complex32::ZERO; 64];
        for (region, delay, a) in [
            (0..7, 7, &LOW[index][..]),
            (7..23, 10, &MID[index][..]),
            (23..64, 12, &HIGH[index][..]),
        ] {
            let delayed = &self.delay[(self.next + 12 - delay) % 12];
            // Transposed direct form II of (111), a[0] = 1. Each state
            // carries the contribution of older samples to a future slot.
            let n = a.len() - 1;
            for sb in region {
                let z = &mut self.state[sb];
                let x = delayed[sb];
                let y = x * a[n] + z[0];
                for i in 1..n {
                    z[i - 1] = z[i] + x * a[n - i] - y * a[i];
                }
                z[n - 1] = x - y * a[n];
                output[sb] = y;
            }
        }
        self.delay[self.next] = *input;
        self.next = (self.next + 1) % 12;
        output
    }

    pub(super) fn process(&mut self, input: &[Slot], index: usize, map: &[usize; 64]) -> Vec<Slot> {
        let mut result = Vec::with_capacity(input.len());
        for x in input {
            let mut y = self.filter(x, index);
            // The detector follows the direct signal. Attenuate only the
            // decorrelated tail, keeping the IIR feedback at full level.
            let mut energy = [0.; 15];
            for (sample, &pb) in x.iter().zip(map) {
                energy[pb] += sample.norm_sqr();
            }
            let gain: [f32; 15] = std::array::from_fn(|pb| self.ducker[pb].gain(energy[pb]));
            for (sample, &pb) in y.iter_mut().zip(map) {
                *sample *= gain[pb];
            }
            result.push(y);
        }
        result
    }
}

#[derive(Default)]
struct Ducker {
    peak: f32,
    average: f32,
    excess: f32,
}

impl Ducker {
    fn gain(&mut self, energy: f32) -> f32 {
        self.peak = (0.765_928_3 * self.peak).max(energy);
        self.average = 0.75 * self.average + 0.25 * energy;
        self.excess = 0.75 * self.excess + 0.25 * (self.peak - energy);
        if 1.5 * self.excess > self.average {
            self.average / (1.5 * (self.excess + 1e-9))
        } else {
            1.
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_pass_impulse_delays_feedback_and_energy() {
        // Direct convolution with the reversed numerator, followed by
        // denominator feedback (111). Check the first, second and eighth
        // nonzero taps on both sides of each region boundary.
        let taps = [
            [
                [0.1688, 0.34153472, 0.27680067],
                [0.4665, -0.1578963, 0.52369626],
                [-0.1932, -0.22148476, 0.63919457],
            ],
            [
                [-0.185, -0.3995215, -0.03885622],
                [0.4958, -0.1766715, 0.02091684],
                [-0.4178, 0.33929742, -0.25598874],
            ],
            [
                [0.3321, 0.38557867, 0.01447267],
                [-0.3901, 0.32347627, -0.07021929],
                [0.3804, -0.37529172, -0.0159131],
            ],
        ];
        let impulse = Complex32::new(0.6, -0.8);
        for index in 0..3 {
            let mut d = Decorrelator::default();
            let mut energy = [0f64; 64];
            for ts in 0..512 {
                let input = if ts == 0 { impulse } else { Complex32::ZERO };
                let y = d.filter(&[input; 64], index);
                for (sb, value) in y.into_iter().enumerate() {
                    let (region, delay) = match sb {
                        0..=6 => (0, 7),
                        7..=22 => (1, 10),
                        _ => (2, 12),
                    };
                    if ts < delay {
                        assert_eq!(value, Complex32::ZERO);
                    } else if let Some(i) = [0, 1, 7].iter().position(|t| *t == ts - delay) {
                        let expected = impulse * taps[region][index][i];
                        assert!(
                            (value - expected).norm() < 1e-6,
                            "D{index} sb={sb}, ts={ts}"
                        );
                    }
                    energy[sb] += f64::from(value.norm_sqr());
                }
            }
            for e in energy {
                assert!((e - 1.).abs() < 2e-6, "D{index}, energy={e}");
            }
        }
    }

    #[test]
    fn ducker_tracks_decay_and_recovers_on_attack() {
        let mut d = Ducker::default();
        assert_eq!(d.gain(0.), 1.);
        assert_eq!(d.gain(1.), 1.);
        for want in [0.6528026, 0.3229717, 0.21304424, 0.15809265] {
            assert!((d.gain(0.) - want).abs() < 1e-6);
        }
        // The smoothed excess is still 0.25017469 on the first attack
        // slot, so full gain is restored only on the second one.
        assert!((d.gain(1.) - 0.8242938).abs() < 1e-6);
        for _ in 0..64 {
            assert_eq!(d.gain(1.), 1.);
        }
    }

    #[test]
    fn ducker_uses_input_band_energy_and_preserves_history() {
        // A steady signal in bin 3 keeps bin 2's band open. Bin 1 is in
        // a separate band, so its reverberation tail must be attenuated.
        let mut x = vec![[Complex32::ZERO; 64]; 25];
        for slot in &mut x {
            slot[3] = Complex32::new(0., 2.);
        }
        x[0][1] = Complex32::ONE;
        x[0][2] = Complex32::ONE;
        let map = std::array::from_fn(|sb| sb.min(2));
        let mut d = Decorrelator::default();
        let mut y = d.process(&x[..6], 0, &map);
        y.extend(d.process(&x[6..12], 0, &map));
        y.extend(d.process(&x[12..], 0, &map));
        assert_eq!(y, Decorrelator::default().process(&x, 0, &map));
        assert!((y[7][1].re - 0.1688 * 0.08748219).abs() < 1e-6);
        assert!((y[7][2].re - 0.1688).abs() < 1e-6);
        assert_eq!(y[7][0], Complex32::ZERO);
    }
}
