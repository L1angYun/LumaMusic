//! One user-selected, already authorized, ordinary audio stream. No account,
//! URL discovery, retries, persistent cache or format-specific decryption.
use crate::progressive::{self, Reader};
use crate::qq_phone_stream::PhoneSource;
use qqmusic_api::qmc::{self, Qmc2Map, Qmc2Rc4};
use std::{
    fs::File,
    io::{Read, Write},
    path::Path,
    sync::{
        Arc,
        atomic::{
            AtomicBool,
            Ordering::{Acquire, Release},
        },
        mpsc::{self, Receiver, SyncSender, TryRecvError},
    },
    thread,
    time::Duration,
};
use ureq::{Agent, http::HeaderMap};
use zeroize::Zeroizing;

const LIMIT: u64 = 512 * 1024 * 1024;
const PREFIX: usize = 32 * 1024;
const BAD_ADDRESS: &str = "播放地址不可用，请重新选择歌曲";
const UNAVAILABLE: &str = "无法连接音乐服务，请稍后重试";
const BAD_AUDIO: &str = "没有收到支持的普通音频";
const TOO_LARGE: &str = "单首在线音频不能超过 512 MiB";
const INCOMPLETE: &str = "在线音频传输中断，请重试";
const CANCELLED: &str = "已取消在线播放";

