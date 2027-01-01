//! ACE long-term synthesis and de-emphasis (TS 103 491 §§9.9.3, 9.10.6, 9.10.8).
use super::ace_bits::{Bits, neg};
use crate::CodecError;
use std::{f32::consts::FRAC_PI_2, sync::LazyLock};

const N: usize = 1024;
const FADE: usize = 102;
const MIN_LAG: usize = 3;
const LAGS: usize = 1020;

// Table 10-6. Centre tap and the two symmetric pairs.
const GAINS: [[f32; 3]; 29] = [
    [0., 0., 0.],
    [0.064995, 0.040695, 0.020557],
    [0.079613, 0.047869, 0.006069],
    [0.115744, 0.029569, 0.004913],
    [0.15375, 0.01125, 0.005625],
    [0.097493, 0.061043, 0.030836],
    [0.119419, 0.071803, 0.009104],
    [0.173616, 0.044353, 0.007369],
    [0.230625, 0.016875, 0.008437],
    [0.12999, 0.08139, 0.041115],
    [0.159225, 0.095737, 0.012139],
    [0.231487, 0.059138, 0.009825],
    [0.3075, 0.0225, 0.01125],
    [0.162487, 0.101737, 0.051393],
    [0.199031, 0.119672, 0.015173],
    [0.289359, 0.073922, 0.012281],
    [0.384375, 0.028125, 0.014062],
    [0.194985, 0.122085, 0.061672],
    [0.238838, 0.143606, 0.018208],
    [0.347231, 0.088706, 0.014737],
    [0.46125, 0.03375, 0.016875],
    [0.227482, 0.142432, 0.071951],
    [0.278644, 0.167541, 0.021243],
    [0.405103, 0.103491, 0.017194],
    [0.538125, 0.039375, 0.019687],
    [0.25998, 0.16278, 0.082229],
    [0.31845, 0.191475, 0.024278],
    [0.462975, 0.118275, 0.01965],
    [0.615, 0.045, 0.0225],
];

#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub(super) struct Lts {
    lag: usize,
    index: usize,
}

/// Pass no predictor at the start of a stream set or on sync frames.
pub(super) fn read(bits: &mut Bits<'_>, prev: Option<Lts>) -> Result<Lts, CodecError> {
    // Table 9-41 references ReadBool for lts_enabled. An inactive filter
    // consumes only this bit, and the next active lag must be absolute.
    if !bits.flag()? {
        return Ok(Lts::default());
    }
    if let Some(last) = prev.filter(|p| p.lag != 0) {
        let delta = neg(bits.limited(LAGS, 4, 127)?);
        let lag = ((last.lag - MIN_LAG) as i32 + delta).rem_euclid(LAGS as i32) as usize;
        // Profile 2 streams signal coefficient reuse with a one, despite
        // the "changed" variable name in the published pseudocode.
        let index = if bits.flag()? {
            last.index
        } else {
            bits.uniform(GAINS.len())?
        };
        Ok(Lts {
            lag: MIN_LAG + lag,
            index,
        })
    } else {
        // 1020 is the size of the alphabet, not a field width.
        Ok(Lts {
            lag: MIN_LAG + bits.uniform(LAGS)?,
            index: bits.uniform(GAINS.len())?,
        })
    }
}

// Table 9-124. The three crossfades are independent of frame contents.
static WINDOWS: LazyLock<[[f32; FADE]; 3]> = LazyLock::new(|| {
    [1.75, 2.0, 2.5].map(|power| {
        std::array::from_fn(|i| {
            (FRAC_PI_2 * (i as f32 + 0.5) / FADE as f32)
                .sin()
                .powf(power)
        })
    })
});

impl Lts {
    fn window(self, previous: Self) -> &'static [f32; FADE] {
        let diff = (GAINS[self.index][0] - GAINS[previous.index][0]).abs();
        let shape = if self.lag != previous.lag {
            1
        } else if diff < 0.25 {
            0
        } else if diff < 0.50 {
            1
        } else {
            2
        };
        &WINDOWS[shape]
    }

    #[inline]
    fn predict(self, history: &[f32; N], i: usize) -> f32 {
        if self.index == 0 {
            return 0.;
        }
        // Table 9-125's tap indices are relative to the current sample.
        // Lags 3..=1022 keep all five taps within the preceding 1024 samples.
        let at = N + i - self.lag;
        let [c, a, b] = GAINS[self.index];
        c * history[at % N]
            + a * (history[(at - 1) % N] + history[(at + 1) % N])
            + b * (history[(at - 2) % N] + history[(at + 2) % N])
    }
}

