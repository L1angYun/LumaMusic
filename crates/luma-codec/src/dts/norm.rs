//! ACE spectral envelopes and temporal resolution (ETSI TS 103 491 §9.9).
use super::{
    ace::{DELTA, EDGE, Frame, OFFSET, SIZE},
    ace_bits::{Bits, pos},
};
use crate::CodecError;

type Result<T> = std::result::Result<T, CodecError>;
const INVALID: CodecError = CodecError::InvalidData("invalid ACE spectral envelope");
const SILENCE: f32 = -32.;
const MAX_REFINEMENT: usize = 8;

// Tables 10-9..11, in LNFP units (10 binary fractional bits).
const TIME: [i32; 22] = [
    614, 594, 579, 563, 550, 538, 527, 517, 512, 512, 512, 512, 512, 512, 512, 512, 512, 512, 512,
    512, 512, 512,
];
const FREQUENCY: [[i32; 22]; 2] = [
    [
        0, 1024, 768, 512, 512, 461, 410, 410, 358, 512, 512, 512, 614, 614, 614, 614, 614, 614,
        717, 768, 819, 819,
    ],
    [
        0, 947, 973, 717, 717, 614, 512, 512, 461, 614, 640, 640, 794, 819, 819, 819, 819, 845,
        947, 1024, 1024, 1024,
    ],
];
const BOOST: [i32; 22] = [
    384, 384, 384, 384, 384, 384, 384, 384, 512, 512, 512, 640, 640, 640, 640, 696, 752, 808, 864,
    920, 960, 960,
];

// Table 10-8. The four sets share the same high-band Golomb parameters.
fn parameters(sync: bool, short: bool, band: usize) -> (usize, usize) {
    match (sync, short, band) {
        (true, true, 0) => (3, 31),
        (true, false, 0) => (2, 31),
        (true, false, 1) | (false, _, 0) => (1, 31),
        _ => (0, 15),
    }
}

// Table 9-46. The frequency predictor accumulates a weighted sum of
// preceding residuals, independently for each channel. Its first tap is 0.
pub(super) fn primary(bits: &mut Bits<'_>, f: &mut Frame, prev: Option<&Frame>) -> Result<()> {
    let sync = prev.is_none();
    let boost = bits.unary(6)?;
    let mut prior = [0; 2];
    let mut prediction = [0; 2];
    for b in 0..f.effective {
        let (k, limit) = parameters(sync, f.short, b);
        for ch in 0..f.channels {
            let residual = pos(bits.limited(64, k + boost, limit)?);
            prediction[ch] += FREQUENCY[sync as usize][b] * prior[ch];
            prior[ch] = residual;
            // FixedPoint<10> multiplication shifts by 10 with floor rounding.
            let time = prev.map_or(0, |p| {
                let old = p.offset[ch][b].max(-16.);
                (old * TIME[b] as f32).floor() as i32
            });
            let value = (time + prediction[ch]) as f32 / 1024. + residual as f32;
            f.offset[ch][b] = value;
            f.lognorm[ch][b] = value + OFFSET[b];
        }
    }
    blocks(bits, f)?;
    f.conditioning = bits.uint(2)?;
    Ok(())
}

// Tables 9-47..50. In differential mode the zero suffix describes zero
// differences, so the last accumulated change continues into the suffix.
fn blocks(bits: &mut Bits<'_>, f: &mut Frame) -> Result<()> {
    let base = if f.short { 3i32 } else { 0 };
    if !bits.flag()? {
        f.blocks[..f.effective].fill(1 << base);
        return Ok(());
    }
    let dk = [2, 3, 0, 1][bits.unary(4)?];
    let head = 1 + bits.uniform(f.effective)?;
    let mut change = 0;
    for b in 0..f.effective {
        let narrow = b < 8;
        let alpha = if narrow { 4 } else { 5 };
        let symbol = if b >= head {
            0
        } else if dk & 1 == 0 {
            bits.unary(alpha)?
        } else {
            bits.uniform(alpha)?
        };
        change = if dk & 2 != 0 {
            (change + pos(symbol) + base).rem_euclid(alpha as i32) - base
        } else if !f.short {
            symbol as i32
        } else if narrow {
            -(symbol as i32)
        } else {
            [0, 1, -1, -2, -3][symbol]
        };
        f.blocks[b] = 1 << (base + change);
    }
    Ok(())
}

