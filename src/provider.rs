//! Session-only access to the user's authorized OpenSubsonic library.
//! Both apiKeyAuthentication and formPost are required to keep keys out of URLs.
use crate::progressive;
use serde_json::Value;
#[cfg(test)]
use std::path::Path;
use std::{
    io::{self, Read, Write},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc::Receiver,
    },
    time::{Duration, Instant},
};
use ureq::{
    Agent, Body,
    http::{HeaderMap, Response},
};
use url::{Host, Url};
use zeroize::Zeroizing;

#[path = "server_lyrics.rs"]
mod server_lyrics;
#[path = "stream_cache.rs"]
mod stream_cache;
pub(crate) use stream_cache::StreamCache;

const MAX_AUDIO: u64 = 512 * 1024 * 1024;
const START_BUFFER: u64 = 32 * 1024;
const MAX_RESULTS: usize = 100;
const TOO_LARGE: &str = "单首歌曲不能超过 512 MiB";
const AUTH_ERROR: &str = "请检查 API Key、访问权限和服务器的 API Key 与表单 POST 支持";
const CANCELLED: &str = "已取消传输";
const INCOMPLETE: &str = "未收到完整音频，请重试";
const UNSUPPORTED: &str = "曲库返回的音频已损坏或编码不受支持";
const CHANGED: &str = "曲库返回的音频与已缓冲内容不一致，已停止续传";
const BAD_RANGE: &str = "曲库返回的续传区间无效，已停止续传";
const TIMEOUT: &str = "音频传输超时，请重试";
const AUDIO_TIMEOUT: Duration = Duration::from_secs(180);
const RETRY_DELAYS: [Duration; 2] = [Duration::from_millis(150), Duration::from_millis(450)];

// Only a transport failure or an explicitly transient HTTP status may consume
// another attempt. A server error page, a failed write or a mismatched prefix
// must never be treated as a network interruption.
enum FetchError {
    Transient(String),
    Permanent(String),
}

impl From<String> for FetchError {
    fn from(message: String) -> Self {
        Self::Permanent(message)
    }
}

impl From<&str> for FetchError {
    fn from(message: &str) -> Self {
        Self::Permanent(message.into())
    }
}

impl FetchError {
    fn message(self) -> String {
        match self {
            Self::Transient(message) | Self::Permanent(message) => message,
        }
    }

    fn io(error: &io::Error, fallback: &str) -> Self {
        use io::ErrorKind::*;
        if timed_out(error) {
            return Self::Transient(TIMEOUT.into());
        }
        match error.kind() {
            UnexpectedEof | ConnectionReset | ConnectionAborted | BrokenPipe | NotConnected
            | ConnectionRefused => Self::Transient(fallback.into()),
            _ => Self::Permanent(fallback.into()),
        }
    }
}

// The connection, first 16 bytes and all later interruptions share one budget.
struct Attempts<'a> {
    transfer: &'a Transfer,
    deadline: Instant,
    retries: usize,
}

impl Attempts<'_> {
    fn run<T>(
        &mut self,
        reader: Option<&progressive::Reader>,
        mut operation: impl FnMut(Duration) -> Result<T, FetchError>,
    ) -> Result<T, String> {
        let check = || {
            self.transfer.check()?;
            if let Some(error) = reader.and_then(progressive::Reader::error) {
                return Err(transfer_error(self.transfer, error, INCOMPLETE));
            }
            self.deadline
                .checked_duration_since(Instant::now())
                .ok_or_else(|| TIMEOUT.into())
        };
        loop {
            let result = operation(check()?);
            self.transfer.check()?;
            match result {
                Ok(value) => return Ok(value),
                Err(FetchError::Transient(_)) if self.retries < RETRY_DELAYS.len() => {
                    let wake = Instant::now() + RETRY_DELAYS[self.retries];
                    self.retries += 1;
                    while let Some(delay) = wake.checked_duration_since(Instant::now()) {
                        check()?;
                        std::thread::sleep(delay.min(Duration::from_millis(15)));
                    }
                }
                Err(error) => return Err(error.message()),
            }
        }
    }
}

// One selection owns one transfer. Polling a snapshot never consumes an event
// or grows an event queue while the window is minimized.
#[derive(Default)]
pub(crate) struct Transfer {
    cancelled: AtomicBool,
    received: AtomicU64,
    total: AtomicU64,
    lyrics: Mutex<Option<Receiver<String>>>,
    notify: Option<Box<dyn Fn(Duration) + Send + Sync>>,
}

impl Transfer {
    pub(crate) fn notifying(notify: impl Fn(Duration) + Send + Sync + 'static) -> Self {
        Self {
            notify: Some(Box::new(notify)),
            ..Self::default()
        }
    }

    pub(crate) fn cancel(&self) {
        self.cancelled.store(true, Ordering::Release);
    }

    pub(crate) fn snapshot(&self) -> (u64, Option<u64>) {
        let received = self.received.load(Ordering::Acquire);
        let total = self.total.load(Ordering::Relaxed);
        (received, (total > 0).then_some(total))
    }

