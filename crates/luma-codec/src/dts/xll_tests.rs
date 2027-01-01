//! In-memory ExSS with a single 48 kHz stereo XLL asset (TS 102 114 §§7–8).
use super::DtsXllDecoder;
use crate::{
    AudioDecoder, CodecError, CodecKind, DecodeConfig, Packet, PcmBuffer, crc::crc16_ccitt,
};

const EXSS: usize = 40;
const COMMON: usize = 16;
const SET: usize = 16;
const NAVI: usize = 6;
const PAYLOAD: usize = EXSS + COMMON + SET + NAVI;

pub(super) fn pack(fields: &[(u32, u32)]) -> Vec<u8> {
    let mut bytes = Vec::new();
    let mut pos = 0;
    for &(value, width) in fields {
        assert!(width == 32 || value < (1 << width));
        for bit in (0..width).rev() {
            if pos % 8 == 0 {
                bytes.push(0);
            }
            bytes[pos / 8] |= ((value >> bit) as u8 & 1) << (7 - pos % 8);
            pos += 1;
        }
    }
    bytes
}

pub(super) fn seal(block: &mut [u8]) {
    let (data, crc) = block.split_at_mut(block.len() - 2);
    crc.copy_from_slice(&crc16_ccitt(data).to_be_bytes());
}

pub(super) fn header(fields: &[(u32, u32)], size: usize, skip: usize) -> Vec<u8> {
    let mut block = pack(fields);
    assert!(block.len() <= size - 2);
    block.resize(size, 0);
    seal(&mut block[skip..]);
    block
}

pub(super) fn protected_data(fields: &[(u32, u32)]) -> Vec<u8> {
    let mut data = pack(fields);
    data.extend(crc16_ccitt(&data).to_be_bytes());
    data
}

fn stereo(bits: u32, low: u32, pcm: &[i32; 1024]) -> Vec<u8> {
    let width = if bits == 16 { 4 } else { 5 };
    let body = if pcm == &[0; 1024] { 0 } else { bits - low - 1 };
    let mut nav = Vec::new();
    let mut payload = Vec::new();
    for (i, segment) in pcm.chunks_exact(512).enumerate() {
        // Common linear allocation, reused by the second 256-sample segment.
        let mut msb = if i == 0 {
            vec![(1, 1), (0, 1), (0, width), (body, width)]
        } else {
            vec![(1, 1)]
        };
        let mut lsb = Vec::new();
        for ch in 0..2 {
            for &sample in segment[ch..].iter().step_by(2) {
                if body != 0 {
                    let x = sample >> low;
                    msb.push((((x << 1) ^ (x >> 31)) as u32, body + 1));
                }
                if low > 0 {
                    lsb.push((sample as u32 & ((1 << low) - 1), low));
                }
            }
        }
        let start = payload.len();
        payload.extend(protected_data(&msb));
        if low > 0 {
            payload.extend(protected_data(&lsb));
        }
        nav.push(((payload.len() - start - 1) as u32, 16));
    }

    let mut set = vec![
        (SET as u32 - 1, 10),
        (1, 4),
        (3, 2), // Both channels contain direct samples.
        (bits - 1, 5),
        (bits - 1, 5),
        (12, 4),
        (0, 4),
        (0b1011, 4), // Primary, no downmix, hierarchical, speaker mask.
        (6, 16),
        (0, 13), // No decorrelation or prediction.
    ];
    if low > 0 {
        set.extend([(64 * low, 16), (low, 4), (low, 4), (0, 8)]);
    }
    let size = (COMMON + SET + NAVI + payload.len()).next_multiple_of(4) as u32;
    let mut frame = header(
        &[
            (0x6458_2025, 32),
            (0, 11),
            (EXSS as u32 - 1, 8),
            (EXSS as u32 + size - 1, 16),
            (1, 1),
            (2, 2), // 48 kHz reference clock, 512 samples.
            (0, 10),
            (1, 1),
            (1, 8),
            (0, 1),
            (size - 1, 16),
            (19, 9), // One 20-byte asset descriptor.
            (0, 6),
            (bits - 1, 5),
            (12, 4),
            (1, 8),
            (0b1110, 4),
            (2, 12), // ExSS L/R speaker pair.
            (0, 5),
            (1, 2), // XLL only, sync at byte zero.
            (size - 1, 16),
            (1, 1),
            (1, 4),
            (0, 25),
        ],
        EXSS,
        5,
    );
    frame.extend(header(
        &[
            (0x41a2_9547, 32),
            (0, 4),
            (COMMON as u32 - 1, 8),
            (15, 5),
            (size - 1, 16),
            (0, 4),
            (1, 4),
            (8, 4),
            (15, 5),
            (if low == 0 { 1 } else { 2 }, 2), // CRC per transmitted part.
            (u32::from(low > 0), 1),
            (15, 5),
            (0, 4), // Variable split point if LSBs are present.
        ],
        COMMON,
        4,
    ));
    frame.extend(header(&set, SET, 0));
    frame.extend(header(&nav, NAVI, 0));
    frame.extend(payload);
    frame.resize(EXSS + size as usize, 0);
    frame
}

