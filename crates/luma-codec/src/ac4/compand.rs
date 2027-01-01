//! Inverse companding on the low QMF bands, TS 103 190-1 §5.7.5.
use crate::{CodecError, bitstream::BitReader};
use rustfft::num_complex::Complex32;
use std::ops::Range;

type Slot = [Complex32; 64];

#[derive(Clone, Copy)]
pub(super) struct Control {
    sync: bool,
    on: [bool; 5],
    average: bool,
    first_band: usize,
}

fn gain(level: f32) -> f32 {
    const ALPHA: f32 = 0.65;
    (1.0 / ALPHA).exp2() * level.powf((1. - ALPHA) / ALPHA)
}

fn level(bands: &[Complex32]) -> f32 {
    let energy = bands
        .iter()
        .map(|z| {
            let (x, y) = (z.re.abs(), z.im.abs());
            x.max(y) + 0.5 * x.min(y)
        })
        .sum::<f32>();
    energy * (0.9105 / bands.len() as f32)
}

impl Control {
    // Tables 49, 212. No synchronization bit for a single channel.
    pub(super) fn read(b: &mut BitReader<'_>, channels: usize) -> Result<Self, CodecError> {
        let mut on = [false; 5];
        if !(1..=on.len()).contains(&channels) {
            return Err(CodecError::InvalidData(
                "invalid AC-4 companding channel count",
            ));
        }
        let sync = channels > 1 && b.read_bool()?;
        if sync {
            on.fill(b.read_bool()?);
        } else {
            for flag in &mut on[..channels] {
                *flag = b.read_bool()?;
            }
        }
        let average = on[..channels].contains(&false) && b.read_bool()?;
        Ok(Self {
            sync,
            on,
            average,
            first_band: 0,
        })
    }

    // In partial A-CPL the directly coded low bands bypass companding.
    pub(super) fn with_lower_band(mut self, first: usize) -> Self {
        self.first_band = first;
        self
    }

    pub(super) fn expands(&self, ch: usize) -> bool {
        self.on[ch] || self.average
    }

