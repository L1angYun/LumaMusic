//! ACE LFE stream, TS 103 491 §§9.7 and 9.11.

#[path = "lfe_filter.rs"]
mod filter;

use super::ace_bits::{Bits, neg};
use crate::CodecError;

const UPSAMPLE: usize = 64;
const DECIMATED: usize = 16;
const FRAME: usize = DECIMATED * UPSAMPLE;
const BAD_LFE: CodecError = CodecError::InvalidData("invalid DTS-UHD LFE stream");

// Table 9-137 uses powers of two, with three steps per doubling.
fn linear(norm: usize) -> f32 {
    [1.0, 1.259_921_1, 1.587_401][norm % 3] * (1 << (norm / 3)) as f32
}

fn predictor(bits: &mut Bits<'_>) -> Result<[f32; 2], CodecError> {
    // Table 9-31 references a quantization table absent from both editions.
    // Invert the signed log area ratios at the centre of each nonzero
    // quantization cell. The 1/32 spacing and Q16 rounding were verified
    // against the response to synthetic, isolated residual impulses.
    let mut reflection = || -> Result<f32, CodecError> {
        let index = neg(bits.uniform(255)?);
        let centre = f64::from(index) + 0.5 * f64::from(index.signum());
        Ok(((centre / 32.).tanh() * 65536.).round() as f32 / 65536.)
    };
    let first = reflection()?;
    let second = reflection()?;
    // Use the order-two lattice step-up. Table 9-31 prints the inverse.
    Ok([-first * (1.0 + second), -second])
}

fn unpack(data: &[u8], prior: Option<&[f32; DECIMATED]>) -> Result<[f32; DECIMATED], CodecError> {
    let mut bits = Bits::new(data);
    let mut resolution = [8, 10, 12][bits.uniform(3)?];
    let savings = bits.uint(2)?;
    let norm = bits.uint(6)?;
    let mut out = [0.0; DECIMATED];
    if savings == 0 && norm > 60 {
        // The noise source is non-normative (§9.11.4.3). Keep it local
        // to this block so random access reproduces the same noise.
        let mut seed = (norm as u32).wrapping_mul(0x9e37_79b9);
        for sample in &mut out {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            *sample = seed as i32 as f32 * (1.73 / (2_147_483_648.0 * linear(norm)));
        }
    } else {
        let (coeff, mut last, mut older) = if savings != 0 {
            let prev = prior.ok_or(BAD_LFE)?;
            resolution -= savings + 1;
            (
                predictor(&mut bits)?,
                prev[DECIMATED - 1],
                prev[DECIMATED - 2],
            )
        } else {
            if norm > 45 {
                resolution -= 4;
            }
            ([0.0; 2], 0.0, 0.0)
        };
        let levels = 1 << resolution;
        let step = 4.48 / (linear(norm) * (levels / 2) as f32);
        let k = bits.uniform(resolution)?;
        for sample in &mut out {
            let value = neg(bits.golomb(levels, k)?) as f32;
            *sample = value * step + coeff[0] * last + coeff[1] * older;
            older = last;
            last = *sample;
        }
    }
    if bits.remaining() >= 8 || out.iter().any(|x| !x.is_finite()) {
        return Err(BAD_LFE);
    }
    Ok(out)
}

// The symmetric FIR in Table 10-20 has unit DC gain for the whole
// kernel. Compensate for zero insertion by 64 to give each interpolation
// phase unit gain. Expand the taps once, at compile time.
const FIR: [f32; FRAME] = {
    let mut taps = [0.; FRAME];
    let mut i = 0;
    while i < filter::HALF.len() {
        taps[i] = filter::HALF[i] * UPSAMPLE as f32;
        taps[FRAME - 1 - i] = taps[i];
        i += 1;
    }
    taps
};

fn interpolate(prev: &[f32; DECIMATED], next: &[f32; DECIMATED]) -> [f32; FRAME] {
    let mut joined = [0.; DECIMATED * 2];
    joined[..DECIMATED].copy_from_slice(prev);
    joined[DECIMATED..].copy_from_slice(next);
    let mut pcm = [0.; FRAME];
    for (n, phases) in pcm.chunks_exact_mut(UPSAMPLE).enumerate() {
        // Table 9-136, coefficient i + k*64 multiplies sample n + 15 - k.
        let samples = joined[n..n + DECIMATED].iter().rev();
        for (&x, taps) in samples.zip(FIR.chunks_exact(UPSAMPLE)) {
            for (y, &tap) in phases.iter_mut().zip(taps) {
                *y += x * tap;
            }
        }
    }
    pcm
}

#[derive(Default)]
pub(super) struct Lfe {
    previous: Option<[f32; DECIMATED]>,
    history: [f32; DECIMATED / 2 - 1],
}

