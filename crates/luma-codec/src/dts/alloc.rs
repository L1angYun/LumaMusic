//! ACE per-band bit allocation (TS 103 491, tables 9-52 to 9-69).
//! Counts are for the complete band, before paying for refinement.

use super::{
    ace::{Frame, SIZE},
    ace_bits::{Bits, center, neg},
};
use crate::CodecError;

type Result<T> = std::result::Result<T, CodecError>;
type Curve = [usize; 22];

fn count(bits: &mut Bits<'_>, alpha: usize, prev: Option<usize>) -> Result<usize> {
    match prev {
        None => bits.uniform(alpha),
        Some(n) => {
            let d = neg(bits.limited(alpha, 0, 7)?);
            Ok((n as i32 + d).rem_euclid(alpha as i32) as usize)
        }
    }
}

fn stereo(bits: &mut Bits<'_>, f: &mut Frame, prev: Option<&Frame>) -> Result<()> {
    // Only two-channel streams carry the count of single-vector high bands.
    // A region containing only M/S bands has no L/R split parameter.
    // The two endpoints (no M/S mono bands and all M/S mono) both count,
    // giving the same alphabet as the count of uncoded bands.
    f.ms_mono = count(bits, f.effective + 1, prev.map(|p| p.ms_mono))?;
    let end = f.effective - f.ms_mono;
    f.stereo[end..f.effective].fill(1);
    if bits.flag()? {
        f.stereo[..end].fill(2 + usize::from(bits.flag()?));
    } else {
        for code in &mut f.stereo[..end] {
            *code = 2 + usize::from(bits.flag()?);
        }
    }
    if f.stereo[..end].contains(&2) && !bits.flag()? {
        for (i, range) in [0..4, 4..12, 12..f.effective].into_iter().enumerate() {
            if f.stereo[range].contains(&2) && bits.flag()? {
                f.lr_mode[i] = 1 + bits.uint(2)?;
            }
        }
    }
    Ok(())
}

// Profile 2 on the wire uses the entire 21-slope table 9-62. Unlike
// table 9-56, absolute indices are uniform and predictive deltas unary.
fn parameter(bits: &mut Bits<'_>, prev: Option<&Frame>) -> Result<usize> {
    match prev {
        None => bits.uniform(21),
        Some(p) => center(21, p.parameter, bits.unary(21)?),
    }
}

#[inline]
fn step(f: &Frame, b: usize) -> usize {
    match SIZE[b] * f.channels {
        n @ 0..6 => n,
        6..48 => 6,
        n => n / 8,
    }
}

fn read_deltas(bits: &mut Bits<'_>, f: &Frame) -> Result<Curve> {
    let head = if f.model != 0 {
        bits.uniform(f.effective + 1)?
    } else if bits.flag()? {
        0
    } else {
        1 + bits.uniform(f.effective)?
    };
    let mut delta = [0; 22];
    for (b, value) in delta[..head].iter_mut().enumerate() {
        let unit = step(f, b);
        let count = (f.max[b] + unit / 2) / unit;
        *value = unit * bits.unary(1 + count)?;
    }
    Ok(delta)
}

// Tables 9-61/62. Searching [0, 8] for 13 steps gives a resolution
// of 1/1024 bit. All 21 slopes are exactly representable on this grid.
fn curve(f: &Frame, budget: usize, adjustments: &Curve) -> Curve {
    let slope = 82 + f.parameter * 8;
    let trial = |first: usize| {
        let mut out = [0; 22];
        // High bands without a shape still get a refinement bit per channel.
        out[f.coded..f.effective].fill(f.channels);
        let mut useful = false;
        for b in (0..f.coded).rev() {
            let discount = b * slope + usize::from(b > 19) * 1024;
            let per_bin = first.saturating_sub(discount);
            let base = per_bin * SIZE[b] * f.channels / 1024;
            let value = if first > 0 { base + adjustments[b] } else { 0 };
            useful |= value >= f.min[b];
            out[b] = if useful {
                value.clamp(f.min[b], f.max[b])
            } else {
                f.channels
            };
        }
        out
    };
    let (mut low, mut high) = (0, 8192);
    for _ in 0..13 {
        let mid = (low + high) / 2;
        if trial(mid)[..f.effective].iter().sum::<usize>() <= budget {
            low = mid;
        } else {
            high = mid;
        }
    }
    trial(low)
}