/// One channel's synthesis state. Only the parameter predictor resets on
/// an ordinary sync frame. Discard this history on a seek.
pub(super) struct History {
    samples: [f32; N],
    last: Lts,
    emphasis: f32,
}

impl Default for History {
    fn default() -> Self {
        Self {
            samples: [0.; N],
            last: Lts::default(),
            emphasis: 0.,
        }
    }
}

impl History {
    pub(super) fn apply(&mut self, pcm: &mut [f32; N], params: Lts, deemphasis: bool) {
        let window = params.window(self.last);
        for (i, x) in pcm.iter_mut().enumerate() {
            let predicted = params.predict(&self.samples, i);
            *x += if i < FADE && params != self.last {
                let old = self.last.predict(&self.samples, i);
                old + window[i] * (predicted - old)
            } else {
                predicted
            };
            // The LTS feedback loop must not include the de-emphasis IIR.
            self.samples[i] = *x;
        }
        self.last = params;
        if deemphasis {
            for x in pcm {
                *x += self.emphasis;
                self.emphasis = 0.85 * *x;
            }
        } else {
            self.emphasis = 0.;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn absolute_and_wrapped_lags_respect_coefficient_reuse() {
        let mut bits = Bits::new(&[0xff, 0xe2]); // enable, 1023 - 4, coefficient 1
        let first = read(&mut bits, None).unwrap();
        assert_eq!(
            first,
            Lts {
                lag: 1022,
                index: 1
            }
        );
        assert_eq!(bits.position(), 15);

        let mut bits = Bits::new(&[0b1_0010_1_1_0]); // delta +1, reuse
        let lo = read(&mut bits, Some(first)).unwrap();
        assert_eq!(lo, Lts { lag: 3, index: 1 });
        assert_eq!(bits.position(), 7);
        let mut bits = Bits::new(&[0b1_0001_1_0_1, 0xf0]); // delta -1, replace
        let hi = read(&mut bits, Some(lo)).unwrap();
        assert_eq!(
            hi,
            Lts {
                lag: 1022,
                index: 28
            }
        );
        assert_eq!(bits.position(), 12);
    }

    #[test]
    fn disabled_filter_breaks_lag_prediction() {
        let mut bits = Bits::new(&[0x40, 0x00]);
        let off = read(&mut bits, Some(Lts { lag: 48, index: 9 })).unwrap();
        assert_eq!(off, Lts::default());
        assert_eq!(bits.position(), 1);
        assert_eq!(
            read(&mut bits, Some(off)).unwrap(),
            Lts { lag: 3, index: 0 }
        );
        assert_eq!(bits.position(), 15);
    }

    #[test]
    fn symmetric_taps_and_recursive_history_span_frame_edges() {
        let mut state = History::default();
        let mut pcm = [0.; N];
        pcm[N - 16] = 1.;
        let params = Lts { lag: 32, index: 28 };
        state.apply(&mut pcm, params, false);
        let mut pcm = [0.; N];
        state.apply(&mut pcm, params, false);
        let [c, a, b] = GAINS[28];
        assert_eq!(pcm[14..=18], [b, a, c, a, b]);
        assert!((pcm[48] - (c * c + 2. * a * a + 2. * b * b)).abs() < 1e-6);
        assert!(pcm.iter().all(|x| x.is_finite() && x.abs() < 1.));
    }

    #[test]
    fn de_emphasis_uses_separate_feedback() {
        let mut state = History::default();
        let mut pcm = [0.; N];
        pcm[N - 1] = 1.;
        state.apply(&mut pcm, Lts::default(), true);
        let mut pcm = [0.; N];
        state.apply(&mut pcm, Lts::default(), true);
        assert_eq!(pcm[0], 0.85);
        assert_eq!(pcm[1], 0.85 * 0.85);
        assert!(state.samples.iter().all(|&s| s == 0.));
    }
}
