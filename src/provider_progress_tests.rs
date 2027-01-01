use super::{
    tests::{listener, mock, request_from, request_with_headers, respond},
    *,
};
use std::{net::TcpListener, sync::mpsc, thread};

fn selection() -> Song {
    Song {
        id: "synthetic-1".into(),
        title: "静音测试".into(),
        artist: String::new(),
        album: String::new(),
        duration: 0.,
    }
}

fn silence(samples: u32) -> Vec<u8> {
    let mut wav = b"RIFF".to_vec();
    wav.extend((samples + 36).to_le_bytes());
    wav.extend(b"WAVEfmt \x10\0\0\0\x01\0\x01\0\x40\x1f\0\0\x40\x1f\0\0\x01\0\x08\0data");
    wav.extend(samples.to_le_bytes());
    wav.resize(44 + samples as usize, 128);
    wav
}

const CUT: usize = 70 * 1024 + 17;
const STRONG: &str = "ETag: \"take-one\"\r\n";

// Keep the original socket open until the lyrics request has been handled.
// Any request after this point must be for the selected audio, not lyrics.
fn interrupted_response(listener: &TcpListener, data: &[u8], tag: &str) {
    let (mut socket, form, headers) = request_with_headers(listener, "stream");
    assert_eq!(form["id"], "synthetic-1");
    assert_eq!(form["format"], "raw");
    assert_eq!(headers["accept-encoding"], "identity");
    assert!(!headers.contains_key("range"));
    write!(
        socket,
        "HTTP/1.1 200 OK\r\n{tag}Content-Length: {}\r\nConnection: close\r\n\r\n",
        data.len()
    )
    .unwrap();
    socket.write_all(&data[..CUT]).unwrap();
    respond(listener, "getLyricsBySongId", "200 OK", 2, b"{}");
}

fn no_more_requests(listener: TcpListener) {
    listener.set_nonblocking(true).unwrap();
    assert_eq!(
        listener.accept().unwrap_err().kind(),
        io::ErrorKind::WouldBlock
    );
}

#[test]
fn recover_with_strong_range_or_verified_full_replay_on_the_original_reader() {
    for (tag, partial) in [
        (STRONG, true),
        (STRONG, false),
        ("ETag: W/\"weak\"\r\n", false),
        ("", false),
    ] {
        let (server, listener) = listener();
        let progress = Arc::new(Transfer::default());
        let mut wav = silence(128 * 1024);
        for (i, sample) in wav[44..].iter_mut().enumerate() {
            *sample = 127 + (i % 3) as u8;
        }
        let data = wav.clone();
        let http = thread::spawn(move || {
            interrupted_response(&listener, &data, tag);
            let (mut socket, form, headers) = request_with_headers(&listener, "stream");
            assert_eq!(form["id"], "synthetic-1");
            assert_eq!(form["format"], "raw");
            if tag == STRONG {
                assert_eq!(headers["range"], format!("bytes={CUT}-"));
                assert_eq!(headers["if-range"], "\"take-one\"");
            } else {
                assert!(!headers.contains_key("range") && !headers.contains_key("if-range"));
            }
            let size = data.len();
            if partial {
                write!(socket, "HTTP/1.1 206 Partial Content\r\n{tag}Content-Range: bytes {CUT}-{}/{size}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", size - 1, size - CUT).unwrap();
                socket.write_all(&data[CUT..]).unwrap();
            } else {
                write!(
                    socket,
                    "HTTP/1.1 200 OK\r\n{tag}Content-Length: {size}\r\nConnection: close\r\n\r\n"
                )
                .unwrap();
                socket.write_all(&data).unwrap();
            }
            listener
        });
        let mut playback = None;
        let mut decoded = vec![0; 512];
        server
            .for_transfer(progress.clone())
            .fetch_progressive(&selection(), |mut reader, ext| {
                assert_eq!(ext, "wav");
                assert!(reader.ready_bytes() <= CUT as u64);
                reader.read_exact(&mut decoded).unwrap();
                playback = Some(reader);
            })
            .unwrap();
        playback.unwrap().read_to_end(&mut decoded).unwrap();
        assert_eq!(decoded, wav);
        assert_eq!(
            progress.snapshot(),
            (wav.len() as u64, Some(wav.len() as u64))
        );
        no_more_requests(http.join().unwrap());
    }
}

