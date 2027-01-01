//! Opt-in differential test. LUMA_DTS_CORE_INPUT is a DTS stream, DTS-WAV or
//! MP4. LUMA_DTS_CORE_REF is interleaved f32le at the *decoded Core* rate
//! and layout. For MA, use the Core layer of the reference too.
//! LUMA_DTS_CORE_OUT optionally captures raw f32le to a new file under
//! checks/tmp. LUMA_DTS_CORE_MAX_DBFS overrides the -72 dBFS threshold.
//! cargo test --offline --release -p luma-codec --test dts_core_local -- --ignored --nocapture

use luma_codec::{CodecKind, DecodeConfig, OutputMode, PcmStream};
use rustfft::{Fft, FftPlanner, num_complex::Complex32};
use std::{
    env,
    fs::File,
    io::{BufReader, BufWriter, Read, Write},
    path::Path,
    sync::Arc,
};

#[derive(Clone, Default)]
struct Metrics {
    count: u64,
    error_energy: f64,
    reference_energy: f64,
    peak: f32,
    max: f64,
}

impl Metrics {
    fn add(&mut self, actual: f32, reference: f32) {
        let error = f64::from(actual) - f64::from(reference);
        self.count += 1;
        self.error_energy += error * error;
        self.reference_energy += f64::from(reference).powi(2);
        self.peak = self.peak.max(actual.abs());
        self.max = self.max.max(error.abs());
    }

    fn rms_dbfs(&self) -> f64 {
        10. * (self.error_energy / self.count as f64).log10()
    }

    fn snr_db(&self) -> f64 {
        if self.error_energy == 0. {
            f64::INFINITY
        } else {
            10. * (self.reference_energy / self.error_energy).log10()
        }
    }
}

// Non-overlapping Hann windows, 93.75 Hz per bin. Sum powers, not complex
// amplitudes, so opposite polarities on different channels cannot cancel.
const N: usize = 1024;
struct Spectrum {
    fft: Arc<dyn Fft<f32>>,
    window: [f32; N],
    bins: Vec<Complex32>,
    scratch: Vec<Complex32>,
    power: [f64; 3],
    windows: u64,
}

impl Spectrum {
    fn new() -> Self {
        let fft = FftPlanner::new().plan_fft_forward(N);
        Self {
            window: std::array::from_fn(|i| {
                0.5 - 0.5 * (std::f32::consts::TAU * i as f32 / N as f32).cos()
            }),
            bins: vec![Complex32::default(); N],
            scratch: vec![Complex32::default(); fft.get_inplace_scratch_len()],
            fft,
            power: [0.; 3],
            windows: 0,
        }
    }

    fn add(&mut self, pcm: &[f32], channels: usize) {
        for channel in 0..channels {
            for (i, bin) in self.bins.iter_mut().enumerate() {
                *bin = Complex32::new(pcm[i * channels + channel] * self.window[i], 0.);
            }
            self.fft
                .process_with_scratch(&mut self.bins, &mut self.scratch);
            for k in N / 4..=N / 2 {
                let band = [40_000, 47_000].partition_point(|&hz| hz * N <= k * 96_000);
                let weight = if k == N / 2 { 1. } else { 2. };
                self.power[band] += weight * f64::from(self.bins[k].norm_sqr());
            }
            self.windows += 1;
        }
    }

    fn dbfs(&self) -> [f64; 3] {
        let normalizer = self.windows as f64 * (N * N) as f64 * (3. / 8.);
        self.power.map(|p| 10. * (p / normalizer).log10())
    }
}

#[test]
fn high_band_energy_is_normalized_for_the_window_and_fft() {
    let mut spectrum = Spectrum::new();
    let tone: [f32; N] =
        std::array::from_fn(|i| (std::f64::consts::TAU * 504. * i as f64 / N as f64).cos() as f32);
    spectrum.add(&tone, 1);
    let [lower, middle, upper] = spectrum.dbfs();
    assert!(lower < -100. && middle < -100.);
    assert!((upper + 10. * 2f64.log10()).abs() < 1e-5);
}

#[test]
fn error_metrics_use_full_scale_and_reference_energy() {
    let mut metrics = Metrics::default();
    metrics.add(0.75, 1.);
    metrics.add(-0.5, -0.5);
    assert_eq!(metrics.peak, 0.75);
    assert_eq!(metrics.max, 0.25);
    assert!((metrics.rms_dbfs() + 15.051_499_783).abs() < 1e-8);
    assert!((metrics.snr_db() - 13.010_299_957).abs() < 1e-8);
    let mut exact = Metrics::default();
    exact.add(0., 0.);
    assert_eq!(exact.rms_dbfs(), f64::NEG_INFINITY);
    assert_eq!(exact.snr_db(), f64::INFINITY);
}

