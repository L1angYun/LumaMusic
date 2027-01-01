//! XLL Tables 8-2 and 8-4. Two mono sets, in R/L order, share a stereo asset.
use super::{
    DtsXllDecoder,
    xll_tests::{header, pack, protected_data},
};
use crate::{
    AudioDecoder, CodecError, DecodeConfig, OutputMode, Packet, PcmBuffer, crc::crc16_ccitt,
};

const NAVI_BITS: u32 = 11;
const NAVI_START: usize = 40 + 16 + 2 * 16;

fn segment(band: usize, seg: usize, set: usize, crc: u32) -> Vec<u8> {
    // The second segment reuses its own set's parameters. The two code
    // lengths deliberately differ so a transposed NAVI walk cannot pass.
    let width = 8 + set as u32;
    let mut fields = if seg == 0 {
        vec![(1, 1), (0, 1), (0, 5), (width - 1, 5)]
    } else {
        vec![(1, 1)]
    };
    let impulse: i32 = [[121, -63], [43, -112]][band][set];
    let x = if seg == 0 { impulse } else { -impulse };
    fields.push((((x << 1) ^ (x >> 31)) as u32, width));
    fields.extend([(0, width); 511]);
    if band == 1 && seg == 0 {
        // §8.5.2.4 puts history *after* entropy codes, signed, not zigzag.
        fields.push((7, 5));
        for h in [-99_i32, 56, 27, -111, 104, -7, 43] {
            let h = if set == 0 { h } else { -h };
            fields.push((h as u32 & 255, 8));
        }
    }
    let mut section = pack(&fields);
    if band == 1 && set == 1 {
        // Only L has an extension-band LSB section. One CRC covers the
        // entire extension band, including both MSBs and LSBs.
        let start = section.len();
        section.resize(start + 128, 0);
        section[start] = (2 + seg as u8) << 6;
    }
    if band == 0 || crc == 3 {
        section.extend(crc16_ccitt(&section).to_be_bytes());
    }
    section
}

fn multiband(crc: u32, four_bands: bool) -> (Vec<u8>, Vec<usize>) {
    let mut nav = Vec::new();
    let mut payload = Vec::new();
    let mut ends = Vec::new();
    for band in 0..2 {
        for seg in 0..2 {
            for set in 0..2 {
                let data = segment(band, seg, set, crc);
                nav.push((data.len() as u32 - 1, NAVI_BITS));
                payload.extend(data);
                ends.push(payload.len());
            }
        }
    }
    let navi = protected_data(&nav);
    let size = (16 + 2 * 16 + navi.len() + payload.len()).next_multiple_of(4) as u32;
    let mut bytes = header(
        &[
            (0x6458_2025, 32),
            (0, 11),
            (39, 8),
            (40 + size - 1, 16),
            (1, 1),
            (2, 2),
            (0, 10),
            (1, 1),
            (1, 8),
            (0, 1),
            (size - 1, 16),
            (19, 9),
            (0, 6),
            (15, 5),
            (14, 4),
            (1, 8), // stereo 16-bit, 192 kHz
            (0b1110, 4),
            (2, 12),
            (0, 5),
            (1, 2),
            (size - 1, 16),
            (1, 1),
            (1, 4),
            (0, 25),
        ],
        40,
        5,
    );
    bytes.extend(header(
        &[
            (0x41a2_9547, 32),
            (0, 4),
            (15, 8),
            (15, 5),
            (size - 1, 16),
            (1, 4),
            (1, 4),
            (9, 4), // two sets, two segments, 512 samples per band
            (NAVI_BITS - 1, 5),
            (crc, 2),
            (1, 1),
            (15, 5),
            (0, 4),
        ],
        16,
        4,
    ));
    for set in 0..2 {
        let mut fields = vec![
            (15, 10),
            (0, 4),
            (1, 1),
            (15, 5),
            (15, 5),
            (14, 4),
            (0, 4),
            (u32::from(set == 0), 1),
            (0b011, 3),
            (4 >> set, 16),
            (u32::from(four_bands), 1),
            (0, 7),
            (0, NAVI_BITS + 8), // band 0, no prediction or LSB bytes
            (0, 7),             // band 1, no prediction
        ];
        if set == 0 {
            fields.extend([(0, 1), (1, 1), (2, 4)]); // adjust without a split
        } else {
            fields.extend([(1, 1), (128, NAVI_BITS), (2, 4), (1, 1), (1, 4)]);
        }
        bytes.extend(header(&fields, 16, 0));
    }
    assert_eq!(bytes.len(), NAVI_START);
    bytes.extend(navi);
    for end in &mut ends {
        *end += bytes.len();
    }
    bytes.extend(payload);
    bytes.resize(40 + size as usize, 0);
    (bytes, ends)
}

