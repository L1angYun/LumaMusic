//! Synthetic 48 kHz Core stereo frame, 16 blocks (512 PCM samples).
use super::movie;
use crate::{CodecError, CodecKind, DecodeConfig, PcmStream};
use std::{
    io::{self, Cursor, Read, Seek, SeekFrom},
    time::Duration,
};

pub(crate) fn frame() -> Vec<u8> {
    // Tables 5-1, 5-21. 96 bytes, AMODE 2, PR, two subframes, two
    // active bands/channel, no VQ. Linear allocation and scale factors.
    let header = "1 11111 0 0001111 00000001011111 000010 1101 01111
                  00000 000 0 1 00 0 1 0111 00 000 0 0 0000";
    let coding = "0001 001 00000 00000 00001 00001 000 000 00 00 101 101 101 101";
    // Tables 5-28, 5-29. No prediction, ABITS 11 in the lowest left
    // band. One signed 8-bit pulse, seven zeros and DSYNC per subframe.
    let subframe = format!(
        "00 000 00 00 1011 0000 0000 0000 110011 01000000 {} 1111111111111111",
        "0".repeat(56)
    );
    let bits = format!("{header}{coding}{}{subframe}{subframe}", "1".repeat(48));
    let mut frame = vec![0; 96];
    frame[..4].copy_from_slice(&0x7ffe_8001u32.to_be_bytes());
    for (i, b) in bits.bytes().filter(u8::is_ascii_digit).enumerate() {
        frame[4 + i / 8] |= (b - b'0') << (7 - i % 8);
    }
    frame
}

#[test]
fn core_raw_seek_and_mp4_match_sample_for_sample() {
    let frame = frame();
    let mut raw =
        PcmStream::open(Cursor::new(frame.repeat(12)), None, DecodeConfig::default()).unwrap();
    assert_eq!(raw.info().codec, CodecKind::DtsCore);
    assert_eq!(raw.packet_count(), Some(12));
    assert_eq!(raw.total_duration(), Some(Duration::from_millis(128)));
    let pcm: Vec<_> = raw.by_ref().collect();
    assert!(raw.take_error().is_none());
    assert_eq!(pcm.len(), 12 * 512 * 2);
    assert!(pcm.iter().step_by(2).any(|x| x.abs() > 0.01));
    assert!(pcm.iter().skip(1).step_by(2).all(|&x| x == 0.));
    for ms in [49, 110, 0, 128] {
        raw.try_seek(Duration::from_millis(ms)).unwrap();
        assert!(raw.by_ref().eq(pcm[ms as usize * 96..].iter().copied()));
        assert!(raw.take_error().is_none());
    }
    assert!(matches!(
        raw.try_seek(Duration::from_millis(129)),
        Err(CodecError::SeekFailed(_))
    ));
    let mut ddts = super::words(&[48_000, 768_000, 768_000]);
    ddts.extend([16, 2, 0, 0, 0, 0, 2, 0]);
    for tag in [b"dtsc", b"dtsh", b"dtsl"] {
        let mp4 = movie(tag, b"ddts", &ddts, &frame, 512);
        let mut stream = PcmStream::open(Cursor::new(mp4), None, DecodeConfig::default()).unwrap();
        assert_eq!(stream.info().profile_label.as_bytes(), tag);
        assert!(stream.by_ref().eq(pcm.iter().copied()));
        assert!(stream.take_error().is_none());
    }
    // Retagged entries with no ddts are still identifiable from the AU.
    let mp4 = movie(b"dtsc", b"free", &[], &frame, 512);
    let stream = PcmStream::open(Cursor::new(mp4), None, DecodeConfig::default()).unwrap();
    assert!(stream.eq(pcm));
}

