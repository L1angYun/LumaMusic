//! Synthetic Profile 2 MP4. No external encoder or captured packets.
use super::{UDTS, movie};
use crate::{CodecError, CodecKind, DecodeConfig, OutputMode, PcmStream, crc::crc16_ccitt};
use std::{io::Cursor, time::Duration};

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

fn access_unit() -> Vec<u8> {
    // Single 5.1 set with no padding or de-emphasis, 21 active bands.
    // Lengths: 18-byte LFE, 12-byte centre, two one-byte off pairs.
    let mut ace = pack("1 10 1 1 1 0 1 1100 0 10 10 10010 01 0001000 101 101");
    ace.extend(pack(&format!("0 00 000000 111 {}", "00000000".repeat(16))));
    // Full mono, long transform, no LTS or noise. Zero envelope residuals,
    // no temporal splitting, one coded band. Allocation model 1 (basic),
    // slope index 10, no deltas, rank zero with a positive pulse.
    let mut mono = pack(&format!(
        "1 0 0 0 1 001 01 {} 0 00 11110 01 1010 0000",
        "1".repeat(19)
    ));
    mono.resize(12, 0);
    ace.extend(mono);
    ace.extend([0x40, 0x40]);
    let mut frame = 0x40411bf2u32.to_be_bytes().to_vec();
    frame.extend(pack(&format!(
        "001010 1 00 001 10 0 00 0000010 001 {:010b}",
        ace.len()
    )));
    frame.extend(crc16_ccitt(&frame).to_be_bytes());
    frame.extend([0; 2]);
    frame.extend(ace);
    frame
}

fn open(mode: OutputMode, frame: &[u8]) -> PcmStream<Cursor<Vec<u8>>> {
    let mp4 = movie(b"dtsx", b"udts", &UDTS, frame, 1024);
    PcmStream::open(
        Cursor::new(mp4),
        None,
        DecodeConfig {
            output_mode: mode,
            ..Default::default()
        },
    )
    .unwrap()
}

#[test]
fn centre_pulse_in_both_outputs_and_delayed_eof() {
    let packet = access_unit();
    let mut stereo = open(OutputMode::StereoDownmix, &packet);
    assert_eq!(stereo.info().codec, CodecKind::DtsUhd);
    assert_eq!(stereo.total_duration(), Some(Duration::from_millis(256)));
    let mut discrete = open(OutputMode::MultichannelPassthrough, &packet);
    assert_eq!(discrete.info().output_channels, 6);
    let stereo_pcm: Vec<_> = stereo.by_ref().collect();
    let surround: Vec<_> = discrete.by_ref().collect();
    assert!(stereo.take_error().is_none() && discrete.take_error().is_none());
    assert_eq!(stereo_pcm.len(), 12 * 1024 * 2);
    assert_eq!(surround.len(), 12 * 1024 * 6);
    assert!(surround[11 * 1024 * 6..].iter().any(|&x| x.abs() > 1e-5));
    for (two, six) in stereo_pcm.chunks_exact(2).zip(surround.chunks_exact(6)) {
        assert_eq!(two[0], two[1]);
        assert!((two[0] * 3. - six[2]).abs() < 1e-7);
        assert!(six.iter().enumerate().all(|(ch, x)| ch == 2 || *x == 0.));
    }
    for ms in [255, 32, 0, 192, 256] {
        stereo.try_seek(Duration::from_millis(ms)).unwrap();
        let actual: Vec<_> = stereo.by_ref().collect();
        assert!(actual == stereo_pcm[ms as usize * 96..], "seek to {ms} ms");
        assert!(stereo.take_error().is_none());
    }
}

#[test]
fn rejects_unsupported_profiles_and_broken_crc() {
    for (index, mask) in [(0, 4), (5, 1), (6, 0x80)] {
        let mut dsi = UDTS;
        dsi[index] ^= mask;
        let mp4 = movie(b"dtsx", b"udts", &dsi, &access_unit(), 1024);
        assert!(matches!(
            PcmStream::open(Cursor::new(mp4), None, DecodeConfig::default()),
            Err(CodecError::UnsupportedFeature(_))
        ));
    }
    let mut frame = access_unit();
    frame[10] ^= 1;
    let mut s = open(OutputMode::StereoDownmix, &frame);
    assert!(matches!(s.try_next(), Err(CodecError::ChecksumMismatch)));
    assert_eq!(s.next(), None);
}

#[test]
fn relaxed_crc_restarts_at_sync_without_emitting_stale_lookahead() {
    use crate::{container::mp4, dts::DtsUhdDecoder, probe};
    let mut data = movie(b"dtsx", b"udts", &UDTS, &access_unit(), 1024);
    let config = DecodeConfig {
        strict_crc: false,
        ..Default::default()
    };
    let desc = &probe::inspect(&data).unwrap().tracks[0].descriptions[0];
    let decoder = DtsUhdDecoder::new(desc, config).unwrap();
    let mut track = mp4::parse_reader(&mut Cursor::new(&data), None)
        .unwrap()
        .tracks
        .remove(0);
    // Packet 1 corrupts the primed packet 0. Packets 2 and 3 require
    // predictive state, so recovery starts at 4 and includes the final drain.
    data[track.samples[1].range.start + 10] ^= 1;
    for sample in &mut track.samples[2..4] {
        sample.is_keyframe = false;
        data[sample.range.start..][..4].copy_from_slice(&0x71c442e8u32.to_be_bytes());
    }
    let mut s =
        PcmStream::with_decoder(Cursor::new(data), track, Box::new(decoder), config).unwrap();
    assert_eq!(s.by_ref().count(), 8 * 1024 * 2);
    assert!(s.take_error().is_none());
}

#[test]
fn damaged_streams_never_return_partial_non_finite_frames() {
    let original = access_unit();
    // Preserve FTOC and flip each bit of the stream-set header and payload.
    // Some flips remain valid codes, others must end with a decoder error.
    for bit in 13 * 8..original.len() * 8 {
        let mut frame = original.clone();
        frame[bit / 8] ^= 1 << (bit % 8);
        let mut s = open(OutputMode::StereoDownmix, &frame);
        let mut count = 0;
        for x in s.by_ref().take(2048) {
            assert!(x.is_finite() && x.abs() <= 1., "bit {bit}");
            count += 1;
        }
        assert!(
            count == 2048 || (count == 0 && s.take_error().is_some()),
            "bit {bit}"
        );
    }
}