#[test]
fn a_second_interruption_resumes_after_the_new_bytes_not_the_replayed_prefix() {
    let (server, listener) = listener();
    let progress = Arc::new(Transfer::default());
    let wav = silence(128 * 1024);
    let size = wav.len();
    let data = wav.clone();
    let http = thread::spawn(move || {
        // No declared length. Omit the final chunk to interrupt this response.
        let (mut first, _) = request_from(&listener, "stream");
        write!(
            first,
            "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n{CUT:x}\r\n"
        )
        .unwrap();
        first.write_all(&data[..CUT]).unwrap();
        first.write_all(b"\r\n").unwrap();
        respond(&listener, "getLyricsBySongId", "200 OK", 2, b"{}");
        drop(first);

        let next = CUT + 7523;
        let (mut second, _, headers) = request_with_headers(&listener, "stream");
        assert!(!headers.contains_key("range"));
        write!(
            second,
            "HTTP/1.1 200 OK\r\n{STRONG}Content-Length: {size}\r\nConnection: close\r\n\r\n"
        )
        .unwrap();
        second.write_all(&data[..next]).unwrap();
        drop(second);

        let (mut last, _, headers) = request_with_headers(&listener, "stream");
        assert_eq!(headers["range"], format!("bytes={next}-"));
        assert_eq!(headers["if-range"], "\"take-one\"");
        write!(last, "HTTP/1.1 206 Partial Content\r\n{STRONG}Content-Range: bytes {next}-{}/{size}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", size - 1, size - next).unwrap();
        last.write_all(&data[next..]).unwrap();
        listener
    });
    let mut playback = None;
    server
        .for_transfer(progress.clone())
        .fetch_progressive(&selection(), |reader, _| {
            assert_eq!(reader.len_hint(), None);
            playback = Some(reader);
        })
        .unwrap();
    let mut data = Vec::new();
    let mut reader = playback.unwrap();
    reader.read_to_end(&mut data).unwrap();
    assert_eq!(data, wav);
    assert_eq!(reader.len_hint(), Some(size as u64));
    assert_eq!(progress.snapshot(), (size as u64, Some(size as u64)));
    no_more_requests(http.join().unwrap());
}

#[test]
fn invalid_resumes_never_publish_unverified_bytes_or_try_again() {
    let data = silence(128 * 1024);
    let size = data.len();
    let valid = format!("Content-Range: bytes {CUT}-{}/{size}\r\n", size - 1);
    for (status, headers, length, expected) in [
        ("200 OK", String::new(), size, CHANGED),
        ("200 OK", String::new(), size + 1, CHANGED),
        (
            "206 Partial Content",
            format!("{STRONG}Content-Range: bytes 0-{}/{size}\r\n", size - 1),
            size - CUT,
            BAD_RANGE,
        ),
        (
            "206 Partial Content",
            format!("{STRONG}{valid}"),
            size - CUT - 1,
            BAD_RANGE,
        ),
        (
            "206 Partial Content",
            format!("ETag: \"take-two\"\r\n{valid}"),
            size - CUT,
            CHANGED,
        ),
        ("206 Partial Content", valid.clone(), size - CUT, CHANGED),
        ("403 Forbidden", String::new(), 0, AUTH_ERROR),
        (
            "307 Temporary Redirect",
            "Location: /other\r\n".to_owned(),
            0,
            "重定向",
        ),
        ("200 OK", String::new(), MAX_AUDIO as usize + 1, TOO_LARGE),
    ] {
        let (server, listener) = listener();
        let progress = Arc::new(Transfer::default());
        let mut payload = data.clone();
        let http = thread::spawn(move || {
            interrupted_response(&listener, &payload, STRONG);
            let (mut socket, _) = request_from(&listener, "stream");
            write!(socket, "HTTP/1.1 {status}\r\n{headers}Content-Length: {length}\r\nConnection: close\r\n\r\n").unwrap();
            if status == "200 OK" && length == size {
                // Only the last cached byte differs, well past the first block.
                payload[CUT - 1] ^= 1;
                socket.write_all(&payload[..CUT]).unwrap();
            }
            listener
        });
        let mut playback = None;
        let error = server
            .for_transfer(progress.clone())
            .fetch_progressive(&selection(), |reader, _| playback = Some(reader))
            .unwrap_err();
        assert!(error.contains(expected), "{status}: {error}");
        assert_eq!(progress.snapshot(), (CUT as u64, Some(size as u64)));
        let reader = playback.unwrap();
        assert_eq!(reader.ready_bytes(), CUT as u64);
        assert!(reader.error().is_some());
        no_more_requests(http.join().unwrap());
    }
}