type Ready = Result<(Reader, &'static str), String>;
type Pending = Option<SyncSender<Ready>>;
type Outcome<T> = Result<T, &'static str>;

/// Keep this handle throughout playback. Dropping it also cancels a request
/// that has not yet delivered a reader. Never join network work on the UI.
pub(crate) struct Stream {
    pending: Option<Receiver<Ready>>,
    cancelled: Arc<AtomicBool>,
    source: Option<(Reader, &'static str)>,
    probe: Option<Probe>,
    native: bool,
}

struct Probe {
    target: f32,
    started: std::time::Instant,
    result: Receiver<Result<(), String>>,
}

impl Stream {
    /// One hand-off only. Later I/O failures reach the decoder via Reader.
    pub(crate) fn poll(&mut self) -> Option<Ready> {
        let pending = self.pending.as_ref()?;
        let result = if self.cancelled.load(Acquire) {
            Err(CANCELLED.into())
        } else {
            match pending.try_recv() {
                Err(TryRecvError::Empty) => return None,
                Err(TryRecvError::Disconnected) => Err(INCOMPLETE.into()),
                Ok(Ok((source, _))) if source.error().is_some() => Err(INCOMPLETE.into()),
                Ok(result) => result,
            }
        };
        self.pending = None;
        if let Ok(data) = &result {
            self.source = Some(data.clone());
        }
        Some(result)
    }

    /// A first play is progressive. For an in-flight change, leave the old
    /// audio audible while the new transfer proves it can seek at the target
    /// position. HTTP sources still wait for a complete body; native QQ Music
    /// streams are probed as soon as the target bytes have arrived.
    pub(crate) fn poll_replacement(&mut self, target: f32) -> Option<Ready> {
        if self.source.is_none()
            && let Err(e) = self.poll()?
        {
            return Some(Err(e));
        }
        let (reader, ext) = self.source.as_ref()?;
        if reader.error().is_some() || self.cancelled.load(Acquire) {
            return Some(Err(INCOMPLETE.into()));
        }
        if !self.native && !reader.is_complete() {
            return None;
        }
        if let Some(check) = &self.probe {
            match check.result.try_recv() {
                Err(TryRecvError::Empty) => return None,
                Err(TryRecvError::Disconnected) => return Some(Err(BAD_AUDIO.into())),
                Ok(result) => {
                    // A seek while checking invalidates that clock. Normal
                    // playback can advance by the elapsed wall time.
                    let elapsed = check.started.elapsed().as_secs_f32();
                    if (check.target - 0.12..=check.target + elapsed + 0.12).contains(&target) {
                        return Some(result.map(|_| (reader.clone(), *ext)));
                    }
                }
            }
        }
        let (tx, result) = mpsc::channel();
        let reader = reader.clone();
        let ext = *ext;
        let native = self.native;
        let started = std::time::Instant::now();
        if thread::Builder::new()
            .name("Luma quality probe".into())
            .spawn(move || {
                let check = if native {
                    crate::audio::verify_replacement_native(&reader, ext, target)
                } else {
                    crate::audio::verify_replacement(&reader, ext, target)
                };
                let _ = tx.send(check);
            })
            .is_err()
        {
            return Some(Err("无法验证所选音质，继续使用原音质".into()));
        }
        self.probe = Some(Probe {
            result,
            target,
            started,
        });
        None
    }

    pub(crate) fn received(&self) -> Option<u8> {
        let (reader, _) = self.source.as_ref()?;
        let length = reader.len_hint().filter(|n| *n > 0)?;
        Some((reader.ready_bytes().saturating_mul(100) / length).min(100) as u8)
    }

    pub(crate) fn cancel(&self) {
        self.cancelled.store(true, Release);
        if let Some((reader, _)) = &self.source {
            reader.cancel();
        }
    }
}

impl Drop for Stream {
    fn drop(&mut self) {
        self.cancel();
    }
}

pub(crate) fn open(url: Zeroizing<String>) -> Result<Stream, String> {
    if !allowed(&url) {
        return Err(BAD_ADDRESS.into());
    }
    start(move |cancelled, ready| fetch(url, cancelled, ready))
}

/// Open a QQ Music stream resolved in-process. The background worker fetches
/// the CDN bytes and decrypts QMCv2 content on the fly by absolute offset.
/// Neither the URL nor the ekey leaves this stream.
pub(crate) fn open_phone(source: PhoneSource) -> Result<Stream, String> {
    if !allowed(&source.url) {
        return Err(BAD_ADDRESS.into());
    }
    let mut stream = start(move |cancelled, ready| fetch_native(source, cancelled, ready))?;
    stream.native = true;
    Ok(stream)
}

/// Download the whole, already-authorized QQ track to `path`, decrypting QMCv2
/// bytes without keeping them in memory. The caller owns the temporary file
/// and its final name. A non-cancelled failure must not be mistaken for a
/// complete download.
pub(crate) fn save_phone(
    source: PhoneSource,
    path: &Path,
    cancelled: &AtomicBool,
    progress: &mut dyn FnMut(u64, Option<u64>),
) -> Result<&'static str, String> {
    if !allowed(&source.url) {
        return Err(BAD_ADDRESS.into());
    }
    let cipher = if source.encrypted {
        let Some(ekey) = source.ekey.as_deref() else {
            return Err(BAD_AUDIO.into());
        };
        Some(Cipher::new(ekey).map_err(str::to_owned)?)
    } else {
        None
    };
    let agent: Agent = Agent::config_builder()
        .https_only(true)
        .proxy(None)
        .max_redirects(0)
        .http_status_as_error(false)
        .max_response_header_size(16 * 1024)
        .timeout_resolve(Some(Duration::from_secs(4)))
        .timeout_connect(Some(Duration::from_secs(6)))
        .timeout_per_write(Some(Duration::from_secs(5)))
        .timeout_per_read(Some(Duration::from_secs(15)))
        .timeout_recv_response(Some(Duration::from_secs(10)))
        .timeout_global(Some(Duration::from_secs(1800)))
        .build()
        .into();
    if cancelled.load(Acquire) {
        return Err("已取消下载".into());
    }
    let request = agent
        .get(source.url.as_str())
        .header(
            "Accept",
            "audio/*, application/ogg, application/octet-stream",
        )
        .header("Accept-Encoding", "identity")
        .header("Referer", "https://y.qq.com/")
        .header("Cache-Control", "no-store")
        .header(
            "User-Agent",
            "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/124.0.0.0 Safari/537.36",
        );
    drop(source);
    let response = request.call().map_err(|_| UNAVAILABLE.to_owned())?;
    let info = inspect_native(
        response.status().as_u16(),
        response.headers(),
        response.body().content_length(),
    )
    .map_err(str::to_owned)?;
    let mut body = response
        .into_body()
        .into_with_config()
        .limit(LIMIT)
        .reader();
    let mut file =
        File::create(path).map_err(|_| "无法创建下载文件，请检查磁盘空间和写入权限".to_owned())?;
    let mut head = [0u8; 16];
    let mut filled = 0;
    let mut total: u64 = 0;
    let mut buf = vec![0u8; PREFIX];
    let mut ext: Option<&'static str> = None;
    progress(0, info.length);
    loop {
        let count = match read_part(&mut body, &mut buf, cancelled) {
            Ok(0) => break,
            Ok(count) => count,
            Err(_) if cancelled.load(Acquire) => return Err("已取消下载".into()),
            Err(error) => return Err(error.to_owned()),
        };
        let offset = total as usize;
        total += count as u64;
        if total > LIMIT {
            return Err(TOO_LARGE.to_owned());
        }
        let plain = match &cipher {
            Some(cipher) => cipher.decrypt(&buf[..count], offset),
            None => buf[..count].to_vec(),
        };
        if filled < head.len() {
            let take = (head.len() - filled).min(plain.len());
            head[filled..filled + take].copy_from_slice(&plain[..take]);
            filled += take;
        }
        if ext.is_none() && filled == head.len() {
            ext = Some(identify(&head).map_err(str::to_owned)?);
        }
        file.write_all(&plain)
            .map_err(|_| "无法写入下载文件，请检查磁盘空间和写入权限".to_owned())?;
        progress(total, info.length);
    }
    if let Some(expected) = info.length
        && total != expected
    {
        return Err(INCOMPLETE.to_owned());
    }
    let ext = ext.ok_or_else(|| BAD_AUDIO.to_owned())?;
    file.flush()
        .map_err(|_| "无法写入下载文件，请检查磁盘空间和写入权限".to_owned())?;
    Ok(ext)
}

fn start(
    run: impl FnOnce(&AtomicBool, &mut Pending) -> Outcome<()> + Send + 'static,
) -> Result<Stream, String> {
    let (tx, rx) = mpsc::sync_channel(1);
    let cancelled = Arc::new(AtomicBool::new(false));
    let stop = cancelled.clone();
    thread::Builder::new()
        .name("Luma online audio".into())
        .spawn(move || {
            let mut pending = Some(tx);
            let result = run(&stop, &mut pending);
            if let (Some(tx), Err(error)) = (pending, result) {
                let _ = tx.send(Err(error.into()));
            }
        })
        .map_err(|_| "无法启动在线音频传输")?;
    Ok(Stream {
        pending: Some(rx),
        cancelled,
        source: None,
        probe: None,
        native: false,
    })
}

// Inspect the original ASCII authority, not a rewritten URL. Reject ambiguous
// separators, credentials, escaped hosts, fragments and non-default ports.
fn allowed(url: &str) -> bool {
    if url.len() > 8192
        || !url
            .bytes()
            .all(|b| b.is_ascii_graphic() && !matches!(b, b'\\' | b'#'))
    {
        return false;
    }
    let Some((authority, path)) = url.strip_prefix("https://").and_then(|s| s.split_once('/'))
    else {
        return false;
    };
    let host = authority.strip_suffix(":443").unwrap_or(authority);
    !path.is_empty()
        && !path.starts_with('?')
        && host.len() <= 253
        && (host.ends_with(".qqmusic.qq.com") || host.ends_with(".tc.qq.com"))
        && host.split('.').all(|label| {
            (1..=63).contains(&label.len())
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-')
        })
}

fn fetch(url: Zeroizing<String>, cancelled: &AtomicBool, ready: &mut Pending) -> Outcome<()> {
    let agent: Agent = Agent::config_builder()
        .https_only(true)
        .proxy(None)
        .max_redirects(0)
        .http_status_as_error(false)
        .max_response_header_size(16 * 1024)
        .timeout_resolve(Some(Duration::from_secs(4)))
        .timeout_connect(Some(Duration::from_secs(6)))
        .timeout_per_write(Some(Duration::from_secs(5)))
        .timeout_per_read(Some(Duration::from_secs(5)))
        .timeout_recv_response(Some(Duration::from_secs(10)))
        .timeout_global(Some(Duration::from_secs(600)))
        .build()
        .into();
    if cancelled.load(Acquire) {
        return Err(CANCELLED);
    }
    let request = agent
        .get(url.as_str())
        .header(
            "Accept",
            "audio/*, application/ogg, application/octet-stream",
        )
        .header("Accept-Encoding", "identity")
        .header("Cache-Control", "no-store");
    drop(url);
    // Do not propagate a response body, request URL or HTTP library error.
    let response = request.call().map_err(|_| UNAVAILABLE)?;
    let info = inspect(
        response.status().as_u16(),
        response.headers(),
        response.body().content_length(),
    )?;
    let body = response
        .into_body()
        .into_with_config()
        .limit(LIMIT)
        .reader();
    pump(body, info, cancelled, ready, LIMIT)
}

/// QMCv2 stream cipher selected by key length, matching the reference client.
enum Cipher {
    Map(Qmc2Map),
    Rc4(Qmc2Rc4),
}

impl Cipher {
    fn new(ekey: &str) -> Outcome<Self> {
        let key = Zeroizing::new(qmc::ekey_decrypt(ekey).map_err(|_| BAD_AUDIO)?);
        if key.len() > 300 {
            Ok(Self::Rc4(Qmc2Rc4::new(&key).map_err(|_| BAD_AUDIO)?))
        } else {
            Ok(Self::Map(Qmc2Map::new(&key).map_err(|_| BAD_AUDIO)?))
        }
    }

    fn decrypt(&self, data: &[u8], offset: usize) -> Vec<u8> {
        match self {
            Self::Map(cipher) => cipher.decrypt(data, offset),
            Self::Rc4(cipher) => cipher.decrypt(data, offset),
        }
    }
}

fn fetch_native(source: PhoneSource, cancelled: &AtomicBool, ready: &mut Pending) -> Outcome<()> {
    let cipher = if source.encrypted {
        let Some(ekey) = source.ekey.as_deref() else {
            return Err(BAD_AUDIO);
        };
        Some(Cipher::new(ekey)?)
    } else {
        None
    };
    let agent: Agent = Agent::config_builder()
        .https_only(true)
        .proxy(None)
        .max_redirects(0)
        .http_status_as_error(false)
        .max_response_header_size(16 * 1024)
        .timeout_resolve(Some(Duration::from_secs(4)))
        .timeout_connect(Some(Duration::from_secs(6)))
        .timeout_per_write(Some(Duration::from_secs(5)))
        .timeout_per_read(Some(Duration::from_secs(10)))
        .timeout_recv_response(Some(Duration::from_secs(10)))
        .timeout_global(Some(Duration::from_secs(600)))
        .build()
        .into();
    if cancelled.load(Acquire) {
        return Err(CANCELLED);
    }
    let request = agent
        .get(source.url.as_str())
        .header(
            "Accept",
            "audio/*, application/ogg, application/octet-stream",
        )
        .header("Accept-Encoding", "identity")
        .header("Referer", "https://y.qq.com/")
        .header("Cache-Control", "no-store")
        .header(
            "User-Agent",
            "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/124.0.0.0 Safari/537.36",
        );
    // Zeroize and drop the signed URL / ekey before touching the network.
    drop(source);
    let response = request.call().map_err(|_| UNAVAILABLE)?;
    let info = inspect_native(
        response.status().as_u16(),
        response.headers(),
        response.body().content_length(),
    )?;
    let body = response
        .into_body()
        .into_with_config()
        .limit(LIMIT)
        .reader();
    pump_native(body, info, cipher.as_ref(), cancelled, ready)
}

// The CDN may omit or use a generic MIME type for encrypted files, so only the
// transport framing is checked here; the decrypted container is identified
// from its own signature in `pump_native`.
fn inspect_native(status: u16, headers: &HeaderMap, length: Option<u64>) -> Outcome<Media> {
    if status != 200 {
        return Err(BAD_ADDRESS);
    }
    if headers.contains_key("content-range")
        || single(headers, "content-encoding")?.is_some_and(|s| !s.eq_ignore_ascii_case("identity"))
        || single(headers, "transfer-encoding")?
            .is_some_and(|s| length.is_some() || !s.eq_ignore_ascii_case("chunked"))
    {
        return Err(BAD_AUDIO);
    }
    if let Some(raw) = single(headers, "content-length")?
        && (!raw.bytes().all(|b| b.is_ascii_digit())
            || Some(raw.parse::<u64>().map_err(|_| BAD_AUDIO)?) != length)
    {
        return Err(BAD_AUDIO);
    }
    if let Some(mime) = single(headers, "content-type")? {
        let mime = mime
            .split(';')
            .next()
            .unwrap_or_default()
            .trim()
            .to_ascii_lowercase();
        // Reject obvious non-audio error pages served with HTTP 200.
        if matches!(
            mime.as_str(),
            "application/json" | "text/html" | "text/plain" | "application/xml" | "text/xml"
        ) {
            return Err(BAD_AUDIO);
        }
    }
    if length.is_some_and(|n| n > LIMIT) {
        return Err(TOO_LARGE);
    }
    if length.is_some_and(|n| n < 16) {
        return Err(BAD_AUDIO);
    }
    Ok(Media {
        length,
        format: None,
    })
}

fn pump_native(
    mut body: impl Read,
    info: Media,
    cipher: Option<&Cipher>,
    cancelled: &AtomicBool,
    pending: &mut Pending,
) -> Outcome<()> {
    let (mut writer, reader) = progressive::channel_with_limit(info.length, LIMIT);
    let mut head = [0u8; 16];
    let mut filled = 0;
    let mut total: u64 = 0;
    let mut buf = vec![0u8; PREFIX];
    let mut ext: Option<&'static str> = None;
    loop {
        if reader.error().is_some() {
            return Err(CANCELLED);
        }
        let n = (LIMIT - total + 1).min(buf.len() as u64) as usize;
        let count = read_part(&mut body, &mut buf[..n], cancelled)?;
        if count == 0 {
            break;
        }
        let offset = total as usize;
        total += count as u64;
        if total > LIMIT {
            return Err(TOO_LARGE);
        }
        let plain = match cipher {
            Some(cipher) => cipher.decrypt(&buf[..count], offset),
            None => buf[..count].to_vec(),
        };
        writer.write_all(&plain).map_err(|_| INCOMPLETE)?;
        if filled < head.len() {
            let take = (head.len() - filled).min(plain.len());
            head[filled..filled + take].copy_from_slice(&plain[..take]);
            filled += take;
        }
        if ext.is_none() && filled == head.len() {
            ext = Some(identify(&head)?);
        }
        if pending.is_some()
            && let Some(found) = ext
            && total >= PREFIX as u64
            && info.length != Some(total)
        {
            publish(pending, &reader, found)?;
        }
    }
    if total == 0 {
        return Err(BAD_AUDIO);
    }
    writer.finish().map_err(|_| INCOMPLETE)?;
    if pending.is_some() {
        let ext = ext.ok_or(BAD_AUDIO)?;
        // A complete short body is probed before handoff so a signature
        // followed by garbage is refused without disturbing playback.
        let mut decoder = rodio::Decoder::builder()
            .with_data(reader.clone())
            .with_byte_len(total)
            .with_hint(ext)
            .build()
            .map_err(|_| BAD_AUDIO)?;
        decoder.next().ok_or(BAD_AUDIO)?;
        publish(pending, &reader, ext)?;
    }
    Ok(())
}

fn single<'a>(headers: &'a HeaderMap, key: &'static str) -> Outcome<Option<&'a str>> {
    let mut all = headers.get_all(key).iter();
    let value = all
        .next()
        .map(|v| v.to_str())
        .transpose()
        .map_err(|_| BAD_AUDIO)?;
    if all.next().is_some() {
        return Err(BAD_AUDIO);
    }
    Ok(value)
}

struct Media {
    length: Option<u64>,
    format: Option<&'static str>,
}

fn inspect(status: u16, headers: &HeaderMap, length: Option<u64>) -> Outcome<Media> {
    if status != 200 {
        return Err(BAD_ADDRESS);
    }
    if headers.contains_key("content-range")
        || single(headers, "content-encoding")?.is_some_and(|s| !s.eq_ignore_ascii_case("identity"))
        || single(headers, "transfer-encoding")?
            .is_some_and(|s| length.is_some() || !s.eq_ignore_ascii_case("chunked"))
    {
        return Err(BAD_AUDIO);
    }
    if let Some(raw) = single(headers, "content-length")?
        && (!raw.bytes().all(|b| b.is_ascii_digit())
            || Some(raw.parse::<u64>().map_err(|_| BAD_AUDIO)?) != length)
    {
        return Err(BAD_AUDIO);
    }
    if length.is_some_and(|n| n > LIMIT) {
        return Err(TOO_LARGE);
    }
    if length.is_some_and(|n| n < 16) {
        return Err(BAD_AUDIO);
    }
    let mime = single(headers, "content-type")?.ok_or(BAD_AUDIO)?;
    let mime = mime
        .split(';')
        .next()
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase();
    let format = match mime.as_str() {
        "audio/mpeg" | "audio/mp3" | "audio/x-mp3" => Some("mp3"),
        "audio/flac" | "audio/x-flac" => Some("flac"),
        "audio/wave" | "audio/wav" | "audio/x-wav" => Some("wav"),
        "audio/aac" | "audio/x-aac" => Some("aac"),
        "audio/mp4" | "audio/m4a" | "audio/x-m4a" => Some("m4a"),
        "audio/ogg" | "application/ogg" => Some("ogg"),
        "application/octet-stream" => None,
        _ => return Err(BAD_AUDIO),
    };
    Ok(Media { length, format })
}

// The response must have a known audio signature even for a generic binary
// MIME. Never infer a decoder from a signed URL, query string or file suffix.
fn identify(data: &[u8; 16]) -> Outcome<&'static str> {
    match (&data[..4], &data[4..8], &data[8..12]) {
        (b"RIFF" | b"RF64", _, b"WAVE") => Ok("wav"),
        (b"fLaC", _, _) => Ok("flac"),
        (b"NAC_", _, _) => Ok("nac"),
        (b"OggS", _, _) if data[4] == 0 => Ok("ogg"),
        (
            _,
            b"ftyp",
            b"M4A " | b"M4B " | b"isom" | b"iso2" | b"iso5" | b"iso6" | b"dash" | b"mp41" | b"mp42"
            | b"NDAS" | b"MSNV",
        ) => Ok("m4a"),
        _ if data[0] == 0xff && data[1] & 0xf6 == 0xf0 => Ok("aac"),
        _ if &data[..3] == b"ID3"
            && (2..=4).contains(&data[3])
            && data[6..10].iter().all(|b| *b < 128) =>
        {
            Ok("mp3")
        }
        _ if data[0] == 0xff
            && data[1] & 0xe6 == 0xe2
            && data[1] & 0x18 != 0x08
            && data[2] & 0xf0 != 0xf0
            && data[2] & 0x0c != 0x0c =>
        {
            Ok("mp3")
        }
        _ => Err(BAD_AUDIO),
    }
}

