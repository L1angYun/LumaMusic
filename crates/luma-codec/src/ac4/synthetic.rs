//! Complete raw frames made from independently specified syntax fields.
//! No encoder or local media are required for these tests.

use super::{Ac4Decoder, toc};
use crate::{
    AudioDecoder, DecodeConfig, OutputMode, Packet, PcmBuffer, PcmStream, probe_tests::movie,
};
use std::{io::Cursor, time::Duration};

fn pack(fields: &str) -> Vec<u8> {
    let bits = fields.split_whitespace().collect::<String>();
    bits.as_bytes()
        .chunks(8)
        .map(|chunk| {
            let n = u8::from_str_radix(std::str::from_utf8(chunk).unwrap(), 2).unwrap();
            n << (8 - chunk.len())
        })
        .collect()
}

// One v1 presentation and one channel-coded group. The index table starts
// with presentation metadata followed by 1, 2 or 4 consecutive audio
// substreams (Part 1, Table 87), and optionally an HSF extension.
fn frame(
    fri: u8,
    seq: u16,
    rate: u32,
    mode: &str,
    cores: &[Vec<u8>],
    hsf: Option<&[u8]>,
) -> Vec<u8> {
    let (fs, multiplier) = match rate {
        44_100 => (0, ""),
        48_000 => (1, "0"),
        96_000 => (1, "10"),
        192_000 => (1, "11"),
        _ => unreachable!(),
    };
    let rates = match (fri, cores.len()) {
        (13, 1) => "",
        (7..=9, 1) => "00",
        (_, 1) => "0",
        (2..=4, 2) => "10",
        (2..=4, 4) => "11",
        (0 | 1 | 7..=9, 2) => "1",
        _ => unreachable!(),
    };
    let flags = "1".repeat(cores.len());
    let extension = match (hsf.is_some(), cores.len()) {
        (false, _) => "",
        (true, 1) => "10",      // substream 2
        (true, 2) => "11 00 0", // substream 3
        (true, 4) => "11 10 0", // substream 5
        _ => unreachable!(),
    };
    let mut streams = vec![vec![0; 5]];
    for core in cores {
        let mut substream = ((core.len() as u16) << 1).to_be_bytes().to_vec();
        substream.extend(core);
        substream.extend([0; 3]); // no mix gains
        streams.push(substream);
    }
    if let Some(data) = hsf {
        streams.push(data.to_vec());
    }
    let count = match streams.len() {
        2 => "10",
        3 => "11",
        4 => "00 00 0",
        5 => "00 01 0",
        6 => "00 10 0",
        _ => unreachable!(),
    };
    let mut fields = format!(
        "10 {seq:010b} 0 {fs} {fri:04b} 1 1 0 0
         1 10 000 0 {rates} 00 000 0 0000 0 000 0 0 0 1 00
         1 {} 1 1 {mode} {multiplier} 0 {flags} 01 {extension} 0 {count}",
        u8::from(hsf.is_some())
    );
    for stream in &streams {
        fields.push_str(&format!(" 0 {:010b}", stream.len()));
    }
    let mut raw = pack(&fields);
    raw.extend(streams.into_iter().flatten());
    let parsed = toc::parse(&raw).unwrap();
    assert_eq!(
        parsed.presentations[0].frame_rate_factor as usize,
        cores.len()
    );
    raw
}

// One four-line band, HCB 1 symbol 67 (+1,0,0,0), no spectral noise
// fill. An increment of four scale factor steps doubles the amplitude.
fn line(scale: u8) -> String {
    format!("0001 00000 01111 {scale:08b} 0")
}

fn pair(a: u8, b: u8) -> String {
    format!("1 1 000001 00 {} {}", line(a), line(b))
}

fn mono(scale: u8) -> String {
    format!("0 1 000001 {}", line(scale))
}

fn decode(decoder: &mut Ac4Decoder, raw: &[u8], pts: u64, duration: u32) -> Vec<f32> {
    let packet = Packet {
        data: raw,
        pts_samples: pts,
        duration_samples: duration,
        is_keyframe: true,
    };
    let mut pcm = PcmBuffer::default();
    decoder.decode_packet(&packet, &mut pcm).unwrap();
    assert_eq!(pcm.channels, decoder.channels());
    assert_eq!(pcm.sample_rate, decoder.sample_rate());
    assert_eq!(pcm.samples.len(), duration as usize * pcm.channels as usize);
    assert!(pcm.samples.iter().all(|x| x.is_finite() && x.abs() < 1.));
    pcm.samples
}

