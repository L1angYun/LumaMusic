use super::mp4::{parse, parse_reader, playback_tracks};
use crate::{CodecError, DecodeConfig, PcmStream};
use std::io::{self, Cursor, Read, Seek, SeekFrom};

fn words(values: &[u32]) -> Vec<u8> {
    values.iter().flat_map(|n| n.to_be_bytes()).collect()
}

fn atom(kind: &[u8; 4], payload: &[u8]) -> Vec<u8> {
    [
        &((payload.len() + 8) as u32).to_be_bytes()[..],
        kind,
        payload,
    ]
    .concat()
}

fn ftyp() -> Vec<u8> {
    atom(b"ftyp", b"isom\0\0\0\x01isomiso2")
}

fn track(id: u32, coding: &[u8; 4], tables: Vec<u8>) -> Vec<u8> {
    let video = coding == b"encv";
    let tkhd = atom(b"tkhd", &words(&[0, 0, 0, id, 0, 0]));
    let mdhd = atom(b"mdhd", &words(&[0, 0, 0, 48000, 0]));
    let hdlr = atom(
        b"hdlr",
        if video {
            b"\0\0\0\0\0\0\0\0vide"
        } else {
            b"\0\0\0\0\0\0\0\0soun"
        },
    );
    let header = words(&[0, 1, 0, 0, 0x0002_0010, 0, 48000 << 16]);
    let entry = atom(
        coding,
        &[header, atom(b"dac4", &[0x20, 0xab, 0xcd])].concat(),
    );
    let stsd = atom(b"stsd", &[words(&[0, 1]), entry].concat());
    let stbl = atom(b"stbl", &[stsd, tables].concat());
    let minf = atom(b"minf", &stbl);
    let mdia = atom(b"mdia", &[mdhd, hdlr, minf].concat());
    atom(b"trak", &[tkhd, mdia].concat())
}

fn regular(fast: bool) -> Vec<u8> {
    let media = atom(b"mdat", b"abCDEf");
    let movie_at = |start| {
        let tables = [
            atom(b"stts", &words(&[0, 2, 2, 1024, 1, 512])),
            atom(b"ctts", &words(&[1 << 24, 2, 1, 10, 2, (-5i32) as u32])),
            atom(b"stss", &words(&[0, 2, 1, 3])),
            atom(b"stsc", &words(&[0, 2, 1, 2, 1, 2, 1, 1])),
            atom(b"stsz", &words(&[0, 0, 3, 2, 3, 1])),
            atom(b"co64", &words(&[0, 2, 0, start, 0, start + 5])),
        ]
        .concat();
        atom(b"moov", &track(1, b"ac-4", tables))
    };
    let base = ftyp().len() as u32 + 8;
    if fast {
        [ftyp(), movie_at(base + movie_at(0).len() as u32), media].concat()
    } else {
        [ftyp(), media, movie_at(base)].concat()
    }
}

fn fragmented() -> Vec<u8> {
    let trex = atom(b"trex", &words(&[0, 1, 1, 1024, 2, 1 << 16]));
    let moov = atom(
        b"moov",
        &[track(1, b"ac-4", vec![]), atom(b"mvex", &trex)].concat(),
    );
    let make_moof = |offset| {
        let tfhd = atom(b"tfhd", &words(&[0x020000, 1]));
        let tfdt = atom(b"tfdt", &words(&[1 << 24, 1, 240]));
        let run1 = atom(b"trun", &words(&[5, 2, offset, 0]));
        let run2 = atom(b"trun", &words(&[0x01000f00, 1, 128, 3, 0, (-7i32) as u32]));
        atom(b"moof", &atom(b"traf", &[tfhd, tfdt, run1, run2].concat()))
    };
    let moof = make_moof(make_moof(0).len() as u32 + 8);
    [ftyp(), moov, moof, atom(b"mdat", b"abCDefg")].concat()
}

fn set_word(file: &mut [u8], kind: &[u8; 4], index: usize, value: u32) {
    let pos = file.windows(4).position(|w| w == kind).unwrap() + 4 + 4 * index;
    file[pos..pos + 4].copy_from_slice(&value.to_be_bytes());
}

