//! ACE frame and stream-set headers, TS 103 491 §§9.3–9.6.
//! Only the complete 5.1 stream set carried by Profile 2 is decoded.
use super::{ace_bits::Bits, uhd};
use crate::CodecError::{self, InvalidData, InvalidSync, NeedMoreData, UnsupportedFeature};

type Result<T> = std::result::Result<T, CodecError>;

#[derive(Clone, Copy)]
struct Setup {
    id: usize,
    deemphasis: bool,
    bandwidth: [usize; 3],
}

#[derive(Default)]
pub(super) struct Parser {
    navigation: Option<uhd::State>,
    setup: Option<Setup>,
}

pub(super) struct Frame<'a> {
    pub(super) sync: bool,
    pub(super) deemphasis: bool,
    /// Two-bit bandwidth modes for mono, first pair and second pair.
    pub(super) bandwidth: [usize; 3],
    /// Independent byte-aligned streams in LFE, mono, stereo, stereo order.
    pub(super) payload: [&'a [u8]; 4],
}

impl Parser {
    pub(super) fn parse<'a>(&mut self, data: &'a [u8]) -> Result<Frame<'a>> {
        // Commit neither navigation nor predictive setup on a malformed header.
        let mut navigation = self.navigation.clone();
        let (sync, chunk) = uhd::ace_chunk(data, &mut navigation)?;
        let mut bits = Bits::new(chunk);
        if bits.flag()? != sync {
            return Err(InvalidSync);
        }
        // Table 9-8 consumes only is_sync. The reserved bit mentioned in
        // the surrounding prose is absent in this Profile 2 bitstream.
        let deemphasis = if sync {
            let enabled = !bits.flag()?;
            if !enabled && bits.flag()? {
                return Err(InvalidData("reserved ACE deemphasis code"));
            }
            let frame_duration = bits.unary(2)?;
            let sampling_rate = bits.unary(2)?;
            if frame_duration != 0 {
                return Err(UnsupportedFeature(
                    "ACE frame duration other than 1024 samples".into(),
                ));
            }
            if sampling_rate != 0 {
                return Err(UnsupportedFeature(
                    "ACE sampling rate other than 48 kHz (44.1 kHz is Profile 3)".into(),
                ));
            }
            enabled
        } else {
            self.setup.ok_or(InvalidSync)?.deemphasis
        };

        // This syntax uses primary/escape VLCs for the set count and ID,
        // not the composition's FrameTable from Table 8-16.
        if bits.vlc(&[0, 4, 10], &[26, 42])? != 0 {
            return Err(UnsupportedFeature("multiple ACE stream sets".into()));
        }
        let padded = bits.flag()?;
        let id = bits.vlc(&[0, 2, 4], &[8, 16])?;
        let bandwidth = if sync {
            if bits.limits(&[1, 1, 2, 2, 2, 4, 4, 16])? != 2 {
                return Err(UnsupportedFeature("ACE stream set other than 5.1".into()));
            }
            let per_stream = bits.flag()?;
            let mono = bits.uint(2)?;
            let pair = bits.uint(2)?;
            [mono, pair, if per_stream { bits.uint(2)? } else { pair }]
        } else {
            self.setup
                .filter(|s| s.id == id)
                .ok_or(InvalidSync)?
                .bandwidth
        };

        let mut sizes = [0; 4];
        sizes[0] = lfe_size(&mut bits)?;
        for size in &mut sizes[1..] {
            *size = bits.vlc(&[2, 7, 9, 13], &[24, 32])?;
        }
        bits.align()?;
        let mut tail = &chunk[bits.position() / 8..];
        let mut payload = [&[][..]; 4];
        for (stream, size) in payload.iter_mut().zip(sizes) {
            if size == 0 {
                return Err(InvalidData("empty ACE stream"));
            }
            (*stream, tail) = tail.split_at_checked(size).ok_or(NeedMoreData)?;
        }
        // Table 9-5's length field occurs at the start of the trailing
        // padding here, and counts its own bytes. Do not skip it before LFE.
        if padded {
            let padding = Bits::new(tail).vlc(&[7, 31], &[])?;
            if padding != tail.len() {
                return Err(InvalidData("ACE padding length mismatch"));
            }
        } else if !tail.is_empty() {
            return Err(InvalidData("unexpected ACE trailing bytes"));
        }
        self.setup = Some(Setup {
            id,
            deemphasis,
            bandwidth,
        });
        self.navigation = navigation;
        Ok(Frame {
            sync,
            deemphasis,
            bandwidth,
            payload,
        })
    }
}