fn packet(data: &[u8]) -> Packet<'_> {
    Packet {
        data,
        pts_samples: 0,
        duration_samples: 512,
        is_keyframe: true,
    }
}

fn signal(bits: u32) -> [i32; 1024] {
    let full = 1 << (bits - 1);
    let samples = [-full, full - 1, -1, 0, 1, -15, 7, 256, -257];
    std::array::from_fn(|i| samples[i % samples.len()])
}

#[test]
fn stereo_reconstructs_full_scale_and_split_lsbs_in_both_pcm_formats() {
    for (bits, low) in [(16, 0), (24, 0), (16, 2), (24, 5)] {
        let source = signal(bits);
        let bytes = stereo(bits, low, &source);
        let mut decoder = DtsXllDecoder::new(&bytes, DecodeConfig::default()).unwrap();
        assert_eq!(decoder.codec(), CodecKind::DtsLossless);
        assert_eq!(decoder.frame_samples(), 512);
        assert_eq!(decoder.source_channels(), 2);
        let mut integers = vec![123];
        decoder.decode_i32(&packet(&bytes), &mut integers).unwrap();
        assert_eq!(integers[0], 123);
        assert_eq!(&integers[1..], &source.map(|x| x << (32 - bits)));
        let mut pcm = PcmBuffer::default();
        decoder.decode_packet(&packet(&bytes), &mut pcm).unwrap();
        assert_eq!((pcm.sample_rate, pcm.channels), (48_000, 2));
        assert_eq!(
            pcm.samples,
            source.map(|x| x as f32 / (1 << (bits - 1)) as f32)
        );
    }
}

#[test]
fn zero_allocation_clears_previous_samples_in_both_segments() {
    let audio = stereo(16, 0, &signal(16));
    let silence = stereo(16, 0, &[0; 1024]);
    let mut decoder = DtsXllDecoder::new(&audio, DecodeConfig::default()).unwrap();
    let mut samples = Vec::new();
    decoder.decode_i32(&packet(&audio), &mut samples).unwrap();
    decoder.decode_i32(&packet(&silence), &mut samples).unwrap();
    assert_eq!(&samples[1024..], &[0; 1024]);
}

#[test]
fn crc_policy_covers_exss_common_set_navi_msb_and_lsb() {
    let bytes = stereo(16, 2, &signal(16));
    let mut strict = DtsXllDecoder::new(&bytes, DecodeConfig::default()).unwrap();
    let mut relaxed = DtsXllDecoder::new(
        &bytes,
        DecodeConfig {
            strict_crc: false,
            ..DecodeConfig::default()
        },
    )
    .unwrap();
    let msb_end = PAYLOAD + 2 + 512 * 14 / 8 + 2;
    let lsb_end = msb_end + 512 * 2 / 8 + 2;
    for end in [
        EXSS,
        EXSS + COMMON,
        PAYLOAD - NAVI,
        PAYLOAD,
        msb_end,
        lsb_end,
    ] {
        let mut bad = bytes.clone();
        bad[end - 1] ^= 1;
        let mut dst = Vec::new();
        assert!(
            matches!(
                strict.decode_i32(&packet(&bad), &mut dst),
                Err(CodecError::ChecksumMismatch)
            ),
            "CRC ending at byte {end}"
        );
        assert!(dst.is_empty());
        relaxed.decode_i32(&packet(&bad), &mut dst).unwrap();
        assert_eq!(dst, signal(16).map(|s| s << 16));
    }
}

#[test]
fn residual_channels_are_never_emitted_as_standalone_pcm() {
    let mut bytes = stereo(16, 0, &signal(16));
    let mut decoder = DtsXllDecoder::new(&bytes, DecodeConfig::default()).unwrap();
    let set = &mut bytes[EXSS + COMMON..PAYLOAD - NAVI];
    set[1] &= !1; // Bit 0 is the first speaker, L.
    seal(set);
    assert!(matches!(
        DtsXllDecoder::new(&bytes, DecodeConfig::default()),
        Err(CodecError::UnsupportedFeature(_))
    ));
    let mut pcm = PcmBuffer::default();
    assert!(decoder.decode_packet(&packet(&bytes), &mut pcm).is_err());
    assert!(pcm.samples.is_empty());
}

