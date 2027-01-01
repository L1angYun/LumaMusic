//! Tiny synthetic IMS movie. No captured access units or external encoder.
use super::{DAC4, movie};
use crate::{CodecKind, DecodeConfig, PcmStream, ac4::toc};
use std::{io::Cursor, time::Duration};

fn pack(fields: &str) -> Vec<u8> {
    let mut bits = fields.split_whitespace().collect::<String>();
    while !bits.len().is_multiple_of(8) {
        bits.push('0');
    }
    (0..bits.len())
        .step_by(8)
        .map(|i| u8::from_str_radix(&bits[i..i + 8], 2).unwrap())
        .collect()
}

fn ims_movie(audio: &[u8], declared_bytes: u16) -> Vec<u8> {
    // dac4 v1 with a single version-2 presentation, channel mode 1.
    let mut dsi = DAC4.to_vec();
    dsi[2] = 1;
    let mut presentation = pack(
        "11111 000 0 00 00 00000 0000000000 1 00001
         000000 000000000000000001 0 0
         1 0 1 00000001 00 0 000000 000000000000000001 0
         1 0 0 0",
    );
    presentation.push(0x40); // immersive_audio_indicator
    dsi.extend([2, presentation.len() as u8]);
    dsi.extend(presentation);

    // The presentation metadata precedes the audio (index 1), as in a
    // real IMS presentation. The substream size includes both the size
    // field and trailing metadata, neither counts towards audio_size.
    let bytes = 2 + audio.len() + 2;
    let mut frame = pack(&format!(
        "10 0000000000 0 1 1101 1 1 0 0
         1 110 000 0 00 000 0 0000 0 000 1 0 0 1 00
         1 0 1 1 1111001 0 0 1 01 0
         10 0 0000000011 0 {bytes:010b}"
    ));
    frame.extend([0; 3]);
    frame.extend((declared_bytes << 1).to_be_bytes());
    frame.extend(audio);
    frame.extend([0; 2]);
    let toc = toc::parse(&frame).unwrap();
    assert_eq!(toc.groups[0].streams[0].index, Some(1));
    assert_eq!(toc.substreams[1].len(), bytes);
    movie(b"ac-4", b"dac4", &dsi, &frame, 2048)
}

// TS 103 190-1 tables 23, 39–42, 47. Joint ASF, long block, max_sfb
// 11, all bands M/S. Ten zero bands, then HCB 1 symbol 67 (1,0,0,0)
// at bin 40. Scale factors four steps apart give a 2:1 M/S ratio, so
// L = M+S and R = M-S have a 3:1 ratio in SIMPLE mode.
fn stereo_data(mid: u8, params: &str) -> String {
    let side = mid - 4;
    format!(
        "1 1 001011 {params}
         0000 01001 0001 00000 01111 {mid:08b} 0
         0000 01001 0001 00000 01111 {side:08b} 0"
    )
}

fn decode(audio: &[u8]) -> (PcmStream<Cursor<Vec<u8>>>, Vec<f32>) {
    let data = ims_movie(audio, audio.len() as u16);
    let mut stream = PcmStream::open(Cursor::new(data), None, DecodeConfig::default()).unwrap();
    let pcm: Vec<_> = stream.by_ref().collect();
    if let Some(err) = stream.take_error() {
        panic!("decode failed after {} samples: {err}", pcm.len());
    }
    assert_eq!(pcm.len(), 12 * 2048 * 2);
    assert!(pcm.iter().all(|s| s.abs() < 1.0));
    (stream, pcm)
}