// Tables 9-70..71. Refinement is budgeted per channel, while each band
// allocation is shared by the whole mono or stereo stream.
fn first_budget(f: &mut Frame) -> Result<()> {
    let mut carry = 0;
    for b in 0..f.effective {
        let total = f.alloc[b] + carry;
        if b >= f.coded {
            f.first[b] = (total / f.channels).min(MAX_REFINEMENT);
            f.alloc[b] = 0;
            carry = total - f.first[b] * f.channels;
            continue;
        }
        let budget = total.min(f.max[b]);
        let bins = (SIZE[b] * f.channels) as i32;
        let tentative = (budget as i32) * 1024 + bins * (DELTA[b] * 1024.) as i32;
        // The boost table is in bits per bin. Expand it to band units
        // once, with a double boost below two bits per bin.
        let multiplier = if tentative < 2 * bins * 1024 {
            2
        } else if tentative < 3 * bins * 1024 {
            1
        } else {
            0
        };
        let rounded = (tentative + BOOST[b] * multiplier * bins + bins * 512) / (bins * 1024);
        let per_channel = (rounded.max(0) as usize)
            .min(MAX_REFINEMENT)
            .min(budget / f.channels);
        f.alloc[b] = budget - per_channel * f.channels;
        let extra = ((total - budget) / f.channels).min(MAX_REFINEMENT - per_channel);
        f.first[b] = per_channel + extra;
        carry = total - budget - extra * f.channels;
    }
    f.unallocated = f.unallocated.checked_add(carry as i32).ok_or(INVALID)?;
    Ok(())
}

// Tables 9-72..76. A refinement code selects the midpoint of a dyadic
// interval inside the previous quantization cell.
fn refine(bits: &mut Bits<'_>, f: &mut Frame, late: Option<&[usize; 22]>) -> Result<()> {
    for b in 0..f.effective {
        let (n, level) = late.map_or((f.first[b], 0), |more| (more[b], f.first[b]));
        if n == 0 {
            continue;
        }
        if n + level > MAX_REFINEMENT {
            return Err(INVALID);
        }
        let unit = 1. / (1 << (n + level + 1)) as f32;
        for ch in 0..f.channels {
            let value = bits.uint(n)?;
            let correction = (2 * value + 1) as i32 - (1 << n);
            f.offset[ch][b] += unit * correction as f32;
            f.lognorm[ch][b] = f.offset[ch][b] + OFFSET[b];
        }
    }
    Ok(())
}

pub(super) fn first(bits: &mut Bits<'_>, f: &mut Frame) -> Result<()> {
    first_budget(f)?;
    refine(bits, f, None)
}

// Table 9-77. A saved bit takes the place of a band's first round.
fn late_budget(f: &Frame, available: usize) -> Result<[usize; 22]> {
    let mut remaining = available / f.channels;
    let mut late = [0; 22];
    for (b, n) in late.iter_mut().enumerate().take(f.effective) {
        if f.first[b] < MAX_REFINEMENT {
            *n = f.saved[b];
            remaining = remaining.checked_sub(*n).ok_or(INVALID)?;
        }
    }
    for round in 0..MAX_REFINEMENT {
        let start = remaining;
        for (b, n) in late.iter_mut().enumerate().take(f.effective) {
            if remaining == 0 {
                return Ok(late);
            }
            if *n + f.first[b] < MAX_REFINEMENT && (round > 0 || f.saved[b] == 0) {
                *n += 1;
                remaining -= 1;
            }
        }
        if round > 0 && remaining == start {
            break;
        }
    }
    Ok(late)
}

// §9.10.7. Fill empty time slices of this band only. The short-frame
// spectrum is still band-major here, before the eight DCT inputs scatter.
fn fill_holes(band: &mut [f32], bits_per_bin: f32, seed: &mut u32) {
    let size = band.len();
    let amplitude = (-2. * bits_per_bin).exp2() / (size as f32).sqrt();
    let mut changed = false;
    for block in band.chunks_exact_mut(size / 8) {
        if block.iter().all(|&x| x == 0.) {
            changed = true;
            for v in block {
                *seed ^= *seed << 13;
                *seed ^= *seed >> 17;
                *seed ^= *seed << 5;
                *v = if *seed >> 31 == 0 {
                    amplitude
                } else {
                    -amplitude
                };
            }
        }
    }
    if changed {
        let power = band.iter().map(|x| x * x).sum::<f32>();
        if power > 0. {
            let scale = power.sqrt().recip();
            for x in band {
                *x *= scale;
            }
        }
    }
}