#[test]
fn refusals_and_error_documents_are_terminal_before_playback() {
    for (response, message) in [
        ("401 Unauthorized", AUTH_ERROR),
        ("429 Too Many Requests", "429"),
        ("503 Service Unavailable\r\nRetry-After: 120", "503"),
        ("200 OK\r\nContent-Type: application/json", "播放权限"),
        ("206 Partial Content", BAD_RANGE),
        ("200 OK\r\nContent-Encoding: gzip", "原始音频"),
    ] {
        let (server, listener) = listener();
        let http = thread::spawn(move || {
            respond(&listener, "stream", response, 64, &[]);
            listener
        });
        let error = server
            .fetch_progressive(&selection(), |_, _| panic!("unexpected hand-off"))
            .unwrap_err();
        assert!(error.contains(message), "{response}: {error}");
        no_more_requests(http.join().unwrap());
    }
}

#[test]
fn initial_failures_and_a_short_body_share_a_single_retry_budget() {
    let (server, listener) = listener();
    let progress = Arc::new(Transfer::default());
    let http = thread::spawn(move || {
        respond(&listener, "stream", "503 Service Unavailable", 0, &[]);
        respond(&listener, "stream", "200 OK", 128 * 1024 + 44, b"RIFF");
        interrupted_response(&listener, &silence(128 * 1024), "");
        listener
    });
    let mut playback = None;
    let error = server
        .for_transfer(progress.clone())
        .fetch_progressive(&selection(), |reader, _| playback = Some(reader))
        .unwrap_err();
    assert_eq!(error, INCOMPLETE);
    assert_eq!(progress.snapshot().0, CUT as u64);
    assert_eq!(
        playback.unwrap().error().unwrap().kind(),
        io::ErrorKind::UnexpectedEof
    );
    no_more_requests(http.join().unwrap());
}

#[test]
fn decodes_before_the_server_releases_the_end_of_the_song() {
    for chunked in [false, true] {
        let (server, listener) = listener();
        let progress = Arc::new(Transfer::default());
        let server = server.for_transfer(progress.clone());
        let wav = silence(128 * 1024);
        let size = wav.len() as u64;
        let expected = (!chunked).then_some(size);
        let data = wav.clone();
        let (decoded, resume) = mpsc::channel();
        let http = thread::spawn(move || {
            let (mut socket, form) = request_from(&listener, "stream");
            assert_eq!(form["id"], "synthetic-1");
            assert_eq!(form["format"], "raw");
            let length = if chunked {
                "Transfer-Encoding: chunked".to_owned()
            } else {
                format!("Content-Length: {size}")
            };
            write!(
                socket,
                "HTTP/1.1 200 OK\r\n{length}\r\nConnection: close\r\n\r\n"
            )
            .unwrap();
            let (start, end) = data.split_at(64 * 1024);
            if chunked {
                write!(socket, "{:x}\r\n", start.len()).unwrap();
            }
            socket.write_all(start).unwrap();
            let send_lyrics = || {
                let lyrics = serde_json::json!({"subsonic-response":{"status":"ok","lyricsList":{
                    "structuredLyrics":[{"synced":true,"line":[{"start":125,"value":"测试"}]}]
                }}})
                .to_string();
                respond(
                    &listener,
                    "getLyricsBySongId",
                    "200 OK",
                    lyrics.len() as u64,
                    lyrics.as_bytes(),
                );
            };
            if chunked {
                socket.write_all(b"\r\n").unwrap();
                send_lyrics();
            }
            // The final bytes cannot arrive until a real decoder produces PCM.
            resume.recv_timeout(Duration::from_secs(3)).unwrap();
            if chunked {
                write!(socket, "{:x}\r\n", end.len()).unwrap();
            }
            socket.write_all(end).unwrap();
            if chunked {
                socket.write_all(b"\r\n0\r\n\r\n").unwrap();
            }
            drop(socket);
            if !chunked {
                send_lyrics();
            }
        });
        let (tx, rx) = mpsc::channel();
        let worker = thread::spawn(move || {
            server.fetch_progressive(&selection(), |reader, ext| tx.send((reader, ext)).unwrap())
        });
        let (mut reader, ext) = rx.recv_timeout(Duration::from_secs(3)).unwrap();
        assert_eq!(ext, "wav");
        let (received, total) = progress.snapshot();
        assert_eq!(total, expected);
        assert!((START_BUFFER..size).contains(&received));
        let mut decoder = rodio::Decoder::new(std::io::BufReader::new(reader.clone())).unwrap();
        assert_eq!(decoder.next(), Some(0.));
        const LYRICS: &str = "[00:00.125]测试\n";
        if chunked {
            let start = Instant::now();
            let early = loop {
                if let Some(text) = progress.take_lyrics() {
                    break text;
                }
                assert!(start.elapsed() < Duration::from_secs(2));
                thread::sleep(Duration::from_millis(5));
            };
            assert_eq!(early, LYRICS);
        }
        assert!(progress.take_lyrics().is_none());
        decoded.send(()).unwrap();
        let mut all = Vec::new();
        reader.read_to_end(&mut all).unwrap();
        assert_eq!(all, wav);
        assert_eq!(progress.snapshot(), (size, expected));
        let lyrics = worker.join().unwrap().unwrap();
        assert_eq!(lyrics.as_deref(), (!chunked).then_some(LYRICS));
        assert!(progress.take_lyrics().is_none());
        http.join().unwrap();
    }
}