    pub(super) fn apply(&self, slots: &mut [Vec<Slot>], ranges: &[Range<usize>], sbx: &[usize]) {
        debug_assert_eq!(slots.len(), ranges.len());
        debug_assert_eq!(slots.len(), sbx.len());
        // Variable intervals can overlap the following frame. Only include
        // channels that still own this slot, never a previously processed tail.
        let mut shared = Vec::new();
        if self.sync && (self.on[0] || self.average) {
            shared.resize(ranges.iter().map(|r| r.end).max().unwrap_or(0), 0.);
            for (ts, value) in shared.iter_mut().enumerate() {
                let mut count = 0;
                for (ch, q) in slots.iter().enumerate() {
                    if ranges[ch].contains(&ts) && self.first_band < sbx[ch] {
                        *value += gain(level(&q[ts][self.first_band..sbx[ch]]));
                        count += 1;
                    }
                }
                if count > 0 {
                    *value /= count as f32;
                }
            }
        }
        for (ch, q) in slots.iter_mut().enumerate() {
            let range = ranges[ch].clone();
            let bands = self.first_band..sbx[ch];
            if (!self.on[ch] && !self.average) || range.is_empty() || bands.is_empty() {
                continue;
            }
            // Section 5.7.5.2 averages *levels* before the nonlinear gain
            // in independent mode, but *gains* after it in synchronized mode.
            let mean = if self.on[ch] {
                None
            } else if self.sync {
                Some(shared[range.clone()].iter().sum::<f32>() / range.len() as f32)
            } else {
                let sum = range
                    .clone()
                    .map(|ts| level(&q[ts][bands.clone()]))
                    .sum::<f32>();
                Some(gain(sum / range.len() as f32))
            };
            for ts in range {
                let samples = &mut q[ts][bands.clone()];
                let multiplier = mean.unwrap_or_else(|| {
                    if self.sync {
                        shared[ts]
                    } else {
                        gain(level(samples))
                    }
                });
                for v in samples {
                    *v *= multiplier;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn averaging_respects_frequency_and_time_borders() {
        let mut data = [
            vec![[Complex32::new(1., 0.); 64]; 38],
            vec![[Complex32::new(3., 0.); 64]; 38],
        ];
        data[0][2][0].re = 3.;
        let mode = Control::read(&mut BitReader::new(&[0b00010000]), 2).unwrap();
        mode.apply(&mut data, &[1..3, 0..32], &[1, 1]);
        assert_eq!(data[0][0][0].re, 1.);
        assert_eq!(data[0][1][1].re, 1.);
        assert!((data[0][1][0].re - gain(2. * 0.9105)).abs() < 1e-5);
        assert!((data[0][2][0].re - 3. * data[0][1][0].re).abs() < 1e-5);
        assert_eq!(data[1][32][0].re, 3.);
    }

    #[test]
    fn mono_omits_sync_and_only_disabled_channels_signal_average() {
        for (channels, byte, used) in [
            (1, 0b10000000, 1),
            (1, 0b01000000, 2),
            (3, 0b01110000, 4),
            (5, 0b01010110, 7),
            (5, 0b11000000, 2),
            (5, 0b10100000, 3),
        ] {
            let data = [byte];
            let mut bits = BitReader::new(&data);
            Control::read(&mut bits, channels).unwrap();
            assert_eq!(bits.position(), used, "{channels} channels, {byte:b}");
        }
    }

    #[test]
    fn five_channel_sync_averages_gains_and_honours_each_crossover() {
        for n in [6, 8, 12, 15, 16, 24, 30, 32] {
            let mut data: Vec<_> = (1..=5)
                .map(|i| vec![[Complex32::new(i as f32, 0.); 64]; n + 3])
                .collect();
            let mode = Control::read(&mut BitReader::new(&[0b11000000]), 5).unwrap();
            let sbx = [6, 6, 10, 8, 8];
            mode.apply(&mut data, &vec![1..n + 2; 5], &sbx);
            // Mean of the five individual gains at magnitudes 1 through 5.
            for (ch, q) in data.iter().enumerate() {
                let x = ch as f32 + 1.;
                assert_eq!(q[0][0].re, x);
                assert!((q[n + 1][sbx[ch] - 1].re - x * 4.831_886_3).abs() < 1e-5);
                assert_eq!(q[n + 1][sbx[ch]].re, x);
                assert_eq!(q[n + 2][0].re, x);
            }
        }
    }

    #[test]
    fn partial_coupling_keeps_directly_coded_bands_out_of_the_gain() {
        let mode = Control::read(&mut BitReader::new(&[0b01010000]), 3)
            .unwrap()
            .with_lower_band(2);
        let mut data = vec![vec![[Complex32::new(1., 0.); 64]; 8]; 3];
        data[0][1][1].re = 100.;
        mode.apply(&mut data, &[0..8, 0..8, 0..8], &[5, 5, 6]);
        assert_eq!(data[0][1][1].re, 100.);
        assert!((data[0][1][2].re - 2.761_829_6).abs() < 1e-5);
        assert_eq!(data[1][1][2].re, 1.);
        assert!((data[2][1][5].re - 2.761_829_6).abs() < 1e-5);
    }

    #[test]
    fn synchronized_average_is_taken_after_the_nonlinearity() {
        let mode = Control::read(&mut BitReader::new(&[0b10100000]), 3).unwrap();
        let mut data = vec![vec![[Complex32::new(1., 0.); 64]; 8]; 3];
        for channel in &mut data {
            channel[1][0].re = 3.;
        }
        mode.apply(&mut data, &[0..2, 0..2, 0..2], &[1, 1, 1]);
        for channel in &data {
            assert!((channel[0][0].re - 3.875_959_6).abs() < 1e-5);
            assert!((channel[1][0].re - 11.627_879).abs() < 1e-5);
        }
    }
}
