//! §8.5 and §8.6. Residuals are relative to fixed-point PCM in band 0.
//! Keep intermediates in the coded resolution until after band assembly.
use super::{
    Format, InvalidData, Result, UnsupportedFeature,
    frame::{Band, Buffers, Frame, Samples},
};
use crate::dts::{
    core::FixedOutput,
    core_fixed::{clip23, mul},
};

impl Format {
    pub fn left_align(self, value: i32) -> i32 {
        if self.storage == 16 {
            (value << (16 - self.bits)).clamp(-32768, 32767) << 16
        } else {
            clip23(value << (24 - self.bits)) << 8
        }
    }

    pub fn plane(self, id: usize) -> usize {
        (self.mask & ((1u32 << id) - 1)).count_ones() as usize
    }
}

pub(super) fn core_plane(core: &FixedOutput, id: usize) -> Option<&[i32]> {
    let id = match id {
        9 | 10 if core.planes[id].is_empty() => id - 6, // Lss/Rss can use Ls/Rs
        _ => id,
    };
    let data = &core.planes[id];
    (!data.is_empty()).then_some(data)
}

impl Band {
    fn width(&self, ch: usize, fixed: u32) -> u32 {
        let low = self.low[ch];
        let adjust = self.adjust[ch];
        if fixed != 0 {
            fixed
        } else {
            low + adjust - u32::from(low != 0 && adjust != 0)
        }
    }

    fn merge(&self, planes: &mut Samples, fixed: u32) {
        for (ch, high) in planes.msb.iter_mut().enumerate() {
            let width = self.width(ch, fixed);
            if self.low[ch] != 0 {
                for (x, &lo) in high.iter_mut().zip(&planes.lsb[ch]) {
                    *x = (*x << width).wrapping_add(lo << self.adjust[ch]);
                }
            } else if width != 0 {
                for x in high {
                    *x <<= width;
                }
            }
        }
    }
}

impl Frame {
    fn combine(
        &self,
        index: usize,
        planes: &mut Samples,
        core: &FixedOutput,
        recovery: bool,
    ) -> Result<()> {
        let set = &self.sets[index];
        if self.format.band_rate() != core.rate || self.format.band_samples() != core.samples {
            return Err(UnsupportedFeature("asynchronous Core and XLL band".into()));
        }
        let next = self.sets[index + 1..self.count]
            .iter()
            .find(|s| s.mix.embedded && !recovery);
        for (ch, dst) in planes.msb.iter_mut().enumerate() {
            let direct = set.direct & (1 << ch) != 0;
            if direct && !recovery {
                continue;
            }
            let Some(src) = core_plane(core, set.speakers[ch]) else {
                if direct && recovery {
                    continue;
                }
                return Err(InvalidData("missing Core speaker for XLL residual"));
            };
            let width = if recovery {
                0
            } else {
                set.bands[0].width(ch, self.fixed_split)
            };
            let shift = 24 - self.format.bits + width;
            if shift > 24 {
                return Err(InvalidData("invalid XLL residual shift"));
            }
            let round = (1_i32 << shift) >> 1;
            let scale = next.map(|o| o.mix.inverse[set.hier_ofs + ch]);
            for (x, &y) in dst.iter_mut().zip(src) {
                let sample = match scale {
                    Some(inv) => clip23(mul(y, inv, 16).wrapping_add(round) >> shift),
                    None => (y + round) >> shift,
                };
                *x = x.wrapping_add(sample);
            }
        }
        Ok(())
    }