// Table 8-17. The 10-bit representation follows the 24 short codes,
// giving values 24..=279; the last of those introduces a 22-bit escape.
fn lfe_size(bits: &mut Bits<'_>) -> Result<usize> {
    let prefix = bits.uint(5)?;
    if prefix < 24 {
        return Ok(prefix);
    }
    let size = 24 + ((prefix - 24) << 5) + bits.uint(5)?;
    Ok(if size == 279 {
        size + bits.uint(22)?
    } else {
        size
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::crc::crc16_ccitt;

    fn pack(fields: &str) -> Vec<u8> {
        let mut s = fields.split_whitespace().collect::<String>();
        while !s.len().is_multiple_of(8) {
            s.push('0');
        }
        (0..s.len())
            .step_by(8)
            .map(|i| u8::from_str_radix(&s[i..i + 8], 2).unwrap())
            .collect()
    }

    fn packet(sync: bool, ace: &[u8]) -> Vec<u8> {
        let mut data = if sync {
            let mut bytes = 0x40411bf2u32.to_be_bytes().to_vec();
            bytes.extend(pack(&format!(
                "001010 1 00 001 10 0 00 0000010 001 {:010b}",
                ace.len()
            )));
            bytes.extend(crc16_ccitt(&bytes).to_be_bytes());
            bytes.extend([0xa5, 0xa5]); // arbitrary two-byte metadata, not audio
            bytes
        } else {
            let mut bytes = 0x71c442e8u32.to_be_bytes().to_vec();
            bytes.extend(pack(&format!("000101 {:010b}", ace.len())));
            bytes
        };
        data.extend(ace);
        data
    }

    fn start() -> Vec<u8> {
        // Sync, no deemphasis, 1024/48 kHz, one set, padding, ID 0,
        // 5.1, independent bandwidths. Payload sizes 1, 2, 3 and 4.
        let mut ace = pack("1 10 1 1 1 1 1 1100 1 00 01 11 00001 110 111 01 0000000");
        ace.extend([1, 2, 2, 3, 3, 3, 4, 4, 4, 4, 0x82, 0]);
        packet(true, &ace)
    }

    #[test]
    fn slices_skip_metadata_and_preserve_prediction_only_after_success() {
        let mut parser = Parser::default();
        let mut next = pack("0 1 0 1 00001 101 101 101");
        next.extend([10, 20, 30, 40]);
        let next = packet(false, &next);
        assert!(matches!(parser.parse(&next), Err(InvalidSync)));
        let first = start();
        let f = parser.parse(&first).unwrap();
        assert!(f.sync && !f.deemphasis);
        assert_eq!(f.bandwidth, [0, 1, 3]);
        for (i, slice) in f.payload.iter().enumerate() {
            assert_eq!(*slice, vec![i as u8 + 1; i + 1]);
        }
        let mut bad = first.clone();
        let n = bad.len();
        bad[n - 2] = 0x83;
        assert!(matches!(parser.parse(&bad), Err(InvalidData(_))));
        let f = parser.parse(&next).unwrap();
        assert!(!f.sync && !f.deemphasis);
        assert_eq!(f.bandwidth, [0, 1, 3]);
        assert_eq!(f.payload.map(|s| s[0]), [10, 20, 30, 40]);
    }

    #[test]
    fn rejects_truncated_mismatched_and_corrupt_frames() {
        let mut parser = Parser::default();
        let mut data = start();
        for end in 0..data.len() {
            assert!(parser.parse(&data[..end]).is_err());
        }
        data[13] ^= 0x80;
        assert!(matches!(parser.parse(&data), Err(InvalidSync)));
        data[10] ^= 1;
        assert!(matches!(
            parser.parse(&data),
            Err(CodecError::ChecksumMismatch)
        ));
    }

    #[test]
    fn lfe_escape_sizes_follow_short_codes() {
        for (code, expected) in [
            ("10111", 23),
            ("11000 00000", 24),
            ("11111 11110", 278),
            ("11111 11111 0000000000000000000101", 284),
        ] {
            assert_eq!(lfe_size(&mut Bits::new(&pack(code))).unwrap(), expected);
        }
    }

    fn rates(frame_duration: &str, sampling_rate: &str) -> Vec<u8> {
        let mut ace = pack(&format!(
            "1 10 {frame_duration} {sampling_rate} 1 1 1 1100 1 00 01 11 00001 110 111 01 0000000"
        ));
        ace.extend([1, 2, 2, 3, 3, 3, 4, 4, 4, 4, 0x82, 0]);
        packet(true, &ace)
    }

    #[test]
    fn ace_rejects_other_frame_durations_and_sampling_rates_separately() {
        // frame_duration_index 1 is a single zero bit; sampling_rate_index
        // 0 is the terminating one bit.
        let err = match Parser::default().parse(&rates("0", "1")) {
            Ok(_) => panic!("non-1024 frame duration was accepted"),
            Err(err) => err,
        };
        assert!(
            matches!(&err, UnsupportedFeature(message) if message.contains("frame duration")),
            "unexpected error: {err}"
        );
        let err = match Parser::default().parse(&rates("1", "0")) {
            Ok(_) => panic!("44.1 kHz sampling rate was accepted"),
            Err(err) => err,
        };
        assert!(
            matches!(&err, UnsupportedFeature(message)
                if message.contains("sampling rate") && message.contains("44.1")),
            "unexpected error: {err}"
        );
        // The unmodified 1024/48 kHz frame still parses.
        let data = start();
        let frame = Parser::default().parse(&data).unwrap();
        assert!(frame.sync && !frame.deemphasis);
    }
}
