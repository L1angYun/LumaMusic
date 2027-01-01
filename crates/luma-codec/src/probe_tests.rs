use crate::{
    CodecError, CodecKind,
    probe::{Configuration, Header, inspect, inspect_reader},
};
use std::io::Cursor;

mod ac4_pcm;
pub(crate) mod dts_core_pcm;
mod dts_pcm;

fn atom(kind: &[u8; 4], bytes: &[u8]) -> Vec<u8> {
    [&((bytes.len() + 8) as u32).to_be_bytes()[..], kind, bytes].concat()
}

fn words(values: &[u32]) -> Vec<u8> {
    values.iter().flat_map(|x| x.to_be_bytes()).collect()
}

// One chunk in a leading mdat. No encoder, external binary or sample files.
pub(crate) fn movie(
    coding: &[u8; 4],
    config: &[u8; 4],
    dsi: &[u8],
    frame: &[u8],
    delta: u32,
) -> Vec<u8> {
    let ftyp = atom(b"ftyp", b"isom\0\0\0\x01isom");
    let offset = ftyp.len() as u32 + 8;
    let mdat = atom(b"mdat", &frame.repeat(12));
    let tkhd = atom(b"tkhd", &words(&[0, 0, 0, 1, 0, 0]));
    let mdhd = atom(b"mdhd", &words(&[0, 0, 0, 48_000, delta * 12]));
    let hdlr = atom(b"hdlr", b"\0\0\0\0\0\0\0\0soun");
    let channels = if coding == b"dtsx" { 6 } else { 2 };
    let entry = atom(
        coding,
        &[
            words(&[0, 1, 0, 0, channels << 16 | 16, 0, 48_000 << 16]),
            atom(config, dsi),
        ]
        .concat(),
    );
    let stbl = atom(
        b"stbl",
        &[
            atom(b"stsd", &[words(&[0, 1]), entry].concat()),
            atom(b"stts", &words(&[0, 1, 12, delta])),
            atom(b"stsc", &words(&[0, 1, 1, 12, 1])),
            atom(b"stco", &words(&[0, 1, offset])),
            atom(b"stsz", &words(&[0, frame.len() as u32, 12])),
        ]
        .concat(),
    );
    let mdia = atom(b"mdia", &[mdhd, hdlr, atom(b"minf", &stbl)].concat());
    let trak = atom(b"trak", &[tkhd, mdia].concat());
    [ftyp, mdat, atom(b"moov", &trak)].concat()
}

