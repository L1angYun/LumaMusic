//! DTS Core low-frequency effects channel (TS 102 114 §§5.5, C.3.7).

#[path = "core_lfe_tables.rs"]
mod tables;

use super::core_tables::SCALE7;
use crate::{CodecError, bitstream::BitReader};

/// Read the decimated LFE samples once. Both synthesis paths use the same
/// integer quantizer before choosing their respective interpolation filters.
pub(super) fn read<'a>(
    r: &mut BitReader<'_>,
    lff: u8,
    subsubframes: usize,
    samples: &'a mut [i32],
) -> Result<&'a [i32], CodecError> {
    if !(1..=4).contains(&subsubframes) || !(1..=2).contains(&lff) {
        return Err(CodecError::InvalidData("invalid DTS LFE subframe"));
    }
    let samples = samples
        .get_mut(..subsubframes * 2 * usize::from(lff))
        .ok_or(CodecError::InvalidData("invalid DTS LFE sample count"))?;
    for x in &mut *samples {
        *x = i32::from(r.read_u32(8)? as i8);
    }
    let scale = *SCALE7
        .get(r.read_u32(8)? as usize)
        .ok_or(CodecError::InvalidData("reserved DTS LFE scale factor"))?;
    // The quantizer step 0.035 in Q27 is 4697620. Round the gain
    // to Q4 before applying the signed code and saturating to 24 bits.
    let gain = ((i64::from(scale) * 4_697_620 + (1 << 22)) >> 23) as i32;
    for x in &mut *samples {
        *x = ((*x * gain) >> 4).clamp(-8_388_608, 8_388_607);
    }
    Ok(samples)
}

#[derive(Default)]
pub(super) struct Lfe {
    // Newest decimated sample first. A 512-tap FIR uses 4 or 8 at a time.
    history: [f32; 8],
    previous: f32,
}

impl Lfe {
    pub(super) fn reset(&mut self) {
        *self = Self::default();
    }

    pub(super) fn synthesize(
        &mut self,
        samples: &[i32],
        lff: u8,
        x96: bool,
        output: &mut [f32],
    ) -> Result<(), CodecError> {
        let (factor, filter) = match lff {
            1 => (128, &tables::FIR_128),
            2 => (64, &tables::FIR_64),
            _ => return Err(CodecError::InvalidData("invalid DTS LFE factor")),
        };
        let stride = if x96 { 2 } else { 1 };
        if output.len() < samples.len() * factor * stride {
            return Err(CodecError::InvalidData("invalid DTS LFE subframe length"));
        }
        let mut phases = [0.; 128];
        for (&pcm, dst) in samples.iter().zip(output.chunks_exact_mut(factor * stride)) {
            self.history.rotate_right(1);
            self.history[0] = pcm as f32 / 8_388_608.;

            let block = &mut phases[..factor];
            block.fill(0.);
            for (&sample, taps) in self.history.iter().zip(filter.chunks_exact(factor)) {
                for (y, &tap) in block.iter_mut().zip(taps) {
                    *y += sample * tap;
                }
            }
            if x96 {
                // X96 carries no additional bass data (§6.2.4.7).
                // Use dca's quarter-sample phases for the final doubling.
                for (&sample, pair) in block.iter().zip(dst.chunks_exact_mut(2)) {
                    pair[0] = self.previous * 0.75 + sample * 0.25;
                    pair[1] = self.previous * 0.25 + sample * 0.75;
                    self.previous = sample;
                }
            } else {
                dst.copy_from_slice(block);
                self.previous = block[factor - 1];
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    impl Lfe {
        fn decode(
            &mut self,
            r: &mut BitReader<'_>,
            lff: u8,
            subsubframes: usize,
            x96: bool,
            output: &mut [f32],
        ) -> Result<(), CodecError> {
            let mut samples = [0; 16];
            let samples = read(r, lff, subsubframes, &mut samples)?;
            self.synthesize(samples, lff, x96, output)
        }
    }

    #[test]
    fn subframe_impulse_matches_the_reference_and_survives_a_boundary() {
        for (lff, first, peak) in [
            (1, 0.000_313_352_44, 0.404_318_9),
            (2, 0.000_156_676_57, 0.202_159_87),
        ] {
            // Signed 100 and scale index 110, remaining samples zero.
            let mut input = [100, 0, 0, 0, 0];
            let n = 2 * usize::from(lff);
            input[n] = 110;
            let mut lfe = Lfe::default();
            let mut pcm = [0.; 512];
            let mut bits = BitReader::new(&input);
            lfe.decode(&mut bits, lff, 1, false, &mut pcm[..256])
                .unwrap();
            assert_eq!(bits.position(), 8 * (n + 1));
            assert!((pcm[0] - first).abs() < 1e-10);
            assert!((pcm[255] - peak).abs() < 1e-7);
            lfe.decode(&mut BitReader::new(&[0; 5]), lff, 1, false, &mut pcm[256..])
                .unwrap();
            assert!(pcm.iter().eq(pcm.iter().rev()));
            lfe.reset();
            lfe.decode(&mut BitReader::new(&[0; 9]), lff, 2, false, &mut pcm)
                .unwrap();
            assert_eq!(pcm, [0.; 512]);
        }
    }

    #[test]
    fn x96_preserves_phase_history_and_signed_steps() {
        let mut lfe = Lfe::default();
        let mut pcm = [0.; 1024];
        let mut bits = BitReader::new(&[156, 0, 0, 0, 110, 0, 0, 0, 0, 0]);
        lfe.decode(&mut bits, 2, 1, true, &mut pcm[..512]).unwrap();
        lfe.decode(&mut bits, 2, 1, true, &mut pcm[512..]).unwrap();
        assert!((pcm[0] + 0.000_039_169_15).abs() < 1e-10);
        assert!((pcm[1] - pcm[0] * 3.).abs() < 1e-10);
        assert!((pcm[512] + 0.202_159_91).abs() < 1e-7);
        assert_eq!(pcm[512], pcm[513]);
    }

    #[test]
    fn truncated_and_reserved_lfe_fields_cannot_change_history() {
        let mut lfe = Lfe::default();
        let mut pcm = [0.; 256];
        for input in [&[127, 0, 0, 0][..], &[127, 0, 0, 0, 125]] {
            assert!(
                lfe.decode(&mut BitReader::new(input), 2, 1, false, &mut pcm)
                    .is_err()
            );
        }
        for (lff, nssc) in [(0, 1), (3, 1), (2, 0), (2, 5), (2, 2)] {
            assert!(
                lfe.decode(&mut BitReader::new(&[0; 32]), lff, nssc, false, &mut pcm)
                    .is_err()
            );
        }
        lfe.decode(&mut BitReader::new(&[0; 5]), 2, 1, false, &mut pcm)
            .unwrap();
        assert_eq!(pcm, [0.; 256]);
    }
}
