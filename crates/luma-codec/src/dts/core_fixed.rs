//! Integer synthesis for the Core contribution to DTS-HD MA.
//!
//! The lossless residual is defined against the rounded, 24-bit synthesis
//! result. Using the Core playback bank here would change the prediction error.

#[path = "core_fixed_tables.rs"]
mod tables;

use tables::{DCT_III, DCT_IV, FINAL_32, FINAL_64, LFE, NPR, PR, ROT_8, ROT_16, ROT_32, X96};

#[inline]
pub(super) fn clip23(value: i32) -> i32 {
    value.clamp(-8_388_608, 8_388_607)
}

// Half-way cases round towards positive infinity, including for negative input.
#[inline]
pub(super) fn norm(value: i64, bits: u32) -> i32 {
    if bits == 0 {
        value as i32
    } else {
        ((value + (1_i64 << (bits - 1))) >> bits) as i32
    }
}

#[inline]
pub(super) fn mul(a: i32, b: i32, bits: u32) -> i32 {
    norm(i64::from(a) * i64::from(b), bits)
}

/// A Q23 cosine transform, factored into 8-point kernels. A DCT-IV
/// (rotators supplied) splits into IV and III, a III into two IIIs.
/// The intermediate rounding and saturation at each level are observable.
fn transform(data: &mut [i32], work: &mut [i32], rotators: Option<&[i32]>) {
    let n = data.len();
    if n == 8 {
        let matrix = if rotators.is_some() {
            &DCT_IV
        } else {
            &DCT_III
        };
        for (value, row) in work.iter_mut().zip(matrix) {
            let sum = row
                .iter()
                .zip(data.iter())
                .map(|(&a, &b)| i64::from(a) * i64::from(b))
                .sum();
            *value = clip23(norm(sum, 23));
        }
        data.copy_from_slice(work);
        return;
    }

    let h = n / 2;
    let (left, right) = work.split_at_mut(h);
    let mut prev = 0;
    for (i, pair) in data.chunks_exact(2).enumerate() {
        let (a, b) = (pair[0], pair[1]);
        if rotators.is_some() {
            left[i] = clip23(a + b);
            right[i] = clip23(prev + a);
        } else {
            left[i] = a;
            right[i] = clip23(prev + b);
        }
        prev = b;
    }

    let half_rotation: &[i32] = match h {
        8 => &ROT_8,
        16 => &ROT_16,
        _ => &ROT_32,
    };
    transform(left, &mut data[..h], rotators.map(|_| half_rotation));
    transform(right, &mut data[h..], None);
    for i in 0..h {
        let j = n - i - 1;
        let (x, y) = (left[i], right[i]);
        let (lo, hi) = if let Some(r) = rotators {
            (mul(x + y, r[i], 23), mul(y - x, r[j], 23))
        } else {
            let z = mul(y, half_rotation[i], 23);
            (x + z, x - z)
        };
        data[i] = clip23(lo);
        data[j] = clip23(hi);
    }
}

fn imdct(input: &[i32], output: &mut [i32]) {
    let n = input.len();
    let magnitude: i64 = input.iter().map(|&x| i64::from(x).abs()).sum();
    let shift = if magnitude > 0x400000 { 2 } else { 0 };
    let mut coeffs = [0; 64];
    for (&x, dst) in input.iter().zip(&mut coeffs) {
        *dst = norm(i64::from(x), shift);
    }
    let gain: &[i32] = if n == 32 { &FINAL_32 } else { &FINAL_64 };
    transform(&mut coeffs[..n], output, Some(gain));
    for i in 0..n / 2 {
        let a = clip23(coeffs[i] << shift);
        let b = clip23(coeffs[n - 1 - i] << shift);
        output[i] = clip23(a - b);
        output[n / 2 + i] = clip23(a + b);
    }
}

/// Per-speaker polyphase delay and the rounded odd phase from the last slot.
#[derive(Clone)]
pub(super) struct QmfFixed {
    delay: [[i32; 64]; 16],
    cursor: usize,
    overlap: [i32; 64],
}

impl Default for QmfFixed {
    fn default() -> Self {
        Self {
            delay: [[0; 64]; 16],
            cursor: 0,
            overlap: [0; 64],
        }
    }
}

impl QmfFixed {
    pub(super) fn synthesize(
        &mut self,
        bands: &[i32; 64],
        perfect: bool,
        x96: bool,
        output: &mut [i32],
    ) {
        let (window, bits): (&[i32], u32) = match (x96, perfect) {
            (true, _) => (&X96, 20),
            (false, true) => (&PR, 21),
            (false, false) => (&NPR, 21),
        };
        let n = window.len() / 16;
        let h = n / 2;
        self.cursor = self.cursor.wrapping_sub(1) & 15;
        imdct(&bands[..n], &mut self.delay[self.cursor][..n]);

        // A slot supplies the even phase now and the odd phase one slot
        // later. Accumulate both before rounding to retain all product bits.
        let mut acc = [0_i64; 128];
        for (p, taps) in window.chunks_exact(2 * n).enumerate() {
            let block = &self.delay[(self.cursor + 2 * p) & 15];
            for i in 0..h {
                acc[i] += i64::from(taps[i]) * i64::from(block[i]);
                acc[h + i] += i64::from(taps[h + i]) * i64::from(block[h - 1 - i]);
                acc[n + i] += i64::from(taps[n + i]) * i64::from(block[h + i]);
                acc[n + h + i] += i64::from(taps[n + h + i]) * i64::from(block[n - 1 - i]);
            }
        }
        for i in 0..n {
            output[i] = clip23(norm(acc[i], bits) + self.overlap[i]);
            self.overlap[i] = norm(acc[n + i], bits);
        }
    }
}