    pub fn synthesize(
        &self,
        data: &mut Buffers,
        core: Option<&FixedOutput>,
        recovery: bool,
        active: usize,
        out: &mut [Vec<i32>],
        scratch: &mut Vec<i32>,
    ) -> Result<()> {
        let n = self.format.band_samples();
        let bands = self.format.bands();
        for (index, (set, channels)) in self.sets[..active].iter().zip(&mut *data).enumerate() {
            for (number, planes) in channels[..bands].iter_mut().enumerate() {
                let band = &set.bands[number];
                if recovery {
                    for ch in &mut planes.msb {
                        ch.fill(0);
                    }
                    planes.history.fill([0; 8]);
                } else {
                    band.filter(planes, n)?;
                }
                if number == 0 && (recovery || set.direct != (1 << set.channels) - 1) {
                    self.combine(
                        index,
                        planes,
                        core.ok_or(UnsupportedFeature("XLL residual without Core".into()))?,
                        recovery,
                    )?;
                }
                if !recovery {
                    band.merge(planes, self.fixed_split);
                }
            }
        }
        if !recovery {
            self.restore_mix(data, active);
        }
        for (set, [lower, upper]) in self.sets[..active].iter().zip(data) {
            for (ch, src) in lower.msb.iter().enumerate() {
                let dst = &mut out[self.format.plane(set.speakers[ch])];
                if bands == 1 {
                    dst.copy_from_slice(src);
                } else {
                    scratch.clear();
                    scratch.extend_from_slice(&upper.history[ch]);
                    scratch.extend_from_slice(src);
                    assemble(scratch, &mut upper.msb[ch], dst);
                }
            }
        }
        Ok(())
    }

    // §8.6.2. Each row targets one preceding speaker. Undo active sets
    // from low to high, then apply the first inactive set's combined scale.
    fn restore_mix(&self, data: &mut Buffers, active: usize) {
        for i in 1..self.count {
            let set = &self.sets[i];
            if !set.mix.embedded {
                continue;
            }
            let (lower, higher) = data.split_at_mut(i);
            for band in 0..self.format.bands() {
                if !set.bands[band].embedded {
                    continue;
                }
                let src = &higher[0][band];
                for (s, samples) in lower.iter_mut().take(active).enumerate() {
                    let dst = &mut samples[band];
                    for (ch, target) in dst.msb.iter_mut().enumerate() {
                        let row = self.sets[s].hier_ofs + ch;
                        if i >= active {
                            let gain = set.mix.scale[row];
                            for x in target.iter_mut().chain(&mut dst.history[ch]) {
                                *x = mul(*x, gain, 15);
                            }
                        } else {
                            for (k, plane) in src.msb.iter().enumerate() {
                                let gain = set.mix.coeff[row][k];
                                if gain != 0 {
                                    subtract(target, plane, gain, 15);
                                    if band != 0 {
                                        subtract(&mut dst.history[ch], &src.history[k], gain, 15);
                                    }
                                }
                            }
                        }
                    }
                }
            }
            if i >= active {
                break;
            }
        }
    }

    // The optional primary Lo/Ro or Lt/Rt matrix is expressed in speaker
    // order. Work at coded precision before the final saturation.
    pub fn stereo_matrix(&self, out: &mut [Vec<i32>]) -> bool {
        let p = &self.sets[0];
        if !p.mix.embedded || !p.mix.stereo || p.mask & 6 != 6 || p.mask == 6 {
            return false;
        }
        let l = self.format.plane(1);
        let r = self.format.plane(2);
        let pos = (p.mask & 1) as usize;
        for n in 0..self.format.samples {
            out[l][n] = mul(out[l][n], p.mix.coeff[0][pos], 15);
            out[r][n] = mul(out[r][n], p.mix.coeff[1][pos + 1], 15);
        }
        // Downmix coefficients follow the normalized speaker order. In
        // particular Lss/Rss move before LFE, but retain their PCM planes.
        let mut mask = super::normalized_mask(p.mask);
        let mut ch = 0;
        while mask != 0 {
            let id = mask.trailing_zeros() as usize;
            mask &= mask - 1;
            let speaker = match id {
                3 | 4 if p.mask & (1 << (id + 6)) != 0 => id + 6,
                _ => id,
            };
            let idx = self.format.plane(speaker);
            for n in 0..self.format.samples {
                if idx != l {
                    out[l][n] = out[l][n].wrapping_add(mul(out[idx][n], p.mix.coeff[0][ch], 15));
                }
                if idx != r {
                    out[r][n] = out[r][n].wrapping_add(mul(out[idx][n], p.mix.coeff[1][ch], 15));
                }
            }
            ch += 1;
        }
        true
    }
}

