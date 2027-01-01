//! Local ATSC 3.0 captures. Set LUMA_AC4_TS_DIR to checks/tmp/vectors/ac4.
//! cargo test --offline --release -p luma-codec --test ac4_ts -- --ignored --nocapture
//! For diagnosis, set LUMA_AC4_TS_PID=32 or 33 (hex), LUMA_AC4_TS_LIMIT=N
//! or LUMA_AC4_TS_CAPTURE=1 to save interleaved f32le under checks/tmp.

use luma_codec::{
    AudioDecoder, DecodeConfig, OutputMode, Packet, PcmBuffer,
    ac4::{Ac4Decoder, sync, toc},
};
use rustfft::{FftPlanner, num_complex::Complex32};
use std::{
    env,
    fs::{self, File},
    io::{BufWriter, Write},
    path::Path,
};

const PHASE: [u32; 5] = [1601, 1602, 1601, 1602, 1602];
const RATE: u32 = 48_000;

// The captures carry one complete sync frame per private_stream_1 PES.
// Check continuity and the declared PES size so transport loss cannot be
// mistaken for a decoder failure, or silently omitted from the totals.
fn demux(ts: &[u8], pid: u16, partial_tail: bool) -> Vec<Vec<u8>> {
    let mut frames: Vec<Vec<u8>> = Vec::new();
    let mut remaining = 0;
    let mut next = None;
    for packet in ts.chunks_exact(188) {
        assert_eq!(packet[0], 0x47);
        if u16::from_be_bytes([packet[1], packet[2]]) & 0x1fff != pid || packet[3] & 16 == 0 {
            continue;
        }
        assert_eq!(packet[1] & 128, 0, "transport_error_indicator");
        let cc = packet[3] & 15;
        assert_eq!(next.unwrap_or(cc), cc, "discontinuous TS");
        next = Some((cc + 1) & 15);
        let offset = if packet[3] & 32 != 0 {
            5 + usize::from(packet[4])
        } else {
            4
        };
        let mut data = &packet[offset..];
        if packet[1] & 64 != 0 {
            assert_eq!(remaining, 0, "incomplete internal PES");
            assert_eq!(&data[..4], &[0, 0, 1, 0xbd]);
            let header = 9 + usize::from(data[8]);
            remaining = usize::from(u16::from_be_bytes([data[4], data[5]])) + 6 - header;
            frames.push(Vec::with_capacity(remaining));
            data = &data[header..];
        }
        assert!(data.len() <= remaining);
        frames.last_mut().unwrap().extend_from_slice(data);
        remaining -= data.len();
    }
    if partial_tail {
        // The recording ends 72 bytes before the final 0x32 PES ends.
        assert_eq!(remaining, 72);
        assert_eq!(frames.pop().unwrap().len(), 722);
    } else {
        assert_eq!(remaining, 0);
    }
    frames
}

struct Capture {
    name: &'static str,
    first_seq: usize,
    packets: [usize; 2],
    samples: [usize; 2],
}

fn decode(clip: &Capture, pid: u16, frames: &[Vec<u8>], mode: OutputMode) -> Vec<f32> {
    let surround = pid == 0x32 && mode == OutputMode::MultichannelPassthrough;
    let channels = if surround { 6 } else { 2 };
    let config = DecodeConfig {
        output_mode: mode,
        ..Default::default()
    };
    let mut decoder =
        Ac4Decoder::from_frame(sync::sample_payload(&frames[0]).unwrap(), config).unwrap();
    assert_eq!(usize::from(decoder.channels()), channels);
    assert_eq!(decoder.sample_rate(), RATE);
    let mut out = PcmBuffer::default();
    let mut pcm = Vec::new();
    let mut timing = toc::Timing::default();
    for (index, frame) in frames.iter().enumerate() {
        let (data, used) = sync::parse(frame).unwrap();
        assert_eq!(used, frame.len());
        let mut header = toc::parse_header(data).unwrap();
        timing.update(&mut header);
        let seq = clip.first_seq + index;
        assert_eq!(usize::from(header.sequence_counter), (seq - 1) % 1020 + 1);
        assert_eq!(header.frame_rate_index, 3);
        let duration_samples = PHASE[seq % 5];
        assert_eq!(
            header.duration_samples, duration_samples,
            "phase at {index}"
        );
        let packet = Packet {
            data,
            pts_samples: (pcm.len() / channels) as u64,
            duration_samples,
            is_keyframe: header.iframe_global,
        };
        out.samples.clear();
        decoder
            .decode_packet(&packet, &mut out)
            .unwrap_or_else(|e| {
                panic!(
                    "{} pid {pid:#x} {mode:?} packet {index} seq {}: {e}",
                    clip.name, header.sequence_counter
                )
            });
        assert_eq!(out.sample_rate, RATE);
        assert_eq!(usize::from(out.channels), channels);
        assert_eq!(
            out.samples.len(),
            channels * duration_samples as usize,
            "packet {index}"
        );
        assert!(out.samples.iter().all(|x| x.is_finite() && x.abs() <= 1.));
        pcm.extend_from_slice(&out.samples);
    }
    let label = format!("{}-{pid:x}-{channels}", clip.name);
    eprintln!(
        "{label}: packets={} samples/ch={} phase={} duration={:.6}s",
        frames.len(),
        pcm.len() / channels,
        clip.first_seq % 5,
        (pcm.len() / channels) as f64 / f64::from(RATE)
    );
    if env::var("LUMA_AC4_TS_CAPTURE").as_deref() == Ok("1") {
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../checks/tmp")
            .join(format!("ac4-ts-{label}.f32"));
        assert!(!path.is_symlink());
        let mut file = BufWriter::new(File::create(path).unwrap());
        for x in &pcm {
            file.write_all(&x.to_le_bytes()).unwrap();
        }
        file.flush().unwrap();
    }
    let track = usize::from(pid == 0x33);
    if frames.len() == clip.packets[track] {
        assert_eq!(pcm.len() / channels, clip.samples[track]);
        levels(&label, &pcm, channels);
    }
    pcm
}

