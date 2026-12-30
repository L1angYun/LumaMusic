//! One explicit personal QQ Music Skills query per user action.
//! https://github.com/tencentmusic/qqmusic-skills/tree/main/qqmusic
use crate::{
    qq_report::{self, Period},
    qq_share::Share,
    qqmeta::Hit,
};
use chrono::NaiveDate;
use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet},
    io::Read,
    sync::{
        Arc, Mutex, Weak,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};
use ureq::{
    Agent, Body,
    http::{HeaderValue, Response},
};
use zeroize::Zeroizing;

const VERSION: &str = "0.0.5";
const MAX_BODY: u64 = 2 * 1024 * 1024;
const MAX_ROWS: usize = 500;
const INVALID_KEY: &str = "请输入以 qmk- 开头的个人 QQ 音乐 Skills Key";
// Only an HTTP 401 requires the caller to reconnect. The service does not
// document business codes as equivalent to HTTP authentication failures.
pub(crate) const AUTH_ERROR: &str = "QQ 音乐未接受个人授权，请检查 Skills Key 后重新连接";
const QUERY_FORBIDDEN: &str = "此项查询未获许可，已保留授权。请稍后重试或切换查询。";
const INVALID_DATA: &str = "QQ 音乐助手返回的数据不完整或过大";
const CANCELLED: &str = "已取消查询";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Devices {
    All,
    Pc,
    Mobile,
    Standard,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Request {
    Search(String, u32),
    SearchAlbums(String, u32),
    SearchLists(String, u32),
    Charts,
    Chart(i32, u32),
    Daily,
    Radio,
    Playlist(i64, u32),
    Report(Period, Devices),
    ReportAt(Period, Devices, NaiveDate),
}

#[derive(Clone, Debug)]
pub struct Collection {
    pub name: String,
    pub subtitle: String,
    pub request: Request,
}

// Skills offers an album search and an official album page, but no album
// track-list method. Keep album identities separate from song and playlist IDs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Album {
    pub mid: String,
    pub title: String,
    pub artist: String,
    pub public_time: String,
}

#[derive(Default)]
pub struct Answer {
    pub day_seconds: Option<u32>,
    pub heading: String,
    pub detail: String,
    pub songs: Vec<Hit>,
    /// Optional track lengths in seconds by song MID. Never report listening time.
    pub durations: HashMap<String, f32>,
    pub albums: Vec<Album>,
    pub collections: Vec<Collection>,
    /// Server total for the entire playlist, independent of this page's size.
    pub playlist_total: Option<u64>,
    /// Invalid playlist entries omitted from this individual page.
    pub playlist_skipped: usize,
    pub more: bool,
}

// The bearer and the request gate are shared by all workers for this session.
// A busy worker or cooldown rejects additional actions instead of queuing them.
#[derive(Clone)]
pub struct Client {
    bearer: Arc<Zeroizing<String>>,
    transport: Arc<Transport>,
}

struct Transport {
    agent: Agent,
    next: Mutex<Instant>,
    generation: AtomicU64,
}

// Capture this before spawning a worker. Even a worker which has not started
// when the user disconnects must not be able to issue a new request.
pub struct Ticket {
    bearer: Weak<Zeroizing<String>>,
    transport: Arc<Transport>,
    generation: u64,
}

fn bearer(key: &str) -> Result<Zeroizing<String>, String> {
    let key = key.trim();
    let token = key.strip_prefix("qmk-").ok_or(INVALID_KEY)?;
    let content = token.trim_end_matches('=');
    if content.is_empty()
        || key.len() > 512
        || !content
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-._~+/".contains(&b))
    {
        return Err(INVALID_KEY.into());
    }
    Ok(Zeroizing::new(format!("Bearer {key}")))
}

fn authorization(bearer: &str) -> Result<HeaderValue, String> {
    let mut header = HeaderValue::from_bytes(bearer.as_bytes()).map_err(|_| INVALID_KEY)?;
    header.set_sensitive(true);
    Ok(header)
}

impl Client {
    pub fn new(key: &str) -> Result<Self, String> {
        let bearer = Arc::new(bearer(key)?);
        let agent = Agent::config_builder()
            .https_only(true)
            .proxy(None)
            .max_redirects(0)
            .http_status_as_error(false)
            .timeout_connect(Some(Duration::from_secs(6)))
            .timeout_global(Some(Duration::from_secs(15)))
            .max_response_header_size(32 * 1024)
            .build()
            .into();
        Ok(Self {
            bearer,
            transport: Arc::new(Transport {
                agent,
                next: Mutex::new(Instant::now()),
                generation: AtomicU64::new(0),
            }),
        })
    }

    #[cfg(windows)]
    pub fn save_to(&self, store: &mut crate::qq_grant::Store) -> Result<(), String> {
        store.save(self.bearer.strip_prefix("Bearer ").ok_or(INVALID_KEY)?)
    }

    #[cfg(windows)]
    pub fn from_store(store: &mut crate::qq_grant::Store) -> Result<Self, String> {
        let saved = store.load()?;
        Self::new(std::str::from_utf8(&saved).map_err(|_| INVALID_KEY)?)
    }

    pub fn ticket(&self) -> Ticket {
        Ticket {
            bearer: Arc::downgrade(&self.bearer),
            transport: self.transport.clone(),
            generation: self.transport.generation.load(Ordering::SeqCst),
        }
    }

    pub fn cancel(&self) {
        self.transport.generation.fetch_add(1, Ordering::SeqCst);
    }
}

impl Ticket {
    fn check(&self) -> Result<(), String> {
        if self.bearer.strong_count() == 0
            || self.generation != self.transport.generation.load(Ordering::SeqCst)
        {
            return Err(CANCELLED.into());
        }
        Ok(())
    }

    pub fn query(&self, request: &Request) -> Result<Answer, String> {
        self.check()?;
        let (url, payload) = request.payload()?;
        let mut next = self
            .transport
            .next
            .try_lock()
            .map_err(|_| "请等待上一次查询结束")?;
        let now = Instant::now();
        if now < *next {
            let wait = (*next - now).as_secs() + 1;
            return Err(format!("查询过于频繁，请在 {wait} 秒后重试"));
        }
        let header = {
            let bearer = self.bearer.upgrade().ok_or(CANCELLED)?;
            authorization(&bearer)?
        };
        self.check()?;
        *next = now + Duration::from_secs(1);
        let response = self
            .transport
            .agent
            .post(url)
            .header("Authorization", header)
            .header("Accept", "application/json")
            .header("Accept-Encoding", "identity")
            .header("Content-Type", "application/json")
            .send_json(payload)
            .map_err(|e| match e {
                ureq::Error::Timeout(_) => "QQ 音乐助手查询超时，请稍后重试",
                _ => "无法连接 QQ 音乐助手，请检查网络",
            })?;
        read_response(request, response, &mut next, || self.check())
    }
}

