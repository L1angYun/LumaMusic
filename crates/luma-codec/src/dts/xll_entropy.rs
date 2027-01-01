//! DTS-HD MA segment residuals (ETSI TS 102 114 §§8.5.2.2–3 and C.8).
use crate::{CodecError, bitstream::BitReader};
use CodecError::InvalidData;

#[derive(Clone, Copy, Default)]
struct Code {
    rice: bool,
    exception_bits: u32,
    initial: u32,
    body: u32,
}

/// One independent coding state per frequency band of each channel set.
#[derive(Clone, Copy, Default)]
pub(super) struct Entropy {
    channels: usize,
    common: bool,
    codes: [Code; 8],
}

// Zigzag sign mapping, including 0xffffffff -> i32::MIN.
fn signed(word: u32) -> i32 {
    ((word >> 1) as i32) ^ -((word & 1) as i32)
}

fn rice(r: &mut BitReader<'_>, k: u32) -> Result<i32, CodecError> {
    let mut q = 0u32;
    while !r.read_bool()? {
        if q == u32::MAX >> k {
            return Err(InvalidData("XLL Rice residual overflow"));
        }
        q += 1;
    }
    Ok(signed((q << k) | r.read_u32(k)?))
}

impl Code {
    fn parameter(&self, r: &mut BitReader<'_>, width: u32) -> Result<u32, CodecError> {
        let bits = r.read_u32(width)?;
        Ok(bits + u32::from(!self.rice && bits != 0))
    }

    fn decode(
        &self,
        r: &mut BitReader<'_>,
        warmup: usize,
        dst: &mut [i32],
    ) -> Result<(), CodecError> {
        let location_bits = dst.len().ilog2();
        let (seeds, body) = dst.split_at_mut(warmup);
        if !self.rice {
            for (samples, bits) in [(seeds, self.initial), (body, self.body)] {
                if bits == 0 {
                    samples.fill(0);
                } else {
                    for sample in samples {
                        *sample = signed(r.read_u32(bits)?);
                    }
                }
            }
            return Ok(());
        }
        for sample in seeds {
            *sample = rice(r, self.initial)?;
        }
        if self.exception_bits == 0 {
            for sample in body {
                *sample = rice(r, self.body)?;
            }
            return Ok(());
        }

        // Exception indices are relative to the body, even in segment 0.
        // Use the destination itself as a per-segment map until unpacked.
        body.fill(0);
        for _ in 0..r.read_u32(location_bits)? {
            let pos = r.read_u32(location_bits)? as usize;
            let flag = body
                .get_mut(pos)
                .ok_or(InvalidData("XLL hybrid location outside segment"))?;
            if *flag != 0 {
                return Err(InvalidData("duplicate XLL hybrid location"));
            }
            *flag = 1;
        }
        for sample in body {
            *sample = if *sample == 0 {
                rice(r, self.body)?
            } else {
                signed(r.read_u32(self.exception_bits)?)
            };
        }
        Ok(())
    }
}

