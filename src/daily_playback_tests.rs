//! Opt-in, zero-gain device checks using only generated PCM and IPv4 loopback.
//! The timer ends at the first observed advance of Render's decoded-frame
//! counter. It includes output initialization and polling, but cannot measure
//! when a physical speaker would emit sound. FFT verification is untimed.
use crate::{
    audio::Engine,
    device_test::two_band_wav,
    provider::{
        Song,
        tests::{listener, respond, scratch},
    },
    sources::{Selection, Sources},
};
use egui::Context;
use std::{
    collections::HashMap,
    fs,
    io::{BufRead, BufReader, ErrorKind, Read, Write},
    net::{TcpListener, TcpStream},
    path::Path,
    sync::{Arc, mpsc},
    thread,
    time::{Duration, Instant},
};

const RUNS: usize = 30;
const SWITCHES: usize = 100;
const POLL: Duration = Duration::from_millis(1);
const LIMIT: Duration = Duration::from_secs(4);
const RTT: Duration = Duration::from_millis(50);
const BITS_PER_SECOND: u64 = 20_000_000;
const STREAM_SECONDS: usize = 120;

// Reuse the device fixture's 48 kHz mono PCM and WAV format. Each 100 ms
// period contains an 80 ms burst (an integral number of cycles) then silence.
fn pulses(template: &[u8], high: bool, seconds: usize) -> Vec<u8> {
    const HEADER: usize = 44;
    const BYTE_RATE: usize = 48_000 * 2;
    let start = HEADER + usize::from(high) * BYTE_RATE;
    let mut period = template[start..start + BYTE_RATE / 10].to_vec();
    period[BYTE_RATE * 80 / 1000..].fill(0);
    let size = (seconds * BYTE_RATE) as u32;
    let mut wav = Vec::with_capacity(HEADER + size as usize);
    wav.extend_from_slice(&template[..HEADER]);
    wav[4..8].copy_from_slice(&(size + 36).to_le_bytes());
    wav[40..44].copy_from_slice(&size.to_le_bytes());
    for _ in 0..seconds * 10 {
        wav.extend_from_slice(&period);
    }
    wav
}

fn muted() -> Engine {
    let mut engine = Engine::new();
    engine.set_volume(0.);
    engine
}

fn wait<T>(what: &str, mut poll: impl FnMut() -> Option<T>) -> T {
    let deadline = Instant::now() + LIMIT;
    loop {
        if let Some(value) = poll() {
            return value;
        }
        assert!(Instant::now() < deadline, "timeout waiting for {what}");
        thread::sleep(POLL);
    }
}

fn healthy(engine: &mut Engine) {
    assert_eq!(engine.error(), None, "decoder failure");
    assert_eq!(
        engine.take_output_warning(),
        None,
        "audio output unavailable"
    );
    assert!(!engine.ended(), "premature end of generated PCM");
}

fn first_progress(engine: &mut Engine, start: Instant) -> Duration {
    wait("decoded PCM progress", || {
        healthy(engine);
        (engine.position() > 0.).then(|| start.elapsed())
    })
}

fn verify_pulse(engine: &mut Engine, high: bool, after: f32) {
    wait("expected pre-gain pulse spectrum", || {
        healthy(engine);
        let fft = engine.analysis();
        let (expected, other) = if high {
            (fft.high, fft.mid)
        } else {
            (fft.mid, fft.high)
        };
        (engine.position() >= after && expected > 0.3 && expected > 2. * other).then_some(())
    })
}

fn report(source: &str, mut samples: [Duration; RUNS]) {
    samples.sort_unstable();
    let median = (samples[RUNS / 2 - 1] + samples[RUNS / 2]) / 2;
    let p95 = samples[(RUNS * 95).div_ceil(100) - 1];
    eprintln!(
        "daily_playback source={source} n={RUNS} median_ms={:.3} p95_ms={:.3} \
         p95_method=nearest_rank metric=request_to_first_positive_engine_position \
         poll_ms=1 gain=0 hardware_sound_onset=not_measured",
        median.as_secs_f64() * 1000.,
        p95.as_secs_f64() * 1000.,
    );
}

fn song(id: usize, seconds: usize) -> Song {
    Song {
        id: format!("pulse-{id}"),
        title: "Synthetic pulse".into(),
        artist: String::new(),
        album: String::new(),
        duration: seconds as f32,
    }
}

