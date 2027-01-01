use super::{Ac4Decoder, dsi, sync, toc};
use crate::{AudioDecoder, CodecError, DecodeConfig, OutputMode, Packet, PcmBuffer};

// Keep field boundaries visible in the synthetic vectors.
fn bits(fields: &str) -> Vec<u8> {
    let mut data = Vec::new();
    for (i, bit) in fields
        .bytes()
        .filter(|b| !b.is_ascii_whitespace())
        .enumerate()
    {
        if i % 8 == 0 {
            data.push(0);
        }
        assert!(matches!(bit, b'0' | b'1'));
        data[i / 8] |= (bit - b'0') << (7 - i % 8);
    }
    data
}

#[test]
fn sync_sizes_crc_and_multiple_frames() {
    let raw = [0x80, 0x07, 0x60, 0x80, 0x00];
    let mut data = vec![0xac, 0x41, 0x00, 0x05];
    data.extend(raw);
    data.extend([0xcf, 0x8c]);
    assert_eq!(sync::sample_payload(&data).unwrap(), raw);
    for i in 0..data.len() {
        assert!(sync::parse(&data[..i]).is_err());
    }
    data.extend([0xac, 0x40, 0, 5]);
    data.extend(raw);
    assert_eq!(sync::parse(&data).unwrap(), (&raw[..], 11));
    assert_eq!(sync::parse(&data[11..]).unwrap(), (&raw[..], 9));
    assert_eq!(sync::sample_payload(&data).unwrap(), data);
    data[8] ^= 1;
    assert!(matches!(
        sync::parse(&data),
        Err(CodecError::ChecksumMismatch)
    ));
    assert!(matches!(
        sync::sample_payload(&data[..11]),
        Err(CodecError::ChecksumMismatch)
    ));
    let mut extended = vec![0xac, 0x41, 0xff, 0xff, 0, 0, 5];
    extended.extend(raw);
    extended.extend([0xc1, 0x6c]);
    assert_eq!(sync::parse(&extended).unwrap(), (&raw[..], 14));
    assert!(sync::parse(&[0xac, 0x40, 0, 0]).is_err());
    assert!(matches!(
        sync::parse(&[0, 0, 0, 0]),
        Err(CodecError::InvalidSync)
    ));
}

#[test]
fn toc_header_timing_and_extensions() {
    let h = toc::parse_header(&bits("11 001 100 0000000110 1 011 10 1 0011 1 1")).unwrap();
    assert_eq!(h.bitstream_version, 9);
    assert_eq!(h.sequence_counter, 6);
    assert_eq!((h.wait_frames, h.br_code), (3, Some(2)));
    assert_eq!((h.sample_rate, h.duration_samples), (48000, 1602));
    assert!(h.iframe_global && h.single_presentation);
    let h = toc::parse_header(&bits("00 0000000000 0 0 1101 0 0")).unwrap();
    assert_eq!((h.sample_rate, h.duration_samples), (44100, 2048));
    assert!(toc::parse_header(&bits("00 0000000000 0 0 0000 0 0")).is_err());
    assert!(toc::parse_header(&bits("00 0000000000 0 1 1111 0 0")).is_err());
    assert!(toc::parse_header(&[0xff; 64]).is_err());
    for seq in 1021..=1023 {
        let data = bits(&format!("10 {seq:010b} 0 1 1101 1 1"));
        assert!(matches!(
            toc::parse_header(&data),
            Err(CodecError::InvalidData(_))
        ));
    }
}

#[test]
fn fractional_clock_continues_at_splices_and_relocks_to_the_counter() {
    for (rate, expected) in [
        (3, [1601, 1602, 1601, 1602, 1602, 1601, 1601, 1602]),
        (8, [800, 801, 801, 801, 801, 800, 801, 801]),
        (11, [400, 400, 401, 400, 401, 400, 401, 400]),
        (13, [2048; 8]),
    ] {
        let mut clock = toc::Timing::default();
        for (seq, samples) in [0, 1, 2, 3, 0, 0, 7, 0].into_iter().zip(expected) {
            let data = bits(&format!("10 {seq:010b} 0 1 {rate:04b} 1 1"));
            let mut header = toc::parse_header(&data).unwrap();
            clock.update(&mut header);
            assert_eq!(header.duration_samples, samples, "rate {rate}, seq {seq}");
        }
    }
}