// A single transform spanning one core. Code 2 uses a three-bit section
// length increment, unlike code 3 and long windows (Tables 37 and 39).
fn simple_stereo(base: usize) -> Vec<u8> {
    let (window, width) = match base {
        384 | 512 => ("10", 3),
        768 | 960 | 1024 => ("11", 5),
        1536 | 1920 | 2048 => ("1", 5),
        _ => unreachable!(),
    };
    let section = format!("0001 {} 01111 11001000 0", "0".repeat(width));
    pack(&format!("00 1 {window} 000001 00 {section} {section}"))
}

// A segment may begin with a nonzero sequence counter. The run of zeros
// puts splice markers at possible pre-roll points, including phase 4.
fn fractional_movie(rate: u32) -> Vec<u8> {
    let mut dsi = pack("001 0000010 1 0011 000000000 0 00");
    dsi.resize(12, 0);
    let raw = |seq| frame(3, seq, rate, "10", &[simple_stereo(1536)], None);
    let mut data = movie(b"ac-4", b"dac4", &dsi, &raw(3), 8008);
    let mdhd = data.windows(4).position(|w| w == b"mdhd").unwrap();
    data[mdhd + 16..mdhd + 20].copy_from_slice(&240_000u32.to_be_bytes());
    let movie = crate::container::mp4::parse(&data).unwrap();
    let frames = &movie.tracks[0].samples;
    for (sample, seq) in frames.iter().zip([3, 4, 5, 6, 7, 0, 0, 0, 0, 0, 13, 14]) {
        data[sample.range.clone()].copy_from_slice(&raw(seq));
    }
    data
}

#[test]
fn fractional_mp4_preserves_first_phase_and_splice_phase_after_seek() {
    for (rate, period) in [
        (48_000, [1601, 1602, 1601, 1602, 1602]),
        (96_000, [3203, 3203, 3203, 3203, 3204]),
        (192_000, [6406, 6406, 6407, 6406, 6407]),
    ] {
        let data = fractional_movie(rate);
        let mut stream =
            PcmStream::open(Cursor::new(&data), None, DecodeConfig::default()).unwrap();
        let reference: Vec<_> = stream.by_ref().collect();
        assert!(stream.take_error().is_none(), "decode at {rate} Hz");
        let sample_offset = |end| (0..end).map(|i| period[(3 + i) % 5]).sum::<usize>();
        let time =
            |n: usize| Duration::from_nanos((n as u64 * 1_000_000_000).div_ceil(rate as u64));
        assert_eq!(reference.len(), 2 * sample_offset(12));
        assert_eq!(stream.total_duration(), Some(time(sample_offset(12))));
        for offset in [
            sample_offset(9),
            sample_offset(10) + 13,
            0,
            sample_offset(12),
        ] {
            stream.try_seek(time(offset)).unwrap();
            let tail: Vec<_> = stream.by_ref().collect();
            assert!(
                stream.take_error().is_none(),
                "seek at {rate} Hz to {offset}"
            );
            assert!(tail == reference[2 * offset..]);
        }
    }
}

#[test]
fn fractional_clock_survives_a_skipped_packet_before_a_splice() {
    let mut data = fractional_movie(48_000);
    let track = crate::container::mp4::parse(&data)
        .unwrap()
        .tracks
        .remove(0);
    let frame = &mut data[track.samples[5].range.clone()];
    let audio = toc::parse(frame).unwrap().substreams[1].start + 2;
    // An impossible max_sfb=63 for a 1536-sample transform.
    frame[audio..audio + 2].copy_from_slice(&[0x3f, 0xc0]);
    let config = DecodeConfig {
        strict_crc: false,
        ..DecodeConfig::default()
    };
    let mut stream = PcmStream::open(Cursor::new(data), None, config).unwrap();
    // Two complete periods plus two 1602-sample packets, minus packet 5.
    assert_eq!(stream.by_ref().count(), (2 * 8008 + 1602) * 2);
    assert!(stream.take_error().is_none());
}

