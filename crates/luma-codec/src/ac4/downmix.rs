//! Channel-based presentation rendering, TS 103 190-1 §6.2.17, tables 217–218.
//! Input order follows the decoded full-band elements, with optional LFE last.

use crate::{CodecError, bitstream::BitReader};
use std::f32::consts::FRAC_1_SQRT_2;

type Result<T> = std::result::Result<T, CodecError>;

#[derive(Clone, Copy)]
pub(super) struct Mix {
    centre: f32,
    surround: [[f32; 2]; 2],
    lfe: f32,
    ltrt: bool,
    correction: [f32; 2],
}

impl Default for Mix {
    fn default() -> Self {
        // Tables 149/149a and §4.3.12.2.18. LFE starts muted and keeps
        // its last signalled gain until the next update or a splice.
        Self {
            centre: FRAC_1_SQRT_2,
            surround: [[FRAC_1_SQRT_2, 0.], [0., FRAC_1_SQRT_2]],
            lfe: 0.,
            ltrt: false,
            correction: [1.; 2],
        }
    }
}

impl Mix {
    pub(super) fn stereo(&self, channels: &[f32]) -> [f32; 2] {
        let (left, right, centre, ls, rs, lfe) = match *channels {
            [c] => return [FRAC_1_SQRT_2 * c; 2],
            [l, r] => return [l, r],
            [l, r, c] => (l, r, c, 0., 0., 0.),
            [l, r, c, ls, rs] => (l, r, c, ls, rs, 0.),
            [l, r, c, ls, rs, lfe] => (l, r, c, ls, rs, lfe),
            _ => unreachable!("invalid AC-4 output layout"),
        };
        let common = self.centre * centre + self.lfe * lfe;
        let gain = self.correction[usize::from(self.ltrt)];
        let [[ll, lr], [rl, rr]] = self.surround;
        [
            (left + common + ll * ls + lr * rs) * gain,
            (right + common + rl * ls + rr * rs) * gain,
        ]
    }

    // Part 2 §§6.2.2.3 and 6.2.9. The presentation carries its own metadata
    // substream. This decoder selects a single group with one audio substream.
    pub(super) fn read_presentation(
        &mut self,
        data: &[u8],
        channel_mode: u8,
        alternative: bool,
    ) -> Result<()> {
        if channel_mode < 2 || (data.len() < 3 && data.iter().all(|&b| b == 0)) {
            return Ok(());
        }
        let mut b = BitReader::new(data);
        if alternative {
            skip_targets(&mut b)?;
        }
        if b.read_bool()? {
            let bytes = extended(&mut b, 4, 2)?.saturating_add(1);
            b.align()?;
            b.skip(bytes.saturating_mul(8))?;
        }
        b.skip(7)?; // dialnorm
        if b.read_bool()? {
            skip_loudness(&mut b)?;
        }
        let mut drc_bits = b.read_u32(5)? as usize;
        if b.read_bool()? {
            let high = b.variable_bits(3)? as usize;
            drc_bits = drc_bits.saturating_add(high.saturating_mul(32));
        }
        b.skip(drc_bits)?;
        if b.read_bool()? {
            // Associated service: main, centre, front scaling and mono pan.
            for _ in 0..4 {
                skip_optional(&mut b, 8)?;
            }
        }
        // A truncated metadata block must not partially overwrite the matrix.
        let mut next = *self;
        if channel_mode >= 3 && b.read_bool()? {
            let loro = gains(&mut b)?;
            let ltrt = if b.read_bool()? { gains(&mut b)? } else { loro };
            if channel_mode == 4 && b.read_bool()? {
                next.lfe = db(5.5 - b.read_u32(5)? as f32);
            }
            let method = b.read_u32(2)?;
            next.ltrt = method >= 2;
            let (centre, s) = if next.ltrt { ltrt } else { loro };
            next.centre = centre;
            next.surround = match method {
                2 => [[-s, -s], [s, s]],
                3 => {
                    let same = s * db(1.8);
                    let cross = s * db(-3.2);
                    [[-same, -cross], [cross, same]]
                }
                _ => [[s, 0.], [0., s]], // Lo/Ro when no preference is signalled
            };
        }
        for gain in &mut next.correction {
            if b.read_bool()? {
                // §4.3.12.2.11/16: loudness correction is in dB2, 6 dB2 = 2x.
                let code = b.read_u32(5)?;
                *gain = if code == 31 {
                    1.
                } else {
                    ((15. - code as f32) / 12.).exp2()
                };
            }
        }
        *self = next;
        Ok(())
    }
}

fn db(value: f32) -> f32 {
    10f32.powf(value / 20.)
}

// Tables 149 and 149a: quarter-octave amplitude steps, code 7 = mute.
fn gains(b: &mut BitReader<'_>) -> Result<(f32, f32)> {
    let gain = |code| {
        if code == 7 {
            0.
        } else {
            ((2. - code as f32) * 0.25).exp2()
        }
    };
    let centre = b.read_u32(3)?;
    let surround = b.read_u32(3)?;
    if surround < 2 {
        return Err(CodecError::InvalidData("reserved AC-4 surround mix gain"));
    }
    Ok((gain(centre), gain(surround)))
}

fn extended(b: &mut BitReader<'_>, width: u32, extension: u32) -> Result<usize> {
    let value = b.read_u32(width)?;
    if value == (1 << width) - 1 {
        Ok((value as usize).saturating_add(b.variable_bits(extension)? as usize))
    } else {
        Ok(value as usize)
    }
}

fn skip_optional(b: &mut BitReader<'_>, width: usize) -> Result<()> {
    if b.read_bool()? {
        b.skip(width)?;
    }
    Ok(())
}

