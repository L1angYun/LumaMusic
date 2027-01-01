//! MP4-level DTS-UHD profile selection: Profile 2 (`dtsx`) stays on the
//! existing path, Profile 3 (`dtsy`) and undefined DSI profile codes are
//! rejected clearly, and 44.1 kHz / non-1024 frame durations keep their own
//! messages.
use luma_codec::{CodecError, CodecKind, DecodeConfig, PcmStream, probe};
use std::io::Cursor;

fn atom(kind: &[u8; 4], bytes: &[u8]) -> Vec<u8> {
    [&((bytes.len() + 8) as u32).to_be_bytes()[..], kind, bytes].concat()
}

fn words(values: &[u32]) -> Vec<u8> {
    values.iter().flat_map(|x| x.to_be_bytes()).collect()
}

// One chunk in a leading mdat, one 48 kHz 5.1 sample description.
fn movie(coding: &[u8; 4], config: &[u8; 4], dsi: &[u8], frame: &[u8], delta: u32) -> Vec<u8> {
    let ftyp = atom(b"ftyp", b"isom\0\0\0\x01isom");
    let offset = ftyp.len() as u32 + 8;
    let mdat = atom(b"mdat", &frame.repeat(12));
    let tkhd = atom(b"tkhd", &words(&[0, 0, 0, 1, 0, 0]));
    let mdhd = atom(b"mdhd", &words(&[0, 0, 0, 48_000, delta * 12]));
    let hdlr = atom(b"hdlr", b"\0\0\0\0\0\0\0\0soun");
    let entry = atom(
        coding,
        &[
            words(&[0, 1, 0, 0, 6 << 16 | 16, 0, 48_000 << 16]),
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

const PROFILE_2: [u8; 8] = [0x01, 0x20, 0, 0, 0, 0x3f, 0x80, 0];
const PROFILE_3: [u8; 8] = [0x05, 0x20, 0, 0, 0, 0x3f, 0x80, 0];
const PROFILE_4: [u8; 8] = [0x09, 0x20, 0, 0, 0, 0x3f, 0x80, 0];
const PROFILE_5: [u8; 8] = [0x0d, 0x20, 0, 0, 0, 0x3f, 0x80, 0];
// Single stream, 11-byte FTOC, one byte each of metadata and audio.
const UHD_FRAME: [u8; 13] = [
    0x40, 0x41, 0x1b, 0xf2, 0x2a, 0x18, 1, 0x20, 8, 0xf0, 0xa0, 0, 0,
];

fn open(data: Vec<u8>) -> Result<PcmStream<Cursor<Vec<u8>>>, CodecError> {
    let len = data.len() as u64;
    PcmStream::open(Cursor::new(data), Some(len), DecodeConfig::default())
}

fn open_error(data: Vec<u8>) -> CodecError {
    match open(data) {
        Ok(_) => panic!("unsupported DTS-UHD configuration was accepted"),
        Err(err) => err,
    }
}

#[test]
fn dtsy_entry_is_recognized_and_rejected_as_profile_3() {
    let data = movie(b"dtsy", b"udts", &PROFILE_3, &UHD_FRAME, 1024);
    let report = probe::inspect(&data).unwrap();
    let description = &report.tracks[0].descriptions[0];
    assert_eq!(description.fourcc, Some(*b"dtsy"));
    assert_eq!(description.codec, Some(CodecKind::DtsUhd));
    assert_eq!(description.configs[0].fourcc, *b"udts");
    let err = open_error(data);
    assert!(
        matches!(&err, CodecError::UnsupportedFeature(message) if message.contains("Profile 3")),
        "unexpected error: {err}"
    );
    assert!(err.to_string().contains("Profile 3"), "{err}");
}

#[test]
fn profile_3_dsi_and_undefined_profiles_are_rejected() {
    let err = open_error(movie(b"dtsx", b"udts", &PROFILE_3, &UHD_FRAME, 1024));
    assert!(
        matches!(&err, CodecError::UnsupportedFeature(message) if message.contains("Profile 3")),
        "unexpected error: {err}"
    );
    let err = open_error(movie(b"dtsy", b"udts", &PROFILE_2, &UHD_FRAME, 1024));
    assert!(
        matches!(&err, CodecError::UnsupportedFeature(message) if message.contains("Profile 3")),
        "unexpected error: {err}"
    );
    for (dsi, profile) in [(&PROFILE_4, "profile 4"), (&PROFILE_5, "profile 5")] {
        let data = movie(b"dtsx", b"udts", dsi, &UHD_FRAME, 1024);
        let report = probe::inspect(&data).unwrap();
        assert_eq!(
            report.tracks[0].descriptions[0].codec,
            Some(CodecKind::DtsUhd)
        );
        let err = open_error(data);
        assert!(
            matches!(&err, CodecError::UnsupportedFeature(message)
                if message.contains("undefined decoder profile") && message.contains(profile)),
            "unexpected error: {err}"
        );
    }
}

#[test]
fn profile_2_dtsx_entry_keeps_opening() {
    let stream = open(movie(b"dtsx", b"udts", &PROFILE_2, &UHD_FRAME, 1024)).unwrap();
    let info = stream.info();
    assert_eq!(info.codec, CodecKind::DtsUhd);
    assert_eq!(
        (info.sample_rate, info.source_channels, info.output_channels),
        (48_000, 6, 2)
    );
}

#[test]
fn profile_2_sample_rate_and_frame_duration_errors_stay_distinct() {
    let mut rate = PROFILE_2;
    rate[6] = 0x00; // BaseSamplingFreqCode 0 = 44.1 kHz.
    let err = open_error(movie(b"dtsx", b"udts", &rate, &UHD_FRAME, 1024));
    assert!(
        matches!(&err, CodecError::UnsupportedFeature(message)
            if message.contains("sample rate") && message.contains("44.1")),
        "unexpected error: {err}"
    );

    let mut duration = PROFILE_2;
    duration[0] = 0x02; // DecoderProfileCode 0, FrameDurationCode 2 = 2048 samples.
    let err = open_error(movie(b"dtsx", b"udts", &duration, &UHD_FRAME, 1024));
    assert!(
        matches!(&err, CodecError::UnsupportedFeature(message)
            if message.contains("frame duration") && message.contains("2048")),
        "unexpected error: {err}"
    );
}