#[test]
fn toc_payload_base_and_substream_bounds() {
    let minimal = toc::parse(&[0x80, 0x07, 0x60, 0x80, 0x00]).unwrap();
    assert!(minimal.presentations.is_empty());
    assert_eq!(minimal.substreams.len(), 1);
    assert_eq!(minimal.substreams[0], 4..5);
    let mut data = bits("10 0000000000 0 1 1101 1 0 0 1 00000 0 10 0 0000000001 0 0000000010");
    let offset = data.len() + 1;
    data.extend([0, 1, 2, 3]);
    let toc = toc::parse(&data).unwrap();
    assert_eq!(toc.payload_base, 1);
    assert_eq!(toc.substreams, [offset..offset + 1, offset + 1..offset + 3]);
    for i in 0..data.len() {
        assert!(toc::parse(&data[..i]).is_err(), "prefix {i}");
    }
    assert!(
        toc::parse(&bits(
            "10 0000000000 0 1 1101 1 0 1 1111111111111111111111111111111111111111111111111111111"
        ))
        .is_err()
    );
}

#[test]
fn toc_part1_single_stereo() {
    let mut data = bits(
        "00 0000000000 0 1 1101 1 1 0
                         1 0 000 0 00 000 0 0000
                         10 0 0 0 1 00 0 0
                         01 0",
    );
    data.extend([7, 8, 9]);
    let parsed = toc::parse(&data).unwrap();
    assert_eq!(parsed.presentations[0].version, 0);
    assert_eq!(parsed.groups[0].streams[0].channel_mode, Some(1));
    assert_eq!(&data[parsed.substreams[0].clone()], [7, 8, 9]);
}

#[test]
fn toc_part2_groups_and_ajoc() {
    // Single-group v1 presentation: presentation metadata is substream 1.
    let base = "10 0000000000 0 1 1101 1 1 0 0
                1 10 000 0 00 000 0 0000 0 000 0 0 0 1 01";
    for (group, mode, ajoc) in [
        ("1 0 1 1   1110 0 0 1 00 0", Some(4), false),
        ("1 0 1 0 0 1 1 1 0 0100 1 0 0 1 00 0", None, true),
        ("1 0 1 0 0 0 001 1 0 0 0 1 00 0", None, false),
    ] {
        let mut data = bits(&format!("{base} {group} 10 0 0000000001 0 0000000001"));
        data.extend([1, 2]);
        let parsed = toc::parse(&data).unwrap();
        assert_eq!(parsed.presentations[0].group_indices, [0]);
        assert_eq!(parsed.presentations[0].metadata_index, Some(1));
        assert_eq!(parsed.groups[0].streams[0].channel_mode, mode);
        assert_eq!(parsed.groups[0].streams[0].ajoc, ajoc);
        let stream = &parsed.groups[0].streams[0];
        assert_eq!(stream.index, Some(0));
        if ajoc {
            assert!(stream.static_downmix && stream.lfe);
            assert_eq!(stream.downmix_signals, Some(5));
            assert_eq!(stream.upmix_signals, Some(5));
        }
        data.pop();
        assert!(toc::parse(&data).is_err());
    }
}