    /// Optional lyrics can arrive well before the audio ends. The UI only
    /// polls this transfer and never waits on its network or completion path.
    pub(crate) fn take_lyrics(&self) -> Option<String> {
        self.check().ok()?;
        let mut pending = self.lyrics.try_lock().ok()?;
        let text = pending.as_ref()?.try_recv().ok()?;
        *pending = None;
        Some(text)
    }

    fn remaining_lyrics(&self) -> Option<String> {
        // Remove the receiver before waiting so the UI cannot contend with us.
        let pending = self.lyrics.lock().ok()?.take()?;
        pending.recv_timeout(server_lyrics::WAIT).ok()
    }

    fn check(&self) -> Result<(), String> {
        if self.cancelled.load(Ordering::Acquire) {
            return Err(CANCELLED.into());
        }
        Ok(())
    }
}

struct AudioReader<'a, R> {
    stream: R,
    transfer: &'a Transfer,
    next_update: Instant,
}

impl<R: Read> AudioReader<'_, R> {
    fn read_checked(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        // An in-progress socket read is bounded by timeout_per_read. Never
        // forward its bytes to the sink after a cancellation.
        self.transfer.check().map_err(io::Error::other)?;
        let n = self.stream.read(buf)?;
        self.transfer.check().map_err(io::Error::other)?;
        Ok(n)
    }

    fn advance(&mut self, n: usize) {
        self.transfer
            .received
            .fetch_add(n as u64, Ordering::Release);
        // Schedule one trailing refresh per burst of bytes. Stalled sockets
        // and idle pages never schedule a timer or a stream of progress events.
        if n > 0
            && let Some(notify) = &self.transfer.notify
        {
            let now = Instant::now();
            if now >= self.next_update {
                let interval = Duration::from_millis(150);
                self.next_update = now + interval;
                notify(interval);
            }
        }
    }

    fn read_part(&mut self, buf: &mut [u8]) -> Result<usize, FetchError> {
        loop {
            match self.read_checked(buf) {
                Ok(n) => return Ok(n),
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(FetchError::io(&e, INCOMPLETE)),
            }
        }
    }

    fn fill(&mut self, mut buf: &mut [u8]) -> Result<(), FetchError> {
        while !buf.is_empty() {
            let n = self.read_part(buf)?;
            if n == 0 {
                return Err(FetchError::Transient(INCOMPLETE.into()));
            }
            buf = &mut buf[n..];
        }
        Ok(())
    }
}

#[cfg(test)]
impl<R: Read> Read for AudioReader<'_, R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.read_checked(buf)?;
        self.advance(n);
        Ok(n)
    }
}

fn timed_out(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock
    ) || matches!(
        error
            .get_ref()
            .and_then(|e| e.downcast_ref::<ureq::Error>()),
        Some(ureq::Error::Timeout(_))
    )
}

fn transfer_error(transfer: &Transfer, error: io::Error, fallback: &str) -> String {
    // This helper receives local buffer errors. A socket abort is separately
    // classified as transient in FetchError::io.
    if transfer.check().is_err() || error.kind() == io::ErrorKind::ConnectionAborted {
        return CANCELLED.into();
    }
    if timed_out(&error) {
        return TIMEOUT.into();
    }
    fallback.into()
}

struct AudioInfo {
    header: [u8; 16],
    ext: &'static str,
    expected: Option<u64>,
    etag: Option<String>,
}

type AudioStream<'a> = AudioReader<'a, ureq::BodyReader<'static>>;

fn single_header<'a>(
    headers: &'a HeaderMap,
    name: &'static str,
) -> Result<Option<&'a str>, FetchError> {
    let mut values = headers.get_all(name).iter();
    let value = values
        .next()
        .map(|v| v.to_str())
        .transpose()
        .map_err(|_| BAD_RANGE)?;
    if values.next().is_some() {
        return Err(BAD_RANGE.into());
    }
    Ok(value)
}

// Weak validators and timestamps cannot prove the exact byte representation.
fn strong_etag(tag: &str) -> bool {
    tag.len() <= 1024
        && tag
            .strip_prefix('"')
            .and_then(|v| v.strip_suffix('"'))
            .is_some_and(|v| v.bytes().all(|c| c.is_ascii_graphic() && c != b'"'))
}

struct AudioBody {
    body: Body,
    length: Option<u64>,
    etag: Option<String>,
    partial: bool,
}

impl<R: Read> AudioReader<'_, R> {
    /// The first 16 bytes have already been checked and written. Bound the
    /// next read even for a chunked response, never publishing the extra byte.
    fn copy_remaining(
        mut self,
        expected: Option<u64>,
        output: &mut impl Write,
        mut written: impl FnMut(u64),
    ) -> Result<(), FetchError> {
        let transfer = self.transfer;
        let mut total = transfer.received.load(Ordering::Acquire);
        if total > MAX_AUDIO {
            return Err(TOO_LARGE.into());
        }
        let mut buf = [0u8; 32 * 1024];
        loop {
            let limit = (MAX_AUDIO + 1 - total).min(buf.len() as u64) as usize;
            let n = self.read_part(&mut buf[..limit])?;
            if n == 0 {
                break;
            }
            total += n as u64;
            if total > MAX_AUDIO {
                return Err(TOO_LARGE.into());
            }
            if expected.is_some_and(|n| n < total) {
                return Err(CHANGED.into());
            }
            transfer.check()?;
            output
                .write_all(&buf[..n])
                .map_err(|e| transfer_error(transfer, e, "音频缓冲失败，请检查可用空间并重试"))?;
            self.advance(n);
            transfer.check()?;
            written(total);
        }
        transfer.check()?;
        if expected.is_some_and(|n| n != total) {
            return Err(FetchError::Transient(INCOMPLETE.into()));
        }
        Ok(())
    }
}