fn packet(data: &[u8]) -> Packet<'_> {
    Packet {
        data,
        pts_samples: 0,
        duration_samples: 2048,
        is_keyframe: true,
    }
}

fn native(strict_crc: bool) -> DecodeConfig {
    DecodeConfig {
        output_mode: OutputMode::MultichannelPassthrough,
        strict_crc,
        ..DecodeConfig::default()
    }
}

#[test]
fn two_sets_interleave_by_segment_before_frequency_band_synthesis() {
    // FFmpeg N-125628-ga5e6c0175a, -cpuflags 0 -c:a dca -f s32le.
    // Both impulses have 16 nonzero L/R pairs. Only the first uses history.
    let mut reference = vec![0_i32; 4096];
    reference[..32].copy_from_slice(&[
        72, -88, 137, -60, -300, 162, 100, -5, 99, -79, 7, -55, -20, 8, -25, 45, -27, 45, -20, 13,
        -2, -24, -14, 9, -58, 99, -68, 124, -35, 67, -8, 15,
    ]);
    reference[2048..2080].copy_from_slice(&[
        27, -10, -127, 47, 227, -85, -157, 61, -33, 10, 87, -36, 8, 5, -46, 23, 1, -17, 22, -14,
        -17, 41, -15, 20, 41, -82, 64, -121, 35, -67, 8, -15,
    ]);
    for crc in [2, 3] {
        let (data, _) = multiband(crc, false);
        let mut decoder = DtsXllDecoder::new(&data, native(true)).unwrap();
        assert_eq!(decoder.sample_rate(), 192_000);
        assert_eq!(decoder.frame_samples(), 2048);
        assert_eq!(decoder.source_channels(), 2);
        let mut pcm = Vec::new();
        decoder.decode_i32(&packet(&data), &mut pcm).unwrap();
        assert_eq!(pcm.len(), reference.len());
        // A repeated frame must use its own transmitted decimator history.
        let mut floats = PcmBuffer::default();
        decoder.decode_packet(&packet(&data), &mut floats).unwrap();
        assert_eq!(floats.samples.len(), reference.len());
        for (i, (&value, &expected)) in pcm.iter().zip(&reference).enumerate() {
            assert_eq!(value, expected << 16, "CRC mode {crc}, s32 sample {i}");
            assert_eq!(
                floats.samples[i],
                expected as f32 / 32768.,
                "CRC mode {crc}, f32 sample {i}"
            );
        }
    }
}

#[test]
fn crc_covers_navi_and_the_complete_extension_band() {
    let (data, ends) = multiband(3, false);
    let mut strict = DtsXllDecoder::new(&data, native(true)).unwrap();
    let mut relaxed = DtsXllDecoder::new(&data, native(false)).unwrap();
    let mut expected = Vec::new();
    strict.decode_i32(&packet(&data), &mut expected).unwrap();
    // The NAVI table contains eight 11-bit entries plus its CRC.
    for end in [NAVI_START + 13, ends[4], ends[5], ends[6], ends[7]] {
        let mut bad = data.clone();
        bad[end - 1] ^= 1;
        let mut pcm = Vec::new();
        assert!(
            matches!(
                strict.decode_i32(&packet(&bad), &mut pcm),
                Err(CodecError::ChecksumMismatch)
            ),
            "CRC ending at byte {end}"
        );
        assert!(pcm.is_empty());
        relaxed.decode_i32(&packet(&bad), &mut pcm).unwrap();
        assert_eq!(pcm, expected);
    }
    // L's MSBs and LSBs share a single CRC even when a split is present.
    for byte in [ends[4] + 8, ends[5] - 3] {
        let mut bad = data.clone();
        bad[byte] ^= 1;
        assert!(matches!(
            strict.decode_i32(&packet(&bad), &mut Vec::new()),
            Err(CodecError::ChecksumMismatch)
        ));
    }
}

#[test]
fn four_band_flag_does_not_decode_as_two_bands() {
    let (data, _) = multiband(3, true);
    assert!(matches!(
        DtsXllDecoder::new(&data, native(true)),
        Err(CodecError::UnsupportedFeature(_))
    ));
}
