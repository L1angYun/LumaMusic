//! Spectral multichannel matrices, TS 103 190-1 §§5.3.2–5.3.3.

use crate::CodecError;

type Matrix = [[f32; 5]; 5];

// Each Table 178 matrix factors into two ordered two-track transforms.
// The order *within* a pair matters: its first track is the predictor.
const FRONT: [[(usize, usize); 2]; 12] = [
    [(0, 1), (0, 2)],
    [(1, 0), (1, 2)],
    [(0, 2), (0, 1)],
    [(1, 2), (0, 2)],
    [(0, 2), (1, 2)],
    [(2, 1), (0, 1)],
    [(1, 0), (2, 0)],
    [(0, 1), (2, 1)],
    [(2, 0), (1, 0)],
    [(2, 1), (2, 0)],
    [(2, 0), (2, 1)],
    [(1, 2), (1, 0)],
];

// Left-multiply two rows by the chparam_info matrix (Pseudocode 59).
// None is discrete, Some(0) is M/S, and nonzero alpha is predictive.
fn pair(m: &mut Matrix, (i, j): (usize, usize), alpha: Option<i32>) {
    if let Some(q) = alpha {
        let gain = q as f32 * 0.1;
        let (left, right) = (m[i], m[j]);
        for k in 0..5 {
            m[i][k] = (1. + gain) * left[k] + right[k];
            m[j][k] = (1. - gain) * left[k] - right[k];
        }
    }
}

pub(super) fn matrix(
    channels: usize,
    matsel: u32,
    params: &[Option<i32>],
) -> Result<Matrix, CodecError> {
    let mut m = [[0.; 5]; 5];
    for (i, row) in m.iter_mut().enumerate().take(channels) {
        row[i] = 1.;
    }
    match (channels, params.len()) {
        (3, 2) | (5, 5) => {
            let front = FRONT
                .get(matsel as usize)
                .ok_or(CodecError::InvalidData("reserved AC-4 chel_matsel"))?;
            pair(&mut m, front[0], params[0]);
            pair(&mut m, front[1], params[1]);
            if channels == 5 {
                // Table 179 leaves the centre from Table 178 intact.
                pair(&mut m, (3, 4), params[2]);
                pair(&mut m, (0, 3), params[3]);
                pair(&mut m, (1, 4), params[4]);
            }
        }
        (4, 4) => {
            // §5.3.3.4: two pairs, then the two front/surround axes.
            pair(&mut m, (0, 1), params[0]);
            pair(&mut m, (2, 3), params[1]);
            pair(&mut m, (0, 2), params[2]);
            pair(&mut m, (1, 3), params[3]);
        }
        _ => return Err(CodecError::InvalidData("invalid AC-4 SAP parameter count")),
    }
    Ok(m)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn product(m: Matrix, input: [f32; 5]) -> [f32; 5] {
        m.map(|row| row.iter().zip(input).map(|(a, b)| a * b).sum())
    }

    #[test]
    fn all_three_and_five_channel_selectors_preserve_pair_orientation() {
        // Table 178 evaluated at I = [2, -3, 5], gains +0.5 and -0.5.
        let expected = [
            [5., 4., -5.],
            [-3.5, 3.75, -8.75],
            [1., 15., -4.],
            [-5.5, 0.5, 9.5],
            [8., -5.5, -0.5],
            [6.5, -2.5, 4.5],
            [11., -2.5, -1.],
            [0., 3.5, 6.5],
            [-5., -1., 9.5],
            [4.75, 5.5, 4.25],
            [0.5, 17.25, 1.75],
            [-1.25, 2.25, -6.5],
        ];
        let input = [2., -3., 5., 7., -4.];
        let params = [Some(5), Some(-5), Some(10), Some(60), Some(-60)];
        for (sel, [l, r, c]) in expected.into_iter().enumerate() {
            let three = matrix(3, sel as u32, &params[..2]).unwrap();
            assert_eq!(&product(three, input)[..3], &[l, r, c], "selector {sel}");
            // Table 179. The auxiliary pair contributes 10 and 4. The
            // two extreme gains leave the centre channel unchanged.
            let five = matrix(5, sel as u32, &params).unwrap();
            assert_eq!(
                product(five, input),
                [7. * l + 10., -5. * r + 4., c, -5. * l - 10., 7. * r - 4.],
                "selector {sel}"
            );
        }
    }

    #[test]
    fn four_channel_matrix_combines_the_correct_front_and_surround_tracks() {
        let m = matrix(4, 0, &[Some(5), Some(-5), Some(60), Some(-60)]).unwrap();
        assert_eq!(m[0], [10.5, 7., 0.5, 1., 0.]);
        assert_eq!(m[1], [-2.5, 5., 1.5, -1., 0.]);
        assert_eq!(m[2], [-7.5, -5., -0.5, -1., 0.]);
        assert_eq!(m[3], [3.5, -7., -1.5, 1., 0.]);
    }

    #[test]
    fn discrete_bands_and_ms_have_distinct_matrices() {
        for (n, count) in [(3, 2), (4, 4), (5, 5)] {
            let input = [1., 2., 3., 4., 5.];
            let m = matrix(n, 0, &[None; 5][..count]).unwrap();
            assert_eq!(&product(m, input)[..n], &input[..n]);
        }
        let ms = matrix(3, 0, &[Some(0), None]).unwrap();
        assert_eq!(product(ms, [3., 2., 1., 0., 0.])[..3], [5., 1., 1.]);
        for sel in 12..16 {
            assert!(matrix(3, sel, &[None; 2]).is_err());
            assert!(matrix(5, sel, &[None; 5]).is_err());
        }
    }
}
