//! DTS-UHD ACE band reconstruction, TS 103 491 §§9.10.2–9.10.3.

use super::{
    ace::{EDGE, Frame, LOG_SIZE, SIZE},
    ace_bits::Bits,
    transform, vq,
};
use crate::CodecError;

type Result<T> = std::result::Result<T, CodecError>;
const INVALID: CodecError = CodecError::InvalidData("invalid ACE band allocation");

// Table 9-81. RBFP::Fraction(7,5) is 7/2^5. Restore the sign after
// truncation, so negative balances must round toward zero.
fn share(balance: i32, bands_left: usize) -> i32 {
    if bands_left > 4 {
        balance * 7 / 32
    } else {
        balance / bands_left as i32
    }
}

// Tables 9-84 and 9-87. On an odd 50/50 budget the louder channel gets
// the extra bit. The other modes specify the preferred channel explicitly.
fn left_right(total: usize, mode: usize, left_louder: bool) -> Result<[usize; 2]> {
    let (large, prefer_left) = match mode {
        0 => (total.div_ceil(2), left_louder),
        1 | 2 => ((6 * total + 5) / 10, mode == 1),
        3 | 4 => ((3 * total + 2) / 4, mode == 3),
        _ => return Err(INVALID),
    };
    Ok(if prefer_left {
        [large, total - large]
    } else {
        [total - large, large]
    })
}

// Table 9-90. Reconstruct the sum and difference first. Each channel's
// band energy will be restored independently after late refinement.
fn unmix(left: &mut [f32], right: &mut [f32], norm: [f32; 2]) {
    for (l, r) in left.iter_mut().zip(right.iter_mut()) {
        let mid = *l * norm[0];
        let side = *r * norm[1];
        *l = mid + side;
        *r = mid - side;
    }
    vq::normalize(left, 1.0);
    vq::normalize(right, 1.0);
}