#[test]
fn both_moov_positions_map_chunks_sync_and_composition_time() {
    for file in [regular(true), regular(false)] {
        let m = parse(&file).unwrap();
        assert!(!m.fragmented);
        assert_eq!(m.compatible_brands, [*b"isom", *b"iso2"]);
        let track = &m.tracks[0];
        assert_eq!((track.id, track.timescale), (1, 48000));
        let description = &track.descriptions[0];
        assert_eq!((description.channels, description.sample_rate), (2, 48000));
        assert_eq!(
            &file[description.configs[0].payload.clone()],
            &[0x20, 0xab, 0xcd]
        );
        let samples = &track.samples;
        assert_eq!(samples.len(), 3);
        assert_eq!(&file[samples[1].range.clone()], b"CDE");
        assert_eq!(&file[samples[2].range.clone()], b"f");
        assert_eq!(
            (samples[0].pts, samples[1].pts, samples[2].pts),
            (10, 1019, 2043)
        );
        assert_eq!(samples[2].duration, 512);
        assert!(samples[0].is_keyframe && !samples[1].is_keyframe && samples[2].is_keyframe);
    }
}

#[test]
fn fragments_use_defaults_and_contiguous_runs_with_signed_offsets() {
    let file = fragmented();
    let m = parse(&file).unwrap();
    assert!(m.fragmented);
    let samples = &m.tracks[0].samples;
    assert_eq!(samples.len(), 3);
    assert_eq!(&file[samples[0].range.clone()], b"ab");
    assert_eq!(&file[samples[2].range.clone()], b"efg");
    assert_eq!(samples[2].pts, (1u64 << 32) + 240 + 2048 - 7);
    assert_eq!((samples[0].duration, samples[2].duration), (1024, 128));
    assert!(samples[0].is_keyframe && !samples[1].is_keyframe && samples[2].is_keyframe);
}

#[test]
fn fragment_inherits_decode_time_and_overrides_trex_with_absolute_base() {
    let mut file = fragmented();
    let start = file.len() as u32 + 8;
    file.extend(atom(b"mdat", b"hijklm"));
    // Explicit base offset points three bytes into this mdat. A signed data
    // offset moves the run to its start. No tfdt means continue decoding.
    let tfhd = atom(b"tfhd", &words(&[0x3b, 1, 0, start + 3, 1, 512, 3, 0]));
    let run = atom(b"trun", &words(&[1, 2, (-3i32) as u32]));
    file.extend(atom(b"moof", &atom(b"traf", &[tfhd, run].concat())));
    let movie = parse(&file).unwrap();
    let samples = &movie.tracks[0].samples;
    assert_eq!(samples.len(), 5);
    assert_eq!(samples[3].pts, (1u64 << 32) + 240 + 2048 + 128);
    assert_eq!(samples[4].duration, 512);
    assert!(samples[4].is_keyframe);
    assert_eq!(&file[samples[4].range.clone()], b"klm");
}

#[test]
fn fixed_size_samples_support_multiple_media_boxes_and_32_bit_offsets() {
    let mut file = [
        ftyp(),
        atom(b"mdat", b"uvwx"),
        atom(b"free", b"x"),
        atom(b"mdat", b"yz"),
    ]
    .concat();
    let first = ftyp().len() as u32 + 8;
    let second = file.len() as u32 - 2;
    let tables = [
        atom(b"stts", &words(&[0, 1, 3, 1024])),
        atom(b"stsc", &words(&[0, 2, 1, 2, 1, 2, 1, 1])),
        atom(b"stsz", &words(&[0, 2, 3])),
        atom(b"stco", &words(&[0, 2, first, second])),
    ]
    .concat();
    file.extend(atom(b"moov", &track(1, b"ac-4", tables)));
    let movie = parse(&file).unwrap();
    let samples = &movie.tracks[0].samples;
    assert_eq!(&file[samples[2].range.clone()], b"yz");
    assert!(samples.iter().all(|s| s.is_keyframe));
    set_word(&mut file, b"stco", 2, first + 1);
    assert!(parse(&file).is_err(), "a sample must stay in one mdat");
}

