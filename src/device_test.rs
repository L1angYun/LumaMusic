//! Opt-in integration tests. Decode through the local device at zero gain.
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

// A mono PCM fixture with a distinct spectral signature on either side of the seek.
// The HTTP worker withholds everything beyond the first second until signalled.
const RATE: u32 = 48_000;
const PREFIX: usize = 44 + RATE as usize * 2;

pub(crate) fn two_band_wav() -> Vec<u8> {
    let frames = RATE * 3;
    let mut wav = b"RIFF".to_vec();
    wav.extend((36 + frames * 2).to_le_bytes());
    wav.extend(b"WAVEfmt \x10\0\0\0\x01\0\x01\0");
    wav.extend(RATE.to_le_bytes());
    wav.extend((RATE * 2).to_le_bytes());
    wav.extend(b"\x02\0\x10\0data");
    wav.extend((frames * 2).to_le_bytes());
    for frame in 0..frames {
        let hz = if frame < RATE { 750. } else { 6000. };
        let phase = std::f32::consts::TAU * hz * (frame % RATE) as f32 / RATE as f32;
        wav.extend(((phase.sin() * 16_000.) as i16).to_le_bytes());
    }
    wav
}

fn local_post(listener: &std::net::TcpListener, endpoint: &str) -> std::net::TcpStream {
    use std::io::{BufRead, BufReader, ErrorKind, Read};

    let timeout = Duration::from_secs(3);
    listener.set_nonblocking(true).unwrap();
    let deadline = Instant::now() + timeout;
    let socket = loop {
        match listener.accept() {
            Ok((socket, _)) => break socket,
            Err(e) if e.kind() == ErrorKind::WouldBlock && Instant::now() < deadline => {
                thread::sleep(Duration::from_millis(5));
            }
            _ => panic!("missing loopback request for {endpoint}"),
        }
    };
    socket.set_nonblocking(false).unwrap();
    socket.set_read_timeout(Some(timeout)).unwrap();
    socket.set_write_timeout(Some(timeout)).unwrap();
    let mut request = BufReader::new((&socket).take(8192));
    let mut lines = request.by_ref().lines().map(Result::unwrap);
    assert_eq!(
        lines.next().unwrap(),
        format!("POST /rest/{endpoint}.view HTTP/1.1")
    );
    let mut length = 0;
    for line in lines.take_while(|line| !line.is_empty()) {
        if let Some(text) = line.to_ascii_lowercase().strip_prefix("content-length:") {
            length = text.trim().parse::<usize>().unwrap();
        }
    }
    assert!((1..=4096).contains(&length));
    request.read_exact(&mut vec![0; length]).unwrap();
    socket
}

fn wait_for_band(engine: &mut Engine, after: f32, high: bool) {
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        assert_eq!(engine.error(), None);
        let fft = engine.analysis();
        let (signal, other) = if high {
            (fft.high, fft.mid)
        } else {
            (fft.mid, fft.high)
        };
        if engine.position() > after && signal > 0.3 && signal > other * 2. {
            return;
        }
        assert!(
            !engine.ended() && Instant::now() < deadline,
            "no expected FFT band at {} s",
            engine.position()
        );
        thread::sleep(Duration::from_millis(5));
    }
}

#[test]
#[ignore = "requires an audio device, uses a gated loopback stream"]
fn muted_progressive_server_playback() {
    use crate::provider::{Server, Song};
    use std::{io::Write, net::TcpListener, sync::mpsc};

    let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let server = Server::new(
        &format!("http://{}", listener.local_addr().unwrap()),
        "test",
    )
    .unwrap();
    let wav = two_band_wav();
    let size = wav.len() as u64;
    let (release, gate) = mpsc::channel();
    let http = thread::spawn(move || {
        let mut stream = local_post(&listener, "stream");
        write!(
            stream,
            "HTTP/1.1 200 OK\r\nContent-Length: {size}\r\nConnection: close\r\n\r\n"
        )
        .unwrap();
        stream.write_all(&wav[..PREFIX]).unwrap();
        local_post(&listener, "getLyricsBySongId")
            .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}")
            .unwrap();
        // Keep this deadline below the provider's five-second socket timeout.
        gate.recv_timeout(Duration::from_secs(4))
            .expect("playback never released the tail");
        stream.write_all(&wav[PREFIX..]).unwrap();
    });
    let (ready, audio) = mpsc::channel();
    let (done, finished) = mpsc::channel();
    let fetch = thread::spawn(move || {
        let song = Song {
            id: "loopback-tone".into(),
            title: "设备测试".into(),
            artist: String::new(),
            album: String::new(),
            duration: 3.,
        };
        let result = server.fetch_progressive(&song, |reader, ext| {
            ready.send((reader, ext, song.duration)).unwrap();
        });
        done.send(result).unwrap();
    });

    let timeout = Duration::from_secs(3);
    let (reader, ext, duration) = audio.recv_timeout(timeout).unwrap();
    assert_eq!(ext, "wav");
    assert_eq!(reader.len_hint(), Some(size));
    let mut engine = Engine::new();
    engine.set_volume(0.);
    engine
        .play_stream(reader.clone(), Some(ext), duration)
        .unwrap();
    // The FFT is derived from samples consumed by the device before volume
    // scaling. A progressing clock alone cannot establish that tone was decoded.
    wait_for_band(&mut engine, 0.15, false);
    assert!(reader.ready_bytes() <= PREFIX as u64 && !fetch.is_finished());
    engine.pause();
    let paused = engine.position();
    thread::sleep(Duration::from_millis(70));
    assert!((engine.position() - paused).abs() < 0.005);
    assert!(!engine.is_playing() && !engine.ended());
    assert_eq!(engine.analysis().energy, 0.);

    // Seek beyond the bytes on hand. Resume cannot advance the clock while
    // the new cursor is waiting for its packet, even on an active device.
    let (blocked, waiting) = mpsc::channel();
    reader.notify_before_wait(blocked);
    engine.seek(2.).unwrap();
    waiting
        .recv_timeout(timeout)
        .expect("seek never waited for the tail");
    assert!(!engine.is_playing());
    engine.resume();
    assert!(engine.is_playing() && !engine.ended());
    thread::sleep(Duration::from_millis(70));
    assert_eq!(engine.position(), 2.);
    assert!(reader.ready_bytes() < size);
    release.send(()).unwrap();
    wait_for_band(&mut engine, 2.15, true);
    assert!(finished.recv_timeout(timeout).unwrap().unwrap().is_none());
    fetch.join().unwrap();
    http.join().unwrap();
    assert_eq!(reader.ready_bytes(), size);
    until(&engine, || engine.ended());
    assert!((engine.position() - duration).abs() < 0.005);
    assert!(!engine.is_playing() && engine.error().is_none());

    // Replay the completed transfer, then stop an actively rendering source.
    engine.play_stream(reader, Some(ext), duration).unwrap();
    wait_for_band(&mut engine, 0.1, false);
    engine.stop();
    assert!(!engine.is_playing() && !engine.ended());
    assert_eq!((engine.position(), engine.duration()), (0., 0.));
    assert_eq!(engine.analysis().energy, 0.);
    assert_eq!(engine.error(), None);
}
