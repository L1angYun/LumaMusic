//! Private QQ 3000 vector. Set LUMA_DTS_INPUT and LUMA_DTS_WAV in checks/tmp.
//! Set LUMA_DTS_SURROUND=1 to additionally measure all six discrete channels.
//! With it, LUMA_DTS_CAPTURE=1 also stores raw 5.1 f32le for local comparisons.
//! cargo test --offline --release -p luma-codec --test dts_local -- --ignored --nocapture

use luma_codec::{CodecKind, DecodeConfig, OutputMode, PcmStream, container::mp4};
use rustfft::{FftPlanner, num_complex::Complex32};
use std::{
    env,
    fs::File,
    io::{self, BufWriter, Write},
    path::Path,
    time::{Duration, Instant},
};

const RATE: u32 = 48_000;
const PACKETS: usize = 10_398;
const N: usize = 1_024;
const TOTAL: usize = PACKETS * N;
const DURATION: Duration = Duration::from_millis(221_824);
type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

// IEEE float WAV, preserving every decoded value without gain or dithering.
fn write_stereo(path: &Path, pcm: &[f32]) -> io::Result<()> {
    let checks = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../checks/tmp");
    assert_eq!(path.extension().and_then(|s| s.to_str()), Some("wav"));
    assert!(
        path.parent()
            .unwrap()
            .canonicalize()?
            .starts_with(checks.canonicalize()?)
    );
    assert!(!path.is_symlink());
    let mut w = BufWriter::new(File::create(path)?);
    let bytes = std::mem::size_of_val(pcm) as u32;
    w.write_all(b"RIFF")?;
    w.write_all(&(bytes + 50).to_le_bytes())?;
    w.write_all(b"WAVEfmt ")?;
    w.write_all(&18u32.to_le_bytes())?;
    w.write_all(&3u16.to_le_bytes())?;
    w.write_all(&2u16.to_le_bytes())?;
    w.write_all(&RATE.to_le_bytes())?;
    w.write_all(&(RATE * 8).to_le_bytes())?;
    w.write_all(&8u16.to_le_bytes())?;
    w.write_all(&32u16.to_le_bytes())?;
    w.write_all(&0u16.to_le_bytes())?;
    w.write_all(b"fact")?;
    w.write_all(&4u32.to_le_bytes())?;
    w.write_all(&(TOTAL as u32).to_le_bytes())?;
    w.write_all(b"data")?;
    w.write_all(&bytes.to_le_bytes())?;
    for sample in pcm {
        w.write_all(&sample.to_le_bytes())?;
    }
    w.flush()
}

fn read_packet(stream: &mut PcmStream<File>, i: usize, out: &mut [f32]) {
    for x in out {
        *x = stream
            .try_next()
            .unwrap_or_else(|e| panic!("packet {i}: {e}"))
            .unwrap_or_else(|| panic!("early EOF in packet {i}"));
    }
}

struct Levels {
    rms: f64,
    peak: f32,
    silent: usize,
    seam_ratio: f64,
    high_fraction: f64,
}