fn publish(pending: &mut Pending, reader: &Reader, ext: &'static str) -> Outcome<()> {
    if let Some(tx) = pending.take() {
        tx.send(Ok((reader.clone(), ext))).map_err(|_| CANCELLED)?;
    }
    Ok(())
}

fn read_part(body: &mut impl Read, buf: &mut [u8], cancelled: &AtomicBool) -> Outcome<usize> {
    loop {
        if cancelled.load(Acquire) {
            return Err(CANCELLED);
        }
        let result = body.read(buf);
        if cancelled.load(Acquire) {
            return Err(CANCELLED);
        }
        match result {
            Ok(n) => return Ok(n),
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => return Err(INCOMPLETE),
        }
    }
}

fn pump(
    mut body: impl Read,
    info: Media,
    cancelled: &AtomicBool,
    pending: &mut Pending,
    limit: u64,
) -> Outcome<()> {
    let mut head = [0; 16];
    let mut filled = 0;
    while filled < head.len() {
        let n = read_part(&mut body, &mut head[filled..], cancelled)?;
        if n == 0 {
            return Err(INCOMPLETE);
        }
        filled += n;
    }
    let ext = identify(&head)?;
    if info.format.is_some_and(|expected| expected != ext) {
        return Err(BAD_AUDIO);
    }
    let (mut writer, reader) = progressive::channel_with_limit(info.length, limit);
    writer.write_all(&head).map_err(|_| INCOMPLETE)?;
    let mut total = head.len() as u64;
    let mut buf = [0; PREFIX];
    loop {
        if reader.error().is_some() {
            return Err(CANCELLED);
        }
        let n = (limit - total + 1).min(buf.len() as u64) as usize;
        let count = read_part(&mut body, &mut buf[..n], cancelled)?;
        if count == 0 {
            break;
        }
        total += count as u64;
        if total > limit {
            return Err(TOO_LARGE);
        }
        writer.write_all(&buf[..count]).map_err(|_| INCOMPLETE)?;
        if pending.is_some() && total >= PREFIX as u64 && info.length != Some(total) {
            publish(pending, &reader, ext)?;
        }
    }
    writer.finish().map_err(|_| INCOMPLETE)?;
    if pending.is_some() {
        // A complete short body can be probed without blocking the producer.
        // Reject a signature followed by garbage before changing playback.
        let mut decoder = rodio::Decoder::builder()
            .with_data(reader.clone())
            .with_byte_len(total)
            .with_hint(ext)
            .build()
            .map_err(|_| BAD_AUDIO)?;
        decoder.next().ok_or(BAD_AUDIO)?;
        publish(pending, &reader, ext)?;
    }
    Ok(())
}