impl Request {
    /// None as the target date means the service selects the current period.
    /// The caller must also compare the device scope before reusing a reading.
    pub fn report_scope(&self) -> Option<(Period, Devices, Option<NaiveDate>)> {
        match self {
            Self::Report(period, devices) => Some((*period, *devices, None)),
            Self::ReportAt(period, devices, date) => {
                Some((*period, *devices, qq_report::report_date(*period, *date)))
            }
            _ => None,
        }
    }

    fn page(&self) -> Option<u32> {
        match self {
            Self::Search(_, page)
            | Self::SearchAlbums(_, page)
            | Self::SearchLists(_, page)
            | Self::Chart(_, page)
            | Self::Playlist(_, page) => Some(*page),
            _ => None,
        }
    }

    pub fn is_continuation(&self) -> bool {
        self.page().is_some_and(|page| page > 0)
    }

    pub fn next_page(&self) -> Option<Self> {
        let mut next = self.clone();
        match &mut next {
            Self::Search(_, page)
            | Self::SearchAlbums(_, page)
            | Self::SearchLists(_, page)
            | Self::Chart(_, page)
            | Self::Playlist(_, page)
                if *page < i32::MAX as u32 =>
            {
                *page += 1;
                Some(next)
            }
            _ => None,
        }
    }

    // No user input can participate in selecting the destination or the path.
    fn payload(&self) -> Result<(&'static str, Value), String> {
        if self.page().is_some_and(|p| p > i32::MAX as u32) {
            return Err("查询页码超出范围".into());
        }
        let (url, params) = match self {
            Self::Search(text, page)
            | Self::SearchAlbums(text, page)
            | Self::SearchLists(text, page) => {
                let keyword = text.trim();
                if keyword.is_empty() || keyword.chars().count() > 128 || !plain_text(keyword) {
                    return Err("请输入 1 到 128 个字符的搜索词，请勿输入链接或个人授权".into());
                }
                let kind = match self {
                    Self::SearchAlbums(..) => "1",
                    Self::SearchLists(..) => "2",
                    _ => "0",
                };
                (
                    "https://a.y.qq.com/discover/search",
                    json!({"keyword":keyword, "type":kind, "page":page}),
                )
            }
            Self::Charts => ("https://a.y.qq.com/charts", json!({})),
            Self::Chart(id, page) => {
                if *id <= 0 {
                    return Err("无效的 QQ 音乐榜单 ID".into());
                }
                (
                    "https://a.y.qq.com/charts/detail",
                    json!({"topId":id, "page":page}),
                )
            }
            Self::Daily => ("https://a.y.qq.com/discover/daily-mix", json!({})),
            Self::Radio => ("https://a.y.qq.com/discover/radio", json!({})),
            Self::Playlist(id, page) => {
                if *id <= 0 {
                    return Err("请输入有效的 QQ 音乐歌单 ID".into());
                }
                (
                    "https://a.y.qq.com/playlists/detail",
                    json!({"dissId":id, "page":page}),
                )
            }
            Self::Report(period, devices) | Self::ReportAt(period, devices, _) => {
                let time = match period {
                    Period::Day => "d",
                    Period::Week => "w",
                    Period::Month => "m",
                };
                let list: &[i32] = match devices {
                    Devices::All => &[1, 2, 3],
                    Devices::Pc => &[2],
                    Devices::Mobile => &[1],
                    Devices::Standard => &[1, 3],
                };
                let mut params = json!({"timeKey":time, "deviceList":list});
                if let Self::ReportAt(_, _, selected) = self
                    && *period != Period::Month
                {
                    params["startTime"] = qq_report::report_start_time(*period, *selected)?.into();
                }
                ("https://a.y.qq.com/me/report", params)
            }
        };
        Ok((
            url,
            json!({"params":params, "comm":{"skill_version":VERSION}}),
        ))
    }
}

fn read_response(
    request: &Request,
    mut response: Response<Body>,
    next: &mut Instant,
    check: impl Fn() -> Result<(), String>,
) -> Result<Answer, String> {
    match response.status().as_u16() {
        200 => {}
        300..=399 => return Err("QQ 音乐助手返回了重定向，已取消请求".into()),
        401 => return Err(AUTH_ERROR.into()),
        403 => return Err(QUERY_FORBIDDEN.into()),
        429 => {
            let seconds = response
                .headers()
                .get("Retry-After")
                .and_then(|v| v.to_str().ok()?.parse::<u64>().ok())
                .unwrap_or(30)
                .clamp(1, 86400);
            *next = Instant::now() + Duration::from_secs(seconds);
            return Err(format!("QQ 音乐助手已限流，请在 {seconds} 秒后重试"));
        }
        _ => return Err("QQ 音乐助手服务暂不可用，请稍后重试".into()),
    }
    // A synchronous connect/read already in progress is bounded by the agent
    // timeout. Stop consuming a cancelled body at the next read boundary.
    let mut reader = response.body_mut().with_config().limit(MAX_BODY).reader();
    let mut bytes = Vec::new();
    let mut chunk = [0; 8192];
    loop {
        check()?;
        let size = reader.read(&mut chunk).map_err(|_| INVALID_DATA)?;
        if size == 0 {
            break;
        }
        bytes.extend_from_slice(&chunk[..size]);
    }
    check()?;
    let doc: Value = serde_json::from_slice(&bytes).map_err(|_| INVALID_DATA)?;
    // Some successful Skills responses omit both status codes. Never surface
    // a remote error body, message or trace, even if the HTTP status was 200.
    let mut failed = false;
    for field in ["ret", "sub_ret"] {
        let code = &doc[field];
        if code.is_null() || code.as_i64() == Some(0) || code.as_str() == Some("0") {
            continue;
        }
        if code.as_i64() == Some(429) || code.as_str() == Some("429") {
            *next = Instant::now() + Duration::from_secs(30);
            return Err("QQ 音乐助手已限流，请在 30 秒后重试".into());
        }
        failed = true;
    }
    if failed {
        return Err("QQ 音乐助手未能完成查询，请检查个人授权或稍后重试".into());
    }
    check()?;
    let result = answer(request, &doc)?;
    check()?;
    Ok(result)
}

