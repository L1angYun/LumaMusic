//! DTS extended-channel frame and channel-set headers (ETSI TS 102 114 §6.5).
use super::{core_fixed::mul, dmix};
use crate::{CodecError, bitstream::BitReader, crc::crc16_ccitt};

const LFE: u32 = 1 << 5;
const MAX_CHANNELS: usize = 8;

pub(super) struct Xxch<'a> {
    pub(super) core_mask: u32,
    pub(super) extra_mask: u32,
    pub(super) count: usize,
    /// Bounded by the channel set size, positioned at its first SUBS field.
    pub(super) reader: BitReader<'a>,
    /// Absolute bit positions, excluding and including any channel set CRC.
    pub(super) header_end: usize,
    pub(super) audio_start: usize,
    embedded: bool,
    inverse_gain: i32,
    weights: [[i32; MAX_CHANNELS]; MAX_CHANNELS],
}

/// The six-bit XXCH magnitudes address every fourth entry of D.11.
fn coefficient(code: u32) -> Result<i32, CodecError> {
    let magnitude = (code & 63) as usize;
    if magnitude == 0 {
        return Ok(0);
    }
    let q15 = *dmix::GAIN
        .get(magnitude * 4 - 3)
        .ok_or(CodecError::InvalidData("invalid XXCH coefficient"))?;
    Ok(if code & 64 == 0 { -q15 } else { q15 })
}

pub(super) fn parse(data: &[u8], strict_crc: bool) -> Result<Xxch<'_>, CodecError> {
    let mut r = BitReader::new(data);
    if r.read_u32(32)? != 0x4700_4a03 {
        return Err(CodecError::InvalidSync);
    }
    let size = r.read_u32(6)? as usize + 1;
    let set_crc = r.read_bool()?;
    let width = r.read_u32(5)? + 1;
    if width < 7 {
        return Err(CodecError::InvalidData("short XXCH speaker mask"));
    }
    if r.read_u32(2)? != 0 {
        return Err(CodecError::UnsupportedFeature(
            "multiple XXCH channel sets".into(),
        ));
    }
    let set_size = r.read_u32(14)? as usize + 1;
    let core_mask = r.read_u32(width)?;
    if size * 8 < r.position() + 16 {
        return Err(CodecError::InvalidData("short XXCH header"));
    }
    let frame = data
        .get(..size + set_size)
        .ok_or(CodecError::NeedMoreData)?;
    if strict_crc && crc16_ccitt(&frame[4..size]) != 0 {
        return Err(CodecError::ChecksumMismatch);
    }
    // Count all offsets from the same sync word as the frame header.
    let mut reader = BitReader::new(frame);
    reader.skip(size * 8)?;
    let set_header_size = reader.read_u32(7)? as usize + 1;
    if set_header_size >= set_size || set_header_size <= 2 * usize::from(set_crc) {
        return Err(CodecError::InvalidData("invalid XXCH channel set size"));
    }
    let audio_start = (size + set_header_size) * 8;
    let header_end = audio_start - 16 * usize::from(set_crc);
    if strict_crc && set_crc && crc16_ccitt(&frame[size..size + set_header_size]) != 0 {
        return Err(CodecError::ChecksumMismatch);
    }
    let count = reader.read_u32(3)? as usize + 1;
    let extra_mask = reader.read_u32(width - 6)? << 6;
    if core_mask == 0
        || core_mask & extra_mask != 0
        || extra_mask.count_ones() as usize != count
        || (core_mask | extra_mask) >> 28 != 0
    {
        return Err(CodecError::InvalidData("invalid XXCH speaker layout"));
    }
    if core_mask.count_ones() as usize + count > MAX_CHANNELS {
        return Err(CodecError::UnsupportedFeature(
            "XXCH beyond eight channels".into(),
        ));
    }
    let mut x = Xxch {
        core_mask,
        extra_mask,
        count,
        reader,
        header_end,
        audio_start,
        embedded: false,
        inverse_gain: 65536,
        weights: [[0; MAX_CHANNELS]; MAX_CHANNELS],
    };
    if x.reader.read_bool()? {
        x.unpack_matrix(width)?;
    }
    // Even with no ADJ entries each channel needs 45 bits in Table 6-23.
    if x.reader.position() + 45 * count > header_end {
        return Err(CodecError::InvalidData("short XXCH coding header"));
    }
    Ok(x)
}