impl Lfe {
    // The 16-sample two-sided interpolator reads seven decimated samples
    // ahead of the folded main-channel window. Carry the preceding seven
    // inputs (448 output samples) so the bass stays in phase with the bed.
    fn render(&mut self, prev: &[f32; DECIMATED], next: &[f32; DECIMATED]) -> [f32; FRAME] {
        let delay = self.history.len();
        let split = DECIMATED - delay;
        let mut left = [0.; DECIMATED];
        let mut right = [0.; DECIMATED];
        left[..delay].copy_from_slice(&self.history);
        left[delay..].copy_from_slice(&prev[..split]);
        self.history.copy_from_slice(&prev[split..]);
        right[..delay].copy_from_slice(&self.history);
        right[delay..].copy_from_slice(&next[..split]);
        interpolate(&left, &right)
    }

    /// A sync frame starts a new predictor but supplies the same lookahead
    /// for its predecessor as any other frame in continuous playback.
    pub(super) fn decode(&mut self, data: &[u8], sync: bool) -> Result<[f32; FRAME], CodecError> {
        let prior = if sync { None } else { self.previous.as_ref() };
        let block = unpack(data, prior)?;
        Ok(match self.previous.replace(block) {
            Some(prev) => self.render(&prev, &block),
            None => [0.; FRAME],
        })
    }

    pub(super) fn flush(&mut self) -> [f32; FRAME] {
        match self.previous.take() {
            Some(prev) => self.render(&prev, &[0.; DECIMATED]),
            None => [0.; FRAME],
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pack(fields: &str) -> Vec<u8> {
        let mut s = fields.split_ascii_whitespace().collect::<String>();
        while !s.len().is_multiple_of(8) {
            s.push('0');
        }
        (0..s.len())
            .step_by(8)
            .map(|i| u8::from_str_radix(&s[i..i + 8], 2).unwrap())
            .collect()
    }

    #[test]
    fn lfe_absolute_reduced_synthetic_and_truncation() {
        // At k=resolution-1 each code is just a fixed-width Rice index.
        let abs = pack(&format!("0 00 000000 111 {}", "00000001".repeat(16)));
        assert_eq!(unpack(&abs, None).unwrap(), [-4.48 / 128.; 16]);
        assert!(unpack(&abs[..abs.len() - 1], None).is_err());
        let reduced = pack(&format!("0 00 110000 11 {}", "0010".repeat(16)));
        assert_eq!(unpack(&reduced, None).unwrap(), [4.48 / (65536. * 8.); 16]);
        let synthetic = pack("0 00 111111");
        let noise = unpack(&synthetic, None).unwrap();
        assert_eq!(noise, unpack(&synthetic, None).unwrap());
        assert!(noise.iter().any(|&v| v != 0.));
        assert!(noise.iter().all(|v| v.abs() < 1e-6));
    }

    #[test]
    fn predictive_lfe_requires_history_and_uses_its_last_samples() {
        // Resolution 8 minus 4, LAR indices 1 and 0, zero residuals.
        let data = pack(&format!(
            "0 11 000001 00000010 0000000 11 {}",
            "0000".repeat(16)
        ));
        assert!(unpack(&data, None).is_err());
        let predicted = unpack(&data, Some(&[1.; 16])).unwrap();
        assert!((0.046..0.047).contains(&predicted[0]));
        assert!((predicted[1] - predicted[0].powi(2)).abs() < 1e-7);
    }

    #[test]
    fn lfe_predictor_converts_both_reflection_coefficients() {
        // Truncated binary symbols 23 and 68 select signed cells -12, 34.
        let mut bits = Bits::new(&[24, 69]);
        let [a, b] = predictor(&mut bits).unwrap();
        assert_eq!(b, -51937. / 65536.);
        assert_eq!(a, (1. - b) * (24373. / 65536.));
        assert_eq!(bits.remaining(), 0);
    }

    #[test]
    fn interpolator_impulse_exercises_both_halves_and_all_phases() {
        let mut prev = [0.; DECIMATED];
        prev[15] = 1.;
        let pcm = interpolate(&prev, &[0.; DECIMATED]);
        assert_eq!(pcm, FIR);
        assert!((pcm.iter().sum::<f32>() / 64. - 1.).abs() < 1e-6);
        assert!(pcm[511] > 0.42);
        assert_eq!(pcm[511], pcm[512]);
    }

    #[test]
    fn lfe_flush_drains_the_delayed_block_once() {
        let data = pack(&format!("0 00 000000 111 {}", "00000010".repeat(16)));
        let mut stream = Lfe::default();
        assert_eq!(stream.decode(&data, true).unwrap(), [0.; FRAME]);
        let pcm = stream.decode(&data, true).unwrap();
        assert!(pcm[448..].iter().all(|v| (*v - 4.48 / 128.).abs() < 2e-5));
        assert!(stream.flush().iter().any(|x| *x != 0.));
        assert_eq!(stream.flush(), [0.; FRAME]);
    }
}