#[test]
fn ims_mid_side_decodes_to_stereo_and_seeks_with_overlap() {
    // 2^((220-100)/4) / 2048 / 2^23 = 1/16 before the KBD window.
    let audio = pack(&format!("00 {}", stereo_data(220, "10")));
    let (mut stream, pcm) = decode(&audio);
    let info = stream.info();
    assert_eq!(info.codec, CodecKind::Ac4);
    assert_eq!((info.sample_rate, info.output_channels), (48_000, 2));
    assert_eq!(info.duration, Some(Duration::from_millis(512)));
    assert!(pcm.iter().any(|s| s.abs() > 0.01));
    for pair in pcm.chunks_exact(2) {
        assert!((pair[0] - 3.0 * pair[1]).abs() < 1e-5);
    }

    // 128 ms lands exactly on a sync sample, 129 ms inside it. Both
    // require the previous window even though every packet is intra.
    for ms in [128, 129, 0, 511, 512] {
        stream.try_seek(Duration::from_millis(ms)).unwrap();
        let from = ms as usize * 48 * 2;
        let tail: Vec<_> = stream.by_ref().collect();
        assert!(stream.take_error().is_none());
        assert!(tail == pcm[from..], "seek to {ms} ms");
    }
}

#[test]
fn ims_sap_predicts_the_side_signal_in_the_active_band() {
    // Table 48, Pseudocode 59. All six band pairs carry coefficients.
    // Five zero deltas then scale-factor symbol 65 (+5), giving gain 0.5
    // at band 10. The right channel cancels exactly: (1 - 0.5)M - S.
    let coded = stereo_data(220, "11 1 11111 0000101");
    let audio = pack(&format!("00 {coded}"));
    let (_, pcm) = decode(&audio);
    assert!(pcm.iter().step_by(2).any(|v| v.abs() > 0.01));
    assert!(pcm.iter().skip(1).step_by(2).all(|v| v.abs() < 1e-6));
}

fn aspx_audio() -> Vec<u8> {
    // Tables 22, 49–50, 52–57. Per-channel companding and one FIXFIX
    // envelope per channel, with an A-SPX crossover at subband 53.
    // Use a smaller coefficient here to leave headroom for expansion.
    let coded = stereo_data(168, "10");
    pack(&format!(
        "01 1 111 01 1 1 1 1 11 0 10  0 1 1
         {coded}
         101 00 0 00 0000 0000 00 0 0 0010111 0010111 10 10"
    ))
}

#[test]
fn ims_aspx_preserves_the_coded_low_band() {
    let (_, pcm) = decode(&aspx_audio());
    // After pre-roll, the 474.6 Hz component should invert over half
    // a period (51 samples). Silence or broadband noise fails this test.
    for channel in 0..2 {
        let samples = &pcm[3 * 2048 * 2 + channel..];
        let (mut power, mut lag) = (0.0, 0.0);
        for (a, b) in samples.iter().zip(&samples[2 * 51..]).step_by(2) {
            power += a * a;
            lag += a * b;
        }
        assert!(
            power > 1e-5 && lag < -0.8 * power,
            "power={power}, lag={lag}"
        );
    }
}

#[test]
fn damaged_aspx_payload_stops_or_yields_complete_finite_packets() {
    // A bit error can also form another valid code. In that case exercise
    // both the initial decode and the next frame's delayed control data.
    let audio = aspx_audio();
    for bit in 0..audio.len() * 8 {
        let mut damaged = audio.clone();
        damaged[bit / 8] ^= 1 << (bit % 8);
        let data = ims_movie(&damaged, damaged.len() as u16);
        let mut stream = PcmStream::open(Cursor::new(data), None, DecodeConfig::default()).unwrap();
        let mut count = 0;
        for x in stream.by_ref().take(2 * 2048 * 2) {
            assert!(x.is_finite() && x.abs() <= 1.0, "bit {bit}");
            count += 1;
        }
        assert_eq!(count % (2048 * 2), 0, "bit {bit}");
        if count < 2 * 2048 * 2 {
            assert!(stream.take_error().is_some(), "bit {bit}");
        }
    }
}

#[test]
fn audio_size_cannot_consume_metadata_or_the_next_access_unit() {
    let audio = pack(&format!("00 {}", stereo_data(188, "10")));
    // One missing byte can be found physically in the substream but
    // lies outside the declared audio region. An oversized declaration
    // would extend into the next packet of the same mdat.
    for declared in [(audio.len() - 1) as u16, 0x7fff] {
        let data = ims_movie(&audio, declared);
        let mut stream = PcmStream::open(Cursor::new(data), None, DecodeConfig::default()).unwrap();
        assert!(stream.try_next().is_err());
        assert_eq!(stream.next(), None);
    }
}