fn subtract(dst: &mut [i32], src: &[i32], gain: i32, bits: u32) {
    for (x, &y) in dst.iter_mut().zip(src) {
        *x = x.wrapping_sub(mul(y, gain, bits));
    }
}

// FFmpeg dcadsp.c assemble_freq_bands_c. The first eight low-band
// slots hold the transmitted history. Each Q23 stage advances the
// low-band window one sample into that history.
fn assemble(low: &mut [i32], high: &mut [i32], out: &mut [i32]) {
    const C: [i32; 20] = [
        868669, -5931642, -1228483, 4194304, -20577, 122631, -393647, 904476, -1696305, 2825313,
        -4430736, 6791313, 41153, -245210, 785564, -1788164, 3259333, -5074941, 6928550, -8204883,
    ];
    for i in [0, 2] {
        subtract(&mut low[8..], high, C[i], 22);
        subtract(high, &low[8..], C[i + 1], 22);
    }
    for i in 0..8 {
        let window = &mut low[8 - i..][..high.len()];
        subtract(window, high, C[i + 4], 23);
        subtract(high, window, C[i + 12], 23);
        subtract(window, high, C[i + 4], 23);
    }
    for (i, pair) in out.chunks_exact_mut(2).enumerate() {
        pair.copy_from_slice(&[high[i], low[i + 1]]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matrix_uses_normalized_surround_order_and_skips_stereo() {
        let mut frame = Frame::default();
        frame.format.mask = 0x627;
        frame.format.samples = 1;
        let set = &mut frame.sets[0];
        set.channels = 6;
        set.mask = 0x627;
        set.speakers[..6].copy_from_slice(&[0, 1, 2, 5, 9, 10]);
        set.mix.embedded = true;
        set.mix.stereo = true;
        set.mix.coeff[0][3] = 32768;
        set.mix.coeff[1][5] = 32768;
        let mut planes = [0, 1, 2, 5, 9, 10].map(|x| vec![x]);
        assert!(frame.stereo_matrix(&mut planes));
        assert_eq!((planes[1][0], planes[2][0]), (9, 5));
        frame.sets[0].mask = 6;
        assert!(!frame.stereo_matrix(&mut planes));
    }

    #[test]
    fn inactive_mix_scales_both_bands_and_decimator_history() {
        let mut frame = Frame::default();
        frame.count = 2;
        frame.format.rate = 192000;
        let set = &mut frame.sets[1];
        set.mix.embedded = true;
        set.mix.scale[0] = 16384;
        set.bands[0].embedded = true;
        set.bands[1].embedded = true;
        let mut data = Buffers::default();
        for band in &mut data[0] {
            band.msb.push(vec![5, -5]);
        }
        data[0][1].history[0] = [0, 1, -1, 2, -2, 3, -3, 4];
        frame.restore_mix(&mut data, 1);
        assert_eq!(data[0][0].msb[0], [3, -2]);
        assert_eq!(data[0][1].msb[0], [3, -2]);
        assert_eq!(data[0][1].history[0], [0, 1, 0, 1, -1, 2, -1, 2]);
    }

    #[test]
    fn output_saturates_at_the_storage_resolution_after_alignment() {
        for (bits, storage) in [(14, 16), (20, 24), (24, 24)] {
            let fmt = Format {
                bits,
                storage,
                ..Format::default()
            };
            let max = if storage == 16 {
                32767 << 16
            } else {
                8388607 << 8
            };
            assert_eq!(fmt.left_align(1 << (bits - 1)), max);
            assert_eq!(fmt.left_align(-(1 << (bits - 1)) - 1), i32::MIN);
        }
    }
}