// The shared provider responder sends the whole body at once. These stream
// sockets instead need controlled pacing or a deliberately delayed reply.
fn stream_request(listener: &TcpListener, id: &str) -> TcpStream {
    listener.set_nonblocking(true).unwrap();
    let socket = wait("loopback stream request", || match listener.accept() {
        Ok((socket, peer)) => {
            assert!(peer.ip().is_loopback());
            Some(socket)
        }
        Err(e) if e.kind() == ErrorKind::WouldBlock => None,
        Err(e) => panic!("loopback accept failed: {e}"),
    });
    socket.set_nonblocking(false).unwrap();
    socket.set_read_timeout(Some(LIMIT)).unwrap();
    socket.set_write_timeout(Some(LIMIT)).unwrap();
    socket.set_nodelay(true).unwrap();
    let mut input = BufReader::new((&socket).take(8192));
    let mut lines = input.by_ref().lines().map(Result::unwrap);
    assert_eq!(
        lines.next().unwrap(),
        "POST /music/rest/stream.view HTTP/1.1"
    );
    let mut length = 0;
    for line in lines.take_while(|s| !s.is_empty()) {
        if let Some(n) = line.to_ascii_lowercase().strip_prefix("content-length:") {
            length = n.trim().parse::<usize>().unwrap();
        }
    }
    assert!((1..=4096).contains(&length));
    let mut body = vec![0; length];
    input.read_exact(&mut body).unwrap();
    let form: HashMap<_, _> = url::form_urlencoded::parse(&body).into_owned().collect();
    assert_eq!(form["id"], id);
    assert_eq!(form["format"], "raw");
    socket
}

fn lyrics_reply(listener: &TcpListener, id: &str) {
    let form = respond(listener, "getLyricsBySongId", "200 OK", 2, b"{}");
    assert_eq!(form["id"], id);
}

fn paced_stream(mut socket: TcpStream, wav: &[u8], stop: mpsc::Receiver<()>) {
    // Application-layer link model. Delay the response by one round trip,
    // then schedule each chunk against cumulative payload bytes. Absolute
    // deadlines prevent OS sleep rounding from accumulating across chunks.
    thread::sleep(RTT);
    write!(
        socket,
        "HTTP/1.1 200 OK\r\nContent-Type: audio/wav\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        wav.len()
    )
    .unwrap();
    let origin = Instant::now();
    let mut bytes = 0u64;
    for chunk in wav.chunks(16 * 1024) {
        bytes += chunk.len() as u64;
        let due = origin + Duration::from_nanos(bytes * 8_000_000_000 / BITS_PER_SECOND);
        match stop.recv_timeout(due.saturating_duration_since(Instant::now())) {
            Ok(()) | Err(mpsc::RecvTimeoutError::Disconnected) => return,
            Err(mpsc::RecvTimeoutError::Timeout) => {}
        }
        if let Err(error) = socket.write_all(chunk) {
            // Cancelling the accepted transfer may close TCP just before the
            // test thread sends its stop signal. Reject unrelated disconnects.
            assert!(
                stop.recv_timeout(LIMIT).is_ok(),
                "stream write failed: {error}"
            );
            return;
        }
    }
    panic!("the entire fixture was sent before progressive playback was verified");
}

fn accept_song(sources: &mut Sources, ctx: &Context, server_id: &str, id: &str) -> Selection {
    let selection = wait("progressive handoff", || sources.poll_queue(ctx)).unwrap();
    assert_eq!(selection.song.id, id);
    assert_eq!(selection.server_id, server_id);
    assert_eq!(selection.stream.extension(), "wav");
    selection
}