fn levels(label: &str, pcm: &[f32], channels: usize) {
    let n = pcm.len() / channels;
    let mut power = vec![0f64; channels];
    let mut peak = vec![0f32; channels];
    for frame in pcm.chunks_exact(channels) {
        for (i, &x) in frame.iter().enumerate() {
            power[i] += f64::from(x).powi(2);
            peak[i] = peak[i].max(x.abs());
        }
    }
    let rms: Vec<_> = power.iter().map(|p| (p / n as f64).sqrt()).collect();
    eprintln!("{label}: RMS={rms:.8?} peak={peak:.8?}");
    assert!(rms[0] > 0.001 && rms[1] > 0.001);
    if channels == 6 {
        // WJCT has no coded ASF energy outside L/R in these 869 frames.
        // A-SPX can still synthesize a very low noise floor on FC/SL/SR.
        if label.starts_with("WJCT-") {
            assert_eq!(peak[3], 0.);
            assert!(rms[2..].iter().all(|&x| x < 1e-6), "5.1 channel leakage");
        } else {
            assert!(rms.iter().all(|&x| x > 1e-4), "missing 5.1 channel");
        }
    }
    // Parseval power in the combined front pair, with a periodic Hann window.
    const N: usize = 4096;
    let fft = FftPlanner::<f32>::new().plan_fft_forward(N);
    let mut bins = vec![Complex32::default(); N];
    let mut bands = [0f64; 3];
    for block in pcm.chunks_exact(channels * N) {
        for ch in 0..2 {
            for (i, bin) in bins.iter_mut().enumerate() {
                let window = 0.5 - 0.5 * (std::f32::consts::TAU * i as f32 / N as f32).cos();
                *bin = Complex32::new(block[i * channels + ch] * window, 0.);
            }
            fft.process(&mut bins);
            for (i, z) in bins[..=N / 2].iter().enumerate() {
                let hz = i * RATE as usize / N;
                if (16_000..21_000).contains(&hz) {
                    bands[usize::from(hz >= 19_000) + usize::from(hz >= 20_000)] +=
                        2. * f64::from(z.norm_sqr());
                }
            }
        }
    }
    let dbfs = bands.map(|p| 10. * (p / (2. * (n / N) as f64 * (N * N) as f64 * 0.375)).log10());
    eprintln!("{label}: front pair 16-19, 19-20, 20-21 kHz dBFS={dbfs:.3?}");
    if channels == 6 {
        // Bypassing the HF generator puts all three below -136 dBFS.
        assert!(dbfs[1] > -130. && dbfs[1] > dbfs[2] + 5., "A-SPX bandwidth");
    }
}

// Validate the actual channel routing and metadata independently of the
// alternative stereo track. The latter is separately encoded and mixed.
fn check_matrix(clip: &Capture, native: &[f32], mix: &[f32]) {
    use std::f32::consts::FRAC_1_SQRT_2 as G;
    assert_eq!(native.len(), 3 * mix.len());
    let mut worst = 0f32;
    let mut count = 0usize;
    // Skip initial metadata acquisition and the filter bank warm-up. Native
    // clipping loses information before the PCM can be remixed in this test.
    for (frame, actual) in native
        .chunks_exact(6)
        .zip(mix.chunks_exact(2))
        .skip(RATE as usize)
    {
        if frame.iter().any(|x| x.abs() == 1.) {
            continue;
        }
        let [l, r, c, lfe, ls, rs]: [f32; 6] = frame.try_into().unwrap();
        let expected = if clip.name == "atsc3-aspx-num-env" {
            // Lt/Rt II with -7.5 dB LFE. The surround pair has asymmetric
            // +1.8 and -3.2 dB gains on the direct and cross paths.
            let common = c * G + lfe * 0.4216965;
            [
                l + common - G * (1.2302688 * ls + 0.691831 * rs),
                r + common + G * (1.2302688 * rs + 0.691831 * ls),
            ]
        } else {
            // Lo/Ro, LFE omitted.
            [l + G * (c + ls), r + G * (c + rs)]
        };
        for (got, want) in actual.iter().zip(expected) {
            worst = worst.max((got - want.clamp(-1., 1.)).abs());
        }
        count += 1;
    }
    if count > 0 {
        eprintln!(
            "{}: matrix check n={count} max_abs_error={worst:.9}",
            clip.name
        );
        assert!(worst < 2e-6, "5.1 routing or downmix coefficients");
    }
}