#[test]
#[ignore = "requires LUMA_DTS_CORE_INPUT and LUMA_DTS_CORE_REF (interleaved f32le)"]
fn compare_dts_core() -> Result<(), Box<dyn std::error::Error>> {
    let input = File::open(env::var_os("LUMA_DTS_CORE_INPUT").ok_or("missing input")?)?;
    let reference = File::open(env::var_os("LUMA_DTS_CORE_REF").ok_or("missing reference")?)?;
    let limit = env::var("LUMA_DTS_CORE_MAX_DBFS")
        .unwrap_or_else(|_| "-72".to_owned())
        .parse::<f64>()?;
    assert!(limit.is_finite());
    let config = DecodeConfig {
        output_mode: OutputMode::MultichannelPassthrough,
        ..DecodeConfig::default()
    };
    let input_len = input.metadata()?.len();
    let mut pcm = PcmStream::open(input, Some(input_len), config)?;
    let info = pcm.info();
    assert!(matches!(
        info.codec,
        CodecKind::DtsCore | CodecKind::DtsHd | CodecKind::DtsLossless
    ));
    let rate = info.sample_rate;
    let channels = usize::from(info.output_channels);
    let len = reference.metadata()?.len();
    assert!(
        len > 0 && len % (channels as u64 * 4) == 0,
        "invalid f32le reference length"
    );
    let expected_frames = len / (channels as u64 * 4);
    let mut reader = BufReader::new(reference);
    let mut capture = if let Some(path) = env::var_os("LUMA_DTS_CORE_OUT") {
        let path = Path::new(&path);
        let tmp = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../checks/tmp");
        assert!(
            path.parent()
                .ok_or("output directory")?
                .canonicalize()?
                .starts_with(tmp.canonicalize()?)
        );
        Some(BufWriter::new(File::create_new(path)?))
    } else {
        None
    };

    // Reference and candidate are interleaved identically. Do not compensate
    // latency, fit gain or trim either stream to improve the comparison.
    let mut total = Metrics::default();
    let mut per_channel = vec![Metrics::default(); channels];
    let mut spectra = (rate == 96_000).then(|| [Spectrum::new(), Spectrum::new()]);
    let mut actual = vec![0.; N * channels];
    let mut expected = vec![0.; N * channels];
    let mut bytes = vec![0; 4 * N * channels];
    let mut frames = 0;
    // Preserve short windows across the track for a second, non-linear
    // pass. Comparing to continuous Luma output isolates state restoration
    // from the independent reference filter's rounding.
    let mut checkpoints = Vec::new();
    let interval = (expected_frames / (N as u64 * 8)).max(1);
    while frames < expected_frames {
        let n = (expected_frames - frames).min(N as u64) as usize;
        let block = &mut bytes[..4 * n * channels];
        reader.read_exact(block)?;
        for (i, word) in block.chunks_exact_mut(4).enumerate() {
            let ch = i % channels;
            let frame = frames + (i / channels) as u64;
            let x = pcm
                .try_next()
                .unwrap_or_else(|e| panic!("PCM frame {frame}, ch {ch}: {e}"))
                .unwrap_or_else(|| {
                    panic!("early EOF at PCM frame {frame}/{expected_frames}, ch {ch}")
                });
            let y = f32::from_le_bytes(word[..].try_into().unwrap());
            assert!(
                x.is_finite() && y.is_finite(),
                "PCM frame {frame}, ch {ch}: {x} vs {y}"
            );
            per_channel[ch].add(x, y);
            total.add(x, y);
            actual[i] = x;
            expected[i] = y;
            word.copy_from_slice(&x.to_le_bytes());
        }
        if let Some(writer) = &mut capture {
            writer.write_all(block)?;
        }
        if (frames / N as u64).is_multiple_of(interval) {
            checkpoints.push((frames, actual[..n.min(128) * channels].to_vec()));
        }
        if n == N
            && let Some([a, b]) = &mut spectra
        {
            a.add(&actual, channels);
            b.add(&expected, channels);
        }
        frames += n as u64;
    }
    if let Some(writer) = &mut capture {
        writer.flush()?;
    }
    assert_eq!(pcm.try_next()?, None, "candidate longer than reference");
    let packets = pcm.packet_count().ok_or("incomplete packet index")?;
    let mut seek_error = 0.0_f32;
    for (start, saved) in checkpoints.iter().rev() {
        let ns = (*start * 1_000_000_000).div_ceil(u64::from(rate));
        pcm.try_seek(std::time::Duration::from_nanos(ns))?;
        for &value in saved {
            let x = pcm.try_next()?.ok_or("unexpected EOF after seek")?;
            assert!(x.is_finite());
            seek_error = seek_error.max((x - value).abs());
        }
    }
    eprintln!("DTS_SEEK count={} max={seek_error:.9e}", checkpoints.len());
    let duration = frames as f64 / f64::from(rate);
    for (ch, m) in per_channel.iter().enumerate() {
        eprintln!(
            "ch={ch} rms_dbfs={:.6} max={:.9e} snr_db={:.6} peak={:.8}",
            m.rms_dbfs(),
            m.max,
            m.snr_db(),
            m.peak
        );
    }
    if let Some(spectra) = spectra {
        for (source, spectrum) in ["decoder", "reference"].into_iter().zip(spectra) {
            if spectrum.windows > 0 {
                let [lo, mid, hi] = spectrum.dbfs();
                eprintln!(
                    "DTS_SPECTRUM source={source} 24-40k_dbfs={lo:.6} 40-47k_dbfs={mid:.6} 47-48k_dbfs={hi:.6}"
                );
            }
        }
    }
    eprintln!(
        "DTS_SUMMARY rate={rate} channels={channels} packets={packets} samples_per_channel={frames} duration={duration:.9} rms_dbfs={:.6} max={:.9e} snr_db={:.6} peak={:.8}",
        total.rms_dbfs(),
        total.max,
        total.snr_db(),
        total.peak
    );
    assert!(total.rms_dbfs() <= limit, "RMS error exceeds {limit} dBFS");
    assert!(seek_error < 1e-5, "DTS seek history error {seek_error}");
    Ok(())
}