#[test]
fn fractional_48k_index_is_validated_before_converting_to_high_rates() {
    for rate in [96_000, 192_000] {
        let data = fractional_movie(rate);
        let open = |gap: u64, last: u32| {
            let mut track = crate::container::mp4::parse(&data)
                .unwrap()
                .tracks
                .remove(0);
            track.timescale = 48_000;
            let mut end = 9;
            for (i, sample) in track.samples.iter_mut().enumerate() {
                sample.pts = end;
                sample.duration = [1602, 1602, 1601, 1602, 1601][i % 5];
                end += u64::from(sample.duration);
            }
            track.samples[2].pts += gap;
            track.samples.last_mut().unwrap().duration = last;
            let first = &data[track.samples[0].range.clone()];
            let config = DecodeConfig::default();
            let decoder = Ac4Decoder::from_frame(first, config).unwrap();
            PcmStream::with_decoder(Cursor::new(&data), track, Box::new(decoder), config)
        };
        let mut stream = open(0, 1602).unwrap();
        let count = stream.by_ref().count();
        assert!(stream.take_error().is_none());
        assert_eq!(count, 2 * if rate == 96_000 { 38_439 } else { 76_877 });
        assert!(open(1, 1602).is_err());
        assert!(open(0, 1601).is_err());
    }
}

#[test]
fn all_frame_rates_and_packed_cores_produce_exact_pcm_durations() {
    // One five-frame period, TS 103 190-1 Table 83 and Part 2 Table 47.
    let cases = [
        (1920, [2002; 5]),
        (1920, [2000; 5]),
        (2048, [1920; 5]),
        (1536, [1601, 1602, 1601, 1602, 1602]),
        (1536, [1600; 5]),
        (960, [1001; 5]),
        (960, [1000; 5]),
        (1024, [960; 5]),
        (768, [800, 801, 801, 801, 801]),
        (768, [800; 5]),
        (512, [480; 5]),
        (384, [400, 400, 401, 400, 401]),
        (384, [400; 5]),
        (2048, [2048; 5]),
    ];
    for (fri, (base, durations)) in cases.into_iter().enumerate() {
        let max_factor = match fri {
            2..=4 => 4,
            0 | 1 | 7..=9 => 2,
            _ => 1,
        };
        for factor in [1, 2, 4].into_iter().filter(|&n| n <= max_factor) {
            let cores = vec![simple_stereo(base / factor); factor];
            let raw = |seq| frame(fri as u8, seq, 48_000, "10", &cores, None);
            let mut decoder = Ac4Decoder::from_frame(&raw(0), DecodeConfig::default()).unwrap();
            assert_eq!((decoder.channels(), decoder.sample_rate()), (2, 48_000));
            let mut pts = 0;
            for (seq, duration) in durations.into_iter().enumerate() {
                let pcm = decode(&mut decoder, &raw(seq as u16), pts, duration);
                assert!(
                    pcm.iter().any(|x| x.abs() > 1e-6),
                    "fri {fri}, factor {factor}"
                );
                pts += u64::from(duration);
            }
        }
    }
}

#[test]
fn an_invalid_final_core_cannot_be_replaced_by_repeating_the_first() {
    let mut cores = vec![simple_stereo(384); 4];
    cores[3].truncate(1);
    let raw = frame(4, 0, 48_000, "10", &cores, None);
    let mut decoder = Ac4Decoder::from_frame(&raw, DecodeConfig::default()).unwrap();
    let packet = Packet {
        data: &raw,
        pts_samples: 0,
        duration_samples: 1600,
        is_keyframe: true,
    };
    let mut pcm = PcmBuffer::default();
    assert!(decoder.decode_packet(&packet, &mut pcm).is_err());
    assert!(pcm.samples.is_empty());
}

#[test]
fn sampling_frequency_flags_change_the_transform_and_output_clock() {
    for (rate, hsf, samples) in [
        (44_100, None, 2048),
        (96_000, None, 4096),
        (96_000, Some(&[0][..]), 4096),
        (192_000, None, 8192),
        (192_000, Some(&[0][..]), 8192),
    ] {
        let raw = frame(13, 0, rate, "10", &[simple_stereo(2048)], hsf);
        let mut decoder = Ac4Decoder::from_frame(&raw, DecodeConfig::default()).unwrap();
        assert_eq!(decoder.sample_rate(), rate);
        let pcm = decode(&mut decoder, &raw, 0, samples);
        assert!(pcm.iter().any(|x| x.abs() > 1e-6));
    }
}

