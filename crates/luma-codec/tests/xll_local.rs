//! Opt-in differential test for local DTS-HD MA vectors, including Core
//! residuals, multiple channel sets, two frequency bands and PBR fragments.
//! LUMA_DTS_XLL_DIR contains xll-<layout>-<bits>-<kHz>[-variant].{dts,mp4}
//! with interleaved FFmpeg dca references appended as .f32 and .s32.
//! cargo test --offline -p luma-codec --test xll_local -- --ignored --nocapture

use luma_codec::{
    AudioDecoder, CodecKind, DecodeConfig, OutputMode, Packet, PcmStream,
    dts::{DtsXllDecoder, sync},
};
use std::{env, fs, io::Cursor, path::Path, time::Duration};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

fn reference(path: &Path, suffix: &str) -> Result<Vec<[u8; 4]>> {
    let mut name = path.as_os_str().to_owned();
    name.push(suffix);
    let data = fs::read(name)?;
    assert!(!data.is_empty() && data.len().is_multiple_of(4));
    Ok(data
        .chunks_exact(4)
        .map(|word| word.try_into().unwrap())
        .collect())
}

// The compatible Core, when present, belongs to the same AU as the ExSS.
// Use the ExSS clock to measure the expected samples per output channel.
fn access_unit(data: &[u8]) -> Result<(&[u8], sync::ExssHeader)> {
    let (prefix, header) = match sync::parse(data)? {
        sync::DtsHeader::Core(core) => {
            let rest = data.get(core.frame_size..).ok_or("truncated Core")?;
            let pad = rest.iter().take_while(|&&x| x == 0).count();
            (core.frame_size + pad, sync::parse(&rest[pad..])?)
        }
        header => (0, header),
    };
    let sync::DtsHeader::Exss(header) = header else {
        return Err("expected an ExSS packet".into());
    };
    let frame = data
        .get(..prefix + header.frame_size)
        .ok_or("truncated ExSS")?;
    Ok((frame, header))
}

fn check_integers(
    data: &[u8],
    config: DecodeConfig,
    channels: usize,
    rate: u32,
    expected: &[[u8; 4]],
) -> Result<()> {
    let mut decoder = DtsXllDecoder::new(access_unit(data)?.0, config)?;
    assert_eq!(decoder.sample_rate(), rate);
    assert_eq!(usize::from(decoder.source_channels()), channels);
    assert!(!decoder.needs_lookahead());
    let mut packets = Vec::new();
    let mut rest = data;
    let mut pts = 0;
    while !rest.is_empty() {
        let (frame, header) = access_unit(rest)?;
        let clock = u64::from(header.reference_clock.ok_or("missing ExSS clock")?);
        let ticks = u64::from(header.duration_samples.ok_or("missing ExSS duration")?);
        let scaled = ticks * u64::from(rate);
        assert!(scaled.is_multiple_of(clock));
        let duration = u32::try_from(scaled / clock)?;
        assert_eq!(duration, decoder.frame_samples());
        packets.push(Packet {
            data: frame,
            pts_samples: pts,
            duration_samples: duration,
            is_keyframe: true,
        });
        pts += u64::from(duration);
        rest = &rest[frame.len()..];
    }
    assert_eq!(pts as usize * channels, expected.len());
    let mut pcm = Vec::with_capacity(expected.len());
    // Restart with pending fragments as well as after a complete sequence.
    // Never skip a delay or recovery packet in the comparison.
    for pass in 0..3 {
        if pass == 1 {
            decoder.reset();
        } else if pass == 2 {
            assert_eq!(decoder.reset_for_seek(0), 0);
        }
        pcm.clear();
        for (index, packet) in packets.iter().enumerate() {
            let start = pcm.len();
            decoder.decode_i32(packet, &mut pcm)?;
            assert_eq!(
                pcm.len(),
                start + packet.duration_samples as usize * channels,
                "packet {index}, pass {pass}"
            );
            for i in start..pcm.len() {
                assert_eq!(
                    pcm[i],
                    i32::from_le_bytes(expected[i]),
                    "integer PCM packet {index}, pass {pass}, frame {}, ch {}",
                    i / channels,
                    i % channels
                );
            }
            if pass == 1 && index == 1 {
                break;
            }
        }
        if pass != 1 {
            assert_eq!(pcm.len(), expected.len());
        }
    }
    Ok(())
}