#[test]
fn dac4_v1_length_delimits_presentations() {
    let minimal = dsi::parse(&[0x20, 0xba, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]).unwrap();
    assert_eq!(minimal.bitstream_version, 2);
    assert_eq!(minimal.frame_rate_index, 13);
    let mut data = bits(
        "001 0000010 1 1101 000000010 1 0000000000001001 0 01
                         00000000000000111110100000000000
                         11111111111111111111111111111111",
    );
    let mut pres = bits(
        "11111 000 0 00 00 00000 0000000000 0 0 0
                         1 0 0 00000001 00 0 1 1 000100 1 0 0 0 0
                         0 0 0 0",
    );
    pres.push(0x40);
    data.extend([1, pres.len() as u8]);
    data.extend(pres);
    data.extend([9, 255, 0, 0]);
    data.extend([0; 255]);
    let dsi = dsi::parse(&data).unwrap();
    assert_eq!(dsi.program.unwrap().id, 9);
    assert_eq!(dsi.bitrate.unwrap().bits_per_second, 256000);
    assert_eq!(dsi.presentations[0].immersive_audio, Some(true));
    assert!(dsi.presentations[0].ajoc);
    assert_eq!(dsi.presentations[1].version, 9);
    assert_eq!(dsi.presentations[1].bytes, 255);
    for i in 0..data.len() {
        assert!(dsi::parse(&data[..i]).is_err(), "prefix {i}");
    }
    data.push(0);
    assert!(dsi::parse(&data).is_err(), "bytes outside pres_bytes");
    data.pop();
    data[15] = 1;
    assert!(dsi::parse(&data).is_err());
}

#[test]
fn complete_language_tags_have_bounded_lengths() {
    for n in [0, 1, 2, 42, 43, 63] {
        let tag = "01100101".repeat(n);
        let dsi = bits(&format!(
            "000 0000000 1 1101 000000001
             1 00000 00000 000 0 00 00000 0000000000
             00001 00 0 1 001 1 {n:06b} {tag} 0 0"
        ));
        let mut frame = bits(&format!(
            "00 0000000000 0 1 1101 1 1 0
             1 0 000 0 00 000 0 0000
             10 0 0 1 001 1 0 {n:06b} {tag} 1 00 0 0 01 0"
        ));
        frame.push(1);
        let valid = (2..=42).contains(&n);
        assert_eq!(dsi::parse(&dsi).is_ok(), valid, "DSI tag length {n}");
        assert_eq!(toc::parse(&frame).is_ok(), valid, "TOC tag length {n}");
    }
}

#[test]
fn dac4_v0_single_stereo() {
    let data = bits(
        "000 0000000 1 1101 000000001
                     1 00000 00000 000 0 00 00000 0000000000
                     00001 00 0 0 0 0",
    );
    let dsi = dsi::parse(&data).unwrap();
    assert_eq!(dsi.presentations[0].channel_mode, Some(1));
    assert!(dsi.bitrate.is_none());
}

#[test]
fn dsi_distinguishes_main_layout_from_differing_core() {
    for (mode, channels) in [(0, 1), (1, 2), (2, 3), (3, 5), (4, 6), (6, 0)] {
        let mut data = bits(
            "001 0000010 1 1101 000000001 0 10
             00000000000000000000000000000000 11111111111111111111111111111111",
        );
        // E.10: the compressed core mode uses two bits, offset by three.
        let pres = bits(&format!(
            "11111 000 0 00 00 00000 0000000000 1 {mode:05b}
             000000 000000000000000000 1 1 01 0
             1 0 1 00000001 00 0 000000 000000000000000000 0 0 0 0 0"
        ));
        data.extend([1, pres.len() as u8]);
        data.extend(pres);
        let dsi = dsi::parse(&data).unwrap();
        let p = &dsi.presentations[0];
        assert_eq!(p.core_channel_mode, Some(4));
        assert_eq!(p.channel_count().unwrap_or(0), channels);
    }
}

