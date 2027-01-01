//! A-CPL inverse quantization, ETSI TS 103 190-1 §5.7.7.7.

use crate::CodecError;

// Tables 203–206. The coarse tables select every other fine entry on
// both axes. Keep the published decimal rounding of beta, even where it
// differs slightly from a product of unrounded gains.
const ALPHA: [f32; 33] = [
    -2., -1.809375, -1.6375, -1.484375, -1.35, -1.234375, -1.1375, -1.059375, -1., -0.940625,
    -0.8625, -0.765625, -0.65, -0.515625, -0.3625, -0.190625, 0., 0.190625, 0.3625, 0.515625, 0.65,
    0.765625, 0.8625, 0.940625, 1., 1.059375, 1.1375, 1.234375, 1.35, 1.484375, 1.6375, 1.809375,
    2.,
];

#[rustfmt::skip]
const BETA: [[f32; 9]; 9] = [
    [0.; 9],
    [0.2375, 0.2035449, 0.1729297, 0.1456543, 0.1217188, 0.1011230, 0.0838672, 0.0699512, 0.059375],
    [0.5500, 0.4713672, 0.4004688, 0.3373047, 0.2818750, 0.2341797, 0.1942188, 0.1619922, 0.137500],
    [0.9375, 0.8034668, 0.6826172, 0.5749512, 0.4804688, 0.3991699, 0.3310547, 0.2761230, 0.234375],
    [1.4000, 1.1998440, 1.0193750, 0.8585938, 0.7175000, 0.5960938, 0.4943750, 0.4123438, 0.350000],
    [1.9375, 1.6604980, 1.4107420, 1.1882319, 0.9929688, 0.8249512, 0.6841797, 0.5706543, 0.484375],
    [2.5500, 2.1854300, 1.8567190, 1.5638670, 1.3068750, 1.0857420, 0.9004688, 0.7510547, 0.637500],
    [3.2375, 2.7746389, 2.3573050, 1.9854980, 1.6592190, 1.3784670, 1.1432420, 0.9535449, 0.809375],
    [4.0000, 3.4281249, 2.9124999, 2.4531250, 2.0500000, 1.7031250, 1.4125000, 1.1781250, 1.000000],
];

// Check the accumulated predictor before converting to a table index.
fn fine(q: i32, coarse: bool, min: i32, max: i32) -> Result<i32, CodecError> {
    let step = if coarse { 2 } else { 1 };
    if !(min / step..=max / step).contains(&q) {
        return Err(CodecError::InvalidData("AC-4 A-CPL parameter out of range"));
    }
    Ok(q * step)
}

pub(super) fn alpha(q: i32, coarse: bool) -> Result<f32, CodecError> {
    Ok(ALPHA[fine(q, coarse, 0, 32)? as usize])
}

pub(super) fn beta(q: i32, alpha_q: i32, coarse: bool) -> Result<f32, CodecError> {
    let row = fine(q, coarse, 0, 8)? as usize;
    // ibeta repeats 0..8..0 for the negative and positive alpha halves.
    let phase = fine(alpha_q, coarse, 0, 32)? as usize % 16;
    Ok(BETA[row][phase.min(16 - phase)])
}

// Tables 207–208. Only gamma has a signed absolute codebook.
pub(super) fn beta3(q: i32, coarse: bool) -> Result<f32, CodecError> {
    Ok(fine(q, coarse, 0, 16)? as f32 * 0.125)
}

pub(super) fn gamma(q: i32, coarse: bool) -> Result<f32, CodecError> {
    Ok(fine(q, coarse, -20, 20)? as f32 * (1638. / 16384.))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn alpha_selects_the_beta_column_for_each_resolution() {
        // Independent checks of the two quadratic segments of the alpha
        // curve and the beta surface, including both folds at |alpha| = 1.
        for (coarse, stride) in [(false, 1), (true, 2)] {
            for a in 0..=32 / stride {
                let signed = a * stride - 16_i32;
                let d = f64::from(signed.abs());
                let k = if d <= 8. { d } else { 16. - d };
                let curve = k * (0.2 - 0.009375 * k);
                let magnitude = if d <= 8. { curve } else { 2. - curve };
                let expected = magnitude * f64::from(signed.signum());
                assert_eq!(alpha(a, coarse).unwrap(), expected as f32);
                for b in 0..=8 / stride {
                    let t = f64::from(b * stride);
                    let expected = t * (0.2 + 0.0375 * t) * (1. - 0.75 * curve);
                    let actual = f64::from(beta(b, a, coarse).unwrap());
                    // Table 204 gives rounded decimal entries.
                    assert!((actual - expected).abs() < 1e-6, "{coarse} {a} {b}");
                }
            }
        }
        assert_eq!(beta(5, 13, false).unwrap(), 1.1882319);
        assert_eq!(beta(4, 7, true).unwrap(), 2.9124999);
    }

    #[test]
    fn beta3_is_unsigned_and_gamma_uses_signed_q14_steps() {
        for (coarse, stride) in [(false, 1), (true, 2)] {
            for b in 0..=16 / stride {
                assert_eq!(beta3(b, coarse).unwrap(), (b * stride) as f32 / 8.);
            }
            for g in -20 / stride..=20 / stride {
                assert_eq!(
                    gamma(g, coarse).unwrap(),
                    (g * stride * 1638) as f32 / 16384.
                );
            }
        }
    }

    #[test]
    fn invalid_differential_accumulations_are_rejected() {
        for (coarse, stride) in [(false, 1), (true, 2)] {
            for q in [i32::MIN, -1, 32 / stride + 1, i32::MAX] {
                assert!(alpha(q, coarse).is_err());
                assert!(beta(0, q, coarse).is_err());
            }
            for q in [-1, 8 / stride + 1] {
                assert!(beta(q, 0, coarse).is_err());
            }
            for q in [-1, 16 / stride + 1] {
                assert!(beta3(q, coarse).is_err());
            }
            let outside = 20 / stride + 1;
            for q in [i32::MIN, -outside, outside, i32::MAX] {
                assert!(gamma(q, coarse).is_err());
            }
        }
    }
}