#[test]
fn hsf_only_line_above_24_khz_survives_the_extension_substream() {
    // Table B.4: 63 silent bands cover the 2048 low-frequency lines.
    // The first additional band holds 128 lines. Only its first HCB1
    // quad is nonzero, so discarding the HSF substream would mute both
    // channels. Section increments and reference scale stay in the core.
    let track = "0000 11111 11111 00000 0001 00000 11011100 0";
    let audio = [pack(&format!("00 1 1 111111 00 {track} {track}"))];
    let band = format!("01111 {}", "1".repeat(31));
    let extra = pack(&format!("000001 {band} {band}"));
    for rate in [96_000, 192_000] {
        let raw = frame(13, 0, rate, "10", &audio, Some(&extra));
        let mut decoder = Ac4Decoder::from_frame(&raw, DecodeConfig::default()).unwrap();
        let pcm = decode(&mut decoder, &raw, 0, 2048 * (rate / 48_000));
        // Half a period at the band edge spans two or four PCM frames.
        let lag = 2 * (rate / 48_000) as usize;
        let power = pcm.iter().map(|v| v * v).sum::<f32>();
        let dot = pcm.iter().zip(&pcm[lag..]).map(|(x, y)| x * y).sum::<f32>();
        assert!(
            power > 0.01 && dot < -0.99 * power,
            "{rate}: {power}, {dot}"
        );
    }
}

fn simple_51(alternate: bool) -> Vec<u8> {
    // Table 180, coding_config=0. Both orders carry L,R,C,LFE,Ls,Rs
    // at relative gains 1,2,4,8,16,32 after remapping.
    let (first, second) = if alternate {
        (pair(192, 208), pair(196, 212))
    } else {
        (pair(192, 196), pair(208, 212))
    };
    pack(&format!(
        "000 001 {} 00 {} {first} {second} {}",
        line(204),
        u8::from(alternate),
        mono(200)
    ))
}

#[test]
fn mp4_51_overrides_stereo_sample_entry_and_renders_both_pair_orders() {
    // dac4 v1, single channel-coded mode 4 presentation. The MP4 helper
    // deliberately writes channelcount=2 into the AudioSampleEntry.
    let mut dsi = pack("001 0000010 1 1101 000000001 0 00");
    dsi.resize(12, 0);
    let presentation = pack(
        "11111 000 0 00 00 00000 0000000000 1 00100
         000000 000000000000000111 0 0
         1 0 1 00000001 00 0 000000 000000000000000111 0
         0 0 0 0",
    );
    dsi.extend([1, presentation.len() as u8]);
    dsi.extend(presentation);
    for alternate in [false, true] {
        let raw = frame(13, 0, 48_000, "1110", &[simple_51(alternate)], None);
        let data = movie(b"ac-4", b"dac4", &dsi, &raw, 2048);
        let decode = |output_mode, channels| {
            let config = DecodeConfig {
                output_mode,
                ..Default::default()
            };
            let mut stream = PcmStream::open(Cursor::new(&data), None, config).unwrap();
            assert_eq!(stream.info().source_channels, 6);
            assert_eq!(stream.info().output_channels, channels);
            let samples: Vec<_> = stream.by_ref().collect();
            assert!(stream.take_error().is_none());
            assert_eq!(samples.len(), 12 * 2048 * channels as usize);
            samples
        };
        let native = decode(OutputMode::MultichannelPassthrough, 6);
        let mixed = decode(OutputMode::StereoDownmix, 2);
        assert!(native.iter().any(|x| x.abs() > 0.001));
        for (s, m) in native.chunks_exact(6).zip(mixed.chunks_exact(2)) {
            for (ch, &v) in s.iter().enumerate() {
                assert!((v - s[0] * (1 << ch) as f32).abs() < 1e-6);
            }
            for ch in 0..2 {
                // No LFE gain was signalled. Tables 149, 149a and 218.
                let lo_ro = s[ch] + (s[2] + s[4 + ch]) * std::f32::consts::FRAC_1_SQRT_2;
                assert!((m[ch] - lo_ro).abs() < 1e-6);
            }
        }
    }
}