fn safe_char(c: char) -> bool {
    !c.is_control()
        && !matches!(c, '\u{061c}' | '\u{200e}' | '\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
}

fn plain_text(s: &str) -> bool {
    !s.contains("://")
        && !s.starts_with("//")
        && !s.to_ascii_lowercase().contains("qmk-")
        && s.chars().all(safe_char)
}

fn label(value: &Value) -> Option<&str> {
    let s = value.as_str()?.trim();
    (!s.is_empty() && s.len() <= 1024 && plain_text(s)).then_some(s)
}

fn valid_mid(value: &Value) -> Option<&str> {
    let mid = value.as_str()?;
    ((1..=64).contains(&mid.len()) && mid.bytes().all(|b| b.is_ascii_alphanumeric())).then_some(mid)
}

fn artist(item: &Value) -> String {
    // singerName normally contains all credits in one display string. Preserve
    // its punctuation, including slashes or ampersands within a band name.
    if let Some(value) = label(&item["singerName"]) {
        return value.to_owned();
    }
    let Some(names) = ["singerName", "singers", "singerList", "singer"]
        .iter()
        .find_map(|&field| item[field].as_array())
        .filter(|names| names.len() <= 64)
    else {
        return String::new();
    };
    let names = names
        .iter()
        .filter_map(|name| {
            label(name)
                .or_else(|| label(&name["singerName"]))
                .or_else(|| label(&name["name"]))
        })
        .collect::<Vec<_>>()
        .join(" / ");
    if names.len() <= 1024 {
        names
    } else {
        String::new()
    }
}

fn album(item: &Value) -> Option<Album> {
    Some(Album {
        mid: valid_mid(&item["albumMid"])?.to_owned(),
        title: label(&item["albumName"])?.to_owned(),
        artist: artist(item),
        public_time: label(&item["publicTime"])
            .filter(|s| s.len() <= 64 && s.bytes().any(|b| b.is_ascii_digit()))
            .unwrap_or_default()
            .to_owned(),
    })
}

// Skills 0.0.5 guarantees only the song title, display artist, MID and H5 URL.
// Treat supplementary metadata as optional and require explicit duration units.
fn duration_seconds(item: &Value) -> Option<f32> {
    [
        ("durationMs", 1000.0),
        ("duration_ms", 1000.0),
        ("durationMillis", 1000.0),
        ("durationSec", 1.0),
        ("durationSeconds", 1.0),
        ("duration_sec", 1.0),
    ]
    .into_iter()
    .find_map(|(field, scale)| {
        let value = &item[field];
        let n = match value.as_str() {
            Some(s) if s.len() <= 24 && s.bytes().all(|b| b.is_ascii_digit() || b == b'.') => {
                s.parse::<f64>().ok()?
            }
            _ => value.as_f64()?,
        };
        let seconds = (n / scale) as f32;
        (seconds > 0.0 && seconds <= 86_400.0).then_some(seconds)
    })
}

fn song_title(item: &Value) -> Option<String> {
    let title = label(&item["songName"])?;
    let version = ["songVersion", "versionName", "version"]
        .into_iter()
        .find_map(|field| {
            collection_label(&item[field]).filter(|s| s.chars().any(char::is_alphabetic))
        });
    Some(crate::qm_catalog::online_title(item, title, None, version))
}

fn song(item: &Value) -> Option<(Hit, Option<f32>)> {
    // Keep only a bare MID. The UI constructs a canonical official link
    // through Share::Song, without forwarding any server-supplied URL.
    let mid = match &item["songMid"] {
        value if value.is_null() || value.as_str() == Some("") => {
            let url = item["songH5Url"].as_str()?.trim();
            if url.len() > 1024
                || !url.starts_with("https://")
                || url.chars().any(char::is_whitespace)
            {
                return None;
            }
            let Share::Song(mid) = Share::parse(url)? else {
                return None;
            };
            mid
        }
        value => valid_mid(value)?.to_owned(),
    };
    let hit = Hit {
        album_mid: String::new(),
        numeric_id: positive_number(&item["songId"]),
        mid,
        title: song_title(item)?,
        artist: artist(item),
        album: label(&item["albumName"])
            .or_else(|| label(&item["album"]["name"]))
            .unwrap_or_default()
            .to_owned(),
    };
    Some((hit, duration_seconds(item)))
}

fn rows(value: &Value) -> Result<&[Value], String> {
    value
        .as_array()
        .filter(|a| a.len() <= MAX_ROWS)
        .map(Vec::as_slice)
        .ok_or_else(|| INVALID_DATA.into())
}

fn parsed_rows<T>(items: &[Value], parse: fn(&Value) -> Option<T>) -> Result<Vec<T>, String> {
    let valid: Vec<_> = items.iter().filter_map(parse).collect();
    if !items.is_empty() && valid.is_empty() {
        return Err(INVALID_DATA.into());
    }
    Ok(valid)
}

fn collection_label(value: &Value) -> Option<&str> {
    label(value).filter(|s| s.chars().count() <= 96)
}

fn unsigned_number(value: &Value) -> Option<u64> {
    match value.as_str() {
        Some(s) if s.len() <= 20 && s.bytes().all(|b| b.is_ascii_digit()) => s.parse().ok(),
        _ => value.as_u64(),
    }
}

fn positive_number(value: &Value) -> Option<u64> {
    unsigned_number(value).filter(|&id| id > 0)
}

fn positive_id(value: &Value) -> Option<i64> {
    i64::try_from(positive_number(value)?).ok()
}

fn playlist(item: &Value) -> Option<Collection> {
    Some(Collection {
        name: collection_label(&item["dissName"])?.into(),
        subtitle: collection_label(&item["creatorName"])
            .unwrap_or_default()
            .into(),
        request: Request::Playlist(positive_id(&item["dissId"])?, 0),
    })
}

fn chart(item: &Value, group: &str) -> Option<Collection> {
    let id = i32::try_from(positive_id(&item["topId"])?).ok()?;
    Some(Collection {
        name: collection_label(&item["topName"])?.into(),
        subtitle: group.into(),
        request: Request::Chart(id, 0),
    })
}

fn has_more(doc: &Value, page: Option<u32>, count: usize) -> bool {
    count != 0 && page.is_some_and(|n| n < i32::MAX as u32) && doc["hasMore"] == true
}

fn answer(request: &Request, doc: &Value) -> Result<Answer, String> {
    let expected = match request {
        Request::Chart(id, _) => Some(("topId", i64::from(*id))),
        Request::Playlist(id, _) => Some(("dissId", *id)),
        _ => None,
    };
    if let Some((field, id)) = expected
        && let Some(actual) = doc.get(field)
        && positive_id(actual) != Some(id)
    {
        return Err(INVALID_DATA.into());
    }
    let page = request.page();
    let (heading, field) = match request {
        Request::Report(period, _) | Request::ReportAt(period, _, _) => {
            let mut report = qq_report::parse(doc, *period)?;
            let heading = match request.report_scope().and_then(|(_, _, date)| date) {
                Some(monday) if *period == Period::Week => {
                    format!("{monday} 当周 · {}", report.heading)
                }
                Some(day) => format!("{day} · {}", report.heading),
                None => report.heading,
            };
            let mut detail = if report.secondary.is_empty() {
                report.primary
            } else {
                format!("{} · {}", report.primary, report.secondary)
            };
            if report.songs.len() > MAX_ROWS {
                // Reports have no pagination. A long month can exceed the
                // display limit even when all aggregate data is valid.
                report.songs.truncate(MAX_ROWS);
                detail.push_str(&format!(" · 歌曲仅显示前 {MAX_ROWS} 首"));
            }
            return Ok(Answer {
                day_seconds: report.day_seconds,
                heading,
                detail,
                songs: report.songs,
                ..Default::default()
            });
        }
        Request::SearchAlbums(_, index) => {
            let mut albums = parsed_rows(rows(&doc["albums"])?, album)?;
            let mut seen = HashSet::new();
            albums.retain(|row| seen.insert(row.mid.clone()));
            let count = albums.len();
            return Ok(Answer {
                heading: "专辑搜索".into(),
                detail: format!("第 {} 页 · {count} 张专辑", u64::from(*index) + 1),
                more: has_more(doc, page, count),
                albums,
                ..Default::default()
            });
        }
        Request::SearchLists(_, index) => {
            let mut collections = parsed_rows(rows(&doc["playlists"])?, playlist)?;
            let mut seen = HashSet::new();
            collections
                .retain(|row| matches!(&row.request, Request::Playlist(id, _) if seen.insert(*id)));
            let count = collections.len();
            return Ok(Answer {
                heading: "歌单搜索".into(),
                detail: format!("第 {} 页 · {count} 个歌单", u64::from(*index) + 1),
                more: has_more(doc, page, count),
                collections,
                ..Default::default()
            });
        }
        Request::Charts => {
            let mut collections = Vec::new();
            let mut count = 0;
            for group in rows(&doc["groupList"])? {
                let items = rows(&group["groupTopList"])?;
                // Count all raw entries across groups, including invalid rows.
                count += items.len();
                if count > MAX_ROWS {
                    return Err(INVALID_DATA.into());
                }
                let name = collection_label(&group["groupName"]).unwrap_or_default();
                collections.extend(items.iter().filter_map(|item| chart(item, name)));
            }
            if count > 0 && collections.is_empty() {
                return Err(INVALID_DATA.into());
            }
            return Ok(Answer {
                heading: "音乐榜单".into(),
                detail: format!("{} 个榜单", collections.len()),
                collections,
                ..Default::default()
            });
        }
        Request::Search(..) => ("搜索结果", "songs"),
        Request::Daily => ("每日推荐", "songlist"),
        Request::Radio => ("猜你喜欢", "songlist"),
        Request::Playlist(..) => (
            collection_label(&doc["dissName"]).unwrap_or("歌单详情"),
            "trackList",
        ),
        Request::Chart(..) => (
            collection_label(&doc["topName"]).unwrap_or("榜单详情"),
            "trackList",
        ),
    };
    let source = rows(&doc[field])?;
    let entries = parsed_rows(source, song)?;
    let (playlist_total, playlist_skipped) = if matches!(request, Request::Playlist(..)) {
        let total = unsigned_number(&doc["totalNum"]).filter(|&n| n <= i64::MAX as u64);
        (total, source.len() - entries.len())
    } else {
        (None, 0)
    };
    let mut songs: Vec<Hit> = Vec::with_capacity(entries.len());
    let mut durations = HashMap::new();
    let mut seen = HashMap::<String, usize>::new();
    for (hit, duration) in entries {
        if let Some(seconds) = duration {
            durations.entry(hit.mid.clone()).or_insert(seconds);
        }
        // A second search row may complete missing credits without changing
        // rank. Playlist repeats, on the other hand, are part of the sequence.
        if matches!(request, Request::Search(..)) {
            if let Some(&index) = seen.get(&hit.mid) {
                let earlier = &mut songs[index];
                earlier.numeric_id = earlier.numeric_id.or(hit.numeric_id);
                earlier.title = crate::qq::display_title(&earlier.title, Some(&hit.title), None);
                if earlier.album.is_empty() {
                    earlier.album = hit.album;
                }
                if earlier.artist.is_empty() {
                    earlier.artist = hit.artist;
                }
                continue;
            }
            seen.insert(hit.mid.clone(), songs.len());
        }
        songs.push(hit);
    }
    let count = songs.len();
    let detail = match page {
        Some(page) => format!("第 {} 页 · {count} 首", u64::from(page) + 1),
        None => format!("{count} 首歌曲"),
    };
    Ok(Answer {
        heading: heading.into(),
        detail,
        songs,
        durations,
        playlist_total,
        playlist_skipped,
        more: has_more(doc, page, count),
        ..Default::default()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    // Exercise all decoding paths with synthetic in-memory bodies. No HTTP
    // client, operating system account, API key or remote request is needed.
    fn fixture(request: Request, doc: Value) -> Result<Answer, String> {
        let response = Response::new(Body::builder().data(doc.to_string()));
        read_response(&request, response, &mut Instant::now(), || Ok(()))
    }

    #[test]
    fn bearer_is_sensitive_and_never_part_of_the_payload() {
        for bad in [
            "",
            "qmk-",
            "qmk-==",
            "other-example",
            "qmk-a b",
            "qmk-a\r\nX:b",
        ] {
            assert!(bearer(bad).is_err());
        }
        assert!(bearer(&format!("qmk-{}", "X".repeat(512))).is_err());
        let token = bearer(" qmk-example_ONLY-01 ").unwrap();
        let header = authorization(&token).unwrap();
        assert_eq!(header.as_bytes(), b"Bearer qmk-example_ONLY-01");
        assert!(header.is_sensitive());
        assert!(!format!("{header:?}").contains("example_ONLY"));
        let (url, body) = Request::Search(" 测试 ".into(), 0).payload().unwrap();
        assert_eq!(url, "https://a.y.qq.com/discover/search");
        assert_eq!(
            body,
            json!({
                "params":{"keyword":"测试","page":0,"type":"0"},
                "comm":{"skill_version":"0.0.5"}
            })
        );
    }

    #[test]
    fn endpoints_have_fixed_destinations_and_bounds() {
        for (request, path, params) in [
            (Request::Daily, "/discover/daily-mix", json!({})),
            (Request::Radio, "/discover/radio", json!({})),
            (Request::Charts, "/charts", json!({})),
            (
                Request::Chart(i32::MAX, 1),
                "/charts/detail",
                json!({"topId":i32::MAX, "page":1}),
            ),
            (
                Request::SearchAlbums(" 专辑 ".into(), 3),
                "/discover/search",
                json!({"keyword":"专辑", "type":"1", "page":3}),
            ),
            (
                Request::SearchLists(" 测试 ".into(), 2),
                "/discover/search",
                json!({"keyword":"测试", "type":"2", "page":2}),
            ),
            (
                Request::Playlist(i64::MAX, 0),
                "/playlists/detail",
                json!({"dissId":i64::MAX, "page":0}),
            ),
        ] {
            let (url, body) = request.payload().unwrap();
            assert_eq!(url, format!("https://a.y.qq.com{path}"));
            assert_eq!(body["params"], params);
            assert_eq!(body["comm"]["skill_version"], "0.0.5");
        }
        for request in [
            Request::Search(" ".into(), 0),
            Request::Search("词".repeat(129), 0),
            Request::Search("词".into(), u32::MAX),
            Request::SearchAlbums("词".into(), u32::MAX),
            Request::SearchAlbums("词\u{202e}词".into(), 0),
            Request::SearchAlbums("https://example.invalid".into(), 0),
            Request::SearchAlbums("词 QMK-example".into(), 0),
            Request::SearchAlbums("".into(), 0),
            Request::SearchAlbums("词".repeat(129), 0),
            Request::SearchLists("词\n词".into(), 0),
            Request::SearchLists(" ".into(), 0),
            Request::SearchLists("词".repeat(129), 0),
            Request::SearchLists("词".into(), i32::MAX as u32 + 1),
            Request::Chart(-1, 0),
            Request::Chart(0, 0),
            Request::Chart(1, i32::MAX as u32 + 1),
            Request::Playlist(0, 0),
            Request::Playlist(-1, 0),
            Request::Playlist(123, u32::MAX),
        ] {
            assert!(request.payload().is_err());
        }
    }

    #[test]
    fn paging_preserves_query_identity_and_requires_real_progress() {
        let last = i32::MAX as u32;
        for (first, second, field) in [
            (
                Request::Search("词".into(), 0),
                Request::Search("词".into(), 1),
                "songs",
            ),
            (
                Request::SearchLists("乙".into(), 0),
                Request::SearchLists("乙".into(), 1),
                "playlists",
            ),
            (
                Request::SearchAlbums("丙".into(), 0),
                Request::SearchAlbums("丙".into(), 1),
                "albums",
            ),
            (Request::Chart(27, 0), Request::Chart(27, 1), "trackList"),
            (
                Request::Playlist(55, 0),
                Request::Playlist(55, 1),
                "trackList",
            ),
        ] {
            assert!(!first.is_continuation());
            assert_eq!(first.next_page().as_ref(), Some(&second));
            assert!(second.is_continuation());
            let empty = fixture(first, json!({(field): [], "hasMore":true})).unwrap();
            assert!(!empty.more);
        }
        for req in [
            Request::Search("词".into(), last),
            Request::SearchAlbums("词".into(), last),
            Request::SearchLists("词".into(), last),
            Request::Chart(1, last),
            Request::Playlist(1, last),
            Request::Radio,
            Request::Daily,
            Request::Charts,
            Request::Report(Period::Week, Devices::Mobile),
        ] {
            assert!(req.next_page().is_none());
        }
        for invalid in [json!("true"), json!(1), Value::Null, json!({})] {
            assert!(!has_more(&json!({"hasMore":invalid}), Some(0), 1));
        }
    }

    #[test]
    fn album_search_preserves_credits_but_cannot_emit_songs_or_urls() {
        let req = Request::SearchAlbums("春".into(), 1);
        let data = json!({
            "hasMore":true,
            "albums":[
                {"albumMid":"A01","albumName":" 合成春日 ","singerName":"甲 & 乙","publicTime":"2026-02-10",
                 "albumDesc":"PRIVATE","albumH5Url":"https://other.invalid/"},
                {"albumMid":"A01","albumName":"重复记录"},
                {"albumMid":"a01","albumName":"合成春日", "singerName":["甲", {"singerName":"丙"}],
                 "publicTime":"https://other.invalid/2026"},
                {"albumMid":"../B02","albumName":"坏路径"},
                {"songMid":"C03","albumName":"错误标识"},
                {"albumMid":"D04","albumName":"换\n行"},
                {"albumMid":"E05","albumName":"qmk-PRIVATE"}
            ],
            "songs":[{"songMid":"F06","songName":"不应显示"}]
        });
        let a = fixture(req.clone(), data).unwrap();
        assert!(a.more && a.songs.is_empty() && a.collections.is_empty() && a.durations.is_empty());
        assert_eq!(a.albums.len(), 2);
        assert_eq!(
            a.albums[0],
            Album {
                mid: "A01".into(),
                title: "合成春日".into(),
                artist: "甲 & 乙".into(),
                public_time: "2026-02-10".into()
            }
        );
        assert_eq!(a.albums[1].mid, "a01");
        assert_eq!(a.albums[1].artist, "甲 / 丙");
        assert!(a.albums[1].public_time.is_empty());
        for malformed in [
            json!({"songs":[]}),
            json!({"albums":[{"albumMid":"A","albumName":""}]}),
            json!({"albums":vec![Value::Null;MAX_ROWS+1]}),
        ] {
            assert!(fixture(req.clone(), malformed).is_err());
        }
    }

    #[test]
    fn optional_metadata_preserves_versions_credits_ids_and_duration_units() {
        let rows = json!([
            {"songMid":"A", "songId":"9007199254740993", "songName":"甲", "songVersion":"Live",
             "singerList":[{"name":"乙"}, "丙", {"singerName":"丁"}, "换\n行"],
             "albumName":"专辑", "durationMs":"123456"},
            {"songMid":"B", "songName":"甲（Live）", "versionName":"(live)", "durationSec":123.5,
             "singerName":"乙 / 丙 & 丁", "songId":-5},
            {"songMid":"C", "songName":"丙", "version":42, "sum":12, "listenTime":1000,
             "duration":5000, "songId":1.5, "albumName":"https://example.invalid"},
            {"songMid":"D", "songName":"丁", "songId":"+1", "durationMs":1500},
            {"songMid":"A", "songName":"重复", "durationMs":4000},
            {"songMid":false, "songName":"错误标识", "songH5Url":"https://i2.y.qq.com/a/song/X"}
        ]);
        let a = fixture(Request::Search("甲".into(), 0), json!({"songs":rows})).unwrap();
        assert_eq!(a.songs.len(), 4);
        assert_eq!(a.songs[0].title, "甲 (Live)");
        assert_eq!(a.songs[0].artist, "乙 / 丙 / 丁");
        assert_eq!(a.songs[0].album, "专辑");
        assert_eq!(a.songs[0].numeric_id, Some(9_007_199_254_740_993));
        assert_eq!(a.songs[1].title, "甲（Live）");
        assert_eq!(a.songs[1].artist, "乙 / 丙 & 丁");
        assert_eq!(a.songs[2].title, "丙");
        assert!(a.songs[2].album.is_empty());
        assert!(a.songs[1..].iter().all(|row| row.numeric_id.is_none()));
        assert_eq!(a.durations["A"], 123.456);
        assert_eq!(a.durations["B"], 123.5);
        assert!(!a.durations.contains_key("C"));
        assert_eq!(a.durations["D"], 1.5);
        let b = fixture(Request::Playlist(55, 0), json!({"trackList":rows})).unwrap();
        assert_eq!(b.songs.len(), 5);
        assert_eq!(b.songs[4].mid, "A");
        assert_eq!(b.durations["A"], 123.456);
        for n in [
            json!(-1),
            json!(0),
            json!("NaN"),
            json!("1e99"),
            json!(true),
            json!(86_401),
        ] {
            assert!(duration_seconds(&json!({"durationSeconds":n})).is_none());
        }
    }

    #[test]
    fn duplicate_search_hits_fill_missing_metadata_without_reordering() {
        let tracks = json!({"songs":[
            {"songMid":"A","songName":"合成曲"},
            {"songMid":"B","songName":"乙","songId":"18446744073709551616"},
            {"songMid":"A","songName":"合成曲 (Live)","songId":u64::MAX.to_string(),
             "album":{"name":"现场录音"},"singer":[{"name":"甲"},{"name":"乙"}],"durationSeconds":143}
        ]});
        let a = fixture(Request::Search("示例".into(), 0), tracks).unwrap();
        assert_eq!(a.songs.len(), 2);
        assert_eq!(a.songs[0].mid, "A");
        assert_eq!(a.songs[0].numeric_id, Some(u64::MAX));
        assert_eq!(a.songs[0].title, "合成曲 (Live)");
        assert_eq!(a.songs[0].artist, "甲 / 乙");
        assert_eq!(a.songs[0].album, "现场录音");
        assert_eq!(a.durations["A"], 143.0);
        assert_eq!(a.songs[1].mid, "B");
        assert_eq!(a.songs[1].numeric_id, None);
    }

    #[test]
    fn playlist_search_keeps_typed_ids_and_short_plain_labels() {
        let doc = json!({
            "hasMore":true,
            "playlists":[
                {"dissId":42,"dissName":" 合成甲 ","creatorName":"作者","dissDesc":"https://other.invalid/"},
                {"dissId":i64::MAX.to_string(),"dissName":"乙","creatorName":"换\n行"},
                {"dissId":"9223372036854775808","dissName":"溢出"},
                {"dissId":"1/2","dissName":"路径"},
                {"dissId":"+123","dissName":"符号"},
                {"dissId":0,"dissName":"零"},
                {"dissId":1.5,"dissName":"小数"},
                {"dissId":3,"dissName":"甲\u{202e}乙"},
                {"dissId":4,"dissName":"长".repeat(97)},
                {"dissId":5,"dissName":"https://other.invalid/"}
            ]
        });
        let a = fixture(Request::SearchLists("词".into(), 1), doc.clone()).unwrap();
        assert!(a.more && a.songs.is_empty() && a.day_seconds.is_none());
        assert_eq!(a.collections.len(), 2);
        assert_eq!(a.collections[0].name, "合成甲");
        assert_eq!(a.collections[0].subtitle, "作者");
        assert_eq!(a.collections[0].request, Request::Playlist(42, 0));
        assert_eq!(a.collections[1].request, Request::Playlist(i64::MAX, 0));
        assert!(a.collections[1].subtitle.is_empty());
        let last = fixture(Request::SearchLists("词".into(), i32::MAX as u32), doc).unwrap();
        assert!(!last.more);
    }

    #[test]
    fn charts_keep_groups_and_open_only_the_selected_detail() {
        let a = fixture(Request::Charts, json!({
            "hasMore":true,
            "groupList":[
                {"groupName":"甲组","groupTopList":[
                    {"topId":10,"topName":"榜一","songList":[{"songMid":"A","songName":"摘要"}]},
                    {"topId":"2147483648","topName":"溢出"},
                    {"topId":-1,"topName":"负数"},
                    {"topId":"20","topName":"榜二"}
                ]},
                {"groupName":"乙组","groupTopList":[{"topId":30,"topName":"榜三"}]}
            ]
        })).unwrap();
        assert!(!a.more && a.songs.is_empty() && a.day_seconds.is_none());
        assert_eq!(a.collections.len(), 3);
        for (row, (name, group, id)) in a.collections.iter().zip([
            ("榜一", "甲组", 10),
            ("榜二", "甲组", 20),
            ("榜三", "乙组", 30),
        ]) {
            assert_eq!(row.name, name);
            assert_eq!(row.subtitle, group);
            assert_eq!(row.request, Request::Chart(id, 0));
        }
        let detail = json!({
            "topName":"榜二","topId":20,"hasMore":true,
            "trackList":[{"songMid":"B01","songName":"合成曲","singerName":"乙"}]
        });
        let b = fixture(a.collections[1].request.clone(), detail.clone()).unwrap();
        assert_eq!(b.heading, "榜二");
        assert_eq!(b.songs[0].mid, "B01");
        assert!(b.more && b.collections.is_empty());
        let last = fixture(Request::Chart(20, i32::MAX as u32), detail).unwrap();
        assert!(!last.more);
    }

    #[test]
    fn collection_limits_cover_all_groups_before_filtering() {
        let search = Request::SearchLists("词".into(), 0);
        for doc in [
            json!({"songs":[]}),
            json!({"playlists":[{"dissId":"0","dissName":"零"}]}),
            json!({"playlists":vec![json!({"dissId":1,"dissName":"甲"});MAX_ROWS+1]}),
        ] {
            assert!(fixture(search.clone(), doc).is_err());
        }
        for doc in [
            json!({"groupList":[{}]}),
            json!({"groupList":[{"groupTopList":[{}]}]}),
            json!({"groupList":vec![json!({"groupTopList":[]});MAX_ROWS+1]}),
            json!({"groupList":[
                {"groupTopList":vec![Value::Null;MAX_ROWS]},
                {"groupTopList":[{"topId":1,"topName":"甲"}]}
            ]}),
        ] {
            assert!(fixture(Request::Charts, doc).is_err());
        }
        assert!(
            fixture(Request::Charts, json!({"groupList":[]}))
                .unwrap()
                .collections
                .is_empty()
        );
        assert!(
            fixture(search, json!({"playlists":[]}))
                .unwrap()
                .collections
                .is_empty()
        );
    }

    #[test]
    fn historical_reports_send_local_midnight_seconds_and_label_the_requested_period() {
        let day = NaiveDate::from_ymd_opt(2021, 1, 3).unwrap();
        let monday = NaiveDate::from_ymd_opt(2020, 12, 28).unwrap();
        for (period, key, start, field) in [
            (Period::Day, "d", day, "dayData"),
            (Period::Week, "w", monday, "weekData"),
        ] {
            let request = Request::ReportAt(period, Devices::Pc, day);
            let (url, body) = request.payload().unwrap();
            assert_eq!(url, "https://a.y.qq.com/me/report");
            let midnight = start
                .and_hms_opt(0, 0, 0)
                .unwrap()
                .and_local_timezone(chrono::Local)
                .single()
                .unwrap();
            assert_eq!(
                body["params"],
                json!({
                    "timeKey":key, "deviceList":[2], "startTime":midnight.timestamp()
                })
            );
            assert_eq!(
                request.report_scope(),
                Some((period, Devices::Pc, Some(start)))
            );
            assert_eq!(request.next_page(), None);
            let a = fixture(request, json!({(field):{"listenTime":123}})).unwrap();
            assert!(a.heading.starts_with(&start.to_string()));
            assert_eq!(a.day_seconds, (period == Period::Day).then_some(123));
            assert!(!a.more);
        }
        let all = Request::ReportAt(Period::Day, Devices::All, day);
        assert_ne!(
            all.report_scope(),
            Request::ReportAt(Period::Day, Devices::Pc, day).report_scope()
        );
        assert_ne!(
            all.report_scope(),
            Request::Report(Period::Day, Devices::All).report_scope()
        );
        assert_eq!(Request::Daily.report_scope(), None);
        for period in [Period::Day, Period::Week] {
            assert!(
                Request::ReportAt(period, Devices::All, NaiveDate::MAX)
                    .payload()
                    .is_err()
            );
        }
        let month = Request::ReportAt(Period::Month, Devices::Mobile, NaiveDate::MAX);
        assert_eq!(
            month.report_scope(),
            Some((Period::Month, Devices::Mobile, None))
        );
        assert_eq!(
            month.payload().unwrap(),
            Request::Report(Period::Month, Devices::Mobile)
                .payload()
                .unwrap()
        );
    }

    #[test]
    fn long_month_keeps_its_aggregate_and_marks_the_display_limit() {
        let tracks: Vec<_> = (0..=MAX_ROWS)
            .map(|i| json!({"songMid":format!("M{i}"), "songName":"合成曲"}))
            .collect();
        let a = fixture(Request::Report(Period::Month, Devices::All), json!({
            "monthData":{"monthDetailList":[{"dataTime":"202603","listenCount":750,"songs":tracks}]}
        })).unwrap();
        assert_eq!(a.songs.len(), MAX_ROWS);
        assert!(a.detail.contains("750 次"));
        assert!(a.detail.contains(&format!("仅显示前 {MAX_ROWS} 首")));
        assert!(a.day_seconds.is_none() && !a.more);
    }

    #[test]
    fn playlist_totals_are_optional_and_skips_do_not_count_intentional_repeats() {
        let request = Request::Playlist(11, 0);
        let rows = json!([
            {"songMid":"A", "songName":"甲"},
            {"songMid":"../invalid", "songName":"无效"},
            {"songMid":"A", "songName":"甲"},
            {"songName":"缺少标识"}
        ]);
        let reply = fixture(
            request.clone(),
            json!({
                "dissId":11, "trackList":rows, "totalNum":"9007199254740993", "hasMore":true
            }),
        )
        .unwrap();
        assert_eq!(reply.playlist_total, Some(9_007_199_254_740_993));
        assert_eq!(reply.playlist_skipped, 2);
        assert_eq!(reply.songs.len(), 2);
        assert!(reply.more);
        let chart = fixture(
            Request::Chart(11, 0),
            json!({"trackList":rows,"totalNum":4}),
        )
        .unwrap();
        assert_eq!((chart.playlist_total, chart.playlist_skipped), (None, 0));
        for (value, expected) in [
            (json!(0), Some(0)),
            (json!("0"), Some(0)),
            (json!(i64::MAX), Some(i64::MAX as u64)),
            (json!("9223372036854775808"), None),
            (json!(-1), None),
            (json!(1.25), None),
            (json!("+2"), None),
            (json!(false), None),
            (Value::Null, None),
        ] {
            let a = fixture(request.clone(), json!({"trackList":[],"totalNum":value})).unwrap();
            assert_eq!((a.playlist_total, a.playlist_skipped), (expected, 0));
        }
        let a = fixture(request.clone(), json!({"trackList":rows})).unwrap();
        assert_eq!((a.playlist_total, a.playlist_skipped), (None, 2));
        assert!(fixture(request, json!({"trackList":[{}]})).is_err());
    }

    #[test]
    fn periods_devices_and_legitimate_zeroes() {
        for (period, key, devices, list) in [
            (Period::Day, "d", Devices::All, json!([1, 2, 3])),
            (Period::Week, "w", Devices::Pc, json!([2])),
            (Period::Month, "m", Devices::Mobile, json!([1])),
            (Period::Day, "d", Devices::Standard, json!([1, 3])),
        ] {
            let (url, body) = Request::Report(period, devices).payload().unwrap();
            assert_eq!(url, "https://a.y.qq.com/me/report");
            assert_eq!(body["params"], json!({"timeKey":key,"deviceList":list}));
        }
        let report = Request::Report(Period::Day, Devices::All);
        let a = fixture(
            report.clone(),
            json!({"ret":0, "sub_ret":"0", "dayData":{"listenTime":0}}),
        )
        .unwrap();
        assert!(a.detail.contains("0 分钟"));
        assert_eq!(a.day_seconds, Some(0));
        assert!(!a.more && a.songs.is_empty() && a.collections.is_empty());
        assert!(fixture(report, json!({"dayData":{}})).is_err());
    }

    #[test]
    fn lists_preserve_order_but_never_forward_untrusted_urls() {
        let rows = json!([
            {"songName":"甲","songMid":"A01","singerName":"乙","songH5Url":"https://other.invalid/"},
            {"songName":"丙","songH5Url":"https://i2.y.qq.com/a/song/B02?untrusted=1"},
            {"songName":"坏路径","songMid":"../skip"},
            {"songName":"其他站点","songH5Url":"https://other.invalid/a/song/C03"},
            {"songName":"非歌曲","songH5Url":"https://i2.y.qq.com/a/album/D04"},
            {"songName":"换\n行","songMid":"E05"}
        ]);
        for (request, field, paged) in [
            (Request::Search("甲".into(), 1), "songs", true),
            (Request::Playlist(123, 0), "trackList", true),
            (Request::Chart(456, 0), "trackList", true),
            (Request::Daily, "songlist", false),
            (Request::Radio, "songlist", false),
        ] {
            let a = fixture(
                request,
                json!({(field):rows, "dissName":"合成示例","hasMore":true}),
            )
            .unwrap();
            assert_eq!(a.songs.len(), 2);
            assert!(a.collections.is_empty());
            assert_eq!(a.songs[0].mid, "A01");
            assert_eq!(a.songs[0].artist, "乙");
            assert_eq!(a.songs[1].mid, "B02");
            assert_eq!(a.more, paged);
        }
        assert!(
            fixture(Request::Daily, json!({"songlist":[]}))
                .unwrap()
                .songs
                .is_empty()
        );
        assert!(fixture(Request::Radio, json!({"songs":[]})).is_err());
    }

    #[test]
    fn errors_are_redacted_and_size_limits_apply() {
        for doc in [
            json!({"ret":-1,"msg":"PRIVATE","songlist":[]}),
            json!({"ret":0,"sub_ret":"1","traceId":"PRIVATE","songlist":[]}),
            json!({"ret":false,"songlist":[]}),
            json!({"ret":"PRIVATE","songlist":[]}),
            json!({"songlist":[], "padding":" ".repeat(MAX_BODY as usize)}),
        ] {
            let message = fixture(Request::Radio, doc).err().unwrap();
            assert!(!message.contains("PRIVATE"));
        }
    }

    #[test]
    fn cancellation_stops_old_tickets_and_does_not_keep_the_key_alive() {
        let client = Client::new("qmk-offline-fixture").unwrap();
        let previous = client.ticket();
        let next = *client.transport.next.lock().unwrap();
        assert!(previous.check().is_ok());
        client.cancel();
        // The payload itself is invalid too, so no I/O can occur even if
        // the cancellation check were to regress.
        let error = previous.query(&Request::Playlist(0, 0)).err().unwrap();
        assert_eq!(error, CANCELLED);
        assert_eq!(*client.transport.next.lock().unwrap(), next);
        let current = client.ticket();
        assert!(current.check().is_ok());
        drop(client);
        assert!(current.bearer.upgrade().is_none());
        assert_eq!(current.check().unwrap_err(), CANCELLED);
    }

    #[test]
    fn cancellation_interrupts_body_consumption_without_losing_the_cooldown() {
        use std::cell::Cell;
        let checks = Cell::new(0);
        let response = Response::new(Body::builder().data("x".repeat(32 * 1024)));
        let mut next = Instant::now();
        let err = read_response(&Request::Daily, response, &mut next, || {
            checks.set(checks.get() + 1);
            if checks.get() > 1 {
                Err(CANCELLED.into())
            } else {
                Ok(())
            }
        })
        .err()
        .unwrap();
        assert_eq!(err, CANCELLED);
        assert_eq!(checks.get(), 2);

        let response = Response::builder()
            .status(429)
            .header("Retry-After", "60")
            .body(Body::builder().data(""))
            .unwrap();
        let before = Instant::now();
        assert!(
            read_response(&Request::Daily, response, &mut next, || Err(
                CANCELLED.into()
            ))
            .is_err()
        );
        assert!(next >= before + Duration::from_secs(60));
    }

    #[test]
    fn only_http_unauthorized_invalidates_the_connection() {
        for (code, expected) in [(401, AUTH_ERROR), (403, QUERY_FORBIDDEN)] {
            let response = Response::builder()
                .status(code)
                .body(Body::builder().data(r#"{"msg":"PRIVATE","ret":401}"#))
                .unwrap();
            let mut gate = Instant::now();
            let initial = gate;
            let message = read_response(&Request::Daily, response, &mut gate, || Ok(()))
                .err()
                .unwrap();
            assert_eq!(message, expected);
            assert!(!message.contains("PRIVATE"));
            assert_eq!(gate, initial);
        }
        for code in [json!(401), json!(403), json!("401"), json!("403")] {
            for field in ["ret", "sub_ret"] {
                let error = fixture(
                    Request::Daily,
                    json!({(field):code, "msg":"PRIVATE", "songlist":[]}),
                )
                .err()
                .unwrap();
                assert_ne!(error, AUTH_ERROR);
                assert!(!error.contains("PRIVATE"));
            }
        }
    }

    #[test]
    fn no_follow_or_retry_and_server_cooldown_is_honored() {
        for code in [302_u16, 307, 401, 403, 429, 500] {
            let response = Response::builder()
                .status(code)
                .header("Retry-After", "45")
                .header("Location", "https://other.invalid/")
                .body(Body::builder().data(r#"{"songlist":[]}"#))
                .unwrap();
            let now = Instant::now();
            let mut next = now;
            let error = read_response(&Request::Daily, response, &mut next, || Ok(()))
                .err()
                .unwrap();
            assert_eq!(error == AUTH_ERROR, code == 401);
            if code == 403 {
                assert!(error.contains("保留授权"));
            }
            if code == 429 {
                assert!(next >= now + Duration::from_secs(45));
            }
        }
        let response = Response::new(Body::builder().data(r#"{"ret":1,"sub_ret":"429"}"#));
        let now = Instant::now();
        let mut next = now;
        assert!(read_response(&Request::Daily, response, &mut next, || Ok(())).is_err());
        assert!(next >= now + Duration::from_secs(30));
    }

    #[test]
    fn rejects_mismatched_collection_details_before_showing_tracks() {
        for (req, key) in [
            (Request::Playlist(72, 0), "dissId"),
            (Request::Chart(72, 1), "topId"),
        ] {
            let mut doc =
                json!({"trackList":[{"songMid":"abc","songName":"示例","singerName":"甲"}]});
            for id in [json!(7), json!(0), Value::Null, json!("invalid")] {
                doc[key] = id;
                assert!(answer(&req, &doc).is_err());
            }
            doc[key] = json!("72");
            assert!(answer(&req, &doc).is_ok());
        }
    }
}