fn skip_targets(b: &mut BitReader<'_>) -> Result<()> {
    if b.read_bool()? {
        let len = if b.read_bool()? {
            b.read_u32(5)? as usize
        } else {
            32
        };
        b.skip(len * 8)?;
    }
    let targets = extended(b, 2, 2)?.saturating_add(1);
    if targets > b.remaining() / 11 {
        return Err(CodecError::NeedMoreData);
    }
    for _ in 0..targets {
        b.skip(7)?;
        skip_optional(b, 4)?;
        skip_optional(b, 6)?;
        skip_optional(b, 5)?;
        if b.read_bool()? && b.read_bool()? {
            b.variable_bits(2)?;
        }
    }
    Ok(())
}

// Part 2 §6.2.7.3, further_loudness_info(1, 1).
fn skip_loudness(b: &mut BitReader<'_>) -> Result<()> {
    if b.read_u32(2)? == 3 {
        b.skip(4)?;
    }
    if b.read_u32(4)? != 0 {
        skip_optional(b, 3)?;
        b.skip(1)?;
    }
    for width in [11, 14, 11, 11, 11, 11] {
        skip_optional(b, width)?;
    }
    if b.read_bool()? {
        while !b.read_bool()? {}
        b.skip(1)?;
        skip_optional(b, 11)?;
    }
    for width in [13, 11, 11, 8] {
        skip_optional(b, width)?;
    }
    if b.read_bool()? {
        let size = extended(b, 5, 4)?;
        b.skip(size)?;
    }
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;

    fn bits(fields: &str) -> Vec<u8> {
        let mut bytes = Vec::new();
        for (i, bit) in fields.split_whitespace().flat_map(str::bytes).enumerate() {
            assert!(matches!(bit, b'0' | b'1'));
            if i % 8 == 0 {
                bytes.push(0);
            }
            bytes[i / 8] |= (bit - b'0') << (7 - i % 8);
        }
        bytes
    }

    fn near(actual: [f32; 2], expected: [f32; 2]) {
        for (a, e) in actual.into_iter().zip(expected) {
            assert!((a - e).abs() < 1e-6, "{actual:?} != {expected:?}");
        }
    }

    #[test]
    fn default_loro_matrix_routes_only_the_corresponding_surround() {
        let m = Mix::default();
        let k = FRAC_1_SQRT_2;
        let expected = [[1., 0.], [0., 1.], [k, k], [k, 0.], [0., k], [0., 0.]];
        for (ch, response) in expected.into_iter().enumerate() {
            let mut input = [0.; 6];
            input[ch] = 1.;
            near(m.stereo(&input), response);
        }
        near(m.stereo(&[1., 2., 1.]), [1. + k, 2. + k]);
        near(m.stereo(&[1., 2., 1., 1., 0.]), [1. + 2. * k, 2. + k]);
        near(m.stereo(&[1.]), [k, k]);
        near(m.stereo(&[1., 2.]), [1., 2.]);
    }

    const HEADER: &str = "0 1100000 0 00000 0 0";

    #[test]
    fn lfe_and_loudness_correction_survive_missing_metadata() {
        let mut m = Mix::default();
        // 0 dB centre, muted surrounds, -7.5 dB LFE, -6 dB2 Lo/Ro correction.
        let data = bits(&format!("{HEADER} 1 010 111 0 1 01101 01 1 11011 0"));
        m.read_presentation(&data, 4, false).unwrap();
        for missing in [&[][..], &[0], &[0; 3]] {
            m.read_presentation(missing, 4, false).unwrap();
            near(m.stereo(&[1., 2., 1., 1., 1., 0.]), [1., 1.5]);
            near(m.stereo(&[0., 0., 0., 0., 0., 1.]), [0.210_848_26; 2]);
        }
        // Code 31 is explicitly unity, not another -8 dB2 step.
        m.read_presentation(&bits(&format!("{HEADER} 0 1 11111 0")), 4, false)
            .unwrap();
        near(m.stereo(&[1., 2., 1., 1., 1., 0.]), [2., 3.]);
    }

    #[test]
    fn ltrt_uses_signs_and_distinct_same_side_and_cross_gains() {
        let mut m = Mix::default();
        // No LFE flag in 5.0. Explicit Lt/Rt gains override Lo/Ro.
        let data = bits(&format!("{HEADER} 1 100 110 1 111 010 10 0 0"));
        m.read_presentation(&data, 3, false).unwrap();
        near(m.stereo(&[0., 0., 1., 0.5, 0.25]), [-0.75, 0.75]);
        // In the absence of separate Lt/Rt gains, inherit Lo/Ro coefficients.
        let data = bits(&format!("{HEADER} 1 111 010 0 11 0 0"));
        m.read_presentation(&data, 3, false).unwrap();
        near(m.stereo(&[0., 0., 1., 1., 0.]), [-1.230_268_7, 0.691_831]);
        near(m.stereo(&[0., 0., 1., 0., 1.]), [-0.691_831, 1.230_268_7]);
    }

    #[test]
    fn optional_target_loudness_and_drc_are_skipped_before_coefficients() {
        let data = bits(
            "0 00 001 0000 0 0 0 0
             0 1000000 1 00 0000 000000 0 000 0 0 00011 0 101 0
             1 010 110 0 01 0 0",
        );
        let mut m = Mix::default();
        m.read_presentation(&data, 3, true).unwrap();
        near(m.stereo(&[0., 0., 1., 1., 0.]), [1.5, 1.]);
        for n in 1..data.len() {
            assert!(m.read_presentation(&data[..n], 3, true).is_err());
            near(m.stereo(&[0., 0., 1., 1., 0.]), [1.5, 1.]);
        }
        let reserved = bits(&format!("{HEADER} 1 010 001 0 01 0 0"));
        assert!(m.read_presentation(&reserved, 3, false).is_err());
    }
}