#[derive(Clone)]
pub struct Server {
    rest: Url,
    key: Arc<Zeroizing<String>>,
    agent: Agent,
    transfer: Option<Arc<Transfer>>,
}

#[derive(Clone)]
pub struct Song {
    pub id: String,
    pub title: String,
    pub artist: String,
    pub album: String,
    pub duration: f32,
}

impl Server {
    pub fn new(address: &str, key: &str) -> Result<Self, String> {
        let mut rest = Url::parse(address.trim()).map_err(|_| "请输入完整的曲库服务器地址")?;
        if !rest.has_host()
            || !rest.username().is_empty()
            || rest.password().is_some()
            || rest.query().is_some()
            || rest.fragment().is_some()
            || rest.port() == Some(0)
        {
            return Err("请仅填写服务器地址，不要包含账号、密码、参数或片段".into());
        }
        let local = match rest.host() {
            Some(Host::Ipv4(ip)) => ip.is_loopback(),
            Some(Host::Ipv6(ip)) => ip.is_loopback(),
            Some(Host::Domain("localhost")) => true,
            _ => false,
        };
        if rest.scheme() != "https" && !(rest.scheme() == "http" && local) {
            return Err("非本机曲库必须使用 HTTPS".into());
        }
        let key = key.trim();
        if key.is_empty()
            || key.chars().any(char::is_control)
            || url::form_urlencoded::byte_serialize(key.as_bytes())
                .map(str::len)
                .sum::<usize>()
                >= 2048
        {
            return Err("请填写有效的 OpenSubsonic API Key".into());
        }
        let base = rest.path().trim_end_matches('/');
        let path = if base.ends_with("/rest") {
            format!("{base}/")
        } else {
            format!("{base}/rest/")
        };
        rest.set_path(&path);
        let agent = Agent::config_builder()
            .http_status_as_error(false)
            .max_redirects(0)
            .proxy(None)
            .timeout_resolve(Some(Duration::from_secs(5)))
            .timeout_connect(Some(Duration::from_secs(6)))
            .timeout_per_read(Some(Duration::from_secs(5)))
            .timeout_per_write(Some(Duration::from_secs(5)))
            .timeout_recv_response(Some(Duration::from_secs(10)))
            .build()
            .into();
        Ok(Self {
            rest,
            key: Arc::new(Zeroizing::new(key.to_owned())),
            agent,
            transfer: None,
        })
    }

    /// Attach progress only to the worker's clone, never to the session client.
    pub(crate) fn for_transfer(mut self, transfer: Arc<Transfer>) -> Self {
        self.transfer = Some(transfer);
        self
    }

    /// The normalized REST base has no URL credentials, query or fragment.
    /// The session key is stored separately and never forms part of this ID.
    pub(crate) fn identifier(&self) -> &str {
        self.rest.as_str()
    }

    // Keep response bodies, credentials and raw network errors out of user-facing messages.
    fn request(
        &self,
        endpoint: &str,
        params: &[(&str, &str)],
        seconds: u64,
    ) -> Result<Body, String> {
        self.optional_request(endpoint, params, seconds)?
            .ok_or_else(|| "未找到 OpenSubsonic 接口，请检查服务器地址".into())
    }

    fn optional_request(
        &self,
        endpoint: &str,
        params: &[(&str, &str)],
        seconds: u64,
    ) -> Result<Option<Body>, String> {
        self.post_form(endpoint, params, Duration::from_secs(seconds), None)
            .map(|response| response.map(Response::into_body))
            .map_err(FetchError::message)
    }