#[test]
fn dts_wave_14_and_16_bit_byte_orders_decode_identically() {
    let mut plain = frame();
    let mut packed = Vec::new();
    for i in (0..plain.len() * 8).step_by(14) {
        let mut word = 0u16;
        for bit in i..i + 14 {
            let byte = plain.get(bit / 8).copied().unwrap_or(0);
            word = (word << 1) | u16::from((byte >> (7 - bit % 8)) & 1);
        }
        if word & 0x2000 != 0 {
            word |= 0xc000;
        }
        packed.extend(word.to_be_bytes());
    }
    let reference: Vec<_> =
        PcmStream::open(Cursor::new(plain.repeat(3)), None, DecodeConfig::default())
            .unwrap()
            .collect();
    assert_eq!(reference.len(), 3072);
    for packet in [&mut plain, &mut packed] {
        for _ in 0..2 {
            let mut file =
                b"RIFF\0\0\0\0WAVEfmt \x10\0\0\0\x01\0\x02\0\x80\xbb\0\0\0\xee\x02\0\x04\0\x10\0data".to_vec();
            file.extend((packet.len() as u32 * 3).to_le_bytes());
            file.extend(packet.repeat(3));
            file.extend(b"LIST\x04\0\0\0INFO");
            let size = file.len() as u32 - 8;
            file[4..8].copy_from_slice(&size.to_le_bytes());
            let mut stream =
                PcmStream::open(Cursor::new(&file), None, DecodeConfig::default()).unwrap();
            assert!(stream.by_ref().eq(reference.iter().copied()));
            assert!(stream.take_error().is_none());
            for word in packet.chunks_exact_mut(2) {
                word.swap(0, 1);
            }
        }
    }
}

#[test]
fn progressive_dts_indexes_on_demand_and_stops_at_a_truncated_packet() {
    // Opening and warming the first AU must not depend on a seek to EOF,
    // a total size, or data beyond the following sync marker.
    struct Prefix(Cursor<Vec<u8>>);
    impl Read for Prefix {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            self.0.read(buf)
        }
    }
    impl Seek for Prefix {
        fn seek(&mut self, pos: SeekFrom) -> io::Result<u64> {
            assert!(!matches!(pos, SeekFrom::End(_)));
            self.0.seek(pos)
        }
    }
    let full = frame().repeat(12);
    for len in [None, Some(full.len() as u64)] {
        let reader = Prefix(Cursor::new(full[..100].to_vec()));
        let mut stream = PcmStream::open_progressive(reader, len, DecodeConfig::default()).unwrap();
        assert_eq!(stream.total_duration(), None);
        assert_eq!(stream.packet_count(), None);
        assert_eq!(stream.by_ref().take(1024).count(), 1024);
        assert!(stream.try_next().is_err());
        assert_eq!(stream.try_next().unwrap(), None);
        stream.try_seek(Duration::ZERO).unwrap();
        assert!(stream.try_next().unwrap().is_some());

        let mut stream = PcmStream::open_progressive(
            Prefix(Cursor::new(full.clone())),
            len,
            DecodeConfig::default(),
        )
        .unwrap();
        stream.try_seek(Duration::from_millis(110)).unwrap();
        assert_eq!(stream.by_ref().count(), 18 * 96);
        assert!(stream.take_error().is_none());
        assert_eq!(stream.packet_count(), Some(12));
        assert_eq!(stream.total_duration(), Some(Duration::from_millis(128)));
    }
}

#[test]
fn core_rejects_truncation_bad_boundaries_and_excessive_packet_sizes() {
    let frame = frame();
    let open = |bytes, limit| {
        PcmStream::open(
            Cursor::new(bytes),
            None,
            DecodeConfig {
                max_packet_bytes: limit,
                ..Default::default()
            },
        )
    };
    assert!(open(frame[..95].to_vec(), 96).is_err());
    assert!(open(frame.clone(), 95).is_err());
    let mut bad = frame.repeat(2);
    bad[96] ^= 1;
    assert!(open(bad, 96).is_err());
    let mut padded = frame.clone();
    padded.extend([0; 3]);
    padded.extend(frame);
    assert_eq!(open(padded, 96).unwrap().packet_count(), Some(2));
}