pub(super) fn finish(
    bits: &mut Bits<'_>,
    f: &mut Frame,
    spectrum: &mut [[f32; 1024]; 2],
) -> Result<()> {
    let late = late_budget(f, bits.remaining())?;
    refine(bits, f, Some(&late))?;
    for (ch, channel) in spectrum.iter_mut().enumerate().take(f.channels) {
        for b in 0..f.effective {
            let band = &mut channel[EDGE[b]..EDGE[b + 1]];
            let log = f.lognorm[ch][b];
            let norm = if log == SILENCE { 0. } else { log.exp2() };
            if !norm.is_finite() {
                return Err(INVALID);
            }
            if f.short && f.thf {
                let bits_per_bin = f.alloc[b] as f32 / (band.len() * f.channels) as f32;
                fill_holes(band, bits_per_bin, &mut f.seed);
            }
            for x in band {
                *x *= norm;
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn primary_accumulates_frequency_terms_and_applies_offsets() {
        // kboost = 0, signed residuals [+1, -1, +2], no block changes,
        // reconditioning level 3. Frequency prediction uses the last
        // residual even when the time predictor is disabled.
        let payload = (0b1_011_001_0001_0_11u16 << 2).to_be_bytes();
        let mut bits = Bits::new(&payload);
        let mut frame = Frame::new(1, 3);
        primary(&mut bits, &mut frame, None).unwrap();
        assert_eq!(bits.position(), 14);
        assert_eq!(frame.conditioning, 3);
        assert_eq!(frame.offset[0][..3], [1., -77. / 1024., 2. - 26. / 1024.]);
        assert_eq!(frame.lognorm[0][2], frame.offset[0][2] + OFFSET[2]);
    }

    #[test]
    fn differential_short_block_changes_wrap_and_continue_into_tail() {
        let mut frame = Frame::new(1, 4);
        frame.short = true;
        // Differential, unary, one symbol with value +1. The default
        // short transform is 8 blocks, so (log2(8) + 1) mod 4 = 0.
        let mut bits = Bits::new(&[0b1_1_00_01_00]);
        blocks(&mut bits, &mut frame).unwrap();
        assert_eq!(bits.position(), 6);
        assert_eq!(frame.blocks[..4], [1; 4]);
    }

    #[test]
    fn low_rate_boost_is_per_bin_and_changes_at_two_bits() {
        // In an eight-bin band the delta subtracts nine bits. At 23
        // bits the double boost adds six bits. At 25 it adds only three.
        let mut frame = Frame::new(1, 4);
        frame.alloc[..4].copy_from_slice(&[22, 23, 25, 26]);
        first_budget(&mut frame).unwrap();
        assert_eq!(frame.first[..4], [2, 3, 2, 3]);
        assert_eq!(frame.alloc[..4], [20, 20, 23, 23]);
    }

    #[test]
    fn refinement_debits_both_channels_and_preserves_saved_bits() {
        let mut frame = Frame::new(2, 3);
        frame.alloc[0] = 24;
        frame.offset = [[0.; 22]; 2];
        let mut bits = Bits::new(&[0b10_000000]);
        first(&mut bits, &mut frame).unwrap();
        assert_eq!(frame.first[0], 1);
        assert_eq!(frame.alloc[0], 22);
        assert_eq!(bits.position(), 2);
        assert_eq!([frame.offset[0][0], frame.offset[1][0]], [0.25, -0.25]);
        frame.saved[1] = 1;
        assert_eq!(late_budget(&frame, 6).unwrap()[..3], [1, 1, 1]);
        assert_eq!(late_budget(&frame, 4).unwrap()[..3], [1, 1, 0]);
        assert!(late_budget(&frame, 1).is_err());
    }

    #[test]
    fn temporal_hole_fill_is_repeatable_and_normalized() {
        let mut first = [0.; 16];
        first[0] = 1.;
        let mut second = first;
        fill_holes(&mut first, 1., &mut 17);
        fill_holes(&mut second, 1., &mut 17);
        assert_eq!(first, second);
        assert_eq!(first[1], 0.);
        assert!(first[2..].iter().all(|&x| x != 0.));
        assert!((first.iter().map(|x| x * x).sum::<f32>() - 1.).abs() < 1e-6);
    }
}