#[test]
fn truncation_and_oversized_segment_fail_without_partial_output() {
    let mut bytes = stereo(16, 0, &[0; 1024]);
    for n in 0..bytes.len() {
        assert!(
            DtsXllDecoder::new(&bytes[..n], DecodeConfig::default()).is_err(),
            "{n}"
        );
    }
    let mut decoder = DtsXllDecoder::new(&bytes, DecodeConfig::default()).unwrap();
    let nav = &mut bytes[PAYLOAD - NAVI..PAYLOAD];
    nav[2..4].fill(0xff);
    seal(nav);
    let mut pcm = vec![123];
    assert!(decoder.decode_i32(&packet(&bytes), &mut pcm).is_err());
    assert_eq!(pcm, [123]);
}

#[test]
fn playback_keeps_direct_and_mixed_residual_channels_on_xll() {
    use crate::{PcmStream, probe_tests::dts_core_pcm::frame};
    use std::io::Cursor;
    let source = signal(16);
    let mut ext = stereo(16, 0, &source);
    let core = frame();
    let open = |exss: &[u8]| {
        PcmStream::open(
            Cursor::new([&core[..], exss].concat()),
            None,
            DecodeConfig::default(),
        )
        .unwrap()
    };
    let mut direct = open(&ext);
    assert_eq!(direct.info().codec, CodecKind::DtsLossless);
    assert!(direct.by_ref().eq(source.map(|s| s as f32 / 32768.)));
    assert!(direct.take_error().is_none());
    let set = &mut ext[EXSS + COMMON..PAYLOAD - NAVI];
    set[1] &= !1;
    seal(set);
    let mut relative = open(&ext);
    assert_eq!(relative.info().codec, CodecKind::DtsLossless);
    let result: Vec<_> = relative.by_ref().collect();
    assert_eq!(result.len(), source.len());
    assert!(
        result
            .iter()
            .zip(source)
            .step_by(2)
            .any(|(&x, s)| x != s as f32 / 32768.)
    );
    assert!(
        result
            .iter()
            .zip(source)
            .skip(1)
            .step_by(2)
            .all(|(&x, s)| x == s as f32 / 32768.)
    );
    assert!(relative.take_error().is_none());
}

#[test]
fn twenty_bit_pcm_in_a_wider_storage_unit_is_left_aligned() {
    let source = signal(20);
    let mut data = stereo(24, 0, &source);
    let set = &mut data[EXSS + COMMON..PAYLOAD - NAVI];
    set[2] = (19 << 3) | (set[2] & 7);
    seal(set);
    let mut decoder = DtsXllDecoder::new(&data, DecodeConfig::default()).unwrap();
    let mut out = Vec::new();
    decoder.decode_i32(&packet(&data), &mut out).unwrap();
    assert_eq!(out, source.map(|s| s << 12));
}

fn sliced(payload: &[u8], sync: Option<(u32, u32)>, stream: u32, with_core: bool) -> Vec<u8> {
    let size = payload.len() as u32;
    let mut desc = vec![
        (0x6458_2025, 32),
        (0, 11),
        (39, 8),
        (39 + size, 16),
        (1, 1),
        (2, 2),
        (0, 10),
        (1, 1),
        (1, 8),
        (0, 1),
        (size - 1, 16),
        (19, 9),
        (0, 6),
        (23, 5),
        (12, 4),
        (1, 8),
        (0b1110, 4),
        (2, 12),
        (0, 5),
        (1, 2),
        (size - 1, 16),
        (u32::from(sync.is_some()), 1),
    ];
    if let Some((offset, delay)) = sync {
        desc.extend([(1, 4), (1, 5), (delay, 2), (offset, 16)]);
    }
    desc.push((stream, 3));
    let mut bytes = if with_core {
        crate::probe_tests::dts_core_pcm::frame()
    } else {
        Vec::new()
    };
    bytes.extend(header(&desc, EXSS, 5));
    bytes.extend_from_slice(payload);
    bytes
}