#[test]
fn ims_dsi_and_toc_do_not_report_a_legacy_surround_layout() {
    let mut data = bits(
        "001 0000010 1 1101 000000001 0 10
                         00000000000000000000000000000000
                         11111111111111111111111111111111",
    );
    let mut pres = bits(
        "11111 000 1 00000 00 00 00000 0000000000 1 00001
                         000000 000000000000000001 0 0
                         1 0 1 00000001 00 0 000000 000000000000000001 0
                         1 0 0 0",
    );
    pres.push(0x40);
    data.extend([2, pres.len() as u8]);
    data.extend(pres);
    let dsi = dsi::parse(&data).unwrap();
    let p = &dsi.presentations[0];
    assert_eq!(p.channel_mode, Some(1));
    assert_eq!(p.immersive_audio, Some(true));
    assert!(p.pre_virtualized);
    for (version, expected_mode, lfe) in [("110", 1, false), ("10", 6, true)] {
        let mut frame = bits(&format!(
            "10 0000000000 0 1 1101 1 1 0 0
                    1 {version} 000 0 00 000 0 0000 0 000 0 0 0 1 01
                    1 0 1 1 1111001 0 0 1 00 0
                    10 0 0000000001 0 0000000001"
        ));
        frame.extend([1, 2]);
        let toc = toc::parse(&frame).unwrap();
        let s = &toc.groups[0].streams[0];
        assert_eq!(s.channel_mode, Some(expected_mode));
        assert_eq!(s.lfe, lfe);
        assert_eq!(
            s.ims,
            (version == "110").then_some(toc::ImmersiveStereo::DolbyAtmos)
        );
    }
}

#[test]
fn shared_group_and_substream_references() {
    // Two presentations reference the same group. The metadata packet
    // indices differ, while the audio packet (index 0) is shared.
    let mut data = bits(
        "10 0000000000 0 1 1101 1 0 1 000 0 0
         1 10 000 0 00 000 0 0000 0 000 0 0 0 1 01
         1 10 000 0 00 000 0 0000 0 000 0 0 0 1 10
         1 0 1 1 11111101 1 0 10 0 0 1 00 1 001 1 0 000010 01100101 01101110
         11 0 0000000001 0 0000000001 0 0000000001",
    );
    data.extend([10, 20, 30]);
    let parsed = toc::parse(&data).unwrap();
    assert_eq!(parsed.groups.len(), 1);
    assert_eq!(parsed.presentations.len(), 2);
    assert_eq!(parsed.presentations[1].metadata_index, Some(2));
    assert_eq!(parsed.groups[0].language, b"en");
    assert_eq!(parsed.groups[0].streams[0].channel_mode, Some(12));
    let mut invalid = bits(
        "00 0000000000 0 1 1101 1 1 0
                            1 0 000 0 00 000 0 0000
                            10 0 0 0 1 01 0 0
                            01 0",
    );
    invalid.push(9);
    assert!(toc::parse(&invalid).is_err());
    // A bit flip can still produce a legal alternative TOC. Every accepted
    // substream must remain inside the sample and the ranges cannot overlap.
    for i in 0..data.len() * 8 {
        data[i / 8] ^= 1 << (i % 8);
        if let Ok(toc) = toc::parse(&data) {
            let mut previous = 0;
            for range in toc.substreams {
                assert!(range.start >= previous && data.get(range.clone()).is_some());
                previous = range.end;
            }
        }
        data[i / 8] ^= 1 << (i % 8);
    }
}

// A version-1 presentation with explicit id 2. Audio is substream 0,
// presentation metadata is substream 1. All lengths include the size prefix.
fn one_presentation(group: &str, audio: &[u8]) -> Vec<u8> {
    let size = audio.len() + 2;
    let mut raw = bits(&format!(
        "10 0000000000 0 1 1101 1 1 0 0
         1 10 000 1 100 00 000 0 0000 0 000 0 0 0 1 01
         {group} 10 0 {size:010b} 0 0000000001"
    ));
    raw.extend(((audio.len() as u16) << 1).to_be_bytes());
    raw.extend(audio);
    raw.push(0);
    raw
}

fn unsupported(error: CodecError, id: u16, reason: &str) {
    let CodecError::UnsupportedFeature(detail) = error else {
        panic!("expected unsupported presentation {id} ({reason}), got {error}");
    };
    assert!(detail.contains(&format!("presentation {id}")), "{detail}");
    assert!(detail.contains(reason), "{reason} missing in {detail}");
}