// Accumulate statistics separately from the timed decode. A six-channel
// measurement needs only one packet of extra PCM storage.
fn measure<const C: usize>(names: [&str; C], mut read: impl FnMut(usize, &mut [f32])) -> Levels {
    let mut packet = vec![0.; C * N];
    let mut previous = [0.; C];
    let mut peak = [0f32; C];
    let mut sums = [0f64; C];
    let mut products = [[0f64; C]; C];
    let mut steps = 0.;
    let mut seams = 0.;
    let mut silent = 0;
    let mut full_scale = 0;
    let mut spectrum = [[0f64; 4]; C];
    let fft = FftPlanner::<f32>::new().plan_fft_forward(N);
    let mut bins = vec![Complex32::default(); N];
    let window: Vec<_> = (0..N)
        .map(|n| 0.5 - 0.5 * (std::f32::consts::TAU * n as f32 / N as f32).cos())
        .collect();
    for i in 0..PACKETS {
        read(i, &mut packet);
        let mut energy = 0.;
        for (j, frame) in packet.chunks_exact(C).enumerate() {
            for (ch, &x) in frame.iter().enumerate() {
                assert!(x.is_finite(), "packet {i}, {}[{j}]: {x}", names[ch]);
                peak[ch] = peak[ch].max(x.abs());
                full_scale += usize::from(x.abs() >= 1.);
                sums[ch] += f64::from(x);
                energy += f64::from(x).powi(2);
                for k in 0..=ch {
                    products[ch][k] += f64::from(x) * f64::from(frame[k]);
                }
                if i != 0 || j != 0 {
                    let step = f64::from(x - previous[ch]).powi(2);
                    steps += step;
                    if j == 0 {
                        seams += step;
                    }
                }
                previous[ch] = x;
            }
        }
        silent += usize::from(energy / packet.len() as f64 <= 1e-8);
        // Hann-windowed power by FFT bin centre. Count both signs of
        // frequency except at DC and Nyquist.
        for ch in 0..C {
            for (n, bin) in bins.iter_mut().enumerate() {
                *bin = Complex32::new(packet[n * C + ch] * window[n], 0.);
            }
            fft.process(&mut bins);
            for (k, z) in bins[..=N / 2].iter().enumerate() {
                let hz = k * RATE as usize / N;
                let band = [188, 4_000, 14_000].partition_point(|&f| f <= hz);
                let weight = if k == 0 || k == N / 2 { 1. } else { 2. };
                spectrum[ch][band] += weight * f64::from(z.norm_sqr());
            }
        }
    }

    let covariance = |a: usize, b: usize| products[a][b] - sums[a] * sums[b] / TOTAL as f64;
    let mut power = 0.;
    for ch in 0..C {
        power += products[ch][ch];
        let rms = (products[ch][ch] / TOTAL as f64).sqrt();
        let total: f64 = spectrum[ch].iter().sum();
        let fractions = spectrum[ch].map(|p| 100. * p / total);
        let correlations: Vec<_> = (0..ch)
            .map(|k| covariance(ch, k) / (covariance(ch, ch) * covariance(k, k)).sqrt())
            .collect();
        eprintln!(
            "{} RMS={rms:.7} peak={:.7} power % (<188/188-4k/4k-14k/>14k Hz)={fractions:.4?} corr(previous channels)={correlations:.4?}",
            names[ch], peak[ch]
        );
    }
    let rms = (power / (TOTAL * C) as f64).sqrt();
    let peak = peak.into_iter().fold(0., f32::max);
    let seam_ratio = (seams * (TOTAL - 1) as f64 / (steps * (PACKETS - 1) as f64)).sqrt();
    let high_fraction =
        spectrum.iter().map(|v| v[3]).sum::<f64>() / spectrum.iter().flatten().sum::<f64>();
    eprintln!(
        "{C}ch RMS={rms:.8} ({:.2} dBFS) peak={peak:.8} ({:.2} dBFS) full_scale={full_scale} \
         silent_packets(-80 dBFS)={silent}/{PACKETS} ({:.4}%) boundary/overall step RMS={seam_ratio:.6}",
        20. * rms.log10(),
        20. * peak.log10(),
        100. * silent as f64 / PACKETS as f64
    );
    if C == 6 {
        let lfe = spectrum[3];
        assert!(
            lfe[0] > 0.9 * lfe.iter().sum::<f64>(),
            "LFE lacks bass concentration"
        );
        assert!((0..C).all(|c| products[c][c] > 0.), "missing channel");
        // Recover the nominal maximum from the common -3 dB gain only
        // when the output remained strictly inside the clamp thresholds.
        assert_eq!(full_scale, 0);
        eprintln!(
            "5.1 peak before headroom={:.7}",
            peak * std::f32::consts::SQRT_2
        );
        let corr =
            |a: usize, b: usize| covariance(a, b) / (covariance(a, a) * covariance(b, b)).sqrt();
        assert!(
            corr(2, 0) > 0.7 && corr(2, 1) > 0.7,
            "centre phase or allocation"
        );
        assert!(
            corr(4, 0) > corr(4, 1) && corr(5, 1) > corr(5, 0),
            "surround routing"
        );
        assert!(corr(3, 0) > 0.1 && corr(3, 1) > 0.1, "LFE phase or delay");
    }
    Levels {
        rms,
        peak,
        silent,
        seam_ratio,
        high_fraction,
    }
}

fn compare_seeks(stream: &mut PcmStream<File>, pcm: &[f32], sync: &[usize]) -> Result<f32> {
    let mut positions = vec![0, 1, N - 1, N, TOTAL - N, TOTAL - 13, TOTAL];
    // Include positions on both sides of actual group boundaries.
    for &key in sync.iter().skip(1).step_by(37) {
        positions.extend([key - 17, key, key + 19]);
    }
    let mut seed = 3000u32;
    for _ in 0..50 {
        seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
        positions.push(seed as usize % TOTAL);
    }
    let mut worst = 0f32;
    let mut worst_at = 0;
    for &pos in &positions {
        // try_seek rounds down to a PCM frame.
        let nanos = (pos as u64 * 1_000_000_000).div_ceil(u64::from(RATE));
        stream.try_seek(Duration::from_nanos(nanos))?;
        let end = TOTAL.min(pos + 2 * N);
        for (n, &reference) in pcm[pos * 2..end * 2].iter().enumerate() {
            let x = stream.try_next()?.expect("early EOF after seek");
            assert!(x.is_finite() && x.abs() <= 1.);
            if (x - reference).abs() > worst {
                worst = (x - reference).abs();
                worst_at = pos + n / 2;
            }
        }
        if end == TOTAL {
            assert_eq!(stream.try_next()?, None);
        }
    }
    eprintln!(
        "seeks={} max_abs_error={worst:.9} at PCM frame {worst_at}",
        positions.len()
    );
    Ok(worst)
}

