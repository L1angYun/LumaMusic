//! Optional bit-exact comparison with pre-change, interleaved stereo f32le.
use luma_codec::{DecodeConfig, PcmStream};
use std::{
    env,
    fs::File,
    io::{BufReader, Read},
    path::PathBuf,
};

#[test]
#[ignore = "requires both local MP4s and the pre-change PCM captures"]
fn stereo_pcm_is_unchanged() -> Result<(), Box<dyn std::error::Error>> {
    let root = PathBuf::from(env::var_os("LUMA_AC4_BASELINE_DIR").ok_or("missing baseline dir")?);
    for (name, variable, packets) in [
        ("qq", "LUMA_AC4_INPUT", 4815),
        ("believer", "LUMA_AC4_BELIEVER", 4805),
    ] {
        let file = File::open(env::var_os(variable).ok_or(variable)?)?;
        let mut stream = PcmStream::open(file, None, DecodeConfig::default())?;
        assert_eq!(
            (stream.info().sample_rate, stream.info().output_channels),
            (48000, 2)
        );
        let expected = File::open(root.join(format!("ac4-{name}-before.f32")))?;
        let count = packets * 2048 * 2;
        assert_eq!(expected.metadata()?.len(), count * 4);
        let mut expected = BufReader::new(expected);
        let mut word = [0; 4];
        for i in 0..count {
            expected.read_exact(&mut word)?;
            let sample = stream.try_next()?.ok_or("early PCM EOF")?;
            assert_eq!(sample.to_le_bytes(), word, "{name}, sample {i}");
        }
        assert_eq!(stream.try_next()?, None);
        eprintln!("{name}: {count} interleaved f32 samples identical");
    }
    Ok(())
}
