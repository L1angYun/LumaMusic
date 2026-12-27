//! Opt-in integration test. Decode real files through the local device at zero gain.
//! Report only the ordinal so local names and paths don't leak into test output.
use crate::{audio::Engine, library};
use std::{
    path::PathBuf,
    thread,
    time::{Duration, Instant},
};

fn until(engine: &Engine, mut ok: impl FnMut() -> bool) {
    let start = Instant::now();
    while !ok() {
        if let Some(error) = engine.error() {
            panic!("{error}")
        }
        assert!(
            start.elapsed() < Duration::from_secs(14),
            "device stopped advancing"
        );
        thread::sleep(Duration::from_millis(10));
    }
}
#[test]
#[ignore = "requires LUMA_TEST_DIR and an audio device"]
fn muted_library_playback() {
    let input =
        std::env::var_os("LUMA_TEST_DIR").expect("set LUMA_TEST_DIR to an authorized music folder");
    let tracks = library::scan(vec![PathBuf::from(input)]);
    assert!(!tracks.is_empty());
    let mut engine = Engine::new();
    engine.set_volume(0.);
    let mut covers = 0;
    let mut synced = 0;
    let mut measured = 0;
    for (n, t) in tracks.iter().enumerate() {
        eprintln!("checking track {} / {}", n + 1, tracks.len());
        if library::cover(&t.path, 160).is_some() {
            covers += 1;
        }
        if !library::lyrics(&t.path).is_empty() {
            synced += 1;
        }
        engine.play(&t.path).unwrap();
        until(&engine, || engine.position() > 0.10 || engine.ended());
        if !engine.ended() && t.duration > 3. {
            engine.pause();
            thread::sleep(Duration::from_millis(55));
            let paused = engine.position();
            thread::sleep(Duration::from_millis(65));
            assert!((engine.position() - paused).abs() < 0.005);
            let target = t.duration * 0.36;
            engine.seek(target).unwrap();
            engine.resume();
            until(&engine, || engine.position() > target + 0.20);
            if engine.analysis().energy > 0.001 {
                measured += 1
            }
        }
        engine.stop();
    }
    eprintln!(
        "tracks {} / covers {} / embedded or adjacent lyrics {} / active FFT {}",
        tracks.len(),
        covers,
        synced,
        measured
    );
}

#[test]
#[ignore = "requires an audio device, uses an isolated loopback library"]
fn muted_server_playback() {
    let dir = crate::provider::tests::scratch();
    let cache = crate::provider::tests::fetch_sample(dir.path());
    let path = cache.path().to_owned();
    let lyrics = library::lyrics(&path);
    assert_eq!(lyrics.len(), 2);
    let mut engine = Engine::new();
    engine.set_volume(0.);
    engine.play(&path).unwrap();
    until(&engine, || engine.position() > lyrics[0].time);
    assert!(engine.analysis().energy > 0.001);
    engine.pause();
    engine.seek(lyrics[1].time).unwrap();
    engine.resume();
    until(&engine, || {
        engine.position() > lyrics[1].time + 0.06 || engine.ended()
    });
    until(&engine, || engine.ended());
    engine.stop();
    drop(cache);
    until(&engine, || {
        !path.exists() && !path.with_extension("lrc").exists()
    });
}