// Read deviations from a per-band reference. Both sides of the alphabet
// include the (possibly partial) step reaching the corresponding endpoint.
fn differential(
    bits: &mut Bits<'_>,
    f: &Frame,
    reference: &Curve,
    guaranteed: usize,
) -> Result<Curve> {
    let mut origin = [0; 22];
    let mut pivot = [0; 22];
    let mut alphabet = [0; 22];
    let mut largest = 1;
    for b in 0..f.coded {
        let limit = f.max[b] - f.channels;
        let unit = step(f, b);
        origin[b] = reference[b].saturating_sub(guaranteed).min(limit);
        pivot[b] = origin[b].div_ceil(unit);
        alphabet[b] = 1 + pivot[b] + (limit - origin[b]).div_ceil(unit);
        largest = largest.max(alphabet[b]);
    }
    let k = bits.unary((usize::BITS - (largest - 1).leading_zeros()) as usize)?;
    let mut out = [0; 22];
    out[f.coded..f.effective].fill(f.channels);
    for b in 0..f.coded {
        let sym = bits.golomb(alphabet[b], k)?;
        let delta = center(alphabet[b], pivot[b], sym)? as i32 - pivot[b] as i32;
        let value = origin[b] as i32 + step(f, b) as i32 * delta;
        out[b] = f.channels + value.clamp(0, (f.max[b] - f.channels) as i32) as usize;
    }
    Ok(out)
}

// TS 103 491 §9.9.13.11 specifies the bit cost but leaves the masking
// estimator undefined. These adjacent-band slope limits (1/16 log2 units)
// are empirical: for each active band, take the modal positive difference
// between the masking floors computed from measured primary and unmasked
// levels. The measurements cover the 21-band, 48 kHz bandwidth mode.
const RISE: [i32; 20] = [
    20, 19, 19, 19, 20, 25, 22, 33, 20, 22, 32, 19, 19, 19, 28, 19, 25, 20, 19, 11,
];
const FALL: [i32; 19] = [
    28, 24, 27, 28, 30, 33, 30, 41, 30, 28, 40, 28, 28, 28, 36, 28, 33, 32, 30,
];

// Q10 lognorms. Preserve integer truncation at each weighting stage:
// a single bit changes the pyramid code boundaries of subsequent bands.
fn unmasked(f: &Frame) -> [i32; 22] {
    let levels = f.lognorm.map(|row| row.map(|v| (v * 1024.) as i32));
    let mut floor = levels;
    for (v, level) in floor[..f.channels].iter_mut().zip(&levels) {
        let mut last_rise: usize = 0;
        for b in 1..f.effective {
            if level[b] - level[b - 1] > 512 {
                last_rise = b;
            }
            v[b] = v[b].min(v[b - 1] + 64 * RISE[b - 1]);
        }
        // A rising edge cannot lower its left neighbour. Start one earlier.
        for b in (0..last_rise.saturating_sub(1)).rev() {
            v[b] = v[b].min(v[b + 1] + 64 * FALL[b]);
        }
    }
    let mut out = [0; 22];
    for (b, v) in out[..f.effective].iter_mut().enumerate() {
        let lower_bound = floor[0][b].max(floor[f.channels - 1][b]) - 4096;
        for ch in 0..f.channels {
            *v += (levels[ch][b] - floor[ch][b].max(lower_bound)).max(0);
        }
        *v /= f.channels as i32;
        if !f.short {
            *v /= 2;
        }
        if b < 8 {
            *v *= 2;
        }
        if b >= 12 {
            *v /= 2;
        }
        if b >= 17 {
            *v = *v * 3 / 4;
        }
        *v = (*v).min(4096);
    }
    out
}

// Table 9-63 caps the logarithmic adjustments before any explicit deltas.
fn adjustments(f: &Frame, total: usize) -> Curve {
    let mut out = [0; 22];
    let levels = unmasked(f);
    for b in 0..f.effective {
        let bins = f.channels * SIZE[b];
        out[b] = (levels[b] as usize * bins / 1024).min(f.max[b]);
    }
    let sum: usize = out.iter().sum();
    let cap = total.saturating_sub(60) / 2;
    if sum > cap {
        for v in &mut out[..f.effective] {
            *v = *v * cap / sum;
        }
    }
    out
}

