//! Opt-in regression for the private 48 kHz QQ 4000 IMS vector.
//! Set LUMA_AC4_INPUT to the MP4 and LUMA_AC4_WAV to a review WAV in checks/.
//! cargo test --offline --release -p luma-codec --test ac4_local -- --ignored --nocapture

use luma_codec::{CodecKind, DecodeConfig, PcmStream, container::mp4};
use std::{
    env,
    fs::File,
    io::{self, BufWriter, Write},
    path::Path,
    time::{Duration, Instant},
};

const RATE: u32 = 48_000;
const PACKETS: usize = 4_815;
const FRAMES: usize = 2_048; // PCM frames in each compressed access unit
const CHANNELS: usize = 2;
const TOTAL: usize = PACKETS * FRAMES;

// Preserve decoded f32 values for comparison, with no normalisation or dithering.
fn write_wav(path: &Path, pcm: &[f32]) -> io::Result<()> {
    let mut file = BufWriter::new(File::create(path)?);
    let data_len = std::mem::size_of_val(pcm) as u32;
    file.write_all(b"RIFF")?;
    file.write_all(&(50 + data_len).to_le_bytes())?;
    file.write_all(b"WAVEfmt ")?;
    file.write_all(&18u32.to_le_bytes())?;
    file.write_all(&3u16.to_le_bytes())?; // WAVE_FORMAT_IEEE_FLOAT
    file.write_all(&(CHANNELS as u16).to_le_bytes())?;
    file.write_all(&RATE.to_le_bytes())?;
    file.write_all(&(RATE * CHANNELS as u32 * 4).to_le_bytes())?;
    file.write_all(&(CHANNELS as u16 * 4).to_le_bytes())?;
    file.write_all(&32u16.to_le_bytes())?;
    file.write_all(&0u16.to_le_bytes())?;
    file.write_all(b"fact")?;
    file.write_all(&4u32.to_le_bytes())?;
    file.write_all(&((pcm.len() / CHANNELS) as u32).to_le_bytes())?;
    file.write_all(b"data")?;
    file.write_all(&data_len.to_le_bytes())?;
    for x in pcm {
        file.write_all(&x.to_le_bytes())?;
    }
    file.flush()
}