fn progressive_start(id: usize, wav: Arc<[u8]>) -> Duration {
    // Each run owns a new endpoint, HTTP client, transfer, engine and output
    // stream. Only the immutable synthetic source bytes are shared.
    let (server, socket) = listener();
    let server_id = server.identifier().to_owned();
    let ctx = Context::default();
    let mut sources = Sources::default();
    sources.connect_fixture(server);
    let choice = song(id, STREAM_SECONDS);
    let requested = choice.id.clone();
    let size = wav.len() as u64;
    let (stop, stopping) = mpsc::channel();
    let (metadata, answered) = mpsc::channel();
    let http = thread::spawn(move || {
        let stream = stream_request(&socket, &requested);
        let audio = thread::spawn(move || paced_stream(stream, &wav, stopping));
        lyrics_reply(&socket, &requested);
        let _ = metadata.send(());
        audio.join().unwrap();
    });

    let mut engine = muted();
    let started = Instant::now();
    sources.start_song(&ctx, &server_id, &choice).unwrap();
    let mut selection = accept_song(&mut sources, &ctx, &server_id, &choice.id);
    let reader = selection.stream.reader();
    assert_eq!(reader.len_hint(), Some(size));
    engine
        .play_stream(
            reader.clone(),
            Some(selection.stream.extension()),
            choice.duration,
        )
        .unwrap();
    let elapsed = first_progress(&mut engine, started);
    assert!(elapsed >= RTT);
    assert!(
        (1..size).contains(&reader.ready_bytes()),
        "startup {id} waited for EOF"
    );
    verify_pulse(&mut engine, false, 0.08);
    answered
        .recv_timeout(LIMIT)
        .expect("missing loopback metadata");
    assert!(selection.stream.poll().is_none() && reader.ready_bytes() < size);
    // Exercise the production cancellation path instead of transferring the
    // unused tail of a two-minute file thirty times.
    drop(selection);
    engine.stop();
    stop.send(()).unwrap();
    http.join().unwrap();
    elapsed
}

fn rapid_switch(first: &Path, second: &Path, last: &Path, final_wav: Vec<u8>) {
    let mut engine = muted();
    engine.play(first).unwrap();
    verify_pulse(&mut engine, false, 0.08);
    for n in 1..=SWITCHES {
        let path = if n == SWITCHES {
            last
        } else if n % 2 == 1 {
            second
        } else {
            first
        };
        engine.play(path).unwrap();
    }
    // Only the last local file carries the 6 kHz signature.
    verify_pulse(&mut engine, true, 0.12);
    verify_pulse(&mut engine, true, 0.30);
    assert!((engine.duration() - 3.).abs() < 0.01);

    // Hold both network workers in real HTTP requests. The queued choices
    // must collapse to the final one, even after the old sockets wake up.
    engine.play(first).unwrap();
    verify_pulse(&mut engine, false, 0.08);
    let ctx = Context::default();
    let (server, socket) = listener();
    let server_id = server.identifier().to_owned();
    let mut sources = Sources::default();
    sources.connect_fixture(server);
    let mut pending = Vec::new();
    for n in 1..=SWITCHES {
        let choice = song(n, 3);
        sources.start_song(&ctx, &server_id, &choice).unwrap();
        if n <= 2 {
            pending.push(stream_request(&socket, &choice.id));
        }
    }
    let last_id = song(SWITCHES, 3).id;
    let expected = last_id.clone();
    let http = thread::spawn(move || {
        let params = respond(
            &socket,
            "stream",
            "200 OK",
            final_wav.len() as u64,
            &final_wav,
        );
        assert_eq!(params["id"], expected);
        lyrics_reply(&socket, &expected);
    });
    drop(pending);
    let mut selected = accept_song(&mut sources, &ctx, &server_id, &last_id);
    engine
        .play_stream(
            selected.stream.reader(),
            Some(selected.stream.extension()),
            selected.song.duration,
        )
        .unwrap();
    verify_pulse(&mut engine, true, 0.12);
    wait("final transfer completion", || selected.stream.poll()).unwrap();
    http.join().unwrap();
    verify_pulse(&mut engine, true, 0.30);
    assert!(!sources.song_pending() && sources.poll_queue(&ctx).is_none());
    engine.stop();
    eprintln!(
        "daily_playback local_switches={SWITCHES} queue_selections={SWITCHES} last_selection=verified"
    );
}