fn reject_presentation(raw: &[u8], config: DecodeConfig, id: u16, reason: &str) {
    // Distinguish a valid but unsupported layout from a broken fixture.
    toc::parse(raw).unwrap();
    let error = Ac4Decoder::from_frame(raw, config)
        .err()
        .expect("accepted unsupported layout");
    unsupported(error, id, reason);
}

fn decode_first(decoder: &mut Ac4Decoder, raw: &[u8]) -> Result<PcmBuffer, CodecError> {
    let mut pcm = PcmBuffer::default();
    decoder.decode_packet(
        &Packet {
            data: raw,
            pts_samples: 0,
            duration_samples: 2048,
            is_keyframe: true,
        },
        &mut pcm,
    )?;
    Ok(pcm)
}

#[test]
fn unsupported_layouts_name_the_presentation_and_feature() {
    for (group, reason) in [
        ("1 0 1 0 0 1 1 1 0 0100 1 0 0 1 00 0", "A-JOC"),
        ("1 0 1 0 0 0 001 1 0 0 0 1 00 0", "object"),
        ("1 0 1 1 1111001 0 0 1 00 0", "7.x"),
        ("1 0 1 1 111111110 0 0 1 00 0", "22.2"),
    ] {
        let raw = one_presentation(group, &[0]);
        reject_presentation(&raw, DecodeConfig::default(), 2, reason);
    }
}

#[test]
fn ssf_binaural_and_missing_selection_are_distinct_failures() {
    // SIMPLE stereo, no MDCT stereo processing, left frontend SSF.
    let raw = one_presentation("1 0 1 1 10 0 0 1 00 0", &bits("00 0 1"));
    let mut decoder = Ac4Decoder::from_frame(&raw, DecodeConfig::default()).unwrap();
    unsupported(decode_first(&mut decoder, &raw).unwrap_err(), 2, "SSF");
    reject_presentation(
        &raw,
        DecodeConfig {
            output_mode: OutputMode::BinauralHeadphone,
            ..DecodeConfig::default()
        },
        2,
        "binaural",
    );
    reject_presentation(
        &raw,
        DecodeConfig {
            preferred_presentation: Some(9),
            ..DecodeConfig::default()
        },
        9,
        "missing",
    );
}

#[test]
fn mixing_rejections_use_the_implicit_presentation_index() {
    // One presentation with two groups, then one group with two streams.
    for description in [
        "0 000 10 000 0 00 000 0 0000 0 0 000 001 0 0 0 1 10
         1 0 1 1 10 0 0 1 00 0
         1 0 1 1 0 0 0 1 01 0",
        "1 10 000 0 00 000 0 0000 0 000 0 0 0 1 10
         1 0 0 00 1 10 0 0 1 00 0 0 0 1 01 0",
    ] {
        let mut raw = bits(&format!(
            "10 0000000000 0 1 1101 1 1 0 0 {description}
             11 0 0000000011 0 0000000011 0 0000000001"
        ));
        raw.extend([0, 2, 0, 0, 2, 0, 0]);
        reject_presentation(&raw, DecodeConfig::default(), 0, "mixing");
    }
}