impl Xxch<'_> {
    fn unpack_matrix(&mut self, width: u32) -> Result<(), CodecError> {
        self.embedded = self.reader.read_bool()?;
        let scale = self.reader.read_u32(6)?;
        if !(11..=61).contains(&scale) {
            return Err(CodecError::InvalidData("invalid XXCH inverse gain"));
        }
        self.inverse_gain = dmix::INV[scale as usize * 4 - 3 - dmix::OFFSET];
        let mut targets = [0u32; MAX_CHANNELS];
        for mask in &mut targets[..self.count] {
            *mask = self.reader.read_u32(width)?;
            if *mask & !self.core_mask != 0 {
                return Err(CodecError::InvalidData("unknown XXCH downmix target"));
            }
        }
        for (source, &mask) in targets[..self.count].iter().enumerate() {
            let mut to = mask;
            while to != 0 {
                // Coefficients arrive in speaker-bit order, whereas the core
                // decoder keeps LFE after all full-bandwidth channels.
                let speaker = 1u32 << to.trailing_zeros();
                let dest = if speaker == LFE {
                    self.core_mask.count_ones() as usize + self.count - 1
                } else {
                    (self.core_mask & !LFE & (speaker - 1)).count_ones() as usize
                };
                self.weights[source][dest] = coefficient(self.reader.read_u32(7)?)?;
                to &= to - 1;
            }
        }
        Ok(())
    }

    /// Fixed Core output rescales the bed and each coefficient before
    /// subtraction. Reversing the two operations changes integer rounding.
    pub(super) fn undo_fixed(&self, pcm: &mut [Vec<i32>]) {
        if !self.embedded {
            return;
        }
        let primary = (self.core_mask & !LFE).count_ones() as usize;
        let total = pcm.len();
        let (core, rest) = pcm.split_at_mut(primary);
        let (extras, lfe) = rest.split_at_mut(self.count);
        for (index, ch) in core
            .iter_mut()
            .enumerate()
            .chain(lfe.iter_mut().map(|ch| (total - 1, ch)))
        {
            for v in &mut *ch {
                *v = mul(*v, self.inverse_gain, 16);
            }
            for (extra, weights) in extras.iter().zip(&self.weights) {
                let gain = mul(weights[index], self.inverse_gain, 16);
                if gain != 0 {
                    for (dst, &src) in ch.iter_mut().zip(extra) {
                        *dst = dst.wrapping_sub(mul(src, gain, 15));
                    }
                }
            }
        }
    }

    /// Restore the unmixed core after synthesis. Planes are ordered core,
    /// extended channels, then optional LFE. Extra channels retain their gain.
    pub(super) fn undo(&self, pcm: &mut [Vec<f32>], samples: usize) -> Result<(), CodecError> {
        if !self.embedded {
            return Ok(());
        }
        let primary = (self.core_mask & !LFE).count_ones() as usize;
        let total = self.core_mask.count_ones() as usize + self.count;
        let pcm = pcm
            .get_mut(..total)
            .ok_or(CodecError::InvalidData("short XXCH output"))?;
        if pcm.iter().any(|channel| channel.len() < samples) {
            return Err(CodecError::InvalidData("short XXCH PCM plane"));
        }
        let (core, rest) = pcm.split_at_mut(primary);
        let (extras, lfe) = rest.split_at_mut(self.count);
        for (index, ch) in core
            .iter_mut()
            .enumerate()
            .chain(lfe.iter_mut().map(|ch| (total - 1, ch)))
        {
            for (extra, weights) in extras.iter().zip(&self.weights) {
                let gain = weights[index] as f32 / 32768.;
                if gain != 0. {
                    for (dst, &src) in ch[..samples].iter_mut().zip(extra) {
                        *dst -= src * gain;
                    }
                }
            }
            for v in &mut ch[..samples] {
                *v *= self.inverse_gain as f32 / 65536.;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Tables 6-21 and 6-23. C/L/R/LFE/Lss/Rss plus two rear speakers,
    // including reserved header bytes and a byte beyond the channel set.
    fn frame(embedded: bool) -> [u8; 39] {
        let mut packet = [0; 39];
        let mut cursor = 0;
        for (v, n) in [
            (0x4700_4a03u32, 32),
            (11, 6),
            (1, 1),
            (10, 5),
            (0, 2),
            (25, 14),
            (0x627, 11),
            (0, 25), // padding and CRC placeholder
            (23, 7),
            (1, 3),
            (6, 5),
            (1, 1),
            (u32::from(embedded), 1),
            (55, 6),
            (0x200, 11),
            (0x400, 11),
            (55, 7),
            (119, 7),
            // SUBS, VQSUB, JOINX, THUFF, SHUFF, BHUFF and SEL.
            (0, 10),
            (33, 10),
            (0, 10),
            (0b101101101101, 12),
            (0xff_ffff, 24),
            (0xff_ffff, 24),
        ] {
            for bit in (0..n).rev() {
                packet[cursor / 8] |= ((v >> bit) as u8 & 1) << (7 - cursor % 8);
                cursor += 1;
            }
        }
        for (begin, end) in [(4, 10), (12, 34)] {
            let crc = crc16_ccitt(&packet[begin..end]);
            packet[end..end + 2].copy_from_slice(&crc.to_be_bytes());
        }
        packet[36..38].copy_from_slice(&[0x4a, 0xbc]);
        packet
    }

    #[test]
    fn xxch_bounds_set_and_skips_reserved_header_bits() {
        let bytes = frame(true);
        let x = parse(&bytes, true).unwrap();
        assert_eq!((x.core_mask, x.extra_mask, x.count), (0x627, 0x180, 2));
        let mut reader = x.reader.clone();
        assert_eq!(reader.position(), 12 * 8 + 59);
        assert_eq!(x.header_end, 34 * 8);
        reader.skip(x.audio_start - reader.position()).unwrap();
        assert_eq!(reader.read_u32(16).unwrap(), 0x4abc);
        assert_eq!(reader.remaining(), 0);
        for end in 0..38 {
            assert!(parse(&bytes[..end], false).is_err(), "length {end}");
        }
    }

    #[test]
    fn xxch_checks_both_crcs_and_channel_layout() {
        for byte in [11, 35] {
            let mut bytes = frame(false);
            bytes[byte] ^= 1;
            assert!(matches!(
                parse(&bytes, true),
                Err(CodecError::ChecksumMismatch)
            ));
            assert!(parse(&bytes, false).is_ok());
        }
        let mut bytes = frame(true);
        bytes[13] ^= 4; // Remove a rear channel from the speaker mask.
        assert!(matches!(
            parse(&bytes, false),
            Err(CodecError::InvalidData(_))
        ));
    }

    #[test]
    fn integer_undo_scales_the_bed_and_rounds_before_subtraction() {
        let mut pcm = vec![vec![65536, -65536]; 8];
        parse(&frame(true), true).unwrap().undo_fixed(&mut pcm);
        for (ch, expect) in [92682, 92682, 92682, 158216, 27148, 65536, 65536, 92682]
            .into_iter()
            .enumerate()
        {
            assert_eq!(pcm[ch], [expect, -expect]);
        }
    }

    #[test]
    fn xxch_undo_respects_sign_and_only_rescales_the_core() {
        let mut pcm = vec![vec![0.25, 0.]; 8];
        let original = pcm.clone();
        parse(&frame(false), true)
            .unwrap()
            .undo(&mut pcm, 2)
            .unwrap();
        assert_eq!(original, pcm);
        let bytes = frame(true);
        let x = parse(&bytes, true).unwrap();
        x.undo(&mut pcm, 2).unwrap();
        let gain = 92682.0 / 65536.0;
        let side = 23170.0 / 32768.0;
        for (ch, expected) in [
            gain,
            gain,
            gain,
            (1. + side) * gain,
            (1. - side) * gain,
            1.,
            1.,
            gain,
        ]
        .iter()
        .enumerate()
        {
            assert!((pcm[ch][0] - expected * 0.25).abs() < 1e-7);
            assert_eq!(pcm[ch][1], 0.);
        }
        assert!(x.undo(&mut pcm, 3).is_err());
    }
}