/// Reuse the same engine over natural ends. The duration setting counts
/// decoded media time, excluding pauses and queue handoff time. The short
/// default keeps the complete opt-in device suite convenient to run.
#[test]
#[ignore = "requires shared-mode output; set LUMA_TEST_SOAK_SECONDS=7200 for two decoded hours"]
fn muted_continuous_album() {
    let seconds = std::env::var("LUMA_TEST_SOAK_SECONDS")
        .ok()
        .map(|s| s.parse::<u32>().expect("valid duration in seconds"))
        .unwrap_or(6);
    assert!((4..=86400).contains(&seconds));
    let chunk = if seconds >= 120 { 60 } else { 2 };
    let passes = seconds.div_ceil(chunk);
    let dir = scratch();
    let template = two_band_wav();
    let mut files = Vec::new();
    for (name, high) in [("test-a.wav", false), ("test-b.wav", true)] {
        let path = dir.path().join(name);
        fs::write(&path, pulses(&template, high, chunk as usize)).unwrap();
        files.push(path);
    }
    let mut engine = muted();
    let started = Instant::now();
    let mut max_stall = Duration::ZERO;
    let mut max_open = Duration::ZERO;
    let mut decoded = 0_f64;
    for i in 0..passes {
        let open = Instant::now();
        let slot = i as usize % files.len();
        engine.play(&files[slot]).unwrap();
        max_open = max_open.max(first_progress(&mut engine, open));
        verify_pulse(&mut engine, slot == 1, 0.12);
        let mut at = Instant::now();
        let mut last = engine.position();
        while !engine.ended() {
            thread::sleep(Duration::from_millis(40));
            assert_eq!(engine.error(), None);
            assert_eq!(engine.take_output_warning(), None);
            let position = engine.position();
            assert!(position >= last, "cursor regressed at {i}");
            assert!(at.elapsed() < LIMIT, "playback stalled at {i}");
            if position > last {
                max_stall = max_stall.max(at.elapsed());
                at = Instant::now();
                last = position;
            }
        }
        let end = engine.position();
        assert!(
            (end - chunk as f32).abs() < 0.04,
            "unexpected EOF at {i}/{end}"
        );
        decoded += f64::from(end);
        if i == 0 || (i + 1) % 5 == 0 || i + 1 == passes {
            eprintln!(
                "continuous_album tracks={}/{} elapsed={:.2} decoded={:.2} max_poll_gap_ms={:.1} max_start_ms={:.1} gain=0",
                i + 1,
                passes,
                started.elapsed().as_secs_f64(),
                decoded,
                max_stall.as_secs_f64() * 1000.,
                max_open.as_secs_f64() * 1000.
            );
        }
    }
    engine.stop();
    assert!(decoded + 0.04 >= f64::from(seconds));
}
fn run() {
    let dir = scratch();
    let template = two_band_wav();
    let first = dir.path().join("low-a.wav");
    let second = dir.path().join("low-b.wav");
    let last = dir.path().join("high.wav");
    let final_wav = pulses(&template, true, 3);
    fs::write(&first, pulses(&template, false, 2)).unwrap();
    fs::write(&second, pulses(&template, false, 4)).unwrap();
    fs::write(&last, &final_wav).unwrap();
    report(
        "local_pulse_wav",
        std::array::from_fn(|_| {
            let mut engine = muted();
            let started = Instant::now();
            engine.play(&first).unwrap();
            let elapsed = first_progress(&mut engine, started);
            verify_pulse(&mut engine, false, 0.08);
            engine.stop();
            elapsed
        }),
    );
    let wav: Arc<[u8]> = pulses(&template, false, STREAM_SECONDS).into();
    report(
        "opensubsonic_loopback",
        std::array::from_fn(|i| progressive_start(i + 1, wav.clone())),
    );
    eprintln!(
        "daily_playback stream_model_bps={BITS_PER_SECOND} simulated_rtt_ms={} before_eof={RUNS}/{RUNS}",
        RTT.as_millis()
    );
    rapid_switch(&first, &second, &last, final_wav);
}

#[test]
#[ignore = "requires a real output device, synthetic muted audio and IPv4 loopback only"]
fn muted_daily_playback() {
    // One test keeps these device runs serial. The outer watchdog also covers
    // a blocked device open/close or join, beyond individual socket deadlines.
    let task = thread::spawn(run);
    let deadline = Instant::now() + Duration::from_secs(120);
    while !task.is_finished() {
        assert!(Instant::now() < deadline, "daily playback watchdog expired");
        thread::sleep(Duration::from_millis(10));
    }
    if let Err(panic) = task.join() {
        std::panic::resume_unwind(panic);
    }
}