#[test]
fn encryption_is_rejected_by_box_context_even_on_another_track() {
    for kind in [b"enca", b"encv"] {
        // moov is last, so appending a track doesn't change any media offsets.
        let mut file = regular(false);
        let start = file.windows(4).position(|w| w == b"moov").unwrap() - 4;
        file.extend(track(2, kind, vec![]));
        let size = (file.len() - start) as u32;
        file[start..start + 4].copy_from_slice(&size.to_be_bytes());
        assert!(matches!(parse(&file), Err(CodecError::EncryptedStream)));
    }
    for kind in [b"sinf", b"schm", b"tenc", b"senc", b"pssh"] {
        let mut file = regular(true);
        let pos = file.windows(4).position(|w| w == b"dac4").unwrap();
        file[pos..pos + 4].copy_from_slice(kind);
        assert!(matches!(parse(&file), Err(CodecError::EncryptedStream)));
    }
    let mut file = regular(true);
    let start = file.len() - 4;
    file[start..].copy_from_slice(b"sinf");
    assert!(parse(&file).is_ok(), "media bytes are opaque");
}

#[test]
fn extension_boxes_reject_truncation_and_encrypted_sample_groups() {
    let mut extension = atom(b"free", &[0; 12]);
    assert!(super::validate_extensions(&extension).is_ok());
    extension.pop();
    assert!(super::validate_extensions(&extension).is_err());
    assert!(matches!(
        super::validate_extensions(&atom(b"sgpd", b"\0\0\0\0seig")),
        Err(CodecError::EncryptedStream)
    ));
}

#[test]
fn rejects_broken_tables_and_samples_outside_mdat() {
    for (kind, index, value) in [
        (b"stsz", 2, 2_000_001),
        (b"stsz", 5, 2),
        (b"stsc", 2, 0),
        (b"stsc", 3, u32::MAX),
        (b"stsc", 4, 2),
        (b"stsc", 5, 1),
        (b"stts", 2, 3),
        (b"stss", 3, 4),
        (b"co64", 2, u32::MAX),
        (b"co64", 3, 12),
        (b"mdhd", 3, 0),
    ] {
        let mut file = regular(false);
        set_word(&mut file, kind, index, value);
        assert!(parse(&file).is_err(), "field {index} in {kind:?}");
    }
    for (kind, index, value) in [
        (b"trun", 1, u32::MAX),
        (b"trun", 2, 0),
        (b"trun", 2, i32::MIN as u32),
        (b"trex", 4, u32::MAX),
        (b"tfhd", 1, 2),
    ] {
        let mut file = fragmented();
        set_word(&mut file, kind, index, value);
        assert!(parse(&file).is_err(), "field {index} in {kind:?}");
    }
}

#[test]
fn truncations_and_size_mutations_are_bounded() {
    for file in [regular(true), regular(false), fragmented()] {
        for end in 0..file.len() {
            assert!(parse(&file[..end]).is_err(), "truncated after {end} bytes");
        }
        for i in 0..file.len() {
            let mut changed = file.clone();
            changed[i] ^= 0xff;
            let _ = parse(&changed);
        }
    }
}

#[test]
fn reader_and_slice_produce_identical_absolute_ranges() {
    for file in [regular(false), regular(true), fragmented()] {
        let expected = parse(&file).unwrap();
        for length in [Some(file.len() as u64), None] {
            let movie = parse_reader(&mut Cursor::new(&file), length).unwrap();
            let actual = &movie.tracks[0];
            let reference = &expected.tracks[0];
            assert_eq!(
                actual.descriptions[0].configs[0].payload,
                reference.descriptions[0].configs[0].payload
            );
            assert_eq!(actual.samples.len(), reference.samples.len());
            for (a, b) in actual.samples.iter().zip(&reference.samples) {
                assert_eq!(a.range, b.range);
                assert_eq!(a.pts, b.pts);
            }
        }
    }
    let protected = [regular(true), atom(b"pssh", b"")].concat();
    assert!(matches!(
        parse_reader(&mut Cursor::new(protected), None),
        Err(CodecError::EncryptedStream)
    ));
}