#[test]
fn signalled_lfe_gain_reaches_both_outputs_and_persists_into_the_next_frame() {
    let audio = [simple_51(false)];
    let mut first = frame(13, 0, 48_000, "1110", &audio, None);
    let metadata = toc::parse(&first).unwrap().substreams[0].clone();
    // Mute centre and surrounds. The LFE gain is 5.5 - 13 = -7.5 dB.
    first[metadata].copy_from_slice(&pack("0 1100000 0 00000 0 0 1 111 111 0 1 01101 01 0 0"));
    let second = frame(13, 1, 48_000, "1110", &audio, None);
    let config = DecodeConfig {
        output_mode: OutputMode::MultichannelPassthrough,
        ..Default::default()
    };
    let mut native = Ac4Decoder::from_frame(&first, config).unwrap();
    let mut mixed = Ac4Decoder::from_frame(&first, DecodeConfig::default()).unwrap();
    for (pts, packet) in [(0, first), (2048, second)] {
        let input = decode(&mut native, &packet, pts, 2048);
        let output = decode(&mut mixed, &packet, pts, 2048);
        for (s, m) in input.chunks_exact(6).zip(output.chunks_exact(2)) {
            for ch in 0..2 {
                assert!((m[ch] - s[ch] - 0.421_696_5 * s[3]).abs() < 1e-6);
            }
        }
    }
}

// Tables 50–56: crossover at QMF subband 53, a single FIXFIX envelope,
// no balance, harmonics, FIC or TIC. Signal and noise use frequency deltas.
const ASPX_CFG: &str = "1 111 01 1 1 1 1 11 0 10";
const ASPX_PAIR: &str = "101 00 0 00 0000 0000 00 0 0 0010111 0010111 10 10";
const ASPX_MONO: &str = "101 00 00 00 0 0 0 0010111 10";

#[test]
fn short_aspx_seek_restores_the_alignment_and_filter_histories() {
    // 120 fps, one 384-sample transform, six QMF slots, d_ctrl = 4.
    // Repeating intra frames makes every MP4 packet a legal seek point.
    let line = "0001 000 01111 11001000 0";
    let audio = pack(&format!(
        "01 {ASPX_CFG} 1 0 0 1 10 000001 00 {line} {line} {ASPX_PAIR}"
    ));
    let raw = frame(12, 0, 48_000, "10", &[audio], None);
    let mut dsi = pack("001 0000010 1 1100 000000000 0 00");
    dsi.resize(12, 0);
    let data = movie(b"ac-4", b"dac4", &dsi, &raw, 400);
    let mut stream = PcmStream::open(Cursor::new(data), None, DecodeConfig::default()).unwrap();
    let reference: Vec<_> = stream.by_ref().collect();
    assert!(stream.take_error().is_none());
    assert_eq!(reference.len(), 12 * 400 * 2);
    let offset = 3600; // 75 ms, packet 9
    assert!(reference[2 * offset..].iter().any(|x| x.abs() > 1e-4));
    stream.try_seek(Duration::from_millis(75)).unwrap();
    for (i, &expected) in reference[2 * offset..].iter().enumerate() {
        let sample = stream.try_next().unwrap().unwrap();
        assert!(
            (sample - expected).abs() < 1e-5,
            "sample {i}: {sample} vs {expected}"
        );
    }
    assert_eq!(stream.try_next().unwrap(), None);
}

fn coupled(surround: bool, mode: u8) -> Vec<u8> {
    // Tables 59–65, 143, 197, 205: 7 coarse parameter bands, smooth
    // interpolation, one set. In partial mode QMF band 8 starts at
    // parameter band 4. Alpha q=8 and beta q=0 both use a one-bit
    // zero F0 code, followed by a one-bit zero DF per remaining band.
    let (cfg, data) = match mode {
        1 => ("", String::new()),
        2 => ("111 111", "0".repeat(2 + 2 * 4)),
        3 => ("111", "0".repeat(2 + 2 * 8)),
        4 => {
            // A.46, A.48, A.52, A.54: beta3 q=0 and six nonzero
            // gamma parameters (q=+1), each with six zero differences.
            let alpha_beta = "0".repeat(2 + 4 * 8);
            let gamma = "0 101 111111 ".repeat(6);
            ("1111", format!("{alpha_beta} 0 00001 111111 {gamma}"))
        }
        _ => unreachable!(),
    };
    let a = line(200);
    let b = line(196);
    let ab = pair(200, 196);
    let c = mono(192);
    if !surround {
        let core = match mode {
            2 => format!("1 1 000001 000001 00 {a} {b}"),
            3 => mono(200),
            _ => unreachable!(),
        };
        return pack(&format!(
            "{mode:02b} {ASPX_CFG} {cfg} 00 {core} {ASPX_MONO} {data}"
        ));
    }
    // LFE precedes companding_control. Disable companding and averaging
    // so that relative amplitudes can be checked after reconstruction.
    let prefix = format!("{mode:03b} {ASPX_CFG} {cfg} 001 {} 1 0 0", line(192));
    let fields = match mode {
        1 => format!("{prefix} 00 0 {ab} {ab} {c} {ASPX_PAIR} {ASPX_PAIR} {ASPX_MONO}"),
        2 | 3 => {
            let sides = if mode == 2 {
                format!("00001 00 00 {} {}", line(196), line(192))
            } else {
                String::new()
            };
            format!("{prefix} 0 {ab} {sides} {c} {ASPX_PAIR} {ASPX_MONO} {data} {data}")
        }
        4 => format!("{prefix} {ab} {ASPX_PAIR} {data}"),
        _ => unreachable!(),
    };
    pack(&fields)
}