#[test]
fn pbr_delays_and_reset_do_not_leak_an_old_frame_or_filter_history() {
    let source = signal(24);
    let encoded = stereo(24, 0, &source);
    let xll = &encoded[EXSS..];
    let start = sliced(&[&b"tail"[..], &xll[..66]].concat(), Some((4, 2)), 1, true);
    let middle = sliced(&xll[66..94], None, 1, true);
    let end = sliced(&xll[94..], None, 1, true);
    let mut decoder = DtsXllDecoder::new(&start, DecodeConfig::default()).unwrap();
    assert!(!decoder.needs_lookahead());
    let mut pcm = Vec::new();
    for _ in 0..2 {
        decoder.decode_i32(&packet(&start), &mut pcm).unwrap();
        decoder.decode_i32(&packet(&middle), &mut pcm).unwrap();
        assert_eq!(pcm.len(), 2048);
        assert_eq!(&pcm[..10], &[0, 0, 0, 0, 0, 0, -256, 0, -1024, 0]);
        assert_eq!(pcm[1024], 959274 << 8);
        decoder.reset();
        pcm.clear();
    }
    for data in [&start, &middle, &end] {
        decoder.decode_i32(&packet(data), &mut pcm).unwrap();
    }
    assert_eq!(&pcm[2048..], &source.map(|x| x << 8));
    decoder.reset_for_seek(0);
    pcm.clear();
    decoder.decode_i32(&packet(&start), &mut pcm).unwrap();
    // Changing the DTS-HD stream ID discards pending bytes.
    let next = sliced(&xll[66..], None, 2, true);
    decoder.decode_i32(&packet(&next), &mut pcm).unwrap();
    assert_ne!(&pcm[1024..], &source.map(|x| x << 8));
    let mut flush = PcmBuffer::default();
    decoder.flush(&mut flush).unwrap();
    assert!(flush.samples.is_empty());
}

#[test]
fn raw_continuation_and_delay_without_a_core_are_explicitly_unsupported() {
    let encoded = stereo(16, 0, &signal(16));
    let xll = &encoded[EXSS..];
    for bytes in [
        sliced(&xll[..64], Some((0, 0)), 0, false),
        sliced(&xll[64..], None, 0, false),
        sliced(xll, Some((0, 1)), 0, false),
        sliced(&[xll, &xll[..64]].concat(), Some((0, 0)), 0, false),
    ] {
        assert!(matches!(
            DtsXllDecoder::new(&bytes, DecodeConfig::default()),
            Err(CodecError::UnsupportedFeature(_))
        ));
    }
}

#[test]
fn malformed_chset_cannot_take_bytes_from_a_following_pbr_frame() {
    let mut frame = stereo(16, 0, &[0; 1024]);
    let set = &mut frame[EXSS + COMMON..PAYLOAD - NAVI];
    set[0] = 0xff;
    set[1] |= 0xc0;
    let bytes = sliced(&frame[EXSS..], Some((0, 0)), 0, true);
    assert!(matches!(
        DtsXllDecoder::new(&bytes, DecodeConfig::default()),
        Err(CodecError::InvalidData(_))
    ));
}

#[test]
fn embedded_core_does_not_mask_an_unsupported_xll_replacement_set() {
    let mut frame = stereo(16, 0, &[0; 1024]);
    let set = &mut frame[EXSS + COMMON..PAYLOAD - NAVI];
    set[4] |= 0x40;
    seal(set);
    let bytes = sliced(&frame[EXSS..], Some((0, 0)), 0, true);
    assert!(matches!(
        super::playback(&bytes, DecodeConfig::default()),
        Err(CodecError::UnsupportedFeature(_))
    ));
}

#[test]
fn a_signalled_new_sync_supersedes_a_shorter_unfinished_frame() {
    let first = stereo(24, 0, &signal(24));
    let next = stereo(24, 0, &[0; 1024]);
    for len in [8, 18, 66] {
        let start = sliced(&first[EXSS..EXSS + len], Some((0, 1)), 1, true);
        let new = sliced(&next[EXSS..], Some((0, 0)), 1, true);
        let mut decoder = DtsXllDecoder::new(&start, DecodeConfig::default()).unwrap();
        let mut pcm = Vec::new();
        decoder.decode_i32(&packet(&start), &mut pcm).unwrap();
        decoder.decode_i32(&packet(&new), &mut pcm).unwrap();
        assert_eq!(pcm.len(), 2048);
        assert_eq!(&pcm[1024..], &[0; 1024]);
    }
}

#[test]
fn unmarked_leading_core_keeps_the_next_residual_warm_in_stereo() {
    let first = sliced(b"tail", None, 0, true);
    let mut xll = stereo(24, 0, &[0; 1024]);
    let set = &mut xll[EXSS + COMMON..PAYLOAD - NAVI];
    set[1] &= !3;
    seal(set);
    let next = sliced(&xll[EXSS..], Some((0, 0)), 0, true);
    let mut decoder = DtsXllDecoder::new(&first, DecodeConfig::default()).unwrap();
    let mut pcm = PcmBuffer::default();
    for data in [&first, &next] {
        decoder.decode_packet(&packet(data), &mut pcm).unwrap();
    }
    let mut native = Vec::new();
    decoder.reset();
    for data in [&first, &next] {
        decoder.decode_i32(&packet(data), &mut native).unwrap();
    }
    assert_eq!(native.len(), 2048);
    assert_eq!(pcm.samples.len(), 2048);
    assert!(
        pcm.samples[1024..]
            .iter()
            .zip(&native[1024..])
            .all(|(&x, &y)| x == y as f32 / 2147483648.)
    );
}