// Table 9-64: every coded band carries one bit plus the unary-coded
// adjustment in steps of its own band-dependent unit.
fn estimate_cost(f: &Frame, adjustments: &Curve) -> usize {
    (0..f.coded)
        .map(|b| {
            let unit = step(f, b);
            1 + if adjustments[b] > 0 {
                (adjustments[b] + unit / 2) / unit
            } else {
                0
            }
        })
        .sum()
}

// Table 9-69. With choose_basic the coded bands are signed Rice-map
// residuals around the quantized foundation curve; otherwise they are
// absolute quantized Golomb codes.
fn foundation_alloc(
    bits: &mut Bits<'_>,
    f: &Frame,
    choose_basic: bool,
    foundation: &Curve,
) -> Result<Curve> {
    let q = bits.unary(7)?;
    let mut alpha_quant = [0; 22];
    let mut alpha = 1;
    for b in 0..f.coded {
        alpha_quant[b] = (f.max[b] >> q) + 1;
        alpha = alpha.max(alpha_quant[b]);
    }
    let k = bits.uniform(alpha)?;
    let mut out = [0; 22];
    for b in 0..f.coded {
        let a = alpha_quant[b];
        let raw = bits.golomb(a, k)?;
        out[b] = if choose_basic {
            let delta = neg(raw);
            let previous = (foundation[b] >> q) as i32;
            let value = (previous + delta).rem_euclid(a as i32) as usize;
            value << q
        } else {
            raw << q
        };
    }
    // Uncoded bands keep the refinement convention of curve()/differential().
    out[f.coded..f.effective].fill(f.channels);
    Ok(out)
}