    fn post_form(
        &self,
        endpoint: &str,
        params: &[(&str, &str)],
        timeout: Duration,
        range: Option<(u64, &str)>,
    ) -> Result<Option<Response<Body>>, FetchError> {
        if let Some(transfer) = &self.transfer {
            transfer.check()?;
        }
        let url = self.rest.join(endpoint).map_err(|_| "服务器地址无效")?;
        let auth = [
            ("apiKey", self.key.as_str()),
            ("v", "1.16.1"),
            ("c", "LumaMusic"),
            ("f", "json"),
        ];
        let mut request = self
            .agent
            .post(url.as_str())
            .header("Accept-Encoding", "identity");
        if let Some((start, etag)) = range {
            request = request
                .header("Range", format!("bytes={start}-"))
                .header("If-Range", etag);
        }
        let response = request
            .config()
            .timeout_global(Some(timeout))
            .build()
            .send_form(auth.into_iter().chain(params.iter().copied()))
            .map_err(|e| match e {
                ureq::Error::Timeout(_) => FetchError::Transient("连接曲库超时，请稍后重试".into()),
                ureq::Error::Io(e) => {
                    FetchError::io(&e, "无法连接曲库，请检查地址、网络和 HTTPS 证书")
                }
                _ => FetchError::from("无法连接曲库，请检查地址、网络和 HTTPS 证书"),
            })?;
        if let Some(transfer) = &self.transfer {
            transfer.check()?;
        }
        match response.status().as_u16() {
            200 => Ok(Some(response)),
            206 if range.is_some() => Ok(Some(response)),
            206 | 416 => Err(BAD_RANGE.into()),
            300..=399 => Err("曲库返回了重定向，请直接输入目标服务器地址".into()),
            401 | 403 | 405 => Err(AUTH_ERROR.into()),
            404 | 501 => Ok(None),
            code @ (408 | 502 | 503 | 504) if !response.headers().contains_key("retry-after") => {
                Err(FetchError::Transient(format!(
                    "曲库请求失败（HTTP {code}）"
                )))
            }
            code => Err(format!("曲库请求失败（HTTP {code}）").into()),
        }
    }

    pub fn search(&self, query: &str) -> Result<Vec<Song>, String> {
        let mut body = self.request(
            "search3.view",
            &[
                ("query", query.trim()),
                ("artistCount", "0"),
                ("albumCount", "0"),
                ("songCount", &MAX_RESULTS.to_string()),
            ],
            15,
        )?;
        let doc: Value = body
            .with_config()
            .limit(2 * 1024 * 1024)
            .read_json()
            .map_err(|_| "曲库返回的数据无效或过大")?;
        let response = &doc["subsonic-response"];
        if response["status"] != "ok" {
            return Err(match response["error"]["code"].as_u64() {
                Some(10 | 40..=44 | 50) => AUTH_ERROR,
                Some(20 | 30) => "曲库接口版本不兼容",
                _ => "曲库未能完成搜索，请确认服务器支持 OpenSubsonic",
            }
            .into());
        }
        let songs = response["searchResult3"]["song"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|item| {
                if item["isDir"] == true || item["isVideo"] == true || item["type"] == "video" {
                    return None;
                }
                let id = match &item["id"] {
                    Value::String(id) => id.clone(),
                    Value::Number(n) => n.to_string(),
                    _ => return None,
                };
                if id.is_empty() || id.len() > 2048 || id.chars().any(char::is_control) {
                    return None;
                }
                let label = |name: &str, fallback: &str| {
                    item[name]
                        .as_str()
                        .map(str::trim)
                        .filter(|v| !v.is_empty())
                        .unwrap_or(fallback)
                        .chars()
                        .filter(|c| !c.is_control())
                        .take(512)
                        .collect()
                };
                let duration = item["duration"].as_f64().unwrap_or(0.) as f32;
                Some(Song {
                    id,
                    title: label("title", "未知曲目"),
                    artist: label("artist", "未知艺术家"),
                    album: label("album", ""),
                    duration: if duration.is_finite() {
                        duration.max(0.)
                    } else {
                        0.
                    },
                })
            })
            .take(MAX_RESULTS)
            .collect();
        Ok(songs)
    }

    fn audio_body(
        &self,
        song: &Song,
        timeout: Duration,
        range: Option<(u64, u64, &str)>,
    ) -> Result<AudioBody, FetchError> {
        let response = self
            .post_form(
                "stream.view",
                &[("id", &song.id), ("format", "raw")],
                timeout,
                range.map(|(start, _, tag)| (start, tag)),
            )?
            .ok_or("未找到 OpenSubsonic 接口，请检查服务器地址")?;
        let headers = response.headers();
        if single_header(headers, "content-encoding")?
            .is_some_and(|s| !s.eq_ignore_ascii_case("identity"))
        {
            return Err("曲库未返回原始音频数据，无法安全续传".into());
        }
        if let Some(mime) = response.body().mime_type() {
            let mime = mime.to_ascii_lowercase();
            if mime.starts_with("text/")
                || mime.starts_with("multipart/")
                || mime.ends_with("json")
                || mime.ends_with("xml")
            {
                return Err("曲库没有返回支持的音频，请检查格式与播放权限".into());
            }
        }
        let length = response.body().content_length();
        if length.is_some_and(|n| n > MAX_AUDIO) {
            return Err(TOO_LARGE.into());
        }
        if let Some(raw) = single_header(headers, "content-length")?
            && (raw.parse::<u64>().ok() != length
                || length.is_none()
                || headers.contains_key("transfer-encoding"))
        {
            return Err(BAD_RANGE.into());
        }
        let etag = single_header(headers, "etag")?
            .filter(|s| strong_etag(s))
            .map(str::to_owned);
        let partial = response.status().as_u16() == 206;
        let section = single_header(headers, "content-range")?;
        if partial {
            let (start, size, original) = range.ok_or(BAD_RANGE)?;
            if start >= size || etag.as_deref() != Some(original) {
                return Err(CHANGED.into());
            }
            let valid = format!("bytes {start}-{}/{size}", size - 1);
            if !section.is_some_and(|s| s.eq_ignore_ascii_case(&valid))
                || length.is_some_and(|n| n != size - start)
            {
                return Err(BAD_RANGE.into());
            }
        } else if section.is_some() {
            return Err(BAD_RANGE.into());
        }
        Ok(AudioBody {
            body: response.into_body(),
            length,
            etag,
            partial,
        })
    }