fn run(clip: Capture) {
    let dir = env::var_os("LUMA_AC4_TS_DIR").expect("set LUMA_AC4_TS_DIR");
    let ts = fs::read(Path::new(&dir).join(format!("{}.ts", clip.name))).unwrap();
    let pid_filter = env::var("LUMA_AC4_TS_PID")
        .ok()
        .map(|v| u16::from_str_radix(v.trim_start_matches("0x"), 16).unwrap());
    assert!(matches!(pid_filter, None | Some(0x32 | 0x33)));
    let limit = env::var("LUMA_AC4_TS_LIMIT")
        .ok()
        .map(|v| v.parse::<usize>().unwrap())
        .unwrap_or(usize::MAX);
    assert!(limit > 0);
    let mut stereo = Vec::new();
    for (track, pid) in [0x32, 0x33].into_iter().enumerate() {
        if pid_filter.is_some_and(|v| v != pid) {
            continue;
        }
        let mut frames = demux(&ts, pid, clip.name == "atsc3-aspx-num-env" && track == 0);
        assert_eq!(frames.len(), clip.packets[track]);
        frames.truncate(limit);
        let native =
            (track == 0).then(|| decode(&clip, pid, &frames, OutputMode::MultichannelPassthrough));
        let pcm = decode(&clip, pid, &frames, OutputMode::StereoDownmix);
        if let Some(native) = native {
            check_matrix(&clip, &native, &pcm);
        }
        stereo.push(pcm);
    }
    // These fixed offsets come from cross-correlating the decoded stereo
    // pairs over +/- 100 ms. Equal PES PTS does not imply identical content.
    // KDAF shows little common signal, so only log its correlation.
    if let [mix, reference] = &stereo[..] {
        let (lag, floor): (i32, f64) = match clip.name {
            "WJCT" => (1374, 0.98),
            "atsc3-aspx-num-env" => (-3257, 0.80),
            _ => (-282, -1.),
        };
        let overlap = mix.len().min(reference.len());
        if overlap <= 2 * lag.unsigned_abs() as usize {
            return;
        }
        let mix = &mix[2 * lag.max(0) as usize..overlap];
        let reference = &reference[2 * (-lag).max(0) as usize..overlap];
        let (mut xx, mut yy, mut xy, mut err, mut sx, mut sy) = (0., 0., 0., 0., 0., 0.);
        for (&x, &y) in mix.iter().zip(reference) {
            let (x, y) = (f64::from(x), f64::from(y));
            sx += x;
            sy += y;
            xx += x * x;
            yy += y * y;
            xy += x * y;
            err += (x - y).powi(2);
        }
        let n = mix.len().min(reference.len()) as f64;
        let scale = ((xx - sx * sx / n) * (yy - sy * sy / n)).sqrt();
        if scale > 0. {
            let correlation = (xy - sx * sy / n) / scale;
            eprintln!(
                "{}: lag={lag} Pearson={correlation:.6} RMSE={:.8}",
                clip.name,
                (err / n).sqrt()
            );
            if limit >= clip.packets[1] {
                assert!(correlation > floor);
            }
        }
    }
}

#[test]
#[ignore = "requires KDAF.ts in LUMA_AC4_TS_DIR"]
fn kdaf() {
    run(Capture {
        name: "KDAF",
        first_seq: 600,
        packets: [900, 900],
        samples: [1_441_440, 1_441_440],
    });
}

#[test]
#[ignore = "requires WJCT.ts in LUMA_AC4_TS_DIR"]
fn wjct() {
    run(Capture {
        name: "WJCT",
        first_seq: 640,
        packets: [869, 870],
        samples: [1_391_790, 1_393_392],
    });
}

#[test]
#[ignore = "requires atsc3-aspx-num-env.ts in LUMA_AC4_TS_DIR"]
fn atsc3_aspx_num_env() {
    run(Capture {
        name: "atsc3-aspx-num-env",
        first_seq: 298,
        packets: [1349, 1350],
        samples: [2_160_559, 2_162_160],
    });
}