/// LFF=2. Each decimated input contributes to eight successive 64-sample blocks.
#[derive(Clone, Default)]
pub(super) struct LfeFixed {
    history: [i32; 8],
    previous: i32,
}

impl LfeFixed {
    pub(super) fn reset_interpolator(&mut self) {
        self.previous = 0;
    }

    pub(super) fn synthesize(&mut self, sample: i32, x96: bool, output: &mut [i32]) {
        self.history.rotate_right(1);
        self.history[0] = sample;
        let mut block = [0; 64];
        for (i, row) in LFE.iter().enumerate() {
            let mut forward = 0;
            let mut reverse = 0;
            for (j, &tap) in row.iter().enumerate() {
                forward += i64::from(tap) * i64::from(self.history[j]);
                reverse += i64::from(tap) * i64::from(self.history[7 - j]);
            }
            block[i] = clip23(norm(forward, 23));
            block[63 - i] = clip23(norm(reverse, 23));
        }

        if x96 {
            for (value, pair) in block.into_iter().zip(output[..128].chunks_exact_mut(2)) {
                let (a, b) = (i64::from(self.previous), i64::from(value));
                pair[0] = clip23(norm(6_291_137 * a + 2_097_471 * b, 23));
                pair[1] = clip23(norm(2_097_471 * a + 6_291_137 * b, 23));
                self.previous = value;
            }
        } else {
            output[..64].copy_from_slice(&block);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rounding_and_clipping_match_signed_q23() {
        assert_eq!(norm(-3, 1), -1);
        assert_eq!(norm(-1, 1), 0);
        assert_eq!(norm(1, 1), 1);
        assert_eq!(norm(-2, 0), -2);
        assert_eq!(mul(i32::MIN, i32::MIN, 32), 1 << 30);
        assert_eq!(clip23(i32::MAX), 8_388_607);
        assert_eq!(clip23(i32::MIN), -8_388_608);
    }

    #[test]
    fn integer_banks_match_the_reference_on_both_sides_of_the_gain_threshold() {
        // Three pulses followed by enough silent slots to drain the bank.
        // FNV-1a over the full signed little-endian output of dca's C filter.
        for (perfect, x96, expected) in [
            (false, false, 0x2df3_2fee_9a17_a806),
            (true, false, 0xa49e_48c5_2541_ab00),
            (false, true, 0xb679_9c7a_a3c4_92ad),
        ] {
            let mut bank = QmfFixed::default();
            let n = if x96 { 64 } else { 32 };
            let mut pcm = vec![0; 19 * n];
            for (i, slot) in pcm.chunks_exact_mut(n).enumerate() {
                let mut input = [0; 64];
                match i {
                    0 => input[0] = 1_412_538,
                    1 => input[n - 1] = -4_194_304,
                    2 => {
                        input[1] = 3_000_000;
                        input[5] = -3_000_000;
                    }
                    _ => {}
                }
                bank.synthesize(&input, perfect, x96, slot);
            }
            let digest = pcm
                .iter()
                .flat_map(|x| x.to_le_bytes())
                .fold(0xcbf2_9ce4_8422_2325u64, |h, b| {
                    (h ^ u64::from(b)).wrapping_mul(0x100_0000_01b3)
                });
            assert_eq!(digest, expected);
            assert!(pcm[18 * n..].iter().all(|&x| x == 0));
        }
    }

    #[test]
    fn lfe_impulse_and_x96_history_match_zero_residual_pcm() {
        let mut base = [0; 576];
        let mut high = [0; 1152];
        for (x96, pcm) in [(false, &mut base[..]), (true, &mut high[..])] {
            let mut bass = LfeFixed::default();
            for (i, slot) in pcm.chunks_exact_mut(if x96 { 128 } else { 64 }).enumerate() {
                bass.synthesize(if i == 0 { -8_388_608 } else { 0 }, x96, slot);
            }
        }
        assert_eq!(&base[..4], &[-6103, -1930, -2228, -2552]);
        assert_eq!(base[255], -6_290_049);
        assert!(base[..512].iter().eq(base[..512].iter().rev()));
        assert_eq!(&base[512..], &[0; 64]);
        assert_eq!(&high[..4], &[-1526, -4577, -5060, -2973]);
        assert_eq!(&high[127..130], &[-53218, -52828, -52389]);
        assert_eq!(&high[511..514], &[-6289180, -6290049, -6290049]);
        assert_eq!(&high[1022..1026], &[-2973, -5060, -4577, -1526]);
        assert!(high[1026..].iter().all(|&x| x == 0));

        let mut bass = LfeFixed::default();
        bass.synthesize(-8_388_608, true, &mut high);
        bass.reset_interpolator();
        bass.synthesize(0, true, &mut high);
        assert_eq!(high[0], mul(base[64], 2_097_471, 23));
    }
}