fn check_file(path: &Path) -> Result<()> {
    let stem = path
        .file_stem()
        .unwrap()
        .to_str()
        .ok_or("invalid filename")?;
    let mut fields = stem.split('-').skip(1);
    let channels = fields
        .next()
        .ok_or("missing layout")?
        .split('.')
        .map(str::parse::<u8>)
        .try_fold(0usize, |sum, n| n.map(|count| sum + usize::from(count)))?;
    assert!((1..=32).contains(&channels));
    let bits = fields.next().ok_or("missing depth")?.parse::<u32>()?;
    let rate = fields.next().ok_or("missing rate")?.parse::<u32>()? * 1000;
    let config = DecodeConfig {
        output_mode: OutputMode::MultichannelPassthrough,
        ..DecodeConfig::default()
    };
    let data = fs::read(path)?;
    let floats = reference(path, ".f32")?;
    let words = reference(path, ".s32")?;
    assert_eq!(words.len(), floats.len());
    assert!(words.len().is_multiple_of(channels));
    let frames = words.len() / channels;
    assert!(frames >= 2);
    let mut error_peak = 0_f64;
    let mut error_energy = 0_f64;
    let mut ref_peak = 0_f64;
    let mut ref_energy = 0_f64;
    if path.extension().unwrap() == "dts" {
        check_integers(&data, config, channels, rate, &words)?;
    }
    for progressive in [false, true] {
        let reader = Cursor::new(&data);
        let mut pcm = if progressive {
            PcmStream::open_progressive(reader, None, config)?
        } else {
            PcmStream::open(reader, Some(data.len() as u64), config)?
        };
        let info = pcm.info();
        assert_eq!(info.codec, CodecKind::DtsLossless);
        assert_eq!(info.sample_rate, rate);
        assert_eq!(usize::from(info.output_channels), channels);
        assert_eq!(usize::from(info.source_channels), channels);
        let compare = |i: usize, value: f32| {
            let frame = i / channels;
            let ch = i % channels;
            assert_eq!(
                value.to_bits(),
                u32::from_le_bytes(floats[i]),
                "f32 frame {frame}, ch {ch}, progressive={progressive}"
            );
            // Every XLL integer through 24 bits is exactly representable.
            assert_eq!(
                f64::from(value) * 2_147_483_648.,
                f64::from(i32::from_le_bytes(words[i])),
                "s32 frame {frame}, ch {ch}, progressive={progressive}"
            );
        };
        for (i, &word) in words.iter().enumerate() {
            let value = pcm.try_next()?.ok_or("early EOF")?;
            compare(i, value);
            if !progressive {
                let target = f64::from(i32::from_le_bytes(word));
                let error = f64::from(value) * 2_147_483_648. - target;
                error_peak = error_peak.max(error.abs());
                error_energy += error * error;
                let sample = target / 2_147_483_648.;
                ref_peak = ref_peak.max(sample.abs());
                ref_energy += sample * sample;
            }
        }
        assert_eq!(pcm.try_next()?, None);
        // Reverse, non-packet-aligned seeks. Compare against the oracle again.
        for start in [frames - 1, frames / 2 - 1, 1, 0] {
            let ns = (start as u64 * 1_000_000_000).div_ceil(u64::from(rate));
            pcm.try_seek(Duration::from_nanos(ns))?;
            for i in start * channels..(start + 32).min(frames) * channels {
                compare(i, pcm.try_next()?.ok_or("early EOF after seek")?);
            }
        }
    }
    let samples = words.len();
    let error_rms = (error_energy / samples as f64).sqrt();
    let ref_rms = (ref_energy / samples as f64).sqrt();
    eprintln!(
        "XLL_EXACT {} rate={rate} channels={channels} bits={bits} frames={frames} samples={samples} max_error_lsb={error_peak} rms_error_lsb={error_rms} rms_fs={ref_rms:.10} peak_fs={ref_peak:.10}",
        path.display()
    );
    Ok(())
}

#[test]
#[ignore = "requires LUMA_DTS_XLL_DIR and paired f32le/s32le references"]
fn compare_xll() -> Result<()> {
    let dir = env::var_os("LUMA_DTS_XLL_DIR").ok_or("missing LUMA_DTS_XLL_DIR")?;
    let mut paths = Vec::new();
    for entry in fs::read_dir(dir)? {
        let path = entry?.path();
        if path
            .file_name()
            .unwrap()
            .to_string_lossy()
            .starts_with("xll-")
            && matches!(
                path.extension().and_then(|v| v.to_str()),
                Some("dts" | "mp4")
            )
        {
            paths.push(path);
        }
    }
    assert!(!paths.is_empty(), "no local XLL vectors found");
    paths.sort();
    for path in paths {
        eprintln!("Comparing {}", path.display());
        check_file(&path).unwrap_or_else(|error| panic!("{}: {error}", path.display()));
    }
    Ok(())
}