#[test]
fn aspx_and_all_coupled_elements_reconstruct_active_channels() {
    let config = DecodeConfig {
        output_mode: OutputMode::MultichannelPassthrough,
        ..Default::default()
    };
    for (surround, mode) in [
        (false, 2),
        (false, 3),
        (true, 1),
        (true, 2),
        (true, 3),
        (true, 4),
    ] {
        let (ch_mode, channels) = if surround { ("1110", 6) } else { ("10", 2) };
        let audio = [coupled(surround, mode)];
        let raw = |seq| frame(13, seq, 48_000, ch_mode, &audio, None);
        let mut decoder = Ac4Decoder::from_frame(&raw(0), config).unwrap();
        assert_eq!(decoder.channels() as usize, channels);
        let mut pcm = Vec::new();
        for seq in 0..5 {
            pcm = decode(&mut decoder, &raw(seq), u64::from(seq) * 2048, 2048);
        }
        // The last packet is beyond IMDCT, QMF and control startup.
        let rms = |ch: usize| {
            (pcm[ch..]
                .iter()
                .step_by(channels)
                .map(|x| x * x)
                .sum::<f32>()
                / 2048.)
                .sqrt()
        };
        for ch in 0..channels {
            assert!(rms(ch) > 1e-6, "{ch_mode} codec {mode}, channel {ch}");
        }
        match (surround, mode) {
            // Partial mode keeps the coded low-band side at half level.
            (false, 2) => assert!((rms(0) / rms(1) - 3.).abs() < 0.01),
            // With neutral full coupling, left and right are identical.
            (false, 3) => assert!(pcm.chunks_exact(2).all(|s| (s[0] - s[1]).abs() < 1e-6)),
            // Pseudocode 117 boosts both reconstructed surrounds by sqrt(2).
            // Partial mode retains the same 3:1 M/S result as the pair.
            (true, 2 | 3) => {
                let expected = std::f32::consts::SQRT_2 / if mode == 2 { 3. } else { 1. };
                for ch in 0..2 {
                    assert!((rms(ch + 4) / rms(ch) - expected).abs() < 1e-5);
                }
            }
            // Pseudocode 118. Identical gammas and zero beta3 produce
            // identical fronts and a centre at twice the surround level.
            (true, 4) => {
                assert!((rms(0) / rms(1) - 1.).abs() < 1e-5);
                assert!((rms(2) / rms(4) - 2.).abs() < 1e-5);
            }
            _ => {}
        }
    }
}

#[test]
fn packed_cores_take_byte_aligned_blocks_from_the_hsf_index() {
    // Two 1024-base cores, one HSF substream. The first Table 17
    // block is only the six-bit zero plus padding. The second contains
    // equal M and S in the first HSF band. Table 114 mode 2 covers
    // every band, so the right signal cancels including above 24 kHz.
    let silence = pack("00 1 11 000000 00 00000000 0 00000000 0");
    let track = "0000 11111 10001 0001 00000 11011100 0";
    let signal = pack(&format!("00 1 11 110001 10 {track} {track}"));
    let band = format!("01111 {}", "1".repeat(31));
    let extra = pack(&format!("000000 00 000001 {band} {band}"));
    let raw = frame(2, 0, 96_000, "10", &[silence, signal], Some(&extra));
    let mut decoder = Ac4Decoder::from_frame(&raw, DecodeConfig::default()).unwrap();
    let pcm = decode(&mut decoder, &raw, 0, 3840);
    assert!(pcm[..3840].iter().all(|x| *x == 0.));
    assert!(pcm.iter().step_by(2).any(|x| x.abs() > 1e-4));
    assert!(pcm.iter().skip(1).step_by(2).all(|x| *x == 0.));
}