#[test]
#[ignore = "requires the private 10398-packet vector in LUMA_DTS_INPUT"]
fn decode_qq3000() -> Result<()> {
    let input = env::var_os("LUMA_DTS_INPUT").ok_or("missing LUMA_DTS_INPUT")?;
    let output = env::var_os("LUMA_DTS_WAV").ok_or("missing LUMA_DTS_WAV")?;
    let mut file = File::open(&input)?;
    let len = file.metadata()?.len();
    let movie = mp4::parse_reader(&mut file, Some(len))?;
    assert_eq!(movie.tracks.len(), 1);
    let track = &movie.tracks[0];
    assert_eq!(track.timescale, RATE);
    assert_eq!(track.samples.len(), PACKETS);
    assert_eq!(&track.descriptions[0].fourcc, b"dtsx");
    let mut sync = Vec::new();
    for (i, s) in track.samples.iter().enumerate() {
        assert_eq!((s.duration as usize, s.pts as usize), (N, i * N));
        if s.is_keyframe {
            sync.push(i * N);
        }
    }
    assert_eq!(sync.len(), 222);

    let mut stream = PcmStream::open(file, Some(len), DecodeConfig::default())?;
    let info = stream.info();
    assert_eq!(info.codec, CodecKind::DtsUhd);
    assert_eq!(
        (info.sample_rate, info.source_channels, info.output_channels),
        (RATE, 6, 2)
    );
    assert_eq!(info.duration, Some(DURATION));
    let mut pcm = vec![0.; TOTAL * 2];
    let start = Instant::now();
    for (i, packet) in pcm.chunks_exact_mut(N * 2).enumerate() {
        read_packet(&mut stream, i, packet);
    }
    assert_eq!(stream.try_next()?, None);
    let elapsed = start.elapsed().as_secs_f64();
    eprintln!(
        "packets={PACKETS} samples/ch={TOTAL} duration={:.3}s packet={N} ({:.6} ms) \
         decode={elapsed:.6}s ({:.4} ms/packet)",
        DURATION.as_secs_f64(),
        1000. * N as f64 / f64::from(RATE),
        1000. * elapsed / PACKETS as f64
    );
    write_stereo(Path::new(&output), &pcm)?;
    eprintln!("WAV: {}", Path::new(&output).display());
    let stereo = measure(["L", "R"], |i, out| {
        out.copy_from_slice(&pcm[i * 2 * N..(i + 1) * 2 * N]);
    });
    let worst = compare_seeks(&mut stream, &pcm, &sync)?;
    if env::var_os("LUMA_DTS_SURROUND").is_some() {
        let config = DecodeConfig {
            output_mode: OutputMode::MultichannelPassthrough,
            ..DecodeConfig::default()
        };
        let mut surround = PcmStream::open(File::open(&input)?, Some(len), config)?;
        assert_eq!(surround.info().output_channels, 6);
        assert_eq!(surround.total_duration(), Some(DURATION));
        let mut capture = if env::var_os("LUMA_DTS_CAPTURE").is_some() {
            let path = Path::new(&output).with_file_name("dts-inspect-surround.f32");
            assert!(!path.is_symlink());
            Some(BufWriter::new(File::create(path)?))
        } else {
            None
        };
        let levels = measure(["FL", "FR", "C", "LFE", "Ls", "Rs"], |i, out| {
            read_packet(&mut surround, i, out);
            if let Some(w) = capture.as_mut() {
                for x in out {
                    w.write_all(&x.to_le_bytes()).expect("writing 5.1 capture");
                }
            }
        });
        if let Some(w) = capture.as_mut() {
            w.flush()?;
        }
        assert_eq!(surround.try_next()?, None);
        assert!(levels.peak < 1., "5.1 output reaches full scale");
    }
    assert!(worst <= 1e-5, "seek differs from sequential decode");
    assert!(stereo.peak < 1., "stereo output reaches full scale");
    assert!(
        (0.13..0.16).contains(&stereo.rms) && stereo.silent < PACKETS / 50,
        "unexpected stereo level or silence"
    );
    assert!(
        (0.7..1.3).contains(&stereo.seam_ratio),
        "discontinuous packet edges"
    );
    assert!(
        stereo.high_fraction < 0.1,
        "unexpected high-frequency energy"
    );
    Ok(())
}