#[test]
fn default_selects_playable_alternative_but_explicit_ids_do_not_fall_back() {
    // id 3 is A-JOC, id 2 is a regular stereo pair. Separate audio and
    // metadata ranges make decoding the wrong substream observable.
    let mut raw = bits(
        "10 0000000000 0 1 1101 1 0 1 000 0 0
         1 10 000 1 110 00 000 0 0000 0 000 0 0 0 1 10
         1 10 000 1 100 00 000 0 0000 0 001 0 0 0 1 11 000
         1 0 1 0 0 1 1 1 0 0100 1 0 0 1 00 0
         1 0 1 1 10 0 0 1 01 0
         00 000 0 0000000011 0 0000001010 0 0000000001 0 0000000001",
    );
    raw.extend([0, 2, 0, 0, 16]);
    // One HCB 1 line in each channel with a four-step gain difference.
    raw.extend(bits(
        "00 1 1 000001 00
         0001 00000 01111 11001000 0
         0001 00000 01111 11000100 0",
    ));
    raw.extend([0, 0]);

    let parsed = toc::parse(&raw).unwrap();
    assert_eq!(parsed.presentations[0].id, Some(3));
    assert_eq!(parsed.presentations[1].id, Some(2));
    for preferred_presentation in [None, Some(2)] {
        let config = DecodeConfig {
            preferred_presentation,
            ..DecodeConfig::default()
        };
        let mut decoder = Ac4Decoder::from_frame(&raw, config).unwrap();
        let pcm = decode_first(&mut decoder, &raw).unwrap();
        assert_eq!(pcm.channels, 2);
        assert_eq!(pcm.samples.len(), 4096);
        assert!(pcm.samples.iter().any(|x| x.abs() > 1e-6));
        for pair in pcm.samples.chunks_exact(2) {
            assert!((pair[0] - 2. * pair[1]).abs() < 1e-6);
        }
    }
    reject_presentation(
        &raw,
        DecodeConfig {
            preferred_presentation: Some(3),
            ..DecodeConfig::default()
        },
        3,
        "A-JOC",
    );
}

#[test]
fn automatic_selection_checks_the_frontend_and_keeps_implicit_ids_distinct() {
    // Presentation id 1 is SSF. The second presentation has no explicit id,
    // so its ordinal also equals 1. It must remain selectable across packets.
    let make = |second_ssf: bool| {
        let mut raw = bits(
            "10 0000000000 0 1 1101 1 0 1 000 0 0
             1 10 000 1 010 00 000 0 0000 0 000 0 0 0 1 10
             1 10 000 0 00 000 0 0000 0 001 0 0 0 1 11 000
             1 0 1 1 10 0 0 1 00 0
             1 0 1 1 10 0 0 1 01 0
             00 000 0 0000000011 0 0000001010 0 0000000001 0 0000000001",
        );
        raw.extend([0, 2, 0x10, 0, 16]);
        let mut second = bits(
            "00 1 1 000001 00
             0001 00000 01111 11001000 0
             0001 00000 01111 11000100 0",
        );
        if second_ssf {
            second[0] = 0x10;
        }
        raw.extend(second);
        raw.extend([0, 0]);
        raw
    };
    let raw = make(false);
    let mut d = Ac4Decoder::from_frame(&raw, DecodeConfig::default()).unwrap();
    for _ in 0..2 {
        let pcm = decode_first(&mut d, &raw).unwrap();
        assert!(pcm.samples.iter().any(|x| x.abs() > 1e-6));
    }
    let config = DecodeConfig {
        preferred_presentation: Some(1),
        ..Default::default()
    };
    let mut requested = Ac4Decoder::from_frame(&raw, config).unwrap();
    unsupported(decode_first(&mut requested, &raw).unwrap_err(), 1, "SSF");
    let err = Ac4Decoder::from_frame(&make(true), DecodeConfig::default())
        .err()
        .unwrap();
    assert!(err.to_string().contains("multi-presentation mixing"));
    unsupported(err, 1, "SSF");
}

#[test]
fn reserved_toc_fields_are_identified_before_audio_parsing() {
    let raw = one_presentation("1 0 1 1 111111111 000 0 0 1 00 0", &[0]);
    let error = toc::parse(&raw).unwrap_err().to_string();
    assert!(error.contains("presentation 2"), "{error}");
    assert!(
        error.contains("reserved") && error.contains("channel mode"),
        "{error}"
    );
    let raw = bits("10 0000000000 0 1 1110 1 1");
    let error = toc::parse_header(&raw).unwrap_err().to_string();
    assert!(
        error.contains("reserved") && error.contains("frame rate"),
        "{error}"
    );
}