#[cfg(test)]
pub(crate) fn fixture(bytes: Vec<u8>) -> Stream {
    fixture_with_mime(bytes, "audio/wav")
}

#[cfg(test)]
pub(crate) fn fixture_with_mime(bytes: Vec<u8>, mime: &'static str) -> Stream {
    start(move |cancelled, pending| {
        // Exercise the same MIME, byte count and signature checks as fetch().
        let mut headers = HeaderMap::new();
        headers.insert("content-type", mime.parse().expect("fixture MIME"));
        headers.insert("content-length", bytes.len().to_string().parse().unwrap());
        let info = inspect(200, &headers, Some(bytes.len() as u64))?;
        pump(std::io::Cursor::new(bytes), info, cancelled, pending, LIMIT)
    })
    .expect("fixture worker")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{self, Cursor};

    fn silence(len: usize) -> Vec<u8> {
        // Mono 8-bit PCM at 8 kHz. No files, HTTP or audio output devices.
        let mut data =
            b"RIFF....WAVEfmt \x10\0\0\0\x01\0\x01\0\x40\x1f\0\0\x40\x1f\0\0\x01\0\x08\0data...."
                .to_vec();
        data[4..8].copy_from_slice(&(len as u32 - 8).to_le_bytes());
        data[40..44].copy_from_slice(&(len as u32 - 44).to_le_bytes());
        data.resize(len, 128);
        data
    }

    fn response(mime: &'static str) -> HeaderMap {
        let mut headers = HeaderMap::new();
        headers.insert("content-type", mime.parse().unwrap());
        headers
    }

    #[test]
    fn nac_and_dtsx_containers_are_recognized() {
        // First 16 bytes of a real QQ NAC stream (TL01, `NAC_` magic).
        let nac = *b"NAC_\x3f\x80\x00\x00\x27\x00\x95\x43\xff\x00\x5c\x7b";
        assert_eq!(identify(&nac).unwrap(), "nac");
        // First 16 bytes of the DTS:X MP4 (isom/iso2/mp41, downloaded with DTM3).
        let dtsx = [
            0x00, 0x00, 0x00, 0x1c, b'f', b't', b'y', b'p', b'i', b's', b'o', b'm', 0x00, 0x00,
            0x02, 0x00,
        ];
        assert_eq!(identify(&dtsx).unwrap(), "m4a");
    }

    #[test]
    fn restrict_original_authority_to_the_https_audio_hosts() {
        for url in [
            "https://one.qqmusic.qq.com/track?part=1",
            "https://two.music.tc.qq.com:443/track",
            "https://node.tc.qq.com/a%20b",
        ] {
            assert!(allowed(url));
        }
        for url in [
            "http://one.qqmusic.qq.com/file",
            "https://qqmusic.qq.com/file",
            "https://tc.qq.com/file",
            "https://node.tc.qq.com.e.invalid/file",
            "https://not-tc.qq.com/file",
            "https://127.0.0.1/file",
            "https://localhost/?host=.tc.qq.com",
            "https://name@node.tc.qq.com/file",
            "https://@node.tc.qq.com/file",
            "https://node.tc.qq.com@other.invalid/file",
            "https://node.tc.qq.com:8443/file",
            "https://one..tc.qq.com/file",
            "https://node.tc.qq.com./file",
            "https://bad%2etc.qq.com/file",
            "https://other.invalid\\node.tc.qq.com/file",
            "https://node.tc.qq.com/file#fragment",
            "https://node.tc.qq.com/file\r\n",
            "https://node.tc.qq.com/",
        ] {
            assert!(!allowed(url));
        }
        assert!(!allowed(&format!(
            "https://node.tc.qq.com/{}",
            "a".repeat(8192)
        )));
    }

    #[test]
    fn native_streams_are_validated_like_regular_https_audio_hosts() {
        assert!(allowed(
            "https://isure.stream.qqmusic.qq.com/C400abc.m4a?vkey=1"
        ));
        assert!(allowed("https://isure.stream.qqmusic.qq.com/F000abc.flac"));
        assert!(!allowed("http://isure.stream.qqmusic.qq.com/F000abc.flac"));
        assert!(!allowed("https://127.0.0.1/F000abc.flac"));
    }

    #[test]
    fn only_complete_unencoded_audio_responses_are_accepted() {
        let headers = response("Audio/WAV; rate=8000");
        assert_eq!(inspect(200, &headers, None).unwrap().format, Some("wav"));
        for status in [204, 206, 301, 302, 307, 308, 401, 403, 404] {
            assert!(inspect(status, &headers, None).is_err());
        }
        assert!(inspect(200, &HeaderMap::new(), None).is_err());
        assert!(inspect(200, &headers, Some(LIMIT + 1)).is_err());
        for mime in [
            "application/json",
            "text/html",
            "audio/x-mpegurl",
            "image/png",
        ] {
            assert!(inspect(200, &response(mime), None).is_err());
        }
        for (name, value) in [
            ("content-encoding", "gzip"),
            ("content-type", "audio/wav"),
            ("content-length", "101"),
            ("content-range", "bytes 0-99/100"),
            ("transfer-encoding", "chunked"),
        ] {
            let mut invalid = headers.clone();
            invalid.append(name, value.parse().unwrap());
            assert!(inspect(200, &invalid, Some(100)).is_err());
        }
    }

    fn consume(data: &[u8], info: Media, limit: u64) -> (Outcome<()>, Option<Ready>) {
        let (tx, rx) = mpsc::sync_channel(1);
        let result = pump(data, info, &AtomicBool::new(false), &mut Some(tx), limit);
        (result, rx.try_recv().ok())
    }

    #[test]
    fn validate_signature_and_short_decodable_body_before_handoff() {
        let data = silence(8044);
        let binary = || inspect(200, &response("application/octet-stream"), None).unwrap();
        let (done, ready) = consume(&data, binary(), data.len() as u64);
        assert_eq!(done, Ok(()));
        let (mut source, ext) = ready.unwrap().unwrap();
        assert_eq!(ext, "wav");
        let mut decoded = Vec::new();
        source.read_to_end(&mut decoded).unwrap();
        assert_eq!(decoded, data);
        let mismatched = inspect(200, &response("audio/mpeg"), None).unwrap();
        assert_eq!(consume(&data, mismatched, LIMIT).0, Err(BAD_AUDIO));
        for body in [
            b"<html>missing</html>".as_slice(),
            &data[..16],
            b"....ftypM4P ....",
        ] {
            let (done, ready) = consume(body, binary(), LIMIT);
            assert!(done.is_err() && ready.is_none());
        }
    }

    #[test]
    fn reject_oversize_unknown_lengths_and_signal_truncation_after_handoff() {
        let data = silence(PREFIX + 8192);
        let wave = |length| inspect(200, &response("audio/wav"), length).unwrap();
        let (done, ready) = consume(&data, wave(None), 4096);
        assert!(done == Err(TOO_LARGE) && ready.is_none());
        let (done, ready) = consume(&data, wave(Some(data.len() as u64 + 1)), LIMIT);
        assert_eq!(done, Err(INCOMPLETE));
        let (reader, _) = ready.unwrap().unwrap();
        assert!(reader.error().is_some());
        assert!(reader.wait_finished().is_err());
    }

    const WAIT: Duration = Duration::from_secs(3);
    struct Gate(mpsc::Sender<()>, Receiver<()>);

    impl Read for Gate {
        fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
            self.0.send(()).unwrap();
            self.1.recv_timeout(WAIT).unwrap();
            Ok(0)
        }
    }

    #[test]
    fn quality_replacement_waits_for_a_complete_body_and_validates_the_requested_clock() {
        for complete in [true, false] {
            let data = silence(PREFIX * 2);
            let info = inspect(200, &response("audio/wav"), Some(data.len() as u64)).unwrap();
            let (entered, blocked) = mpsc::channel();
            let (release, resume) = mpsc::channel();
            let end = if complete { data.len() } else { PREFIX + 8 };
            let body = Cursor::new(data[..PREFIX].to_vec())
                .chain(Gate(entered, resume))
                .chain(Cursor::new(data[PREFIX..end].to_vec()));
            let mut stream =
                start(move |stop, pending| pump(body, info, stop, pending, LIMIT)).unwrap();
            blocked.recv_timeout(WAIT).unwrap();
            // The first buffer can already be decoded, but not at 6 s.
            assert!(stream.poll_replacement(6.).is_none());
            assert!(stream.probe.is_none());
            release.send(()).unwrap();
            let before = std::time::Instant::now();
            loop {
                if let Some(answer) = stream.poll_replacement(6.) {
                    assert_eq!(answer.is_ok(), complete);
                    break;
                }
                assert!(before.elapsed() < WAIT);
                thread::sleep(Duration::from_millis(1));
            }
        }
    }

    #[test]
    fn replacement_rejects_an_earlier_end_or_undecodable_bytes() {
        for (mut bytes, position) in [(silence(PREFIX * 2), 24.), (silence(PREFIX * 2), 1.)] {
            if position == 1. {
                bytes[12..44].fill(0);
            }
            let mut stream = fixture(bytes);
            let before = std::time::Instant::now();
            loop {
                if let Some(answer) = stream.poll_replacement(position) {
                    assert!(answer.is_err());
                    break;
                }
                assert!(before.elapsed() < WAIT);
                thread::sleep(Duration::from_millis(1));
            }
        }
    }

    #[test]
    fn native_replacement_is_probed_before_the_download_finishes() {
        let data = silence(PREFIX * 2);
        let info = Media {
            length: Some(data.len() as u64),
            format: None,
        };
        let split = PREFIX + 4096;
        let (entered, blocked) = mpsc::channel();
        let (release, resume) = mpsc::channel();
        let body = Cursor::new(data[..split].to_vec())
            .chain(Gate(entered, resume))
            .chain(Cursor::new(data[split..].to_vec()));
        let mut stream = start(move |stop, pending| pump_native(body, info, None, stop, pending))
            .expect("native worker");
        stream.native = true;
        // The first prefix is handed over while the rest is still in flight.
        let before = std::time::Instant::now();
        let (reader, ext) = loop {
            if let Some(handoff) = stream.poll() {
                break handoff.expect("prefix handoff");
            }
            assert!(before.elapsed() < WAIT);
            thread::sleep(Duration::from_millis(1));
        };
        assert_eq!(ext, "wav");
        assert!(!reader.is_complete());
        blocked.recv_timeout(WAIT).unwrap();
        // 0.5 s of 8 kHz mono PCM lives well inside the delivered prefix.
        let before = std::time::Instant::now();
        let answer = loop {
            if let Some(answer) = stream.poll_replacement(0.5) {
                break answer;
            }
            assert!(before.elapsed() < WAIT);
            thread::sleep(Duration::from_millis(1));
        };
        if let Err(error) = &answer {
            panic!("native replacement rejected: {error}");
        }
        assert!(!reader.is_complete());
        release.send(()).unwrap();
        reader.wait_finished().unwrap();
    }

    #[test]
    fn native_chunks_are_decrypted_at_their_absolute_offsets() {
        let key = b"0123456789abcdef";
        let cipher = Cipher::Map(Qmc2Map::new(key).unwrap());
        let plain = silence(PREFIX + 4096);
        // The map cipher is symmetric, so decrypting the plaintext yields the
        // wire format the CDN would serve for this key.
        let wire = cipher.decrypt(&plain, 0);
        struct Chunks<'a>(&'a [u8], usize);
        impl Read for Chunks<'_> {
            fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
                let n = self.1.min(buf.len()).min(self.0.len());
                buf[..n].copy_from_slice(&self.0[..n]);
                self.0 = &self.0[n..];
                Ok(n)
            }
        }
        let info = Media {
            length: Some(wire.len() as u64),
            format: None,
        };
        let (tx, rx) = mpsc::sync_channel(1);
        let done = pump_native(
            Chunks(&wire, 7),
            info,
            Some(&cipher),
            &AtomicBool::new(false),
            &mut Some(tx),
        );
        assert_eq!(done, Ok(()));
        let (mut reader, ext) = rx.try_recv().unwrap().unwrap();
        assert_eq!(ext, "wav");
        let mut decoded = Vec::new();
        reader.read_to_end(&mut decoded).unwrap();
        assert_eq!(decoded, plain);
    }

    #[test]
    fn native_short_bodies_are_decoded_before_handoff() {
        let data = silence(8044);
        let info = Media {
            length: Some(data.len() as u64),
            format: None,
        };
        let (tx, rx) = mpsc::sync_channel(1);
        let done = pump_native(
            Cursor::new(data.clone()),
            info,
            None,
            &AtomicBool::new(false),
            &mut Some(tx),
        );
        assert_eq!(done, Ok(()));
        let (mut reader, ext) = rx.try_recv().unwrap().unwrap();
        assert_eq!(ext, "wav");
        let mut decoded = Vec::new();
        reader.read_to_end(&mut decoded).unwrap();
        assert_eq!(decoded, data);
        let junk = Media {
            length: None,
            format: None,
        };
        let (tx, rx) = mpsc::sync_channel(1);
        let done = pump_native(
            Cursor::new(b"<html>missing</html>".to_vec()),
            junk,
            None,
            &AtomicBool::new(false),
            &mut Some(tx),
        );
        assert!(done.is_err() && rx.try_recv().is_err());
    }

    #[test]
    fn handoff_is_once_and_cancellation_does_not_wait_for_the_next_read() {
        for (split, stop) in [(0, true), (3, true), (PREFIX, true), (PREFIX, false)] {
            let data = silence(PREFIX * 2);
            let info = inspect(200, &response("audio/wav"), Some(data.len() as u64)).unwrap();
            let (entered, blocked) = mpsc::channel();
            let (release, resume) = mpsc::channel();
            let (complete, result) = mpsc::channel();
            let body = Cursor::new(data[..split].to_vec())
                .chain(Gate(entered, resume))
                .chain(Cursor::new(data[split..].to_vec()));
            let mut stream = start(move |cancelled, pending| {
                let outcome = pump(body, info, cancelled, pending, LIMIT);
                complete.send(outcome).unwrap();
                outcome
            })
            .unwrap();
            blocked.recv_timeout(WAIT).unwrap();
            let mut source = None;
            if split < PREFIX {
                assert!(stream.poll().is_none());
                stream.cancel();
                assert!(matches!(stream.poll(), Some(Err(_))));
            } else {
                let (reader, ext) = stream.poll().unwrap().unwrap();
                assert_eq!(ext, "wav");
                assert_eq!(reader.ready_bytes(), PREFIX as u64);
                assert_eq!(reader.len_hint(), Some(data.len() as u64));
                source = Some(reader);
            }
            assert!(stream.poll().is_none());
            let mut handle = Some(stream);
            if stop {
                drop(handle.take());
                if let Some(reader) = &source {
                    assert_eq!(
                        reader.error().unwrap().kind(),
                        io::ErrorKind::ConnectionAborted
                    );
                }
            }
            release.send(()).unwrap();
            let done = result.recv_timeout(WAIT).unwrap();
            if stop {
                assert_eq!(done, Err(CANCELLED));
            } else {
                assert_eq!(done, Ok(()));
                let mut bytes = Vec::new();
                source.unwrap().read_to_end(&mut bytes).unwrap();
                assert_eq!(bytes, data);
                assert!(handle.unwrap().poll().is_none());
            }
        }
    }
}