pub(super) fn read(
    bits: &mut Bits<'_>,
    f: &mut Frame,
    spectrum: &mut [[f32; 1024]; 2],
) -> Result<()> {
    let mut cfg = vq::Config {
        highres: f.highres,
        shf: f.shf,
        conditioning: f.conditioning,
        seed: f.seed,
    };
    let mut balance = f.unallocated;
    let mut reserved = 0;
    let mut ms_norm = [1.0, 0.0];
    f.saved.fill(0);
    let mdct_blocks = if f.short { 8 } else { 1 };
    for b in 0..f.effective {
        let before = bits.position();
        let remaining = bits.remaining().checked_sub(reserved).ok_or(INVALID)?;
        let budget = if b < f.coded {
            let target = f.alloc[b] as i32 + share(balance, f.coded - b);
            remaining.min(target.max(0) as usize)
        } else {
            // Even an uncoded band may require spectral hole filling.
            0
        };
        let [l, r] = spectrum;
        let vectors = [&mut l[EDGE[b]..EDGE[b + 1]], &mut r[EDGE[b]..EDGE[b + 1]]];
        let mut mono = |bits: &mut Bits<'_>, vector: &mut [f32], target: usize| -> Result<()> {
            let available = bits.remaining().checked_sub(reserved).ok_or(INVALID)?;
            vq::decode(
                bits,
                target.min(available),
                available,
                f.blocks[b],
                LOG_SIZE[b],
                &mut cfg,
                vector,
            )?;
            if f.blocks[b] != mdct_blocks {
                transform::reshape(vector, EDGE[b], f.blocks[b], mdct_blocks);
            }
            Ok(())
        };
        match (f.channels, f.stereo[b]) {
            (1, _) => mono(bits, vectors[0], budget)?,
            (2, 0 | 2) => {
                let region = usize::from(b >= 4) + usize::from(b >= 12);
                let targets = left_right(
                    budget,
                    f.lr_mode[region],
                    f.lognorm[0][b] >= f.lognorm[1][b],
                )?;
                for (vector, target) in vectors.into_iter().zip(targets) {
                    mono(bits, vector, target)?;
                }
            }
            (2, 1 | 3) => {
                // A budget of zero carries the preceding M/S ratio. A
                // midside-mono band transmits only one of the two endpoints.
                let (targets, final_split) = if budget == 0 {
                    ([0, 0], true)
                } else if f.stereo[b] == 1 {
                    if bits.flag()? {
                        ms_norm = [1., 0.];
                        ([budget - 1, 0], true)
                    } else {
                        ms_norm = [0., 1.];
                        ([0, budget - 1], true)
                    }
                } else {
                    let split = vq::split(bits, budget, 2 * SIZE[b], LOG_SIZE[b] + 1.0)?;
                    ms_norm = split.norm;
                    (split.bits, split.final_split)
                };
                let first = usize::from(targets[1] > targets[0]);
                let second = 1 - first;
                let start = bits.position();
                mono(bits, vectors[first], targets[first])?;
                let used = bits.position() - start;
                let extra = if final_split {
                    0
                } else {
                    targets[first].saturating_sub(used + 3)
                };
                mono(bits, vectors[second], targets[second] + extra)?;
                let [l, r] = vectors;
                unmix(l, r, ms_norm);
            }
            _ => return Err(INVALID),
        }
        let spent = bits.position() - before;
        balance += f.alloc[b] as i32 - spent as i32;
        // Table 9-83 reserves at most one bit per channel on this band.
        if f.highres && spent < budget && balance >= f.channels as i32 {
            f.saved[b] = 1;
            reserved += f.channels;
            balance -= f.channels as i32;
        }
    }
    f.seed = cfg.seed;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn forward_fraction_then_distribute_the_last_four_bands() {
        for sign in [-1, 1] {
            assert_eq!(share(sign * 31, 5), sign * 6);
            assert_eq!(share(sign * 32, 5), sign * 7);
            assert_eq!(share(sign * 31, 4), sign * 7);
            assert_eq!(share(sign * 31, 1), sign * 31);
        }
    }

    #[test]
    fn stereo_allocations_conserve_the_band_budget() {
        assert_eq!(left_right(5, 0, true).unwrap(), [3, 2]);
        assert_eq!(left_right(5, 0, false).unwrap(), [2, 3]);
        for (mode, expected) in [[10, 10], [12, 8], [8, 12], [15, 5], [5, 15]]
            .into_iter()
            .enumerate()
        {
            assert_eq!(left_right(20, mode, false).unwrap(), expected);
            for n in 0..128 {
                assert_eq!(left_right(n, mode, true).unwrap().iter().sum::<usize>(), n);
            }
        }
    }

    #[test]
    fn mid_side_preserves_polarity_and_independent_unit_norms() {
        let mut l = [1., 0.];
        let mut r = [0., 1.];
        unmix(&mut l, &mut r, [0.6, 0.8]);
        assert_eq!(l, [0.6, 0.8]);
        assert_eq!(r, [0.6, -0.8]);
        unmix(&mut l, &mut r, [1., 0.]);
        assert_eq!(l, r);
    }

    #[test]
    fn midside_mono_reuses_the_sign_for_uncoded_bands() {
        for (byte, sign) in [(0x80, 1.), (0x00, -1.)] {
            let mut f = Frame::new(2, 2);
            f.coded = 1;
            f.stereo[..2].fill(1);
            f.shf = true;
            f.alloc[0] = 1;
            let data = [byte];
            let mut bits = Bits::new(&data);
            let mut spectrum = [[0.; 1024]; 2];
            read(&mut bits, &mut f, &mut spectrum).unwrap();
            assert_eq!(bits.position(), 1);
            for i in 0..EDGE[2] {
                assert_ne!(spectrum[0][i], 0.);
                assert_eq!(spectrum[0][i], sign * spectrum[1][i]);
            }
        }
    }

    #[test]
    fn high_resolution_reserves_unused_bits_for_refinement() {
        let mut f = Frame::new(1, 2);
        f.highres = true;
        f.alloc[..2].fill(1); // Not enough to encode a single pulse.
        let mut bits = Bits::new(&[0xff]);
        read(&mut bits, &mut f, &mut [[0.; 1024]; 2]).unwrap();
        assert_eq!(bits.position(), 0);
        assert_eq!(&f.saved[..2], &[1, 1]);
    }

    #[test]
    fn left_right_reads_two_separate_pyramid_ranks_and_signs() {
        let mut f = Frame::new(2, 1);
        f.stereo[0] = 2;
        f.alloc[0] = 12;
        // Pyramid (8, 2) ranks 0 and 8 each put both pulses on one bin,
        // followed by a single sign. Four padding bits are left over.
        let bytes = (0b00000_1_01000_0_0000u16).to_be_bytes();
        let mut bits = Bits::new(&bytes);
        let mut spectrum = [[0.; 1024]; 2];
        read(&mut bits, &mut f, &mut spectrum).unwrap();
        assert_eq!(bits.position(), 12);
        assert_eq!(&spectrum[0][..8], &[-1., 0., 0., 0., 0., 0., 0., 0.]);
        assert_eq!(&spectrum[1][..8], &[0., 1., 0., 0., 0., 0., 0., 0.]);
    }
}