impl Entropy {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn read(
        &mut self,
        r: &mut BitReader<'_>,
        first: bool,
        width: u32,
        orders: &[u8],
        offset: usize,
        count: usize,
        planes: &mut [Vec<i32>],
    ) -> Result<(), CodecError> {
        // An unsuccessful parse cannot seed a later reuse segment.
        let mut next = std::mem::take(self);
        let channels = planes.len();
        let end = offset
            .checked_add(count)
            .ok_or(InvalidData("XLL offset overflow"))?;
        let highest = orders.iter().copied().max().unwrap_or(0);
        if !(1..=8).contains(&channels)
            || channels != orders.len()
            || !(3..=5).contains(&width)
            || !count.is_power_of_two()
            || count > 512
            || highest > 15
            || usize::from(highest) > count
            || planes.iter().any(|p| end > p.len())
        {
            return Err(InvalidData("invalid XLL segment dimensions"));
        }
        if !first && r.read_bool()? {
            if next.channels != channels {
                return Err(InvalidData("missing XLL coding parameters"));
            }
        } else {
            next.channels = channels;
            next.common = r.read_bool()?;
            let n = if next.common { 1 } else { channels };
            let codes = &mut next.codes[..n];
            // Flags for *all* coding sets precede the parameter arrays.
            for code in &mut *codes {
                code.rice = r.read_bool()?;
                code.exception_bits = if code.rice && !next.common && r.read_bool()? {
                    r.read_u32(width)? + 1
                } else {
                    0
                };
            }
            for code in codes {
                if first {
                    code.initial = code.parameter(r, width)?;
                }
                code.body = code.parameter(r, width)?;
            }
        }
        for (ch, plane) in planes.iter_mut().enumerate() {
            let (code, order) = if next.common {
                (next.codes[0], highest)
            } else {
                (next.codes[ch], orders[ch])
            };
            let warmup = if first { usize::from(order) } else { 0 };
            code.decode(r, warmup, &mut plane[offset..end])?;
        }
        *self = next;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pack(bits: &str) -> Vec<u8> {
        let mut data = Vec::new();
        for (i, x) in bits.bytes().filter(u8::is_ascii_digit).enumerate() {
            if i % 8 == 0 {
                data.push(0);
            }
            data[i / 8] |= (x - b'0') << (7 - i % 8);
        }
        data
    }

    #[test]
    fn shared_linear_uses_highest_predictor_order_only_in_first_segment() {
        // Two initial three-bit values, then two zeros. Segment 1 reuses
        // the zero-width body only. Segment 2 changes to a four-bit body.
        let bits = pack(
            "1 0 0010 0000 111 110 001 000  1  0 1 0 0011
                         0000 0001 0010 0011 1111 1110 1101 1100  101",
        );
        let mut r = BitReader::new(&bits);
        let mut state = Entropy::default();
        let mut planes = vec![vec![999; 12]; 2];
        for i in 0..3 {
            state
                .read(&mut r, i == 0, 4, &[1, 2], i * 4, 4, &mut planes)
                .unwrap();
        }
        assert_eq!(planes[0], [-4, 3, 0, 0, 0, 0, 0, 0, 0, -1, 1, -2]);
        assert_eq!(planes[1], [-1, 0, 0, 0, 0, 0, 0, 0, -8, 7, -7, 6]);
        assert_eq!(r.read_u32(3).unwrap(), 5);
    }

    #[test]
    fn independent_rice_and_linear_with_zero_parameter_warmup() {
        // Rice k=0 then k=2, followed by one channel of 2-bit linear data.
        let data = pack("0 10 0 000 010 000 001 001 1 00 01 01 1 11 00 01 10 11 1011");
        let mut r = BitReader::new(&data);
        let mut channels = vec![vec![99; 4]; 2];
        Entropy::default()
            .read(&mut r, true, 3, &[1, 0], 0, 4, &mut channels)
            .unwrap();
        assert_eq!(channels[0], [1, 0, -3, -2]);
        assert_eq!(channels[1], [0, -1, 1, -2]);
        assert_eq!(r.read_u32(4).unwrap(), 11);
    }

    #[test]
    fn shared_rice_has_no_hybrid_flag_and_truncation_invalidates_reuse() {
        let bytes = pack("1 1 0000 0010 01 1 10 1 01 01 00  1 01 11 1 00 1 10  101");
        let mut planes = vec![vec![0; 4]; 2];
        let mut state = Entropy::default();
        let mut r = BitReader::new(&bytes);
        state
            .read(&mut r, true, 4, &[0, 1], 0, 4, &mut planes)
            .unwrap();
        assert_eq!(planes[0], [-1, 1, -1, 2]);
        assert_eq!(planes[1], [0, -4, 0, 1]);
        assert_eq!(r.read_u32(3).unwrap(), 5);
        for n in 0..bytes.len() - 1 {
            let mut bits = BitReader::new(&bytes[..n]);
            assert!(
                state
                    .read(&mut bits, true, 4, &[0, 1], 0, 4, &mut planes)
                    .is_err()
            );
            assert!(matches!(
                state.read(
                    &mut BitReader::new(&[0xff; 4]),
                    false,
                    4,
                    &[0, 1],
                    0,
                    4,
                    &mut planes
                ),
                Err(CodecError::InvalidData(_))
            ));
        }
    }

    #[test]
    fn hybrid_locations_start_after_predictor_seeds_and_change_on_reuse() {
        // One Rice seed, one four-bit exception at body position 1.
        // Reuse k=0 with a fresh exception map and no more warmup.
        let data = pack(
            "0 11 0011 0001 0000 1 1  01 01 1 1111 01
                         1  10 00 11 1110 1 001 0100  101",
        );
        let mut r = BitReader::new(&data);
        let mut state = Entropy::default();
        let mut planes = vec![vec![9; 8]];
        state
            .read(&mut r, true, 4, &[1], 0, 4, &mut planes)
            .unwrap();
        state
            .read(&mut r, false, 4, &[1], 4, 4, &mut planes)
            .unwrap();
        assert_eq!(planes[0], [-1, 0, -8, -1, 7, 0, 1, 2]);
        assert_eq!(r.read_u32(3).unwrap(), 5);
    }

    #[test]
    fn signed_extremes_and_oversized_rice_quotient() {
        let data = pack(&format!(
            "1 0 00000 11111 {:032b} {:032b}",
            u32::MAX,
            u32::MAX - 1
        ));
        let mut planes = vec![vec![0; 2]];
        let mut state = Entropy::default();
        state
            .read(&mut BitReader::new(&data), true, 5, &[0], 0, 2, &mut planes)
            .unwrap();
        assert_eq!(planes[0], [i32::MIN, i32::MAX]);
        let invalid = pack("1 1 00000 11111 001");
        assert!(matches!(
            state.read(
                &mut BitReader::new(&invalid),
                true,
                5,
                &[0],
                0,
                2,
                &mut planes
            ),
            Err(CodecError::InvalidData(_))
        ));
    }

    #[test]
    fn reject_bad_dimensions_reuse_and_hybrid_map() {
        let mut planes = vec![vec![0; 4]];
        let mut state = Entropy::default();
        assert!(
            state
                .read(
                    &mut BitReader::new(&[0xff]),
                    false,
                    4,
                    &[0],
                    0,
                    4,
                    &mut planes
                )
                .is_err()
        );
        for (off, n, order) in [
            (0, 0, 0),
            (0, 3, 0),
            (0, 4, 5),
            (usize::MAX, 4, 0),
            (1, 4, 0),
        ] {
            assert!(
                state
                    .read(
                        &mut BitReader::new(&[0; 4]),
                        true,
                        4,
                        &[order],
                        off,
                        n,
                        &mut planes
                    )
                    .is_err()
            );
        }
        for bad in ["01 11", "10 00 00"] {
            let bytes = pack(&format!("0 11 0011 0000 0000 1 {bad} 1111111111"));
            assert!(matches!(
                state.read(
                    &mut BitReader::new(&bytes),
                    true,
                    4,
                    &[1],
                    0,
                    4,
                    &mut planes
                ),
                Err(CodecError::InvalidData(_))
            ));
        }
        let unterminated = pack("1 1 0000 0000 000000000000");
        assert!(matches!(
            state.read(
                &mut BitReader::new(&unterminated),
                true,
                4,
                &[0],
                0,
                4,
                &mut planes
            ),
            Err(CodecError::NeedMoreData)
        ));
    }
}