#[test]
fn short_audio_is_playable_and_invalid_responses_never_reach_the_decoder() {
    let wav = silence(8000);
    let (server, http) = mock("stream", "200 OK", wav.len() as u64, wav.clone());
    let mut data = Vec::new();
    server
        .fetch_progressive(&selection(), |mut reader, ext| {
            assert_eq!(ext, "wav");
            reader.read_to_end(&mut data).unwrap();
        })
        .unwrap();
    http.join().unwrap();
    assert_eq!(data, wav);

    for (size, body) in [
        (MAX_AUDIO + 1, Vec::new()),
        (16, b"RIFF1234WAVEabcd".to_vec()),
        (19, b"<html>denied</html>".to_vec()),
    ] {
        let (server, http) = mock("stream", "200 OK", size, body);
        let error = server
            .fetch_progressive(&selection(), |_, _| panic!("invalid audio handed off"))
            .unwrap_err();
        if size > MAX_AUDIO {
            assert_eq!(error, TOO_LARGE);
        }
        http.join().unwrap();
    }
}

fn trailing_index_aac() -> Vec<u8> {
    // Synthetic silence, generated once to avoid requiring FFmpeg at test time.
    // ffmpeg -f lavfi -i anullsrc=r=44100:cl=mono -frames:a 4 -c:a aac
    //   -fflags +bitexact -flags:a +bitexact -map_metadata -1 -use_editlist 0 -f ipod test.m4a
    // The mdat precedes moov, so a probe must be able to seek back to it.
    let hex = concat!(
        "0000001c667479704d344120000002004d34412069736f6d69736f3200000008667265650000001c6d646174",
        "0000200700002007000020070000200700002007000002aa6d6f6f760000006c6d7668640000000000000000",
        "000000000000ac44000014000001000001000000000000000000000000010000000000000000000000000000",
        "0001000000000000000000000000000040000000000000000000000000000000000000000000000000000000",
        "00000002000001f97472616b0000005c746b6864000000030000000000000000000000010000000000001400",
        "0000000000000000000000010100000000010000000000000000000000000000000100000000000000000000",
        "00000000400000000000000000000000000001956d646961000000206d646864000000000000000000000000",
        "0000ac440000140055c400000000002d68646c720000000000000000736f756e000000000000000000000000",
        "536f756e6448616e646c657200000001406d696e6600000010736d686400000000000000000000002464696e",
        "660000001c6472656600000000000000010000000c75726c2000000001000001047374626c0000006a737473",
        "6400000000000000010000005a6d703461000000000000000100000000000000000001001000000000ac4400",
        "0000000036657364730000000003808080250001000480808017401500000000010d88000005620580808005",
        "120856e5000680808001020000001873747473000000000000000100000005000004000000001c7374736300",
        "00000000000001000000010000000500000001000000147374737a0000000000000004000000050000001473",
        "74636f00000000000000010000002c0000001a7367706401000000726f6c6c0000000200000001ffff000000",
        "1c7362677000000000726f6c6c0000000100000005000000010000003d75647461000000356d657461000000",
        "000000002168646c7200000000000000006d6469726170706c00000000000000000000000008696c7374",
    );
    (0..hex.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).unwrap())
        .collect()
}