#[test]
#[ignore = "requires the private 4815-packet vector in LUMA_AC4_INPUT"]
fn decode_qq4000() -> Result<(), Box<dyn std::error::Error>> {
    let input = env::var_os("LUMA_AC4_INPUT").ok_or("missing LUMA_AC4_INPUT")?;
    let output = env::var_os("LUMA_AC4_WAV").ok_or("missing LUMA_AC4_WAV")?;
    let output = Path::new(&output);
    assert_eq!(output.extension().and_then(|s| s.to_str()), Some("wav"));
    let checks = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../checks");
    assert!(
        output
            .parent()
            .unwrap()
            .canonicalize()?
            .starts_with(checks.canonicalize()?)
    );
    let mut file = File::open(input)?;
    let len = file.metadata()?.len();
    let movie = mp4::parse_reader(&mut file, Some(len))?;
    assert_eq!(movie.tracks.len(), 1);
    let track = &movie.tracks[0];
    assert_eq!(track.timescale, RATE);
    assert_eq!(track.samples.len(), PACKETS);
    for (i, s) in track.samples.iter().enumerate() {
        assert_eq!(s.duration as usize, FRAMES, "packet {i}");
        assert_eq!(s.pts as usize, i * FRAMES, "packet {i}");
    }

    let mut stream = PcmStream::open(file, Some(len), DecodeConfig::default())?;
    assert_eq!(stream.info().codec, CodecKind::Ac4);
    assert_eq!(stream.info().sample_rate, RATE);
    assert_eq!(usize::from(stream.info().output_channels), CHANNELS);
    let duration = Duration::from_millis(205_440);
    assert_eq!(stream.total_duration(), Some(duration));

    // Keep file export, waveform statistics and seek pre-roll out of the timer.
    let mut pcm = Vec::with_capacity(TOTAL * CHANNELS);
    let start = Instant::now();
    for i in 0..PACKETS {
        for _ in 0..FRAMES * CHANNELS {
            let sample = stream
                .try_next()
                .unwrap_or_else(|e| panic!("packet {i}: {e}"));
            pcm.push(sample.unwrap_or_else(|| panic!("early EOF at packet {i}")));
        }
    }
    assert_eq!(stream.try_next()?, None);
    let elapsed = start.elapsed().as_secs_f64();

    let mut power = 0.0;
    let mut peak = 0.0f32;
    let mut silent = 0;
    let mut full_scale = 0;
    let mut steps = 0.0;
    let mut seams = 0.0;
    for (i, packet) in pcm.chunks_exact(FRAMES * CHANNELS).enumerate() {
        let mut sum = 0.0;
        for (j, &x) in packet.iter().enumerate() {
            assert!(x.is_finite() && x.abs() <= 1.0, "packet {i}: {x}");
            peak = peak.max(x.abs());
            full_scale += usize::from(x.abs() == 1.0);
            sum += f64::from(x).powi(2);
            let pos = i * packet.len() + j;
            if pos >= CHANNELS {
                let step = f64::from(x - pcm[pos - CHANNELS]).powi(2);
                steps += step;
                if j < CHANNELS {
                    seams += step;
                }
            }
        }
        power += sum;
        silent += usize::from(sum / packet.len() as f64 <= 1e-8); // RMS <= -80 dBFS
    }
    let rms = (power / pcm.len() as f64).sqrt();
    eprintln!(
        "packets={PACKETS} samples/ch={TOTAL} duration={:.3}s packet={FRAMES} ({:.6} ms) \
         RMS={rms:.8} ({:.2} dBFS) peak={peak:.8} ({:.2} dBFS) full_scale={full_scale} \
         silent_packets(-80 dBFS)={silent}/{PACKETS} ({:.4}%) decode={elapsed:.6}s ({:.4} ms/packet)",
        duration.as_secs_f64(),
        1000.0 * FRAMES as f64 / f64::from(RATE),
        20.0 * rms.log10(),
        20.0 * peak.log10(),
        100.0 * silent as f64 / PACKETS as f64,
        1000.0 * elapsed / PACKETS as f64,
    );
    // A broken overlap can be audible even when the overall level looks
    // normal. Compare the sample-to-sample derivative at packet edges to
    // that of the recording as a whole, independently for each channel.
    let ratio = (seams * (TOTAL - 1) as f64 / (steps * (PACKETS - 1) as f64)).sqrt();
    eprintln!("boundary/overall step RMS={ratio:.6}");
    assert!((0.05..0.10).contains(&rms) && silent < PACKETS / 20);
    assert_eq!(full_scale, 0);
    assert!((0.75..1.25).contains(&ratio), "discontinuous packet edges");
    write_wav(output, &pcm)?;
    eprintln!("WAV: {}", output.display());

    // Cross a real random-access point, seek back, then test a partial tail
    // and exact EOF. Round nanoseconds up because try_seek floors to a sample.
    let key = track.samples[PACKETS / 2..]
        .iter()
        .find(|s| s.is_keyframe)
        .expect("missing mid-track sync point")
        .pts as usize;
    let mut offsets = vec![
        key,
        key + 19,
        key + 2 * FRAMES,
        RATE as usize * 17 + 137,
        0,
        TOTAL - 37,
        TOTAL,
    ];
    // Fixed, shuffled positions cover both forward and backward seeks.
    let mut state = 4000u32;
    for _ in 0..50 {
        state = state.wrapping_mul(1664525).wrapping_add(1013904223);
        offsets.push(state as usize % TOTAL);
    }
    let mut worst = 0.0f32;
    for &offset in &offsets {
        let nanos = (offset as u64 * 1_000_000_000).div_ceil(u64::from(RATE));
        stream.try_seek(Duration::from_nanos(nanos))?;
        let expected = &pcm[offset * CHANNELS..(offset + FRAMES).min(TOTAL) * CHANNELS];
        let mut max_error = 0.0f32;
        for &x in expected {
            let actual = stream.try_next()?.expect("early EOF after seek");
            assert!(actual.is_finite() && actual.abs() <= 1.0);
            max_error = max_error.max((actual - x).abs());
        }
        worst = worst.max(max_error);
        assert!(max_error <= 1e-5, "seek mismatch at PCM frame {offset}");
        if offset + FRAMES >= TOTAL {
            assert_eq!(stream.try_next()?, None);
        }
    }
    eprintln!("seeks={} max_abs_error={worst:.8}", offsets.len());
    Ok(())
}