    fn open_audio<'a>(
        &self,
        song: &Song,
        transfer: &'a Transfer,
        timeout: Duration,
    ) -> Result<(AudioInfo, AudioStream<'a>), FetchError> {
        let AudioBody {
            body,
            length: expected,
            etag,
            ..
        } = self.audio_body(song, timeout, None)?;
        if expected.is_some_and(|n| n < 16) {
            return Err("曲库未返回完整的音频数据".into());
        }
        transfer.check()?;
        transfer
            .total
            .store(expected.unwrap_or(0), Ordering::Relaxed);
        let mut stream = AudioReader {
            stream: body.into_reader(),
            transfer,
            next_update: Instant::now(),
        };
        let mut header = [0u8; 16];
        stream.fill(&mut header)?;
        let ext = extension(&header).ok_or("曲库没有返回支持的音频，请检查格式与播放权限")?;
        transfer.check()?;
        Ok((
            AudioInfo {
                header,
                ext,
                expected,
                etag,
            },
            stream,
        ))
    }

    fn resume_audio<'a>(
        &self,
        song: &Song,
        transfer: &'a Transfer,
        timeout: Duration,
        audio: &mut AudioInfo,
        reader: &progressive::Reader,
    ) -> Result<AudioStream<'a>, FetchError> {
        let offset = reader.ready_bytes();
        let range = audio
            .expected
            .zip(audio.etag.as_deref())
            .filter(|(size, _)| *size > offset)
            .map(|(size, tag)| (offset, size, tag));
        let response = self.audio_body(song, timeout, range)?;
        transfer.check()?;
        let mut stream = AudioReader {
            stream: response.body.into_reader(),
            transfer,
            next_update: Instant::now(),
        };
        if !response.partial {
            // A server may ignore Range on POST. In that case (or with no
            // strong ETag) compare every previously published byte in place.
            if response
                .length
                .is_some_and(|n| n < offset || audio.expected.is_some_and(|old| n != old))
                || audio
                    .etag
                    .as_ref()
                    .zip(response.etag.as_ref())
                    .is_some_and(|(a, b)| a != b)
            {
                return Err(CHANGED.into());
            }
            let mut buf = [0u8; 32 * 1024];
            let mut checked = 0;
            while checked < offset {
                let limit = (offset - checked).min(buf.len() as u64) as usize;
                let n = stream.read_part(&mut buf[..limit])?;
                if n == 0 {
                    return Err(FetchError::Transient(INCOMPLETE.into()));
                }
                if !reader
                    .matches_buffered(checked, &buf[..n])
                    .map_err(|e| transfer_error(transfer, e, INCOMPLETE))?
                {
                    return Err(CHANGED.into());
                }
                checked += n as u64;
            }
            audio.expected = audio.expected.or(response.length);
            audio.etag = response.etag;
            transfer
                .total
                .store(audio.expected.unwrap_or(0), Ordering::Relaxed);
        }
        Ok(stream)
    }

    /// Run on the network worker. The callback must hand the reader to a
    /// separate decoder and return immediately so this worker can keep filling it.
    pub(crate) fn fetch_progressive(
        &self,
        song: &Song,
        ready: impl FnOnce(progressive::Reader, &'static str),
    ) -> Result<Option<String>, String> {
        let transfer = self.transfer.clone().unwrap_or_default();
        let mut attempts = Attempts {
            transfer: &transfer,
            deadline: Instant::now() + AUDIO_TIMEOUT,
            retries: 0,
        };
        let (mut audio, mut first) =
            attempts.run(None, |timeout| self.open_audio(song, &transfer, timeout))?;
        let ext = audio.ext.trim_start_matches('.');
        let (mut writer, reader) = progressive::channel(audio.expected);
        writer
            .write_all(&audio.header)
            .map_err(|e| transfer_error(&transfer, e, "无法开始缓冲音频"))?;
        first.advance(audio.header.len());
        transfer.check()?;
        let lyrics = server_lyrics::begin(self, song);
        if let Ok(mut pending) = transfer.lyrics.lock() {
            *pending = Some(lyrics);
        }
        let mut pending = Some(ready);
        let mut first = Some(first);
        let result = attempts.run(Some(&reader), |timeout| {
            let stream = match first.take() {
                Some(stream) => stream,
                None => self.resume_audio(song, &transfer, timeout, &mut audio, &reader)?,
            };
            stream.copy_remaining(audio.expected, &mut writer, |total| {
                if total >= START_BUFFER
                    && audio.expected != Some(total)
                    && let Some(ready) = pending.take()
                {
                    ready(reader.clone(), ext);
                }
            })
        });
        if let Err(error) = result {
            // A dropped, unfinished writer reports UnexpectedEof. Preserve
            // cancellation and distinguish other failures from a short body.
            if transfer.check().is_err() {
                reader.cancel();
            } else if error != INCOMPLETE {
                writer.fail();
            }
            return Err(error);
        }
        writer
            .finish()
            .map_err(|e| transfer_error(&transfer, e, INCOMPLETE))?;
        if let Some(ready) = pending {
            // At EOF probing is safe, including a final MP4 index that needs
            // a seek back to the audio. Keep the playback cursor at byte zero.
            if !crate::audio::probe_complete_stream(&reader, ext) {
                return Err(UNSUPPORTED.into());
            }
            transfer.check()?;
            ready(reader, ext);
        }
        transfer.check()?;
        let text = transfer.remaining_lyrics();
        transfer.check()?;
        Ok(text)
    }

    #[cfg(test)]
    pub(crate) fn fetch(&self, song: &Song, dir: &Path) -> Result<StreamCache, String> {
        let transfer = self.transfer.clone().unwrap_or_default();
        let (audio, mut stream) = self
            .open_audio(song, &transfer, AUDIO_TIMEOUT)
            .map_err(FetchError::message)?;

        // Do not allocate a path while connecting, waiting for headers or
        // receiving a non-audio response. Only the magic bytes choose a suffix.
        let mut cache = StreamCache::create(dir, audio.ext)
            .map_err(|_| "无法创建临时音频，请检查数据目录和写入权限")?;
        cache
            .audio()
            .write_all(&audio.header)
            .map_err(|_| "无法写入临时音频文件")?;
        stream.advance(audio.header.len());
        transfer.check()?;
        // Only fetch optional text after the destination is known to work.
        let lyrics = server_lyrics::begin(self, song);
        stream
            .copy_remaining(audio.expected, cache.audio(), |_| {})
            .map_err(FetchError::message)?;
        let input = std::fs::File::open(cache.path()).map_err(|_| "无法读取临时音频文件")?;
        rodio::Decoder::try_from(input).map_err(|_| UNSUPPORTED)?;
        transfer.check()?;
        let text = server_lyrics::text_if_ready(lyrics, cache.path());
        transfer.check()?;
        cache.set_lyrics(text);
        Ok(cache)
    }
}