#[test]
fn trailing_index_waits_for_completion_before_retrying_the_native_probe_and_rodio() {
    let bytes = trailing_index_aac();
    let split = bytes.windows(4).position(|kind| kind == b"moov").unwrap() - 4;
    for len in [None, Some(bytes.len() as u64)] {
        let (mut writer, reader) = progressive::channel(len);
        writer.write_all(&bytes[..split]).unwrap();
        let (notify, waiting) = mpsc::channel();
        reader.notify_before_wait(notify);
        let worker =
            thread::spawn(move || crate::audio::verify_replacement_native(&reader, "m4a", 0.));
        waiting.recv_timeout(Duration::from_secs(3)).unwrap();
        writer.write_all(&bytes[split..]).unwrap();
        writer.finish().unwrap();
        worker.join().unwrap().unwrap();
    }
}

#[test]
fn short_m4a_with_a_trailing_index_keeps_the_initial_playback_position() {
    let audio = trailing_index_aac();
    let (server, http) = mock("stream", "200 OK", audio.len() as u64, audio.clone());
    let mut data = Vec::new();
    server
        .fetch_progressive(&selection(), |mut reader, ext| {
            assert_eq!(ext, "m4a");
            reader.read_to_end(&mut data).unwrap();
        })
        .unwrap();
    http.join().unwrap();
    assert_eq!(data, audio);
}

#[test]
fn cancelling_a_selection_during_prefix_verification_cannot_append_or_retry() {
    let (server, listener) = listener();
    let progress = Arc::new(Transfer::default());
    let cancel = progress.clone();
    let http = thread::spawn(move || {
        let wav = silence(128 * 1024);
        interrupted_response(&listener, &wav, "");
        let (mut socket, _) = request_from(&listener, "stream");
        write!(
            socket,
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            wav.len()
        )
        .unwrap();
        socket.write_all(&wav[..1024]).unwrap();
        cancel.cancel();
        let _ = socket.write_all(&wav[1024..]);
        listener
    });
    let mut started = None;
    let error = server
        .for_transfer(progress.clone())
        .fetch_progressive(&selection(), |reader, _| started = Some(reader))
        .unwrap_err();
    assert_eq!(error, CANCELLED);
    assert_eq!(progress.snapshot().0, CUT as u64);
    assert_eq!(
        started.unwrap().error().unwrap().kind(),
        io::ErrorKind::ConnectionAborted
    );
    no_more_requests(http.join().unwrap());
}

#[test]
fn stalled_audio_is_reported_as_a_timeout_and_wakes_the_decoder() {
    let (mut server, listener) = listener();
    server.agent = Agent::config_builder()
        .proxy(None)
        .timeout_per_read(Some(Duration::from_millis(300)))
        .build()
        .into();
    let (release, wait) = mpsc::channel();
    let http = thread::spawn(move || {
        let wav = silence(128 * 1024);
        let mut sockets = Vec::new();
        for attempt in 0..=RETRY_DELAYS.len() {
            let (mut socket, _) = request_from(&listener, "stream");
            write!(
                socket,
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                wav.len()
            )
            .unwrap();
            socket.write_all(&wav[..64 * 1024]).unwrap();
            if attempt == 0 {
                respond(&listener, "getLyricsBySongId", "200 OK", 2, b"{}");
            }
            sockets.push(socket);
        }
        wait.recv_timeout(Duration::from_secs(3)).unwrap();
        no_more_requests(listener);
    });
    let mut started = None;
    let error = server
        .fetch_progressive(&selection(), |reader, _| started = Some(reader))
        .unwrap_err();
    release.send(()).unwrap();
    http.join().unwrap();
    assert!(error.contains("超时"));
    assert!(started.unwrap().read_to_end(&mut Vec::new()).is_err());
}

#[test]
fn library_identifier_is_normalized_and_key_independent() {
    let first = Server::new("https://example.invalid/music", "first").unwrap();
    let second = Server::new("https://example.invalid/music/rest/", "second").unwrap();
    assert_eq!(first.identifier(), "https://example.invalid/music/rest/");
    assert_eq!(first.identifier(), second.identifier());
    for invalid in [
        "https://account:password@example.invalid/music",
        "https://example.invalid/music?apiKey=test",
        "https://example.invalid/music#test",
    ] {
        assert!(Server::new(invalid, "test").is_err());
    }
}