#[test]
fn reader_skips_sparse_media_and_propagates_io_failures() {
    // The cursor contains only the metadata and the start of an extended-size mdat.
    // An attempted read of its body hits EOF, even for a single byte.
    let mut file = regular(true);
    let start = file.len() - 14;
    file.truncate(start);
    file.extend(atom(b"mdat", &[]));
    file[start..start + 4].copy_from_slice(&1u32.to_be_bytes());
    file.extend(0x1_0000_0010u64.to_be_bytes());
    let length = start as u64 + 0x1_0000_0010;
    set_word(&mut file, b"co64", 3, start as u32 + 16);
    set_word(&mut file, b"co64", 5, start as u32 + 21);
    if usize::BITS >= 64 {
        let movie = parse_reader(&mut Cursor::new(&file), Some(length)).unwrap();
        assert_eq!(movie.tracks[0].samples[0].range, start + 16..start + 18);
    }
    assert!(parse_reader(&mut Cursor::new(&file), None).is_err());

    let huge = [0x0200_0001u32.to_be_bytes(), *b"ftyp"].concat();
    assert!(matches!(
        parse_reader(&mut Cursor::new(huge), Some(0x0200_0001)),
        Err(CodecError::InvalidData(_))
    ));

    struct Interrupted;
    impl Read for Interrupted {
        fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
            Err(io::ErrorKind::ConnectionAborted.into())
        }
    }
    impl Seek for Interrupted {
        fn seek(&mut self, _: SeekFrom) -> io::Result<u64> {
            Ok(0)
        }
    }
    assert!(
        matches!(parse_reader(&mut Interrupted, Some(20)), Err(CodecError::Io(e)) if e.kind() == io::ErrorKind::ConnectionAborted)
    );
}

#[test]
fn progressive_index_only_needs_the_first_mdat_header() {
    struct Prefix<'a>(Cursor<&'a [u8]>);
    impl Read for Prefix<'_> {
        fn read(&mut self, bytes: &mut [u8]) -> io::Result<usize> {
            self.0.read(bytes)
        }
    }
    impl Seek for Prefix<'_> {
        fn seek(&mut self, position: SeekFrom) -> io::Result<u64> {
            assert!(!matches!(position, SeekFrom::End(_)));
            self.0.seek(position)
        }
    }
    for fast in [true, false] {
        let mut file = regular(fast);
        file.extend(atom(b"free", &[0; 16]));
        let available = file.windows(4).position(|w| w == b"mdat").unwrap() + 4;
        for len in [None, Some(file.len() as u64)] {
            let mut prefix = Prefix(Cursor::new(&file[..available]));
            let tracks = playback_tracks(&mut prefix, len, true);
            if fast {
                let tracks = tracks.unwrap();
                assert_eq!(tracks[0].samples.len(), 3);
                assert_eq!(tracks[0].samples[2].range, available + 5..available + 6);
            } else {
                assert!(matches!(tracks, Err(CodecError::NeedCompleteStream)));
            }
        }
    }
    // A single fragment is not a complete track, even if its samples fit.
    assert!(matches!(
        playback_tracks(&mut Cursor::new(fragmented()), None, true),
        Err(CodecError::NeedCompleteStream)
    ));
}

#[test]
fn playback_leaves_other_codecs_to_the_fallback_and_rejects_protection() {
    let mut file = regular(true);
    for (from, to) in [(b"ac-4", b"mp4a"), (b"dac4", b"esds"), (b"stsz", b"stz2")] {
        let pos = file.windows(4).position(|w| w == from).unwrap();
        file[pos..pos + 4].copy_from_slice(to);
    }
    // Unrelated sample tables (including unsupported compact sizes) should
    // never be interpreted by Luma's decoder.
    // Some codecs also signal the rate in a codec-specific config only.
    set_word(&mut file, b"mp4a", 6, 0);
    let config = DecodeConfig::default();
    assert!(matches!(
        PcmStream::open(Cursor::new(&file), None, config),
        Err(CodecError::UnsupportedFormat)
    ));
    assert!(matches!(
        PcmStream::open_progressive(Cursor::new(&file), None, config),
        Err(CodecError::UnsupportedFormat)
    ));
    let pos = file.windows(4).position(|w| w == b"esds").unwrap();
    file[pos..pos + 4].copy_from_slice(b"sinf");
    assert!(matches!(
        PcmStream::open_progressive(Cursor::new(&file), None, config),
        Err(CodecError::EncryptedStream)
    ));
}