pub(super) fn read(bits: &mut Bits<'_>, f: &mut Frame, prev: Option<&Frame>) -> Result<()> {
    let old = prev.map(|p| p.effective - p.coded);
    f.coded = f.effective - count(bits, f.effective + 1, old)?;
    if f.coded == 0 {
        if bits.remaining() >= f.effective * f.channels {
            f.alloc[..f.effective].fill(f.channels);
        }
    } else {
        if f.channels == 2 {
            stereo(bits, f, prev)?;
        }
        let total = bits.position() + bits.remaining();
        f.model = bits.uniform(6)?;
        // The masking estimator has no 22-band slopes. Models 1, 4 and 5
        // do not consult it and stay available at bandwidth mode 3.
        if f.effective > RISE.len() + 1 && matches!(f.model, 0 | 2 | 3) {
            return Err(CodecError::UnsupportedFeature(
                "DTS-UHD 22-band masking".into(),
            ));
        }
        f.alloc = match f.model {
            0..=2 => {
                f.parameter = parameter(bits, prev)?;
                let mut delta = read_deltas(bits, f)?;
                if f.model != 1 {
                    let adj = adjustments(f, total);
                    for b in 0..f.effective {
                        delta[b] += adj[b];
                        if f.model == 2 && adj[b] > step(f, b) {
                            delta[b] -= step(f, b);
                        }
                    }
                }
                curve(f, bits.remaining(), &delta)
            }
            3 => {
                f.parameter = parameter(bits, prev)?;
                let adj = adjustments(f, total);
                let budget = bits.remaining().saturating_sub(estimate_cost(f, &adj));
                let reference = curve(f, budget, &adj);
                differential(bits, f, &reference, f.channels)?
            }
            4 => {
                let (v, guarantee) = prev.map_or((&[0; 22], 0), |p| (&p.raw, p.channels));
                differential(bits, f, v, guarantee)?
            }
            5 => {
                let choose_basic = bits.flag()?;
                f.parameter = if choose_basic {
                    parameter(bits, prev)?
                } else {
                    10
                };
                let cost = if f.channels == 1 { 60 } else { 72 };
                let budget = bits.remaining().saturating_sub(cost);
                let foundation = curve(f, budget, &[0; 22]);
                foundation_alloc(bits, f, choose_basic, &foundation)?
            }
            _ => {
                return Err(CodecError::UnsupportedFeature(
                    "DTS-UHD allocation model".into(),
                ));
            }
        };
    }
    // The bitstream header has already been consumed. Do not give those bits
    // to the spectral decoder a second time when starting the running balance.
    f.raw = f.alloc;
    f.unallocated = bits.remaining() as i32 - f.alloc.iter().sum::<usize>() as i32;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn primary_model_reserves_uncoded_bands_and_uses_all_slopes() {
        // One uncoded band, model 0, absolute slope 20, no delta.
        let mut data = [0; 30];
        data[..2].copy_from_slice(&0b0001_00_11111_1_0000u16.to_be_bytes());
        let mut input = Bits::new(&data);
        let mut f = Frame::new(1, 21);
        read(&mut input, &mut f, None).unwrap();
        assert_eq!((f.coded, f.parameter, input.position()), (20, 20, 12));
        assert_eq!(f.raw[20..], [1, 0]);
        assert_eq!(f.raw.iter().sum::<usize>() as i32 + f.unallocated, 228);
        assert!(f.unallocated >= 0);
        // Unary one delta from the upper endpoint goes toward the centre.
        let mut next = Bits::new(&[0b0100_0000]);
        assert_eq!(parameter(&mut next, Some(&f)).unwrap(), 19);
        assert_eq!(next.position(), 2);
    }

    #[test]
    fn stereo_regions_only_signal_a_ratio_for_independent_bands() {
        // Three M/S mono bands. Four M/S bands, eight L/R, another six
        // M/S. Only the middle region has a ratio (25/75, code 4).
        let bytes = (0b0011_0_1111_00000000_111111_0_1_11u32 << 5).to_be_bytes();
        let mut bits = Bits::new(&bytes);
        let mut f = Frame::new(2, 21);
        stereo(&mut bits, &mut f, None).unwrap();
        assert_eq!(bits.position(), 27);
        assert_eq!(f.stereo[..4], [3; 4]);
        assert_eq!(f.stereo[4..12], [2; 8]);
        assert_eq!(f.stereo[12..18], [3; 6]);
        assert_eq!(f.stereo[18..21], [1; 3]);
        assert_eq!(f.lr_mode, [0, 4, 0]);
    }

    #[test]
    fn differential_model_predicts_before_refinement() {
        let mut last = Frame::new(1, 21);
        last.coded = 3;
        last.raw[..3].copy_from_slice(&[31, 17, 19]);
        last.alloc[..3].copy_from_slice(&[28, 16, 17]);
        // No change in count, model 4, k=0, three zero residuals.
        let mut data = [0; 10];
        data[0] = 0b1_110_1_111;
        let mut f = Frame::new(1, 21);
        let mut bits = Bits::new(&data);
        read(&mut bits, &mut f, Some(&last)).unwrap();
        assert_eq!(bits.position(), 8);
        assert_eq!(f.raw[..3], last.raw[..3]);
        assert_eq!(f.raw[3..21], [1; 18]);
    }

    #[test]
    fn masking_weights_a_narrow_peak_and_caps_its_cost() {
        let mut f = Frame::new(1, 21);
        f.lognorm[0].fill(0.);
        f.lognorm[0][1] = 3.25;
        // Band 1 rises by 3.25 log2 units. Its local floor is 1.25.
        assert_eq!(unmasked(&f)[1], 2048);
        assert_eq!(adjustments(&f, 400)[1], 16);
        f.short = true;
        assert_eq!(adjustments(&f, 400)[1], 32);
        assert_eq!(adjustments(&f, 80)[1], 10);
    }

    #[test]
    fn no_shape_needs_neither_a_stereo_map_nor_a_model() {
        let mut f = Frame::new(2, 21);
        let bytes = [0xff; 6];
        let mut bits = Bits::new(&bytes);
        read(&mut bits, &mut f, None).unwrap();
        assert_eq!(bits.position(), 5);
        assert_eq!(f.coded, 0);
        assert_eq!(f.alloc[..21], [2; 21]);
        assert_eq!(f.unallocated, 1);
    }

    fn pack_bits(text: &str) -> Vec<u8> {
        let bits: Vec<u8> = text
            .chars()
            .filter(|c| matches!(c, '0' | '1'))
            .map(|c| u8::from(c == '1'))
            .collect();
        let mut out = vec![0; bits.len().div_ceil(8)];
        for (i, bit) in bits.into_iter().enumerate() {
            out[i / 8] |= bit << (7 - i % 8);
        }
        out
    }

    #[test]
    fn foundation_model_quantizes_from_per_band_maxima() {
        // q=2 gives alpha_quant = [(68>>2)+1, (136>>2)+1, (17>>2)+1]
        // = [18, 35, 5], so alpha=35 and k=1. Residuals are 5, 34 and 4.
        let data = pack_bits("001 00001 1001 0 00000_00000_00000_00 000");
        let mut bits = Bits::new(&data);
        let mut f = Frame::new(1, 3);
        f.coded = 3;
        f.max[0] = 68;
        f.max[1] = 136;
        f.max[2] = 17;
        let alloc = foundation_alloc(&mut bits, &f, false, &[0; 22]).unwrap();
        assert_eq!(bits.position(), 33);
        assert_eq!(alloc[..3], [20, 136, 16]);
        assert_eq!(alloc[3..], [0; 19]);
    }

    #[test]
    fn foundation_model_predicts_with_signed_rice_and_wraps() {
        // q=2, alpha_quant=18, k=0. Residual parity 0,1,2,3,4 maps to
        // deltas 0,-1,1,-2,2; the first and fourth wrap below zero.
        let data = pack_bits("001 0000 01 001 0001 01 00001");
        let mut bits = Bits::new(&data);
        let mut f = Frame::new(1, 5);
        f.coded = 5;
        let mut foundation = [0; 22];
        foundation[..5].copy_from_slice(&[2, 4, 12, 0, 68]);
        let alloc = foundation_alloc(&mut bits, &f, true, &foundation).unwrap();
        assert_eq!(bits.position(), 23);
        assert_eq!(alloc[..5], [68, 8, 4, 68, 4]);
        assert_eq!(alloc[5..], [0; 17]);
    }

    #[test]
    fn model_five_reads_parameter_and_founds_its_curve() {
        // count 0, model 5, choose_basic, slope 0, q 0, k 0, residual 5.
        let mut data = pack_bits("0 111 1 0000 1 000000 000001");
        data.resize(16, 0);
        let mut bits = Bits::new(&data);
        let mut f = Frame::new(1, 1);
        read(&mut bits, &mut f, None).unwrap();
        assert_eq!((f.model, f.parameter, f.coded), (5, 0, 1));
        assert_eq!(bits.position(), 22);
        // 128 bits minus 9 header bits minus 60 cost leave budget 59.
        // The curve reaches first=7679, so foundation[0]=59, and the
        // residual 5 maps to delta -3: (59-3) mod 69 = 56.
        assert_eq!(f.alloc[0], 56);
        assert_eq!(f.alloc[1..], [0; 21]);
        assert_eq!(f.raw, f.alloc);
        assert_eq!(f.unallocated, 128 - 22 - 56);
    }

    #[test]
    fn model_five_keeps_default_parameter_and_fills_uncoded_bands() {
        // One uncoded band, model 5 without a basic curve: the parameter
        // stays at the per-frame default 10 rather than the previous 20.
        let mut data = pack_bits("1 111 0 1 000000 001 000001");
        data.resize(3, 0);
        let mut last = Frame::new(1, 3);
        last.coded = 2;
        last.parameter = 20;
        let mut f = Frame::new(1, 3);
        let mut bits = Bits::new(&data);
        read(&mut bits, &mut f, Some(&last)).unwrap();
        assert_eq!((f.coded, f.model, f.parameter), (2, 5, 10));
        assert_eq!(bits.position(), 21);
        assert_eq!(f.alloc[..3], [2, 5, 1]);
        assert_eq!(f.alloc[3..], [0; 19]);
        assert_eq!(f.raw, f.alloc);
        assert_eq!(f.unallocated, 3 - 8);
    }

    #[test]
    fn model_three_uses_adjustment_cost_for_the_reference() {
        // Mono short frame, band 1 rises by 3.25 log2 units:
        // unmasked = [0, 4096, 0], adjustments = [0, 32, 0].
        let mut data = pack_bits("00 101 0000 1 1 1 1");
        data.resize(16, 0);
        let mut f = Frame::new(1, 3);
        f.short = true;
        f.lognorm[0].fill(0.);
        f.lognorm[0][1] = 3.25;
        assert_eq!(unmasked(&f)[..3], [0, 4096, 0]);
        let adj = adjustments(&f, 128);
        assert_eq!(adj[..3], [0, 32, 0]);
        // Bands cost 1, 1+(32+3)/6=6 and 1: est_cost = 8.
        assert_eq!(estimate_cost(&f, &adj), 8);
        let mut bits = Bits::new(&data);
        read(&mut bits, &mut f, None).unwrap();
        assert_eq!((f.coded, f.model, f.parameter), (3, 3, 0));
        assert_eq!(bits.position(), 13);
        // Budget 128-9-8 = 111 yields reference [27, 58, 26]; zero
        // residuals restore those allocations exactly.
        assert_eq!(f.alloc[..3], [27, 58, 26]);
        assert_eq!(f.alloc[3..], [0; 19]);
        assert_eq!(f.unallocated, 128 - 13 - 111);
    }

    #[test]
    fn model_three_counts_the_parameter_code_in_its_budget() {
        // One coded band with flat lognorm: adjustments = [0], est_cost = 1.
        // 40 bits minus the 8 header bits leave 32, so the curve budget is
        // 31 and the reference is 31 rather than 32.
        let mut data = pack_bits("0 101 0000 1 01");
        data.resize(5, 0);
        let mut f = Frame::new(1, 1);
        let mut bits = Bits::new(&data);
        read(&mut bits, &mut f, None).unwrap();
        assert_eq!((f.model, f.parameter), (3, 0));
        assert_eq!(bits.position(), 11);
        // origin 30, pivot 5, alphabet 13, symbol 1 adds one 6-bit step.
        assert_eq!(f.alloc[0], 37);
        assert_eq!(f.alloc[1..], [0; 21]);
        assert_eq!(f.unallocated, 40 - 11 - 37);
    }

    #[test]
    fn bandwidth_mode_three_allows_models_one_four_five() {
        // Model 5 with no basic curve: count 0, q 0, k 0, 22 zero residuals.
        let data = pack_bits(
            "0000 111 0 1 000000000 \
             11111111111_11111111111",
        );
        let mut bits = Bits::new(&data);
        let mut f = Frame::new(1, 22);
        read(&mut bits, &mut f, None).unwrap();
        assert_eq!((f.coded, f.model, f.parameter), (22, 5, 10));
        assert_eq!(bits.position(), 40);
        assert_eq!(f.alloc, [0; 22]);

        // Model 4 from a flat previous allocation of one per band.
        let data = pack_bits("1 110 1 11111111111_11111111111");
        let mut last = Frame::new(1, 22);
        last.coded = 22;
        last.raw = [1; 22];
        let mut f = Frame::new(1, 22);
        let mut bits = Bits::new(&data);
        read(&mut bits, &mut f, Some(&last)).unwrap();
        assert_eq!((f.coded, f.model), (22, 4));
        assert_eq!(bits.position(), 27);
        assert_eq!(f.alloc, [1; 22]);
        assert_eq!(f.raw, [1; 22]);

        // Model 1 (unsigned delta from a basic curve) reads its parameter
        // and delta head over all 22 bands without touching the masking map.
        let mut data = pack_bits("0000 01 0000 0000");
        data.resize(8, 0);
        let mut f = Frame::new(1, 22);
        let mut bits = Bits::new(&data);
        read(&mut bits, &mut f, None).unwrap();
        assert_eq!((f.coded, f.model, f.parameter), (22, 1, 0));
        assert_eq!(bits.position(), 14);
        assert!(f.alloc.iter().sum::<usize>() <= 50);
        assert!(
            f.alloc
                .iter()
                .zip(&f.max)
                .all(|(&value, &max)| (1..=max).contains(&value))
        );
    }

    #[test]
    fn bandwidth_mode_three_rejects_masking_models() {
        for (model_bits, model) in [("00", 0), ("100", 2), ("101", 3)] {
            let data = pack_bits(&format!("0000 {model_bits}"));
            let mut f = Frame::new(1, 22);
            let mut bits = Bits::new(&data);
            let err = read(&mut bits, &mut f, None).unwrap_err();
            assert!(
                matches!(
                    err,
                    crate::CodecError::UnsupportedFeature(msg)
                        if msg.as_ref() == "DTS-UHD 22-band masking"
                ),
                "model {model}"
            );
        }
    }

    #[test]
    fn foundation_model_reports_corrupt_and_truncated_codes() {
        // q=0, k=2, low=1, high=17 encodes 69, which is not below alpha=69.
        let data = pack_bits("1 000010 01 00000_00000_00000_00");
        let f = Frame::new(1, 1);
        let mut bits = Bits::new(&data);
        let err = foundation_alloc(&mut bits, &f, false, &[0; 22]).unwrap_err();
        assert!(matches!(err, crate::CodecError::InvalidData(msg)
                if msg == "invalid DTS-UHD ACE code"));
        // The stream ends inside the shared k parameter.
        let mut f = Frame::new(1, 1);
        let mut bits = Bits::new(&[0b0111_0100]);
        let err = read(&mut bits, &mut f, None).unwrap_err();
        assert!(matches!(err, crate::CodecError::NeedMoreData));
    }
}