const DAC4: [u8; 12] = [0x20, 0xba, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
const AC4: [u8; 5] = [0x80, 7, 0x60, 0x80, 0];
const UDTS: [u8; 8] = [1, 0x20, 0, 0, 0, 0x3f, 0x80, 0];
// Single stream, 11-byte FTOC, one byte each of metadata and audio.
const UHD: [u8; 13] = [
    0x40, 0x41, 0x1b, 0xf2, 0x2a, 0x18, 1, 0x20, 8, 0xf0, 0xa0, 0, 0,
];

#[test]
fn mp4_report_differentiates_stsd_and_coded_frames() {
    let data = movie(b"ac-4", b"dac4", &DAC4, &AC4, 2048);
    let report = inspect(&data).unwrap();
    let t = &report.tracks[0];
    assert_eq!(
        (t.sample_count, t.timescale, t.duration_ticks),
        (Some(12), 48000, Some(24576))
    );
    assert_eq!(t.frames.len(), 10);
    assert_eq!((t.frames[9].pts, t.frames[9].duration), (9 * 2048, 2048));
    assert_eq!(t.frames[2].prefix, AC4);
    assert!(t.frames[3].prefix.is_empty());
    assert!(matches!(&t.frames[0].header,Header::Ac4(toc) if toc.header.iframe_global));
    assert!(
        matches!(&t.descriptions[0].configs[0].fields,Configuration::Ac4(d) if d.frame_rate_index==13)
    );
    let output = report.to_string();
    for needle in [
        "ftyp=isom",
        "stsd=ac-4",
        "dac4",
        "pts=18432",
        "duration=2048",
        "8007608000",
    ] {
        assert!(output.contains(needle), "{needle}");
    }

    for coding in [b"dtsx", b"dtsc", b"dtsh", b"dtsl", b"mp4a"] {
        let data = movie(coding, b"udts", &UDTS, &UHD, 1024);
        let r = inspect_reader(&mut Cursor::new(data), None).unwrap();
        let d = &r.tracks[0].descriptions[0];
        assert_eq!(d.fourcc, Some(*coding));
        assert_eq!(d.codec, Some(CodecKind::DtsUhd));
        assert!(matches!(&r.tracks[0].frames[1].header,Header::Dts(h) if h.frame_size()==Some(13)));
    }
}

#[test]
fn core_byte_ranges_are_checked_against_the_packet_not_the_whole_mdat() {
    let mut ddts = words(&[48_000, 768_000, 768_000]);
    ddts.extend([16, 2, 0, 0, 0, 0, 2, 0]);
    let mut core = vec![
        0x7f, 0xfe, 0x80, 1, 0xfc, 0x3c, 5, 0xf2, 0x75, 0xe0, 3, 0xb8, 4,
    ];
    core.resize(96, 0);
    let data = movie(b"dtsc", b"ddts", &ddts, &core, 512);
    let report = inspect(&data).unwrap();
    let t = &report.tracks[0];
    assert_eq!(t.descriptions[0].codec, Some(CodecKind::DtsCore));
    assert_eq!(t.frames[0].prefix.len(), 32);
    assert_eq!(t.frames[1].offset - t.frames[0].offset, 96);
    assert_eq!(
        inspect(&core.repeat(2)).unwrap().tracks[0].frames[1].pts,
        512
    );
    core.pop();
    assert!(inspect(&movie(b"dtsc", b"ddts", &ddts, &core, 512)).is_err());
    assert!(inspect(&core).is_err());
}

#[test]
fn core_and_extension_are_one_timed_access_unit() {
    let mut ddts = words(&[48_000, 768_000, 768_000]);
    ddts.extend([16, 12, 0, 0, 0, 0, 2, 0]);
    let mut frame = vec![
        0x7f, 0xfe, 0x80, 1, 0xfc, 0x3c, 5, 0xf2, 0x75, 0xe0, 3, 0xb8, 4,
    ];
    frame.resize(96, 0);
    // ExSS, index 0, 32-byte header, 64-byte substream and 48 kHz clock.
    frame.extend([0x64, 0x58, 0x20, 0x25, 0xa0, 3, 0xe0, 7, 0xf8]);
    frame.resize(96 + 30, 0);
    frame.extend([0x36, 0x9b]);
    frame.resize(160, 0);
    let raw = inspect(&frame.repeat(2)).unwrap();
    assert_eq!(raw.tracks[0].frames.len(), 2);
    assert_eq!(raw.tracks[0].frames[1].offset, 160);
    assert_eq!(raw.tracks[0].frames[1].pts, 512);
    assert_eq!(raw.tracks[0].descriptions[0].codec, Some(CodecKind::DtsHd));
    let mp4 = inspect(&movie(b"dtsh", b"ddts", &ddts, &frame, 512)).unwrap();
    assert!(mp4.to_string().contains("ExssHeader"));
    frame[126] ^= 1;
    assert!(matches!(
        inspect(&movie(b"dtsh", b"ddts", &ddts, &frame, 512)),
        Err(CodecError::ChecksumMismatch)
    ));
}

#[test]
fn raw_stream_timing_crc_and_type_errors() {
    let mut sync = [b"\xac\x41\0\x05".as_slice(), &AC4, &[0xcf, 0x8c]].concat();
    let r = inspect(&sync.repeat(3)).unwrap();
    assert!(r.ftyp.is_none());
    assert_eq!(r.tracks[0].frames[2].pts, 4096);
    assert_eq!(
        inspect(&UHD.repeat(3)).unwrap().tracks[0].frames[2].pts,
        2048
    );
    sync[10] ^= 1;
    assert!(matches!(inspect(&sync), Err(CodecError::ChecksumMismatch)));
    assert!(matches!(
        inspect(&movie(b"ac-4", b"dac4", &DAC4, &sync, 2048)),
        Err(CodecError::ChecksumMismatch)
    ));
    assert!(matches!(
        inspect(&movie(b"enca", b"dac4", &DAC4, &AC4, 2048)),
        Err(CodecError::EncryptedStream)
    ));
    assert!(matches!(
        inspect(b"fLaC\0\0\0\0"),
        Err(CodecError::UnsupportedFormat)
    ));
    let aac = inspect(&movie(b"mp4a", b"esds", &[], &[0, 1, 2], 1024)).unwrap();
    assert_eq!(aac.tracks[0].descriptions[0].codec, None);
    assert!(inspect(&movie(b"ac-4", b"dac4", &DAC4[..3], &AC4, 2048)).is_err());
    for protected in [b"sinf", b"pssh", b"enca", b"encv", b"cenc"] {
        assert!(matches!(
            inspect(&atom(protected, &[])),
            Err(CodecError::EncryptedStream)
        ));
    }
}

#[test]
fn damaged_container_and_headers_do_not_panic() {
    for file in [
        movie(b"ac-4", b"dac4", &DAC4, &AC4, 2048),
        movie(b"dtsx", b"udts", &UDTS, &UHD, 1024),
    ] {
        for len in 0..file.len() {
            assert!(inspect(&file[..len]).is_err());
        }
        let mut changed = file.clone();
        for i in 0..file.len() {
            for bit in 0..8 {
                changed[i] ^= 1 << bit;
                let _ = inspect(&changed);
                changed[i] = file[i];
            }
        }
    }
}

/// Opt in only for a directory of local, clear MP4 vectors. Check all audio
/// frames without retaining their payloads or writing any media to disk.
#[test]
#[ignore = "set LUMA_CODEC_VECTORS_DIR to a private directory of MP4 vectors"]
fn scan_local_vectors() -> Result<(), Box<dyn std::error::Error>> {
    use crate::{ac4, container::mp4, dts};
    use std::{
        env, fs,
        io::{Read, Seek, SeekFrom},
    };
    let dir = env::var_os("LUMA_CODEC_VECTORS_DIR").ok_or("LUMA_CODEC_VECTORS_DIR is missing")?;
    let mut checked = 0;
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        if !entry.file_type()?.is_file()
            || !matches!(
                path.extension().and_then(|s| s.to_str()),
                Some("bin" | "mp4" | "m4a")
            )
        {
            continue;
        }
        let mut file = fs::File::open(&path)?;
        let mut prefix = [0; 8];
        if path.extension().is_some_and(|e| e == "bin")
            && (file.read_exact(&mut prefix).is_err() || &prefix[4..] != b"ftyp")
        {
            continue;
        }
        let report = inspect_reader(&mut file, None)?;
        let movie = mp4::parse_reader(&mut file, None)?;
        for (track, preview) in movie.tracks.iter().zip(report.tracks) {
            let mut dts = dts::sync::Parser::default();
            let mut clock = ac4::toc::Timing::default();
            let mut data = Vec::new();
            let mut frames = 0;
            let mut keys = 0;
            for sample in &track.samples {
                let desc = &preview.descriptions[sample.description_index];
                let Some(codec) = desc.codec else { continue };
                assert!(sample.range.len() <= crate::DecodeConfig::default().max_packet_bytes);
                file.seek(SeekFrom::Start(sample.range.start as u64))?;
                data.resize(sample.range.len(), 0);
                file.read_exact(&mut data)?;
                let (rate, duration) = if codec == CodecKind::Ac4 {
                    let raw = ac4::sync::sample_payload(&data)?;
                    let mut toc = ac4::toc::parse(raw)?;
                    clock.update(&mut toc.header);
                    assert_eq!(toc.header.iframe_global, sample.is_keyframe);
                    (
                        Some(toc.header.sample_rate),
                        Some(toc.header.duration_samples),
                    )
                } else {
                    let h = dts.parse(&data)?;
                    if codec == CodecKind::DtsUhd {
                        assert_eq!(h.frame_size(), Some(data.len()));
                        assert_eq!(
                            h.kind() == dts::sync::DtsSyncKind::UhdSyncFrame,
                            sample.is_keyframe
                        );
                    } else {
                        assert!(h.frame_size().is_some_and(|size| size <= data.len()));
                    }
                    (h.sample_rate(), h.duration_samples())
                };
                if rate == Some(track.timescale) {
                    assert_eq!(duration, Some(sample.duration), "sample {frames}");
                }
                frames += 1;
                keys += usize::from(sample.is_keyframe);
            }
            if frames > 0 {
                eprintln!(
                    "{:?} track={} frames={frames} keyframes={keys}",
                    entry.file_name(),
                    track.id
                );
                checked += frames;
            }
        }
    }
    assert!(
        checked > 0,
        "no AC-4 or DTS samples in the selected directory"
    );
    Ok(())
}