fn extension(data: &[u8; 16]) -> Option<&'static str> {
    use luma_codec::dts::sync::{self, DtsSyncKind::*};
    if matches!(
        sync::detect(data),
        Some(Core16Be | Core16Le | Core14Be | Core14Le)
    ) {
        return Some(".dts");
    }
    match (&data[..4], &data[8..12]) {
        (b"RIFF" | b"RF64", b"WAVE") => Some(".wav"),
        (b"FORM", b"AIFF" | b"AIFC") => Some(".aiff"),
        (b"fLaC", _) => Some(".flac"),
        (b"OggS", _) => Some(".ogg"),
        _ if &data[4..8] == b"ftyp" => Some(".m4a"),
        _ if data[0] == 0xff && data[1] & 0xf6 == 0xf0 => Some(".aac"),
        _ if &data[..3] == b"ID3" || (data[0] == 0xff && data[1] & 0xe0 == 0xe0) => Some(".mp3"),
        _ => None,
    }
}

#[cfg(test)]
#[path = "provider_progress_tests.rs"]
mod progress_tests;

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::{
        collections::HashMap,
        io::{BufRead, BufReader},
        net::{TcpListener, TcpStream},
        thread::{self, JoinHandle},
    };

    pub(crate) fn scratch() -> tempfile::TempDir {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("checks/tmp");
        std::fs::create_dir_all(&root).unwrap();
        tempfile::tempdir_in(root).unwrap()
    }

    pub(crate) fn listener() -> (Server, TcpListener) {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let url = format!("http://{}/music/rest/", listener.local_addr().unwrap());
        (Server::new(&url, "unit+test&only").unwrap(), listener)
    }

    pub(crate) fn mock(
        endpoint: &'static str,
        status: &str,
        size: u64,
        data: Vec<u8>,
    ) -> (Server, JoinHandle<HashMap<String, String>>) {
        let (server, listener) = listener();
        let status = status.to_owned();
        let task = thread::spawn(move || respond(&listener, endpoint, &status, size, &data));
        (server, task)
    }

    pub(super) fn request_from(
        listener: &TcpListener,
        endpoint: &str,
    ) -> (TcpStream, HashMap<String, String>) {
        let (socket, form, _) = request_with_headers(listener, endpoint);
        (socket, form)
    }

    pub(super) fn request_with_headers(
        listener: &TcpListener,
        endpoint: &str,
    ) -> (TcpStream, HashMap<String, String>, HashMap<String, String>) {
        listener.set_nonblocking(true).unwrap();
        let start = std::time::Instant::now();
        let socket = loop {
            match listener.accept() {
                Ok((socket, _)) => break socket,
                Err(e)
                    if e.kind() == io::ErrorKind::WouldBlock
                        && start.elapsed() < Duration::from_secs(3) =>
                {
                    thread::sleep(Duration::from_millis(5))
                }
                Err(_) => panic!("expected local {endpoint} request"),
            }
        };
        socket.set_nonblocking(false).unwrap();
        socket
            .set_read_timeout(Some(Duration::from_secs(3)))
            .unwrap();
        let mut reader = BufReader::new(&socket);
        let mut line = String::new();
        reader.read_line(&mut line).unwrap();
        assert_eq!(
            line.trim(),
            format!("POST /music/rest/{endpoint}.view HTTP/1.1")
        );
        let mut headers = HashMap::new();
        loop {
            line.clear();
            assert!(reader.read_line(&mut line).unwrap() > 0);
            if line.trim().is_empty() {
                break;
            }
            let (name, value) = line.split_once(':').unwrap();
            headers.insert(name.to_ascii_lowercase(), value.trim().to_owned());
        }
        let length = headers["content-length"].parse::<usize>().unwrap();
        let mut params = vec![0u8; length];
        reader.read_exact(&mut params).unwrap();
        let form: HashMap<_, _> = url::form_urlencoded::parse(&params).into_owned().collect();
        assert_eq!(form["apiKey"], "unit+test&only");
        assert!(!form.contains_key("u") && !form.contains_key("p"));
        (socket, form, headers)
    }

    pub(crate) fn respond(
        listener: &TcpListener,
        endpoint: &str,
        status: &str,
        size: u64,
        data: &[u8],
    ) -> HashMap<String, String> {
        let (mut socket, form) = request_from(listener, endpoint);
        write!(
            socket,
            "HTTP/1.1 {status}\r\nContent-Length: {size}\r\nConnection: close\r\n\r\n"
        )
        .unwrap();
        socket.write_all(data).unwrap();
        form
    }

    #[test]
    fn raw_dts_core_packings_reach_the_progressive_audio_probe() {
        let mut header = [0u8; 16];
        for sync in [0x7ffe_8001u32, 0xfe7f_0180, 0x1fff_e800, 0xff1f_00e8] {
            header[..4].copy_from_slice(&sync.to_be_bytes());
            assert_eq!(extension(&header), Some(".dts"));
        }
        header[..4].copy_from_slice(&0x41a2_9547u32.to_be_bytes());
        assert_eq!(extension(&header), None);
    }

    #[test]
    fn addresses_and_keys_are_checked_locally() {
        assert!(Server::new("http://localhost:8080", "test").is_ok());
        assert!(Server::new("http://[::1]:8080", "test").is_ok());
        assert!(Server::new("https://example.invalid/music", "test").is_ok());
        assert!(Server::new("http://example.invalid", "test").is_err());
        assert!(Server::new("https://example.invalid/?x=y", "test").is_err());
        assert!(Server::new("https://example.invalid", "").is_err());
    }

    #[test]
    fn progress_is_bounded_and_cancellation_stops_the_reader() {
        let (tx, rx) = std::sync::mpsc::channel();
        let transfer = Transfer::notifying(move |delay| tx.send(delay).unwrap());
        let mut stream = AudioReader {
            stream: &b"abcdefghijklmnop"[..],
            transfer: &transfer,
            next_update: Instant::now(),
        };
        assert_eq!(transfer.snapshot(), (0, None));
        let mut buf = [0; 4];
        stream.read_exact(&mut buf).unwrap();
        assert_eq!(rx.try_recv().unwrap(), Duration::from_millis(150));
        assert_eq!(transfer.snapshot(), (4, None));
        stream.next_update = Instant::now() + Duration::from_secs(10);
        stream.read_exact(&mut buf).unwrap();
        assert!(rx.try_recv().is_err());
        transfer.cancel();
        assert!(stream.read_exact(&mut buf).is_err());
        assert_eq!(transfer.snapshot(), (8, None));
        assert_eq!(stream.stream, b"ijklmnop");
    }

    #[test]
    fn cancellation_during_a_blocking_read_does_not_write_its_bytes() {
        struct CancelOnRead<'a>(&'a Transfer);
        impl Read for CancelOnRead<'_> {
            fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
                self.0.cancel();
                buf.fill(1);
                Ok(buf.len())
            }
        }
        let transfer = Transfer::default();
        let mut stream = AudioReader {
            stream: CancelOnRead(&transfer),
            transfer: &transfer,
            next_update: Instant::now(),
        };
        let mut output = Vec::new();
        let error = io::copy(&mut stream, &mut output).unwrap_err();
        assert_eq!(transfer_error(&transfer, error, "失败"), CANCELLED);
        assert!(output.is_empty());
        assert_eq!(transfer.snapshot(), (0, None));
    }

    // Shared by the offline protocol test and the opt-in muted device test.
    pub(crate) fn fetch_sample(dir: &Path) -> StreamCache {
        let json = serde_json::json!({"subsonic-response":{"status":"ok","searchResult3":{
            "song":[{"id":"sample-123","title":"自制样本","artist":"测试","duration":1},
                    {"id":"movie","isVideo":true}]
        }}})
        .to_string()
        .into_bytes();
        let (server, worker) = mock("search3", "200 OK", json.len() as u64, json);
        let songs = server.search("样本 & test").unwrap();
        assert_eq!(worker.join().unwrap()["query"], "样本 & test");
        assert_eq!(songs.len(), 1);
        assert_eq!(songs[0].title, "自制样本");
        let mut wav = b"RIFF\x64\x1f\0\0WAVEfmt \x10\0\0\0\x01\0\x01\0\x40\x1f\0\0\x40\x1f\0\0\x01\0\x08\0data\x40\x1f\0\0".to_vec();
        wav.resize(8044, 128);
        // A 400 Hz test tone at zero output gain exercises the device's FFT.
        for (i, sample) in wav[44..].iter_mut().enumerate() {
            *sample = (128. + 64. * (std::f32::consts::TAU * i as f32 / 20.).sin()) as u8;
        }
        let (server, socket) = listener();
        let audio = wav.clone();
        let worker = thread::spawn(move || {
            let audio_form = respond(&socket, "stream", "200 OK", audio.len() as u64, &audio);
            let lyrics = serde_json::json!({"subsonic-response":{"status":"ok","lyricsList":{
                "structuredLyrics":[
                    {"synced":false,"line":[{"value":"无时间标记"}]},
                    {"synced":true,"offset":125,"line":[{"start":250,"value":"测试行甲"},{"start":875,"value":"测试行乙"}]}
                ]}}}).to_string();
            let form = respond(
                &socket,
                "getLyricsBySongId",
                "200 OK",
                lyrics.len() as u64,
                lyrics.as_bytes(),
            );
            assert_eq!(form["id"], audio_form["id"]);
            audio_form
        });
        let transfer = Arc::new(Transfer::default());
        let cache = server
            .clone()
            .for_transfer(transfer.clone())
            .fetch(&songs[0], dir)
            .unwrap();
        let path = cache.path().to_owned();
        assert_eq!(transfer.snapshot(), (8044, Some(8044)));
        assert!(server.transfer.is_none());
        assert_eq!(worker.join().unwrap()["id"], "sample-123");
        assert_eq!(path.parent(), Some(dir));
        assert!(StreamCache::is_stream(&path, dir));
        assert_eq!(path.extension().unwrap(), "wav");
        assert_eq!(std::fs::read(&path).unwrap(), wav);
        let lines = crate::library::lyrics(&path);
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0].text, "测试行甲");
        assert_eq!(lines[0].time, 0.125);
        assert_eq!(lines[1].time, 0.75);
        cache
    }

    #[test]
    fn search_and_fetch_synthetic_wav() {
        let dir = scratch();
        let cache = fetch_sample(dir.path());
        let path = cache.path().to_owned();
        drop(cache);
        assert!(!path.exists() && !path.with_extension("lrc").exists());
    }

    #[test]
    fn legacy_text_requires_both_exact_fields() {
        let song = Song {
            id: "demo".into(),
            title: "测试曲目".into(),
            artist: "测试者".into(),
            album: String::new(),
            duration: 1.,
        };
        for (title, matches) in [("测试曲目", true), ("测试曲目（另一版本）", false)]
        {
            let (server, socket) = listener();
            let task = thread::spawn(move || {
                respond(&socket, "getLyricsBySongId", "404 Not Found", 0, &[]);
                let lyrics = serde_json::json!({"subsonic-response":{"status":"ok","lyrics":{
                    "artist":"测试者","title":title,"value":"示例文本第一行\n示例文本第二行"
                }}})
                .to_string();
                respond(
                    &socket,
                    "getLyrics",
                    "200 OK",
                    lyrics.len() as u64,
                    lyrics.as_bytes(),
                )
            });
            let text = server_lyrics::begin(&server, &song)
                .recv_timeout(Duration::from_secs(3))
                .ok();
            let form = task.join().unwrap();
            assert_eq!(form["artist"], song.artist);
            assert_eq!(form["title"], song.title);
            assert_eq!(text.is_some(), matches);
            if let Some(text) = text {
                assert_eq!(crate::library::parse_lrc(&text)[0].time, -1.);
            }
        }
    }

    #[test]
    fn redirect_and_invalid_audio_leave_no_file() {
        let dir = scratch();
        let song = Song {
            id: "sample".into(),
            title: String::new(),
            artist: String::new(),
            album: String::new(),
            duration: 1.,
        };
        let redirect = "307 Temporary Redirect\r\nLocation: /other";
        for (status, size, data) in [
            (redirect, 0, vec![]),
            ("200 OK", MAX_AUDIO + 1, vec![]),
            ("200 OK", 16, b"RIFF1234WAVEabcd".to_vec()),
            ("200 OK", 128, b"RIFF1234WAVEabcd".to_vec()),
        ] {
            let (server, task) = mock("stream", status, size, data);
            let error = server.fetch(&song, dir.path()).err().unwrap();
            if status == redirect {
                assert!(error.contains("重定向"));
            }
            if size > MAX_AUDIO {
                assert_eq!(error, TOO_LARGE);
            }
            task.join().unwrap();
            assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
        }
    }
}
