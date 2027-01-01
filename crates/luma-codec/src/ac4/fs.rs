//! AC-4 access unit and core timing, ETSI TS 103 190-1 tables 83, 84, 87 and 188.

use crate::CodecError;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Timing {
    /// Samples per core frame at the base sampling frequency, before conversion.
    pub(super) base: usize,
    /// Frame alignment at the QMF input: PCM samples and control frames.
    pub(super) d_pcm: usize,
    pub(super) d_ctrl: usize,
    /// External samples per internal sample, in lowest terms.
    pub(super) ratio: (usize, usize),
    /// Combined internal length of the consecutive cores in one access unit.
    packet: usize,
}

impl Timing {
    pub(super) fn new(fri: u8, factor: usize) -> Result<Self, CodecError> {
        // The TOC has already checked fs_index. 44.1 kHz is legal only
        // with index 13, which uses the same timing at both base rates.
        let packet = match fri {
            0 | 1 => 1920,
            2 | 13 => 2048,
            3 | 4 => 1536,
            5 | 6 => 960,
            7 => 1024,
            8 | 9 => 768,
            10 => 512,
            11 | 12 => 384,
            _ => return Err(CodecError::InvalidData("reserved AC-4 frame rate")),
        };
        let ratio = match fri {
            0 | 3 | 5 | 8 | 11 => (1001, 960), // 25/24 times 1001/1000
            2 | 7 | 10 => (15, 16),
            13 => (1, 1),
            _ => (25, 24),
        };
        // A rate multiplier subdivides the access unit. It does not
        // multiply its duration or change the final sampling frequency.
        let base = match (factor, fri) {
            (1, _) | (2, 0..=4 | 7..=9) | (4, 2..=4) => packet / factor,
            _ => return Err(CodecError::InvalidData("invalid AC-4 frame rate factor")),
        };
        let (d_pcm, d_ctrl) = match base {
            2048 => (352, 1),
            1920 => (288, 1),
            1536 => (96, 1),
            1024 => (1056, 2),
            960 => (960, 2),
            768 => (672, 2),
            512 => (1312, 4),
            384 => (864, 4),
            _ => unreachable!(),
        };
        Ok(Self {
            base,
            d_pcm,
            d_ctrl,
            ratio,
            packet,
        })
    }

    pub(super) fn samples(&self, phase: u16) -> usize {
        self.samples_scaled(phase, 1)
    }

    /// Table 47 of Part 2 uses the difference of consecutive cumulative
    /// sample counts. Scale the exact duration before rounding at 96/192 kHz.
    pub(super) fn samples_scaled(&self, phase: u16, mult: usize) -> usize {
        let (num, den) = self.ratio;
        let length = self.packet * mult * num;
        let p = usize::from(phase % 5);
        ((p + 1) * length) / den - (p * length) / den
    }

    /// Part 2 table E.1. At 240 kHz the exact duration fits in an integer.
    /// A 48 kHz index has already rounded the nominal duration once. Validate
    /// that clock first, then round from the original ratio at the output rate.
    pub(super) fn indexed_duration(
        &self,
        phase: u16,
        mult: usize,
        timescale: u32,
        ticks: u32,
    ) -> Result<Option<u32>, CodecError> {
        let (num, den) = self.ratio;
        if (self.packet * num).is_multiple_of(den) {
            return Ok(None);
        }
        let expected = match timescale {
            240_000 => self.packet * num * 5 / den,
            48_000 => self.samples(phase),
            _ => return Ok(None),
        };
        if ticks as usize != expected {
            return Err(CodecError::InvalidData(
                "AC-4 MP4 duration does not match frame rate and sequence phase",
            ));
        }
        Ok(Some(self.samples_scaled(phase, mult) as u32))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frame_lengths_and_delays_cover_all_transport_rates() {
        // TS 103 190-1 tables 83, 84 and 188. The last column is
        // five access units measured after conversion to 48 kHz.
        let rows = [
            (1920, 288, 1, 10010),
            (1920, 288, 1, 10000),
            (2048, 352, 1, 9600),
            (1536, 96, 1, 8008),
            (1536, 96, 1, 8000),
            (960, 960, 2, 5005),
            (960, 960, 2, 5000),
            (1024, 1056, 2, 4800),
            (768, 672, 2, 4004),
            (768, 672, 2, 4000),
            (512, 1312, 4, 2400),
            (384, 864, 4, 2002),
            (384, 864, 4, 2000),
            (2048, 352, 1, 10240),
        ];
        for (fri, (base, pcm, ctrl, total)) in rows.into_iter().enumerate() {
            let t = Timing::new(fri as u8, 1).unwrap();
            assert_eq!((t.base, t.d_pcm, t.d_ctrl), (base, pcm, ctrl));
            for mult in [1, 2, 4] {
                let count = (0..5).map(|p| t.samples_scaled(p, mult)).sum::<usize>();
                assert_eq!(count, total * mult, "index {fri} multiplier {mult}");
            }
        }
        assert!(Timing::new(14, 1).is_err());
        assert!(Timing::new(15, 1).is_err());
    }

    #[test]
    fn multiplier_changes_core_delay_but_keeps_packet_duration() {
        for (packet, factor, core) in [
            (0, 2, 5),
            (1, 2, 6),
            (2, 2, 7),
            (3, 2, 8),
            (4, 2, 9),
            (2, 4, 10),
            (3, 4, 11),
            (4, 4, 12),
            (7, 2, 10),
            (8, 2, 11),
            (9, 2, 12),
        ] {
            let packed = Timing::new(packet, factor).unwrap();
            let single = Timing::new(core, 1).unwrap();
            let transport = Timing::new(packet, 1).unwrap();
            assert_eq!(packed.base, single.base);
            assert_eq!(packed.d_pcm, single.d_pcm);
            assert_eq!(packed.d_ctrl, single.d_ctrl);
            for p in 0..5 {
                assert_eq!(packed.samples(p), transport.samples(p));
            }
        }
        for (fri, factor) in [(0, 4), (2, 0), (3, 3), (5, 2), (7, 4), (10, 2), (13, 2)] {
            assert!(Timing::new(fri, factor).is_err());
        }
    }

    #[test]
    fn fractional_counts_follow_table_47_at_seek_and_rollover() {
        for (fri, expected) in [
            (3, [1601, 1602, 1601, 1602, 1602]),
            (8, [800, 801, 801, 801, 801]),
            (11, [400, 400, 401, 400, 401]),
        ] {
            let t = Timing::new(fri, 1).unwrap();
            for seq in [0, 1, 2, 3, 4, 5, 1019, 1020] {
                assert_eq!(t.samples(seq), expected[usize::from(seq % 5)]);
            }
        }
    }
}
