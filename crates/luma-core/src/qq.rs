//! Import a user-selected QQ Music playlist export. All matches refer to the local index.

use std::{
    collections::{HashMap, HashSet},
    fs::File,
    io::Read,
    path::Path,
};

use encoding_rs::{Encoding, GB18030};
use serde_json::Value;

use crate::library::{Playlist, QqList, QqSong, Track};

#[path = "portable.rs"]
mod portable;
pub use portable::export_playlist;

/// Document readers can stop after this many bytes plus one to detect oversized input.
pub const MAX_EXPORT_BYTES: usize = 32 * 1024 * 1024;

/// An ordered snapshot of the source, independent of this device's media library.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct ParsedPlaylist {
    pub name: String,
    pub songs: Vec<QqSong>,
    #[serde(default)]
    pub partial: bool,
    /// Local file choices must be confirmed again on a new device.
    #[serde(default)]
    pub paused_rows: Vec<usize>,
}

impl ParsedPlaylist {
    pub fn into_list(self) -> QqList {
        let mut list = QqList::new(self.name, self.songs);
        list.partial = self.partial;
        for row in self.paused_rows {
            list.set_binding(row, crate::library::QqBinding::Disabled);
        }
        list
    }
}

const TITLES: &[&str] = &[
    "title",
    "trackTitle",
    "songTitle",
    "trackName",
    "track_name",
    "track.title",
    "track.name",
    "songname",
    "song_name",
    "musicName",
    "track name",
    "name",
    "song",
    "track",
    "歌名",
    "歌曲名",
    "歌曲名称",
    "歌曲",
    "标题",
];
const ARTISTS: &[&str] = &[
    "singer",
    "singers",
    "singerList",
    "singer_list",
    "singerNames",
    "singerNameList",
    "singername",
    "singer_name",
    "artists",
    "artistList",
    "artistNames",
    "artistName",
    "artist_name",
    "artist",
    "artist name",
    "track.singer",
    "歌手",
    "歌手名",
    "歌手名称",
    "艺术家",
    "演唱者",
];
const ALBUMS: &[&str] = &[
    "album",
    "albumname",
    "album_name",
    "album name",
    "album.title",
    "album.name",
    "专辑",
    "专辑名",
    "专辑名称",
    "所属专辑",
];
const TIMES: &[&str] = &[
    "interval",
    "duration",
    "durationSec",
    "durationSeconds",
    "duration_sec",
    "duration_s",
    "trackDuration",
    "songTime",
    "时长",
    "歌曲时长",
];
const MILLIS: &[&str] = &[
    "duration_ms",
    "durationMs",
    "durationMillis",
    "duration (ms)",
    "时长(ms)",
];
const MIDS: &[&str] = &[
    "songMid",
    "song_mid",
    "trackMid",
    "track_mid",
    "track.mid",
    "mid",
    "song mid",
    "track mid",
    "歌曲MID",
    "歌曲 MID",
];
const SHARE_URLS: &[&str] = &["songH5Url", "songUrl", "歌曲链接"];
const VERSIONS: &[&str] = &["versionName", "songVersion", "version", "歌曲版本", "版本"];
const FULL_NAMES: &[&str] = &["name", "songName", "trackName"];
const LISTS: &[&str] = &[
    "trackList",
    "track_list",
    "tracks",
    "songlist",
    "song_list",
    "songInfoList",
    "songInfo",
    "songs",
    "musiclist",
    "歌曲列表",
    "歌曲",
];

fn checked_mid(value: &str) -> String {
    let mid = value.trim();
    if (1..=64).contains(&mid.len()) && mid.bytes().all(|b| b.is_ascii_alphanumeric()) {
        mid.to_owned()
    } else {
        String::new()
    }
}

fn song_mid(id: Option<&str>, share: Option<&str>) -> String {
    // A missing MID can be recovered from a recognized song link. No URL is
    // opened or retained, and a malformed explicit identifier stays unresolved.
    if let Some(id) = id.filter(|id| !id.trim().is_empty()) {
        return checked_mid(id);
    }
    match share.and_then(crate::qq_share::parse) {
        Some(crate::qq_share::Share::Song(mid)) => checked_mid(&mid),
        _ => String::new(),
    }
}

fn duration(s: &str, millis: bool) -> f32 {
    let normalized = normalize(s);
    let (s, millis) = if let Some(t) = normalized
        .strip_suffix("ms")
        .or_else(|| normalized.strip_suffix("毫秒"))
    {
        (t.trim_end(), true)
    } else if let Some(t) = normalized.strip_suffix(['s', '秒']) {
        (t.trim_end(), false)
    } else {
        (normalized.as_str(), millis)
    };
    let parsed = s.split(':').enumerate().try_fold(0_f32, |sum, (i, part)| {
        let part = part.parse::<f32>().ok()?;
        if i > 2 || part < 0. || (i > 0 && part >= 60.) {
            return None;
        }
        Some(sum * 60. + part)
    });
    match parsed {
        Some(t) if t.is_finite() && t > 0. && !s.contains(':') && (millis || t > 36_000.) => {
            t / 1000.
        }
        Some(t) if t.is_finite() && t > 0. => t,
        _ => 0.,
    }
}

fn field<'a>(value: &'a Value, keys: &[&str]) -> Option<&'a Value> {
    let obj = value.as_object()?;
    keys.iter().find_map(|key| {
        obj.iter()
            .find(|(k, v)| {
                k.eq_ignore_ascii_case(key)
                    && !v.is_null()
                    && !v.as_str().is_some_and(|s| s.trim().is_empty())
                    && !v.as_array().is_some_and(Vec::is_empty)
                    && !v.as_object().is_some_and(|obj| obj.is_empty())
            })
            .map(|(_, v)| v)
    })
}

fn label(v: &Value) -> Option<&str> {
    v.as_str()
        .or_else(|| {
            field(
                v,
                &["name", "title", "singername", "artistname", "albumname"],
            )?
            .as_str()
        })
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

fn extends_title(title: &str, name: &str) -> bool {
    let name = name.trim();
    if let Some(tail) = name.strip_prefix(title) {
        return tail.trim_start().starts_with(['(', '（', '[', '【', '［'])
            || (tail.starts_with([' ', '-', '–', '—', '－', '　'])
                && version_label(&normalize(tail)))
            || EDITION_SUFFIXES.contains(&tail);
    }
    // Some providers vary typography between title and display name. Only
    // accept the latter if the entire base matches and an edition is present.
    let full = normalize(name);
    let (stem, edition) = title_parts(&full);
    !edition.is_empty() && spelling(stem) == spelling(&normalize(title))
}

/// Some exports put the edition only in the display name or in a separate field.
pub fn display_title(title: &str, full: Option<&str>, version: Option<&str>) -> String {
    let base = title.trim();
    if base.is_empty() {
        return String::new();
    }
    let title = full
        .map(str::trim)
        .filter(|name| extends_title(base, name))
        .unwrap_or(base);
    let Some(version) = version
        .map(|s| {
            let s = s.trim();
            [('(', ')'), ('（', '）'), ('[', ']'), ('【', '】')]
                .into_iter()
                .find_map(|(open, close)| s.strip_prefix(open)?.strip_suffix(close))
                .unwrap_or(s)
                .trim()
        })
        .filter(|s| s.chars().any(char::is_alphabetic))
    else {
        return title.to_owned();
    };
    let normalized = normalize(title);
    let label = normalize(version);
    let (stem, suffix) = title_parts(&normalized);
    // A generic category supplied beside a more specific tag must not
    // overwrite a concert name or add another "(Live)" to the same title.
    let tagged = explicit_suffix(&normalized[stem.len()..]);
    let repeats_category = || {
        label.bytes().all(|b| b.is_ascii_alphabetic())
            && version_label(&label)
            && suffix
                .split(|c: char| !c.is_ascii_alphanumeric())
                .any(|word| word == label)
    };
    if tagged
        && (suffix == label
            || (label == "live" && edition_kind(suffix) == Some("现场版"))
            || repeats_category())
    {
        return title.to_owned();
    }
    if normalized
        .strip_suffix([')', ']', '】'])
        .and_then(|s| s.trim_end().strip_suffix(&label))
        .is_some_and(|s| s.trim_end().ends_with(['(', '[', '【']))
        || normalized
            .strip_suffix(&label)
            .is_some_and(|prefix| prefix.trim_end().ends_with(['-', '–', '—']))
        || (title != base && suffix == label)
    {
        title.to_owned()
    } else {
        format!("{title} ({version})")
    }
}

pub(crate) fn song_layers(row: &Value) -> impl Iterator<Item = &Value> + Clone {
    fn inner(v: &Value) -> Option<&Value> {
        field(
            v,
            &[
                "track",
                "musicData",
                "trackInfo",
                "songInfo",
                "song",
                "songData",
            ],
        )
        .filter(|v| v.is_object())
    }
    let outer = inner(row);
    let nested = outer.and_then(inner);
    nested.into_iter().chain(outer).chain(std::iter::once(row))
}

pub(crate) fn json_song(row: &Value) -> QqSong {
    if let Some(s) = row.as_str() {
        return text_song(s);
    }
    let layers = song_layers(row);
    let get = |keys: &[&str]| layers.clone().find_map(|value| field(value, keys));
    let artist = match get(ARTISTS) {
        Some(Value::Array(list)) => list
            .iter()
            .filter_map(label)
            .collect::<Vec<_>>()
            .join(" / "),
        Some(other) => label(other).unwrap_or_default().to_owned(),
        None => String::new(),
    };
    let millis = get(MILLIS);
    let seconds = millis.or_else(|| get(TIMES)).map_or(0., |v| match v {
        Value::String(s) => duration(s, millis.is_some()),
        Value::Number(n) => duration(&n.to_string(), millis.is_some()),
        _ => 0.,
    });
    let title = get(TITLES).and_then(label).unwrap_or_default();
    let full = FULL_NAMES
        .iter()
        .filter_map(|&key| get(&[key]).and_then(label))
        .find(|name| extends_title(title, name));
    QqSong {
        title: display_title(title, full, get(VERSIONS).and_then(Value::as_str)),
        artist,
        album: get(ALBUMS).and_then(label).unwrap_or_default().to_owned(),
        mid: song_mid(
            get(MIDS).and_then(Value::as_str),
            get(SHARE_URLS).and_then(Value::as_str),
        ),
        duration: seconds,
        album_mid: get(&["albummid", "album_mid", "albumMid", "pmid"])
            .and_then(label)
            .map(checked_mid)
            .unwrap_or_default(),
    }
}

// Standalone objects need a stronger signal than the title accepted in a song array.
fn is_catalog_song(row: &Value) -> bool {
    row.get("name")
        .and_then(Value::as_str)
        .is_some_and(|name| !name.trim().is_empty())
        && row.get("mid").is_some_and(Value::is_string)
        && row.get("duration_ms").is_some_and(Value::is_u64)
        && row
            .get("singers")
            .and_then(Value::as_array)
            .is_some_and(|names| names.iter().all(Value::is_string))
        && row.get("song_count").is_none()
}

fn is_playlist_summary(row: &Value) -> bool {
    row.get("song_count").is_some()
        && row.get("title").is_some_and(Value::is_string)
        && field(row, MIDS).is_none()
        && field(row, ARTISTS).is_none()
}

fn json_list(root: &Value, name: &mut String) -> Result<(Vec<QqSong>, bool), String> {
    let mut node = root;
    let mut partial = false;
    // Accept the cdlist/dissname and req_0/data/dirinfo layouts, as well as flat exports.
    for depth in 0..12 {
        if let Some(rows) = node.as_array() {
            if rows
                .iter()
                .any(|row| field(row, LISTS).is_some_and(Value::is_array))
            {
                if rows.len() != 1 {
                    return Err("文件中包含多个歌单，请一次导入一个歌单".into());
                }
                node = &rows[0];
                continue;
            }
            if rows.iter().any(is_playlist_summary) {
                return Err("文件中包含歌单摘要，请选择带有歌曲列表的歌单详情".into());
            }
            return Ok((rows.iter().map(crate::qm_catalog::song).collect(), partial));
        }
        if let Some((title, songs)) = crate::qm_catalog::playlist(node) {
            if !title.is_empty() {
                *name = title;
            }
            return Ok((songs, partial));
        }
        let next = field(node, LISTS)
            .or_else(|| {
                field(
                    node,
                    &[
                        "cdlist", "data", "result", "req_0", "req", "playlist", "list", "items",
                        "item", "itemlist",
                    ],
                )
            })
            .or_else(|| {
                node.as_object()?
                    .values()
                    .find(|v| field(v, &["data"]).is_some())
            });
        let Some(next) = next else {
            if depth == 0 && is_catalog_song(node) {
                return Ok((vec![crate::qm_catalog::song(node)], false));
            }
            break;
        };
        // A page can contain fewer rows than the total. Keep every returned row in order.
        if let Some(total) = node.pointer("/playlist/song_count").and_then(Value::as_u64)
            && let Some(rows) = next.as_array()
        {
            partial = total > rows.len() as u64;
        }
        let info = field(
            node,
            &[
                "dirinfo",
                "dissinfo",
                "playlistInfo",
                "songListInfo",
                "playlist",
            ],
        )
        .filter(|v| v.is_object())
        .unwrap_or(node);
        if let Some(title) = field(
            info,
            &[
                "dissname",
                "dirname",
                "playlistName",
                "playlistTitle",
                "songListName",
                "歌单名",
                "title",
                "name",
            ],
        )
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        {
            *name = title.to_owned();
        }
        node = next;
    }
    Err("没有找到 QQ 音乐歌单的歌曲列表".into())
}

fn column(header: &csv::StringRecord, keys: &[&str]) -> Option<usize> {
    header
        .iter()
        .position(|s| keys.iter().any(|key| s.eq_ignore_ascii_case(key)))
}

fn csv_header(first: &str) -> bool {
    first.contains(',')
        && csv::ReaderBuilder::new()
            .trim(csv::Trim::All)
            .from_reader(first.as_bytes())
            .headers()
            .is_ok_and(|row| column(row, TITLES).is_some() && column(row, ARTISTS).is_some())
}

fn table(text: &str, delimiter: u8) -> Result<Vec<QqSong>, String> {
    let mut reader = csv::ReaderBuilder::new()
        .delimiter(delimiter)
        .trim(csv::Trim::All)
        .flexible(true)
        .from_reader(text.as_bytes());
    let header = reader.headers().map_err(|_| "无法读取歌单表头")?;
    let col = |keys: &[&str]| column(header, keys);
    let title = TITLES
        .iter()
        .find_map(|&key| col(&[key]))
        .ok_or("歌单表格缺少歌名列")?;
    let names: Vec<_> = FULL_NAMES.iter().filter_map(|&key| col(&[key])).collect();
    let versions: Vec<_> = VERSIONS.iter().filter_map(|&key| col(&[key])).collect();
    let artist = col(ARTISTS).ok_or("歌单表格缺少歌手列，无法准确匹配同名歌曲")?;
    let album = col(ALBUMS);
    let album_mid = col(&["albummid", "albumMid", "album_mid", "pmid"]);
    let mid = col(MIDS);
    let share = col(SHARE_URLS);
    let millis = col(MILLIS);
    let time = col(TIMES);
    reader
        .records()
        .map(|record| {
            let row = record.map_err(|err| format!("无法读取歌单表格，{err}"))?;
            let ms = millis.and_then(|i| row.get(i)).filter(|s| !s.is_empty());
            let base = row.get(title).unwrap_or_default();
            let full = names
                .iter()
                .filter_map(|&i| row.get(i))
                .find(|name| extends_title(base, name));
            let version = versions
                .iter()
                .filter_map(|&i| row.get(i))
                .find(|s| !s.is_empty());
            let mut title = display_title(base, full, version);
            if let Some(code) = version.and_then(|s| s.parse::<u16>().ok()) {
                crate::qm_catalog::apply_edition(&mut title, base, code);
            }
            Ok(QqSong {
                title,
                artist: row.get(artist).unwrap_or_default().into(),
                album: album.and_then(|i| row.get(i)).unwrap_or_default().into(),
                mid: song_mid(mid.and_then(|i| row.get(i)), share.and_then(|i| row.get(i))),
                duration: ms
                    .or_else(|| time.and_then(|i| row.get(i)))
                    .map(|s| duration(s, ms.is_some()))
                    .unwrap_or_default(),
                album_mid: album_mid
                    .and_then(|i| row.get(i))
                    .map(checked_mid)
                    .unwrap_or_default(),
            })
        })
        .collect()
}

fn text_song(row: &str) -> QqSong {
    let Some((title, artist)) = row.rsplit_once(" - ").or_else(|| row.rsplit_once(" – ")) else {
        return QqSong {
            title: row.trim().into(),
            ..QqSong::default()
        };
    };
    let title = title
        .split_once(". ")
        .or_else(|| title.split_once('、'))
        .filter(|(idx, _)| idx.parse::<u32>().is_ok())
        .map_or(title, |(_, title)| title);
    QqSong {
        title: title.trim().into(),
        artist: artist.trim().into(),
        ..QqSong::default()
    }
}

fn normalize(s: &str) -> String {
    // Fold typographic variants without deleting meaningful punctuation.
    let narrow: String = s
        .chars()
        .filter(|&c| !matches!(c, '\u{200b}' | '\u{feff}'))
        .map(|c| {
            let c = match c {
                '！'..='～' => char::from_u32(c as u32 - 0xfee0).unwrap_or(c),
                _ => c,
            };
            match c {
                '‘' | '’' | 'ʼ' => '\'',
                '“' | '”' => '"',
                '‐' | '‑' | '–' | '—' | '−' => '-',
                '・' | '‧' => '·',
                '[' | '【' => '(',
                ']' | '】' => ')',
                _ => c,
            }
        })
        .collect();
    narrow
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

/// Ignore padding around punctuation and within Han text. Keep English word
/// breaks, decimals, part numbers, and symbols such as a title's "+" or "!".
fn spelling(s: &str) -> String {
    let han = |c: char| matches!(c, '\u{3400}'..='\u{4dbf}' | '\u{4e00}'..='\u{9fff}' | '\u{20000}'..='\u{323af}');
    let punctuation = |c: char| {
        matches!(
            c,
            '(' | ')' | '-' | ',' | '.' | '。' | '·' | '!' | '?' | ':' | ';' | '/' | '&'
        )
    };
    let mut out = String::with_capacity(s.len());
    let mut prev = ' ';
    let mut space = false;
    for c in s.chars() {
        if c == ' ' {
            space = true;
            continue;
        }
        if space && prev != ' ' && !(han(prev) && han(c)) && !punctuation(prev) && !punctuation(c) {
            out.push(' ');
        }
        space = false;
        out.push(c);
        prev = c;
    }
    out
}

/// Only Exact is eligible for automatic playback. Likely still needs confirmation.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub enum MatchKind {
    #[default]
    Missing,
    Ambiguous,
    Likely,
    Exact,
}

impl MatchKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::Exact => "精准匹配",
            Self::Likely => "可能匹配",
            Self::Ambiguous => "待确认",
            Self::Missing => "未匹配",
        }
    }
}

#[derive(Clone, Debug)]
pub struct Candidate {
    pub track: usize,
    pub reason: String,
}

#[derive(Clone, Debug, Default)]
pub struct RowMatch {
    pub kind: MatchKind,
    pub track: Option<usize>,
    pub reason: String,
    pub candidates: Vec<Candidate>,
}

const EDITION_SUFFIXES: &[&str] = &[
    "演唱会版",
    "演唱會版",
    "现场版",
    "現場版",
    "重制版",
    "重製版",
    "重录版",
    "重錄版",
    "不插电版",
    "不插電版",
    "原声版",
    "伴奏版",
    "混音版",
    "纯音乐版",
    "純音樂版",
    "翻唱版",
    "改编版",
    "剪辑版",
    "剪輯版",
    "节选版",
    "电台版",
    "加长版",
    "完整版",
    "钢琴版",
    "吉他版",
    "演奏版",
    "录音室版",
    "清唱版",
    "独唱版",
    "合唱版",
    "女声版",
    "男声版",
    "加速版",
    "慢速版",
    "降速版",
    "粤语版",
    "国语版",
    "日语版",
    "英语版",
    "伴奏",
    "翻唱",
    "混音",
    "纯音乐",
    "重制",
    "重製",
    "剪辑",
];

// Classification is for conflict explanations and suffix discovery only.
// A family never substitutes for the actual venue, year, mix, or performer.
fn edition_kind(s: &str) -> Option<&'static str> {
    for word in s.split(|c: char| !c.is_ascii_alphanumeric()) {
        let kind = match word {
            "live" | "livehouse" | "concert" | "tour" => "现场版",
            "remaster" | "remastered" | "rerecorded" => "重制版",
            "acoustic" | "unplugged" => "不插电版",
            "karaoke" | "accompaniment" => "伴奏版",
            "instrumental" => "器乐版",
            "mix" | "remix" | "rework" | "mashup" | "bootleg" => "混音版",
            "demo" => "样带",
            "cover" => "翻唱版",
            "edit" | "edited" | "cut" | "extended" => "剪辑版",
            "slowed" | "sped" | "nightcore" => "变速版",
            "version" | "ver" | "reprise" => "其他版本",
            _ => continue,
        };
        return Some(kind);
    }
    if s.contains("re-record") {
        return Some("重录版");
    }
    if s.is_ascii() {
        return None;
    }
    let has = |words: &[&str]| words.iter().any(|word| s.contains(word));
    if has(&[
        "现场",
        "現場",
        "演唱会",
        "演唱會",
        "巡演",
        "巡回",
        "巡迴",
        "音乐会",
        "音樂會",
        "音乐节",
        "音樂節",
        "专场",
        "專場",
        "实况",
        "實況",
    ]) {
        Some("现场版")
    } else if has(&["翻唱", "翻弹", "翻彈", "改编", "改編"]) {
        Some("翻唱或改编版")
    } else if has(&["伴奏", "伴唱", "无人声", "無人聲"]) {
        Some("伴奏版")
    } else if has(&["重制", "重製", "重录", "重錄", "复刻", "復刻"]) {
        Some("重制或重录版")
    } else if has(&["混音", "重混", "混剪", "dj版"]) {
        Some("混音版")
    } else if has(&["剪辑", "剪輯", "节选", "節選", "片段", "加长版", "电台版"]) {
        Some("剪辑版")
    } else if has(&["不插电", "不插電", "原声版"]) {
        Some("不插电版")
    } else if has(&["纯音乐", "純音樂", "器乐版", "钢琴版", "吉他版", "演奏版"]) {
        Some("器乐版")
    } else if has(&["加速版", "慢速版", "降速版"]) {
        Some("变速版")
    } else if has(&["版本 ", "清唱", "合唱", "独唱", "獨唱"])
        || (s.contains('版') && has(EDITION_SUFFIXES))
    {
        Some("其他版本")
    } else {
        None
    }
}

fn version_label(s: &str) -> bool {
    edition_kind(s).is_some()
}

// Strip suffixes only for the candidate index. Exact matching keeps the
// entire edition, including any venue, performer and year.
fn title_parts(title: &str) -> (&str, &str) {
    let mut base = title;
    // Limit repeated scans for malformed, heavily nested export values.
    for _ in 0..8 {
        let Some(prefix) = base
            .strip_suffix([')', ']', '】'])
            .and_then(|s| {
                s.rmatch_indices(['(', '[', '【'])
                    .take(4)
                    .find(|(i, _)| version_label(&s[*i..]))
                    .map(|(i, _)| s.split_at(i))
            })
            .or_else(|| {
                base.rmatch_indices('-')
                    .take(4)
                    .map(|(i, _)| base.split_at(i))
                    .find(|(_, suffix)| version_label(suffix))
            })
            .or_else(|| {
                [
                    " live at ",
                    " live in ",
                    " radio edit",
                    " extended mix",
                    " album version",
                ]
                .iter()
                .filter_map(|&tag| base.rfind(tag))
                .max()
                .map(|i| base.split_at(i))
            })
            .or_else(|| base.rsplit_once(' ').filter(|(_, s)| version_label(s)))
            .map(|(prefix, _)| prefix)
            .or_else(|| EDITION_SUFFIXES.iter().find_map(|s| base.strip_suffix(s)))
            .map(str::trim_end)
            .filter(|prefix| !prefix.is_empty())
        else {
            break;
        };
        base = prefix;
    }
    let label =
        title[base.len()..].trim_matches([' ', '-', '–', '—', '(', '[', '【', ')', ']', '】']);
    let edition = match label {
        "live" | "现场" | "现场版" | "現場版" | "live版" => "live",
        "remastered" | "重制版" | "重製版" => "remaster",
        "karaoke" | "伴奏" | "伴奏版" => "karaoke",
        "acoustic version" | "原声版" => "acoustic",
        "混音版" | "混音" => "remix",
        other => other,
    };
    (base, edition)
}

fn explicit_suffix(suffix: &str) -> bool {
    let suffix = suffix.trim_start();
    suffix.starts_with(['(', '-'])
        || suffix.starts_with("live in ")
        || suffix.starts_with("live at ")
        || matches!(suffix, "radio edit" | "extended mix" | "album version")
        || EDITION_SUFFIXES.contains(&suffix)
}

fn title_spelling(title: &str, base: &str) -> String {
    let suffix = title[base.len()..].trim_start();
    // Delimited labels such as " - Live" and "[Live]" carry the same
    // words. Never rewrite an ordinary trailing word such as "Long Live".
    if let Some(label) = suffix.strip_prefix('-').map(str::trim_start)
        && !label.starts_with('(')
    {
        return format!("{}({})", spelling(base), spelling(label));
    }
    if EDITION_SUFFIXES.contains(&suffix) {
        return format!("{}({suffix})", spelling(base));
    }
    spelling(title)
}

/// Numeric categories yield to a specific edition, not to unrelated title text.
pub fn has_edition_suffix(title: &str) -> bool {
    let title = normalize(title);
    let (base, edition) = title_parts(&title);
    !edition.is_empty() && explicit_suffix(&title[base.len()..])
}

fn singers(artist: &str) -> Vec<String> {
    let mut artist = normalize(artist);
    for delimiter in [
        " _ ",
        " feat. ",
        " feat ",
        " ft. ",
        " ft ",
        " featuring ",
        " × ",
    ] {
        if artist.contains(delimiter) {
            artist = artist.replace(delimiter, "/");
        }
    }
    let mut names: Vec<_> = artist
        .split(['/', '、', ';', ',', '&', '|'])
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(spelling)
        .collect();
    if names.iter().any(|s| {
        matches!(
            s.as_str(),
            "未知艺术家"
                | "未知歌手"
                | "未知艺人"
                | "未知"
                | "群星"
                | "unknown artist"
                | "unknown"
                | "various artists"
                | "<unknown>"
        )
    }) {
        return Vec::new();
    }
    names.sort_unstable();
    names
}

struct Recording {
    base: String,
    edition: String,
    title_edition: Option<&'static str>,
    title: String,
    artists: Vec<String>,
    album: String,
    album_edition: Option<&'static str>,
    duration: f32,
}

impl Recording {
    fn new(title: &str, artist: &str, album: &str, duration: f32) -> Self {
        let title = normalize(title);
        let (base, edition) = title_parts(&title);
        let compact: String = base.chars().filter(|c| c.is_alphanumeric()).collect();
        let edition = spelling(edition);
        let mut album = spelling(&normalize(album));
        if matches!(
            album.as_str(),
            "未知专辑" | "未知" | "unknown album" | "unknown" | "<unknown>"
        ) {
            album.clear();
        }
        Self {
            base: if compact.is_empty() {
                base.to_owned()
            } else {
                compact
            },
            title_edition: edition_kind(&edition),
            edition,
            title: title_spelling(&title, base),
            artists: singers(artist),
            album_edition: edition_kind(&album),
            album,
            duration,
        }
    }

    fn local(t: &Track) -> Self {
        Self::new(&t.title, &t.artist, &t.album, t.duration)
    }

    fn source(s: &QqSong) -> Self {
        Self::new(&s.title, &s.artist, &s.album, s.duration)
    }
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Agreement {
    Different,
    Unknown,
    Partial,
    Same,
}

#[derive(Clone, Copy)]
struct VersionConflict {
    album: bool,
    source: Option<&'static str>,
    local: Option<&'static str>,
}

impl VersionConflict {
    fn between(a: &Recording, b: &Recording) -> Option<Self> {
        if a.edition != b.edition {
            Some(Self {
                album: false,
                source: a.title_edition,
                local: b.title_edition,
            })
        } else if a.album != b.album && (a.album_edition.is_some() || b.album_edition.is_some()) {
            Some(Self {
                album: true,
                source: a.album_edition,
                local: b.album_edition,
            })
        } else {
            None
        }
    }

    fn reason(self) -> String {
        let field = if self.album {
            "专辑版本不同"
        } else {
            "版本不同"
        };
        match (self.source, self.local) {
            (Some("现场版"), Some("现场版")) => format!("{field}，请核对演出场次"),
            (Some(a), Some(b)) if a == b => format!("{field}，请核对{a}标记"),
            (source, local) => format!(
                "{field}（歌单{}，本地{}）",
                source.unwrap_or("未标注"),
                local.unwrap_or("未标注"),
            ),
        }
    }
}

#[derive(Clone, Copy)]
struct Evidence {
    title: Agreement,
    version_conflict: Option<VersionConflict>,
    artists: Agreement,
    album: Agreement,
    delta: Option<f32>,
}

const EXACT_SECONDS: f32 = 3.;
const REVIEW_SECONDS: f32 = 8.;

impl Evidence {
    fn compare(a: &Recording, b: &Recording) -> Self {
        use Agreement::*;
        let known_time = |t: f32| t.is_finite() && t > 0.;
        Self {
            title: if a.base.is_empty() || a.base != b.base {
                Different
            } else if a.title == b.title {
                Same
            } else {
                Partial
            },
            version_conflict: VersionConflict::between(a, b),
            artists: if a.artists.is_empty() || b.artists.is_empty() {
                Unknown
            } else if a.artists == b.artists {
                Same
            } else if a
                .artists
                .iter()
                .any(|name| b.artists.binary_search(name).is_ok())
            {
                Partial
            } else {
                Different
            },
            album: if a.album.is_empty() || b.album.is_empty() {
                Unknown
            } else if a.album == b.album {
                Same
            } else {
                Different
            },
            delta: (known_time(a.duration) && known_time(b.duration))
                .then(|| (a.duration - b.duration).abs()),
        }
    }

    fn kind(self) -> MatchKind {
        use Agreement::*;
        if self.title == Different
            || self.version_conflict.is_some()
            || self.artists == Different
            || self.delta.is_some_and(|d| d > REVIEW_SECONDS)
        {
            MatchKind::Missing
        } else if self.title == Same
            && self.artists == Same
            && self.album != Different
            && self.delta.is_none_or(|d| d <= EXACT_SECONDS)
        {
            MatchKind::Exact
        } else if self.artists == Same
            || (self.artists == Partial
                && (self.album == Same || self.delta.is_some_and(|d| d <= EXACT_SECONDS)))
        {
            MatchKind::Likely
        } else {
            MatchKind::Ambiguous
        }
    }

    // Retain the automatic preference for a known album, then a known time.
    // A closer duration orders suggestions without breaking a tie within three seconds.
    fn rank(self) -> (MatchKind, Agreement, bool, Agreement, Agreement, u8) {
        let timing = match self.delta {
            Some(d) if d <= EXACT_SECONDS => 3,
            Some(d) if d <= REVIEW_SECONDS => 2,
            None => 1,
            _ => 0,
        };
        (
            self.kind(),
            self.artists,
            self.version_conflict.is_none(),
            self.title,
            self.album,
            timing,
        )
    }

    fn reason(self) -> String {
        use Agreement::*;
        let artist = match self.artists {
            Same => "歌手相同",
            Partial => "歌手部分相同",
            Different => "歌手不同",
            Unknown => "歌手信息不全",
        };
        let mut reason = match (self.title, self.version_conflict) {
            (Different, _) => format!("歌名不同 · {artist}"),
            (_, Some(conflict)) => format!("{} · {artist}", conflict.reason()),
            (Same, None) if self.artists == Same => "歌名、歌手相同".to_owned(),
            (Same, None) => format!("歌名相同 · {artist}"),
            _ => format!("歌名写法不同 · {artist}"),
        };
        if let Some(d) = self.delta {
            if d < 0.05 {
                reason.push_str(" · 时长一致");
            } else if d.fract() == 0. {
                reason.push_str(&format!(" · 时长差 {d:.0} 秒"));
            } else {
                reason.push_str(&format!(" · 时长差 {d:.1} 秒"));
            }
        }
        match self.album {
            Same => reason.push_str(" · 专辑相同"),
            Different if self.version_conflict.is_none_or(|v| !v.album) => {
                reason.push_str(" · 专辑不同")
            }
            _ => (),
        }
        reason
    }
}

/// Explain even a manually searched track outside the suggested shortlist.
pub fn candidate_reason(song: &QqSong, track: &Track) -> String {
    Evidence::compare(&Recording::source(song), &Recording::local(track)).reason()
}

// Import and the interactive view share this decision. Import skips building
// display strings. A single title index limits comparisons to plausible recordings.
fn match_batch<T>(
    songs: &[QqSong],
    tracks: &[Track],
    emit: impl Fn(MatchKind, &[(usize, Evidence)]) -> T,
) -> Vec<T> {
    const LIMIT: usize = 6;
    if songs.is_empty() || tracks.is_empty() {
        return songs
            .iter()
            .map(|_| emit(MatchKind::Missing, &[]))
            .collect();
    }
    let local: Vec<_> = tracks.iter().map(Recording::local).collect();
    let mut index: HashMap<&str, Vec<usize>> = HashMap::new();
    for (i, track) in local.iter().enumerate() {
        if !track.base.is_empty() {
            index.entry(&track.base).or_default().push(i);
        }
    }
    let compare = |&(i, a): &(usize, Evidence), &(j, b): &(usize, Evidence)| {
        b.rank()
            .cmp(&a.rank())
            .then_with(|| {
                a.delta
                    .unwrap_or(f32::INFINITY)
                    .total_cmp(&b.delta.unwrap_or(f32::INFINITY))
            })
            .then_with(|| tracks[i].path.cmp(&tracks[j].path))
            .then(i.cmp(&j))
    };
    let mut ranked = Vec::new();
    songs
        .iter()
        .map(|song| {
            let source = Recording::source(song);
            let Some(ids) = index.get(source.base.as_str()) else {
                return emit(MatchKind::Missing, &[]);
            };
            ranked.clear();
            ranked.extend(
                ids.iter()
                    .map(|&i| (i, Evidence::compare(&source, &local[i]))),
            );
            if ranked.len() > LIMIT {
                ranked.select_nth_unstable_by(LIMIT, compare);
                ranked.truncate(LIMIT);
            }
            ranked.sort_unstable_by(compare);
            let first = ranked[0].1;
            let kind = if first.kind() != MatchKind::Missing
                && ranked
                    .get(1)
                    .is_some_and(|(_, second)| first.rank() == second.rank())
            {
                MatchKind::Ambiguous
            } else {
                first.kind()
            };
            emit(kind, &ranked)
        })
        .collect()
}

/// Return one result per source row, retaining duplicates and unresolved positions.
pub fn resolve(songs: &[QqSong], tracks: &[Track]) -> Vec<Option<usize>> {
    match_batch(songs, tracks, |kind, ranked| {
        (kind == MatchKind::Exact).then(|| ranked[0].0)
    })
}

pub fn match_rows(songs: &[QqSong], tracks: &[Track]) -> Vec<RowMatch> {
    match_batch(songs, tracks, |kind, ranked| {
        let candidates: Vec<_> = ranked
            .iter()
            .map(|&(track, evidence)| Candidate {
                track,
                reason: evidence.reason(),
            })
            .collect();
        let reason = match (kind, candidates.first()) {
            (_, None) => "本地没有找到同名歌曲".to_owned(),
            (MatchKind::Ambiguous, _)
                if ranked.len() > 1 && ranked[0].1.rank() == ranked[1].1.rank() =>
            {
                "多首候选信息相近，请核对本地文件".to_owned()
            }
            (_, Some(best)) => best.reason.clone(),
        };
        RowMatch {
            kind,
            track: (kind == MatchKind::Exact).then(|| ranked[0].0),
            reason,
            candidates,
        }
    })
}

fn parse_text(text: &str, ext: &str, mut name: String) -> Result<ParsedPlaylist, String> {
    let text = text.trim_start_matches('\u{feff}').trim();
    if text.contains('\0') {
        return Err("请使用可读的歌单文本或 JSON 文件".into());
    }
    let first = text.lines().next().unwrap_or_default();
    let (songs, partial) = if ext == "json" || text.starts_with(['{', '[']) {
        let root: Value =
            serde_json::from_str(text).map_err(|e| format!("JSON 格式有误，第 {} 行", e.line()))?;
        if portable::is_document(&root) {
            return portable::parse(root);
        }
        json_list(&root, &mut name)?
    } else if ext == "tsv" || first.contains('\t') {
        (table(text, b'\t')?, false)
    } else if ext == "csv" || (ext.is_empty() && csv_header(first)) {
        (table(text, b',')?, false)
    } else {
        if !text.contains(" - ") && !text.contains(" – ") {
            return Err("文本歌单请按每行“歌名 - 歌手”排列".into());
        }
        let songs = text
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty())
            .map(text_song)
            .collect();
        (songs, false)
    };
    if !songs.iter().any(|song| !song.title.is_empty()) {
        return Err("未识别到歌曲，请选择歌单 JSON、CSV、TSV 或每行“歌名 - 歌手”的文本".into());
    }
    Ok(ParsedPlaylist {
        name,
        songs,
        partial,
        paused_rows: vec![],
    })
}

fn local_playlist(
    ParsedPlaylist {
        name,
        songs,
        paused_rows,
        ..
    }: ParsedPlaylist,
    tracks: &[Track],
) -> (Playlist, Vec<QqSong>, usize) {
    let mut playlist = Playlist {
        name,
        paths: Vec::new(),
    };
    let mut seen = HashSet::new();
    let mut missing = 0;
    for (row, found) in resolve(&songs, tracks).into_iter().enumerate() {
        if paused_rows.binary_search(&row).is_ok() {
            missing += 1;
            continue;
        }
        match found {
            Some(i) if seen.insert(&tracks[i].path) => playlist.paths.push(tracks[i].path.clone()),
            Some(_) => (),
            None => missing += 1,
        }
    }
    (playlist, songs, missing)
}

/// Parse the bytes returned by a document picker without opening a file or URI.
/// The embedded playlist title wins over the supplied display name. A recognized
/// suffix takes precedence over MIME hints, which can be generic or absent.
pub fn parse_export_bytes(
    bytes: &[u8],
    display_name: Option<&str>,
    mime_type: Option<&str>,
) -> Result<ParsedPlaylist, String> {
    if bytes.len() > MAX_EXPORT_BYTES {
        return Err("歌单文件超过 32 MB".into());
    }
    let text = if let Some((encoding, prefix)) = Encoding::for_bom(bytes) {
        encoding.decode_without_bom_handling_and_without_replacement(&bytes[prefix..])
    } else if let Ok(text) = std::str::from_utf8(bytes) {
        Some(std::borrow::Cow::Borrowed(text))
    } else {
        GB18030.decode_without_bom_handling_and_without_replacement(bytes)
    }
    .ok_or("无法识别歌单文字编码，请使用 UTF-8 或 GBK")?;

    let filename = display_name
        .filter(|s| !s.contains("://"))
        .and_then(|s| s.rsplit(['/', '\\']).next())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("QQ 音乐歌单");
    let (stem, extension) = filename
        .rsplit_once('.')
        .filter(|(name, _)| !name.trim().is_empty())
        .unwrap_or((filename, ""));
    let extension = extension.to_ascii_lowercase();
    let ext = match extension.as_str() {
        "json" | "csv" | "tsv" | "txt" => extension.as_str(),
        _ => match mime_type
            .unwrap_or_default()
            .split(';')
            .next()
            .unwrap_or_default()
            .trim()
            .to_ascii_lowercase()
            .as_str()
        {
            "application/json" | "text/json" => "json",
            "text/csv" | "application/csv" => "csv",
            "text/tab-separated-values" | "text/tsv" => "tsv",
            _ => "",
        },
    };
    parse_text(&text, ext, stem.to_owned())
}

/// Desktop adapter. The byte parser is also usable with a document picker.
pub fn read_playlist(file: &Path) -> Result<ParsedPlaylist, String> {
    let mut bytes = Vec::new();
    File::open(file)
        .and_then(|f| f.take(MAX_EXPORT_BYTES as u64 + 1).read_to_end(&mut bytes))
        .map_err(|err| format!("无法读取歌单，{err}"))?;
    let display_name = file.file_name().and_then(|name| name.to_str());
    parse_export_bytes(&bytes, display_name, None)
}

/// Resolve a source list to a deduplicated local playlist.
pub fn import_export(
    file: &Path,
    tracks: &[Track],
) -> Result<(Playlist, Vec<QqSong>, usize), String> {
    Ok(local_playlist(read_playlist(file)?, tracks))
}

#[cfg(test)]
fn import_text(
    text: &str,
    ext: &str,
    name: String,
    tracks: &[Track],
) -> Result<(Playlist, Vec<QqSong>, usize), String> {
    parse_text(text, ext, name).map(|parsed| local_playlist(parsed, tracks))
}

#[cfg(test)]
fn match_text(
    text: &str,
    ext: &str,
    name: String,
    tracks: &[Track],
) -> Result<(Playlist, usize), String> {
    import_text(text, ext, name, tracks).map(|(p, _, missing)| (p, missing))
}

#[cfg(test)]
pub fn match_export(file: &Path, tracks: &[Track]) -> Result<(Playlist, usize), String> {
    import_export(file, tracks).map(|(p, _, missing)| (p, missing))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn track(path: &str, title: &str, artist: &str, album: &str) -> Track {
        Track {
            path: path.into(),
            title: title.into(),
            artist: artist.into(),
            album: album.into(),
            duration: 200.,
            ..Track::default()
        }
    }

    fn song(title: &str, artist: &str, album: &str) -> QqSong {
        QqSong {
            title: title.into(),
            artist: artist.into(),
            album: album.into(),
            duration: 200.,
            ..Default::default()
        }
    }

    #[test]
    fn picker_bytes_recognize_quoted_csv_headers_without_an_extension() {
        let text = "\u{feff}\"歌曲名称\",\"歌手名\",时长\r\n\"测试, 甲\",乙,03:20\r\n";
        for (file, mime, expected) in [
            (None, None, "QQ 音乐歌单"),
            (Some("午后"), Some("text/plain"), "午后"),
            (Some("通勤"), Some("TEXT/CSV; charset=UTF-8"), "通勤"),
            (Some("收藏.周一.CSV"), Some("application/json"), "收藏.周一"),
            (
                Some("content://provider/private-id"),
                Some("application/octet-stream"),
                "QQ 音乐歌单",
            ),
        ] {
            let imported = parse_export_bytes(text.as_bytes(), file, mime).unwrap();
            assert_eq!(imported.name, expected);
            assert_eq!(imported.songs, [song("测试, 甲", "乙", "")]);
        }
        let plain = "A, B - 甲\n3.14 - 乙";
        for (file, mime) in [(None, None), (Some("原文.txt"), Some("text/csv"))] {
            let imported = parse_export_bytes(plain.as_bytes(), file, mime).unwrap();
            assert_eq!(imported.songs[0].title, "A, B");
            assert_eq!(imported.songs[1].title, "3.14");
        }
        let bad_table = "歌名,编号\nA - B,12";
        let err = parse_export_bytes(bad_table.as_bytes(), None, Some("text/csv")).unwrap_err();
        assert!(err.contains("歌手列"));
    }

    #[test]
    fn picker_bytes_decode_utf16_boms_and_gbk_before_detecting_the_table() {
        let text = "歌名\t歌手\t专辑\t版本\n曲\t甲\t乙\t3";
        let mut le = vec![0xff, 0xfe];
        le.extend(text.encode_utf16().flat_map(u16::to_le_bytes));
        let mut be = vec![0xfe, 0xff];
        be.extend(text.encode_utf16().flat_map(u16::to_be_bytes));
        let gbk = GB18030.encode(text).0;
        for bytes in [le.as_slice(), be.as_slice(), gbk.as_ref()] {
            let imported = parse_export_bytes(bytes, Some("本地导出"), None).unwrap();
            assert_eq!(imported.songs[0].title, "曲 (Live)");
            assert_eq!(imported.songs[0].artist, "甲");
            assert_eq!(imported.songs[0].album, "乙");
        }
        for bad in [&[0xff_u8, 0xfe, 0x41][..], &[0x81], b"A\0 - B", b""] {
            assert!(parse_export_bytes(bad, None, None).is_err());
        }
    }

    #[test]
    fn picker_bytes_preserve_source_rows_before_local_matching() {
        let json = r#"{"dirinfo":{"title":"歌单内标题"},"songlist":[
            {"title":"曲","singer":"甲","version":3,"mid":"A1"},
            {"title":"未收录","singer":"乙","mid":"B2"},
            {"title":"曲","singer":"甲","version":3,"mid":"A1"}
        ]}"#;
        let parsed = parse_export_bytes(json.as_bytes(), Some("另一个名字"), None).unwrap();
        assert_eq!(parsed.name, "歌单内标题");
        assert_eq!(parsed.songs.len(), 3);
        assert_eq!(parsed.songs[0], parsed.songs[2]);
        assert_eq!(parsed.songs[1].mid, "B2");
        let restored: ParsedPlaylist =
            serde_json::from_value(serde_json::to_value(&parsed).unwrap()).unwrap();
        assert_eq!(restored, parsed);
        let tracks = [track("local.flac", "曲 (Live)", "甲", "")];
        let (playlist, rows, missing) = local_playlist(parsed, &tracks);
        assert_eq!(playlist.paths, [Path::new("local.flac")]);
        assert_eq!(missing, 1);
        assert_eq!(resolve(&rows, &tracks), [Some(0), None, Some(0)]);
        assert!(parse_export_bytes(b"{bad - json", None, None).is_err());
        assert!(parse_export_bytes(b"A - B", Some("broken.json"), None).is_err());
    }

    #[test]
    fn catalog_pages_compare_the_total_to_returned_rows_including_duplicates() {
        let mut page = serde_json::json!({
            "playlist": {"title": "午后", "id": 17, "dirid": 4, "song_count": 99},
            "songs": [
                {"name": "甲", "mid": "A1", "singers": ["一", "二"], "duration_ms": 123456},
                {"name": "乙", "mid": "", "id": 23, "media_mid": "Other", "singers": []},
                {"name": "甲", "mid": "A1", "singers": ["一", "二"], "duration_ms": 123456}
            ]
        });
        for total in [0, 2, 3, 99, u64::MAX] {
            page["playlist"]["song_count"] = total.into();
            let parsed =
                parse_export_bytes(page.to_string().as_bytes(), Some("导出.json"), None).unwrap();
            assert_eq!(parsed.name, "午后");
            assert_eq!(parsed.partial, total > 3);
            assert_eq!(parsed.songs.len(), 3);
            assert_eq!(parsed.songs[0], parsed.songs[2]);
            assert_eq!(parsed.songs[0].mid, "A1");
            assert_eq!(parsed.songs[0].artist, "一 / 二");
            assert_eq!(parsed.songs[0].duration, 123.456);
            assert_eq!(parsed.songs[1].title, "乙");
            assert!(parsed.songs[1].mid.is_empty());
            let list = parsed.into_list();
            assert_eq!(list.partial, total > 3);
            assert!(list.source_id.is_none());
        }
    }

    #[test]
    fn catalog_single_song_and_search_array_share_the_same_metadata() {
        let row = serde_json::json!({
            "name": "独奏", "album": "选集", "singers": ["甲"], "singer_ids": [11],
            "duration_ms": 13500, "id": 12, "mid": "S12", "media_mid": "Other"
        });
        let read =
            |doc: &Value| parse_export_bytes(doc.to_string().as_bytes(), Some("曲目.json"), None);
        let single = read(&row).unwrap();
        assert_eq!(single.name, "曲目");
        assert!(!single.partial);
        assert_eq!(single.songs.len(), 1);
        assert_eq!(single.songs[0].title, "独奏");
        assert_eq!(single.songs[0].album, "选集");
        assert_eq!(single.songs[0].artist, "甲");
        assert_eq!(single.songs[0].duration, 13.5);
        assert_eq!(single.songs[0].mid, "S12");
        assert_eq!(read(&serde_json::json!([row])).unwrap(), single);
        for bad in [
            serde_json::json!({"name": "只有名称"}),
            serde_json::json!({"name": "甲", "singers": [1], "mid": "A", "duration_ms": 1}),
            serde_json::json!({"name": "甲", "singers": [], "mid": 1, "duration_ms": 1}),
            serde_json::json!({"name": "甲", "singers": [], "mid": "A", "duration_ms": -1}),
        ] {
            assert!(read(&bad).is_err());
        }
    }

    #[test]
    fn catalog_playlist_summaries_are_never_songs() {
        let header = serde_json::json!({"title": "摘要", "id": 42, "dirid": 1, "song_count": 2});
        for doc in [
            serde_json::json!([header]),
            serde_json::json!([header, header]),
            serde_json::json!({"playlist": header, "songs": []}),
            header,
        ] {
            assert!(parse_export_bytes(doc.to_string().as_bytes(), None, None).is_err());
        }
    }

    #[test]
    fn picker_bytes_accept_the_size_limit_and_reject_one_extra_byte() {
        let mut bytes = vec![b' '; MAX_EXPORT_BYTES + 1];
        bytes[..5].copy_from_slice(b"A - B");
        let exact = parse_export_bytes(&bytes[..MAX_EXPORT_BYTES], None, None).unwrap();
        assert_eq!(exact.songs[0].title, "A");
        assert_eq!(
            parse_export_bytes(&bytes, None, None).unwrap_err(),
            "歌单文件超过 32 MB"
        );
    }

    #[test]
    fn keeps_full_titles_and_independent_edition_columns() {
        assert_eq!(display_title("Alive", None, Some("(Live)")), "Alive (Live)");
        assert_eq!(
            display_title("Long Live", None, Some("Live")),
            "Long Live (Live)"
        );
        assert_eq!(
            display_title("曲", Some("曲 - Live"), Some("Live")),
            "曲 - Live"
        );
        assert_eq!(display_title("曲", Some("曲现场版"), None), "曲现场版");
        assert_eq!(
            display_title("曲", None, Some("Live (Tokyo)")),
            "曲 (Live (Tokyo))"
        );
        assert_eq!(display_title("", None, Some("Live")), "");
        let csv = "歌名,歌手,版本\n曲,甲,【伴奏】\n曲,甲,\n曲（Live）,甲,Live";
        let tracks = [track("studio.wav", "曲", "甲", "")];
        let (_, songs, missing) = import_text(csv, "csv", String::new(), &tracks).unwrap();
        assert_eq!(songs[0].title, "曲 (伴奏)");
        assert_eq!(songs[2].title, "曲（Live）");
        assert_eq!(missing, 2);
        assert_eq!(resolve(&songs, &tracks), [None, Some(0), None]);
    }

    #[test]
    fn generic_arrays_nested_rows_and_csv_respect_numeric_editions() {
        let json = r#"[
            {"name":"曲","singer":"甲","version":3},
            {"track":{"songInfo":{"songName":"曲","singerName":"甲","version":"52"}}},
            {"title":"曲","name":"曲","trackName":"曲（伴奏）","singer":"甲","version":3},
            {"title":"曲","name":"曲 Live","singer":"甲","versionName":"Live"},
            {"title":"曲","singer":"甲","version":71},
            {"title":"曲","singer":"甲","version":0}
        ]"#;
        let tracks = [track("studio", "曲", "甲", "")];
        let (_, songs, missing) = import_text(json, "json", String::new(), &tracks).unwrap();
        let names: Vec<_> = songs.iter().map(|s| s.title.as_str()).collect();
        assert_eq!(
            names,
            [
                "曲 (Live)",
                "曲 (女声版)",
                "曲（伴奏）",
                "曲 Live",
                "曲 (版本 71)",
                "曲"
            ]
        );
        assert_eq!(missing, 5);
        assert_eq!(
            resolve(&songs, &tracks),
            [None, None, None, None, None, Some(0)]
        );
        let csv = "title,artist,version,versionName\n曲,甲,3,\n曲,甲,3,伴奏\n曲,甲,0,";
        let (_, songs, missing) = import_text(csv, "csv", String::new(), &tracks).unwrap();
        assert_eq!(songs[0].title, "曲 (Live)");
        assert_eq!(songs[1].title, "曲 (伴奏)");
        assert_eq!(missing, 2);
    }

    #[test]
    fn no_pair_of_different_editions_is_auto_linked() {
        let editions = [
            "曲",
            "曲 (Live)",
            "曲 (2020 Remaster)",
            "曲 (2024 Remaster)",
            "曲 (Acoustic)",
            "曲 (Karaoke)",
            "曲 (A Remix)",
            "曲 (B Remix)",
            "曲【现场版】",
            "曲 - Live at Hall",
            "曲 (Live (Tokyo))",
            "曲伴奏版",
            "曲重制版",
        ];
        for &wanted in &editions {
            let source = [song(wanted, "甲", "专辑")];
            for &found in &editions {
                let tracks = [track("candidate", found, "甲", "专辑")];
                let one = match_rows(&source, &tracks).remove(0);
                let expected = (wanted == found).then_some(0);
                assert_eq!(one.track, expected, "{wanted} vs {found}");
                assert_eq!(one.candidates.len(), 1, "{wanted} vs {found}");
                assert_eq!(resolve(&source, &tracks), [expected]);
                assert_eq!(
                    one.candidates[0].reason,
                    candidate_reason(&source[0], &tracks[0])
                );
            }
        }
        let source = [song("曲", "甲", "")];
        for album in [
            "现场",
            "音乐会 (Live)",
            "2025 Remastered",
            "不插电版",
            "舞曲 Remix",
        ] {
            let tracks = [track("alt", "曲", "甲", album)];
            let row = match_rows(&source, &tracks).remove(0);
            assert_eq!(row.kind, MatchKind::Missing);
            assert!(row.reason.contains("版本不同"));
            assert_eq!(row.track, None);
        }
    }

    #[test]
    fn duration_thresholds_change_confidence_but_only_exact_auto_matches() {
        use MatchKind::*;
        let source = [song("曲", "甲", "专辑")];
        for (duration, kind) in [
            (197., Exact),
            (203., Exact),
            (203.1, Likely),
            (208., Likely),
            (208.1, Missing),
        ] {
            let mut candidate = track("candidate", "曲", "甲", "专辑");
            candidate.duration = duration;
            let rows = match_rows(&source, &[candidate]);
            assert_eq!(rows[0].kind, kind);
            assert_eq!(rows[0].track, (kind == Exact).then_some(0));
            assert!(rows[0].reason.contains("时长差"));
        }
        let other = track("candidate", "另一首", "乙", "另一张");
        let reason = candidate_reason(&source[0], &other);
        assert!(
            reason.contains("歌名不同")
                && reason.contains("歌手不同")
                && reason.contains("专辑不同")
        );
        let rows = match_rows(&source, &[other]);
        assert!(rows[0].candidates.is_empty());
        assert_eq!(rows[0].kind, Missing);
        assert!(!rows[0].reason.is_empty());
    }

    #[test]
    fn exact_credits_and_album_outrank_incomplete_or_conflicting_metadata() {
        let wanted = song("曲", "甲 / 乙", "首发");
        let sources = [wanted.clone(), song("缺席", "甲", ""), wanted];
        let mut local = [
            track("wrong", "曲", "丙", "首发"),
            track("incomplete", "曲", "甲", "首发"),
            track("anthology", "曲", "乙、甲", "精选"),
            track("untagged", "曲", "乙、甲", "未知专辑"),
            track("no-time", "曲", "乙、甲", "首发"),
            track("complete", "曲", "乙、甲", "首发"),
        ];
        local[4].duration = 0.;
        local[5].duration = 202.;
        let rows = match_rows(&sources, &local);
        let ids: Vec<_> = rows[0]
            .candidates
            .iter()
            .map(|candidate| candidate.track)
            .collect();
        assert_eq!(ids, [5, 4, 3, 2, 1, 0]);
        assert_eq!(rows[0].track, Some(5));
        assert_eq!(rows[0].track, rows[2].track);
        assert!(rows[1].candidates.is_empty());
        assert!(rows[0].candidates[3].reason.contains("专辑不同"));
        assert!(rows[0].candidates[4].reason.contains("歌手部分相同"));
        assert_eq!(resolve(&sources, &local[..5]), [Some(4), None, Some(4)]);
        assert_eq!(resolve(&sources, &[]), [None; 3]);
    }

    #[test]
    fn shortlist_is_bounded_stable_and_never_breaks_an_automatic_tie() {
        let source = [song("曲", "甲", "专辑")];
        let mut tracks: Vec<_> = (0..10)
            .map(|i| {
                let mut t = track(&format!("{i}.wav"), "曲", "甲", "专辑");
                t.duration += ((9 - i) / 2) as f32;
                t
            })
            .collect();
        for _ in 0..2 {
            let row = match_rows(&source, &tracks).remove(0);
            assert_eq!(row.kind, MatchKind::Ambiguous);
            assert_eq!(row.track, None);
            assert!(row.reason.contains("多首"));
            let paths: Vec<_> = row
                .candidates
                .iter()
                .map(|c| tracks[c.track].path.to_str().unwrap())
                .collect();
            assert_eq!(
                paths,
                ["8.wav", "9.wav", "6.wav", "7.wav", "4.wav", "5.wav"]
            );
            tracks.reverse();
        }
    }

    #[test]
    fn synthetic_playlist_100_rows_including_20_difficult_pairs() {
        use MatchKind::*;
        let mut sources = Vec::new();
        let mut local = Vec::new();
        let mut expected = Vec::new();
        for i in 0..80 {
            let title = format!("常规曲目 {i}");
            let album = format!("录音室专辑 {}", i / 10);
            let mut row = song(&title, "乙 / 甲", &album);
            row.duration = 180. + i as f32;
            let mut file = track(&format!("routine-{i}.flac"), &title, "甲、乙", &album);
            file.duration = row.duration + (i % 3) as f32;
            expected.push((Exact, Some(file.path.clone())));
            sources.push(row);
            local.push(file);
        }

        // Each case gets two competing files. Alternate which one appears first.
        // A pair consists of source metadata, the preferred candidate and a distractor.
        let standard = ("", "甲", "原专辑", 200.);
        let live = (" (Live)", "甲", "原专辑", 200.);
        let acoustic = (" (Acoustic)", "甲", "原专辑", 200.);
        let karaoke = (" (伴奏)", "甲", "原专辑", 200.);
        let master = (" (2024 Remaster)", "甲", "原专辑", 200.);
        let remix = (" (Night Remix)", "甲", "原专辑", 200.);
        let other = ("", "乙", "原专辑", 200.);
        let anthology = ("", "甲", "精选集", 200.);
        let duet = ("", "甲 / 乙", "原专辑", 200.);
        let long = ("", "甲", "原专辑", 230.);
        let cases = [
            (Exact, standard, standard, live),
            (
                Exact,
                ("（ＬＩＶＥ）", "甲", "原专辑", 200.),
                live,
                standard,
            ),
            (
                Exact,
                master,
                master,
                (" (2019 Remaster)", "甲", "原专辑", 200.),
            ),
            (Exact, acoustic, acoustic, standard),
            (Exact, karaoke, karaoke, acoustic),
            (Exact, remix, remix, (" (Day Remix)", "甲", "原专辑", 200.)),
            (Exact, standard, standard, other),
            (Exact, standard, standard, anthology),
            (Exact, standard, ("", "甲", "原专辑", 198.), long),
            (Exact, duet, ("", "乙 ＆ 甲", "原专辑", 200.), standard),
            (Likely, standard, anthology, long),
            (Likely, standard, ("", "甲", "原专辑", 204.), live),
            (Likely, duet, standard, ("", "丙", "原专辑", 200.)),
            (Likely, live, ("【现场版】", "甲", "原专辑", 200.), standard),
            (Ambiguous, standard, standard, standard),
            (Ambiguous, ("", "甲", "", 200.), standard, anthology),
            (
                Ambiguous,
                ("", "未知艺术家", "原专辑", 200.),
                standard,
                other,
            ),
            (Missing, live, standard, remix),
            (
                Missing,
                ("", "甲", "2023 重制版", 200.),
                standard,
                anthology,
            ),
            (Missing, standard, long, other),
        ];
        assert_eq!(cases.len(), 20);
        for (i, (kind, (suffix, artist, album, duration), preferred, alternative)) in
            cases.into_iter().enumerate()
        {
            let base = format!("难例 {i}");
            let mut source = song(&format!("{base}{suffix}"), artist, album);
            source.duration = duration;
            sources.push(source);
            let mut pair = Vec::new();
            for (j, (label, name, record, time)) in [preferred, alternative].into_iter().enumerate()
            {
                let mut file = track(
                    &format!("pair-{i}-{j}.flac"),
                    &format!("{base}{label}"),
                    name,
                    record,
                );
                file.duration = time;
                pair.push(file);
            }
            expected.push((
                kind,
                matches!(kind, Exact | Likely).then(|| pair[0].path.clone()),
            ));
            if i % 2 == 0 {
                pair.reverse();
            }
            local.extend(pair);
        }
        assert_eq!(sources.len(), 100);
        assert_eq!(local.len(), 120);
        let rows = match_rows(&sources, &local);
        let automatic = resolve(&sources, &local);
        assert_eq!(rows.len(), 100);
        assert_eq!(automatic.len(), rows.len());
        let mut correct = 0;
        for (i, (row, (kind, path))) in rows.iter().zip(expected).enumerate() {
            assert_eq!(row.kind, kind, "row {i}: {row:?}");
            assert_eq!(row.track, automatic[i], "row {i}");
            assert!(!row.reason.is_empty());
            assert_eq!(row.track.is_some(), kind == Exact);
            if let Some(wanted) = path {
                assert_eq!(local[row.candidates[0].track].path, wanted, "row {i}");
                if let Some(id) = row.track {
                    assert_eq!(local[id].path, wanted, "row {i}");
                    correct += 1;
                }
            }
        }
        let matched = automatic.iter().flatten().count();
        assert_eq!((correct, matched), (90, 90));
        println!(
            "Synthetic QQ playlist, 20 hard pairs: {correct}/{matched} correct automatic links, {matched}/100 rows covered; 4 likely, 3 ambiguous, 3 missing."
        );
    }

    #[test]
    fn typographic_variants_match_without_erasing_words_or_version_details() {
        let name = display_title("风・声", Some("风 · 声 (Live in Tokyo)"), Some("Live"));
        assert_eq!(name, "风 · 声 (Live in Tokyo)");
        assert_eq!(display_title("风", Some("春风 (Live)"), None), "风");
        assert!(has_edition_suffix("风 Live in Tokyo"));
        assert!(!has_edition_suffix("Long Live"));
        let source = [song("海 风（ Live ）", "甲 feat. 乙", "“蓝 · 天”")];
        let files = [
            track("studio", "海风", "甲 / 乙", "\"蓝·天\""),
            track("different", "海风 (Live in Osaka)", "甲 / 乙", "\"蓝·天\""),
            track("concert", "海风 — ＬＩＶＥ", "乙、甲", "\"蓝・天\""),
        ];
        assert_eq!(resolve(&source, &files), [Some(2)]);
        assert_eq!(match_rows(&source, &files)[0].track, Some(2));
        for (a, b) in [
            ("Don’t Go", "Don't Go"),
            ("北\u{200b}风 [Acoustic]", "北风（acoustic）"),
            ("雨！", "雨 !"),
            ("纸船伴奏版", "纸船 (伴奏版)"),
        ] {
            assert_eq!(
                resolve(&[song(a, "甲", "")], &[track("file", b, "甲", "")]),
                [Some(0)],
                "{a} vs {b}"
            );
        }
        for (a, b) in [
            ("No Where", "Nowhere"),
            ("Part 1", "Part 2"),
            ("3.14", "314"),
            ("A+B", "AB"),
            ("Long Live", "Long (Live)"),
            ("Alive", "A Live"),
            ("Daylight (Cover by A)", "Daylight (Cover by B)"),
        ] {
            assert_eq!(
                resolve(&[song(a, "甲", "")], &[track("file", b, "甲", "")]),
                [None],
                "{a} vs {b}"
            );
        }
    }

    #[test]
    fn a_version_only_in_the_album_blocks_automatic_playback() {
        let source = [song("星辰", "甲", "")];
        for album in [
            "海边音乐会",
            "光年巡演",
            "冬季演唱會",
            "小剧场专场",
            "翻唱作品集",
            "纯音乐",
            "人声伴奏",
            "混剪",
            "電台剪輯",
            "重录",
            "1998 Re-recorded",
            "Radio Edit",
            "Extended Mix",
            "Cover Sessions",
            "Slowed + Reverb",
        ] {
            let file = track("version", "星辰", "甲", album);
            let row = match_rows(&source, std::slice::from_ref(&file)).remove(0);
            assert_eq!(row.kind, MatchKind::Missing, "{album}");
            assert!(row.reason.contains("专辑版本不同"), "{}", row.reason);
            assert_eq!(row.reason, candidate_reason(&source[0], &file));
            assert_eq!(resolve(&source, &[file]), [None]);
        }
        // Do not mistake a word containing an edition token for the token.
        for album in ["Alive", "Discovery", "Remixology", "Edition"] {
            assert_eq!(
                resolve(&source, &[track("normal", "星辰", "甲", album)]),
                [Some(0)]
            );
        }
    }

    #[test]
    fn a_shared_version_category_cannot_hide_a_different_venue_year_or_mix() {
        for (source, file) in [
            ("风 (Live at Hall A)", "风 (Live at Hall B)"),
            ("风 - Live - 北京站", "风 - Live - 上海站"),
            ("风 (Live (台北))", "风 (Live (广州))"),
            ("风 Live in Tokyo", "风 Live in Osaka"),
            ("风 (2024 Remastered)", "风 (2021 Remastered)"),
            ("风 (Radio Edit)", "风 (Extended Edit)"),
            ("风 (夏夜 Remix)", "风 (冬夜 Remix)"),
            ("风 (翻唱 甲)", "风 (翻唱 乙)"),
            ("风 (伴奏)", "风 (纯音乐)"),
        ] {
            let wanted = [song(source, "歌手", "首发")];
            let local = [track("alternative", file, "歌手", "首发")];
            let row = match_rows(&wanted, &local).remove(0);
            assert_eq!(row.kind, MatchKind::Missing, "{source} vs {file}");
            assert_eq!(row.candidates.len(), 1, "{source} vs {file}");
            assert!(row.reason.contains("版本不同"), "{}", row.reason);
            if source.contains("Live") {
                assert!(row.reason.contains("场次"), "{}", row.reason);
            }
            assert_eq!(resolve(&wanted, &local), [None]);
        }
        assert_eq!(
            display_title("风 (Live at Hall A)", None, Some("Live")),
            "风 (Live at Hall A)"
        );
        assert_eq!(
            display_title("风 (春夜 Remix)", None, Some("Remix")),
            "风 (春夜 Remix)"
        );
        assert_eq!(
            display_title("风 (2024 Remaster)", None, Some("2025 Remaster")),
            "风 (2024 Remaster) (2025 Remaster)"
        );
    }

    #[test]
    fn time_units_and_missing_credits_have_distinct_evidence() {
        for text in ["０３：２０", "200 秒", "200s", "200000 ms", "200000 毫秒"] {
            assert_eq!(duration(text, false), 200., "{text}");
        }
        for text in ["-1", "01:60", "NaN", "Inf", "错误"] {
            assert_eq!(duration(text, false), 0., "{text}");
        }
        let local = [track("album", "星辰", "甲 / 乙", "唱片")];
        let rows = match_rows(
            &[
                song("星辰", "乙 featuring 甲", "唱片"),
                song("星辰", "甲", "唱片"),
                song("星辰", "甲 / 未知艺人", "唱片"),
                song("星辰", "丙", "唱片"),
            ],
            &local,
        );
        assert_eq!(rows[0].track, Some(0));
        assert!(rows[1].reason.contains("歌手部分相同"));
        assert!(rows[2].reason.contains("歌手信息不全"));
        assert!(rows[3].reason.contains("歌手不同"));
        assert!(rows[1..].iter().all(|row| row.track.is_none()));
    }

    #[test]
    fn repeated_rows_keep_their_positions_even_when_two_spellings_tie() {
        let pattern = [
            song("甲", "甲", ""),
            song("乙", "乙", ""),
            song("甲 (Live)", "甲", ""),
        ];
        let source: Vec<_> = pattern.iter().cycle().take(3000).cloned().collect();
        let files = [
            track("studio", "甲", "甲", ""),
            track("live-1", "甲 (Live)", "甲", ""),
            track("live-2", "甲 — LIVE", "甲", ""),
        ];
        let rows = match_rows(&source, &files);
        let ids = resolve(&source, &files);
        assert_eq!(rows.len(), source.len());
        assert_eq!(ids.len(), source.len());
        for (i, row) in rows.iter().enumerate() {
            assert_eq!(
                row.kind,
                [MatchKind::Exact, MatchKind::Missing, MatchKind::Ambiguous][i % 3]
            );
            assert_eq!(row.track, (i % 3 == 0).then_some(0));
            assert_eq!(row.track, ids[i]);
        }
    }

    #[test]
    fn reads_qq_cdlist_and_keeps_export_order() {
        let tracks = [
            track("solo.wav", "歌曲甲", "甲", "专辑一"),
            track("pair.wav", "歌曲乙", "乙 / 甲", "专辑二"),
        ];
        let json = r#"{"cdlist":[{"dissname":"测试列表","songlist":[
            {"songname":"歌曲乙","singer":[{"name":"甲"},{"name":"乙"}],"albumname":"专辑二","interval":199},
            {"songname":"歌曲甲","singer":[{"name":"甲"}]},
            {"songname":"歌曲甲","singer":[{"name":"甲"}]},
            {"songname":"歌曲乙","singer":[{"name":"乙"}]},
            {"songname":"歌曲甲","singer":[{"name":"甲"}],"interval":120}
        ]}]}"#;
        let (p, missing) = match_text(json, "json", String::new(), &tracks).unwrap();
        assert_eq!(p.name, "测试列表");
        assert_eq!(p.paths, [Path::new("pair.wav"), Path::new("solo.wav")]);
        assert_eq!(missing, 2);
    }

    #[test]
    fn reads_qq_dirinfo_and_rejects_ambiguous_versions() {
        let tracks = [
            track("v1.wav", "样本 (Live)", "A", "甲"),
            track("v2.wav", "样本 (Live)", "A", "乙"),
        ];
        let json = r#"{"req_0":{"data":{"dirinfo":{"title":"现场"},"songlist":[
            {"track":{"title":"样本 （Live）","singer":[{"name":"a"}],"album":{"name":"乙"}}},
            {"track":{"name":"样本 (Live)","singer":[{"name":"A"}]}},
            {"track":{"name":"样本 (Live)","singer":[{"name":"B"}]}},
            {"track":{"name":"样本 (Live)"}},
            {"track":{"name":"样本","singer":[{"name":"A"}]}}
        ]}}}"#;
        let (p, missing) = match_text(json, "json", String::new(), &tracks).unwrap();
        assert_eq!(p.name, "现场");
        assert_eq!(p.paths, [Path::new("v2.wav")]);
        assert_eq!(missing, 4);
    }

    #[test]
    fn gbk_csv_quoted_fields_and_tsv() {
        let tracks = [track("one.wav", "测试, 甲", "歌手乙", "专辑")];
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("checks");
        std::fs::create_dir_all(&root).unwrap();
        let file = root.join(format!(
            "luma-qq-{}-{}.CSV",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let csv = "序号,歌手名,歌曲名称,时长\r\n1,歌手乙,\"测试, 甲\",03:20\r\n";
        std::fs::write(&file, GB18030.encode(csv).0.as_ref()).unwrap();
        let result = match_export(&file, &tracks);
        std::fs::remove_file(file).unwrap();
        let (p, missing) = result.unwrap();
        assert_eq!(p.paths, [Path::new("one.wav")]);
        assert_eq!(missing, 0);
        let tsv = "\u{feff}title\tartist\talbum\n测试, 甲\t歌手乙\t专辑";
        let (p, _) = match_text(tsv, "tsv", String::new(), &tracks).unwrap();
        assert_eq!(p.paths, [Path::new("one.wav")]);
    }

    #[test]
    fn plain_text_matches_title_and_performer_only() {
        let tracks = [track("one.wav", "测试", "甲", "专辑")];
        let (p, missing) =
            match_text("1. 测试 - 甲\r\n测试 - 乙", "txt", "文本".into(), &tracks).unwrap();
        assert_eq!(p.name, "文本");
        assert_eq!(p.paths, [Path::new("one.wav")]);
        assert_eq!(missing, 1);
        assert!(match_text("歌名\n测试", "csv", String::new(), &tracks).is_err());
        assert!(match_text("{}", "json", String::new(), &tracks).is_err());
    }

    #[test]
    fn imported_playlist_json_preserves_unmatched_and_duplicate_entries() {
        let json = r#"{"dissName":"列表","trackList":[
            {"songMid":"MID","songName":"标题","singerName":"歌手","songH5Url":"https://y.qq.com/n/ryqq/songDetail/MID"},
            {"songMid":"XYZ123","songName":"另一首","singerName":"乙","albumName":"专辑二","durationMs":12345},
            {"songMid":"MID","songName":"标题","singerName":"歌手"}
        ]}"#;
        let tracks = [track("one.flac", "标题", "歌手", "专辑一")];
        let (p, songs, missing) = import_text(json, "json", String::new(), &tracks).unwrap();
        assert_eq!(p.name, "列表");
        assert_eq!(p.paths, [Path::new("one.flac")]);
        assert_eq!(missing, 1);
        assert_eq!(songs.len(), 3);
        assert_eq!(songs[0].mid, "MID");
        assert_eq!(songs[1].title, "另一首");
        assert_eq!(songs[1].artist, "乙");
        assert_eq!(songs[1].album, "专辑二");
        assert_eq!(songs[1].mid, "XYZ123");
        assert_eq!(songs[1].duration, 12.345);
        assert_eq!(songs[2].mid, "MID");
        assert_eq!(resolve(&songs, &tracks), [Some(0), None, Some(0)]);
        let mut other = track("two.flac", "另一首", "乙", "专辑二");
        other.duration = 12.345;
        let later = [other, tracks[0].clone()];
        assert_eq!(resolve(&songs, &later), [Some(1), Some(0), Some(1)]);
    }

    #[test]
    fn nested_song_and_search_exports_remain_available_without_a_local_library() {
        for field_name in ["songs", "songlist"] {
            let mut json = serde_json::json!({"result":{"data":{}}});
            json["result"]["data"][field_name] = serde_json::json!([
                {"songMid":"../bad", "songName":"甲", "singerName":"测试"},
                {"track":{"songInfo":{"trackName":"乙", "mid":"abc2",
                    "singerList":[{"singerName":"甲"},{"name":"乙"}], "album":{"title":"测试专辑"}}}},
                {"songName":"丙", "songMid":"A?B", "songId":23}
            ]);
            let (p, songs, count) =
                import_text(&json.to_string(), "json", "导出".into(), &[]).unwrap();
            assert!(p.paths.is_empty());
            assert_eq!(count, 3);
            assert_eq!(songs.len(), 3);
            assert_eq!(songs[0].title, "甲");
            assert!(songs[0].mid.is_empty() && songs[2].mid.is_empty());
            assert_eq!(songs[1].mid, "abc2");
            assert_eq!(songs[1].artist, "甲 / 乙");
            assert_eq!(songs[1].album, "测试专辑");
        }
        assert!(checked_mid(&"x".repeat(65)).is_empty());
        assert!(checked_mid("甲123").is_empty());
        assert_eq!(
            song_mid(None, Some("https://y.qq.com/n/ryqq/songDetail/Ab1?x=2")),
            "Ab1"
        );
        assert!(song_mid(None, Some("https://y.qq.com/n/ryqq/albumDetail/Ab1")).is_empty());
        assert!(
            song_mid(
                Some("../bad"),
                Some("https://y.qq.com/n/ryqq/songDetail/Ab1")
            )
            .is_empty()
        );
    }

    #[test]
    fn title_containing_version_substring_is_not_an_edition_label() {
        let make =
            |title| json_song(&serde_json::json!({"songName": title, "versionName":"Live"})).title;
        assert_eq!(make("Alive"), "Alive (Live)");
        assert_eq!(make("Alive (LIVE)"), "Alive (LIVE)");
        assert_eq!(make("Alive（Live）"), "Alive（Live）");
    }

    #[test]
    fn version_information_prevents_a_false_local_match() {
        let json = r#"{"songs":[
            {"songName":"曲目","singerName":"甲","versionName":"Live"},
            {"title":"曲目","name":"曲目（伴奏）","singerName":"甲"},
            {"songName":"曲目","singerName":"甲","albumName":"乙"},
            {"songName":"曲目","singerName":"甲"}
        ]}"#;
        let tracks = [
            track("one.wav", "曲目", "甲", "乙"),
            track("two.wav", "曲目", "甲", "丙"),
        ];
        let (_, songs, missing) = import_text(json, "json", String::new(), &tracks).unwrap();
        assert_eq!(missing, 3);
        assert_eq!(resolve(&songs, &tracks), [None, None, Some(0), None]);
    }

    #[test]
    fn tabular_and_text_exports_keep_metadata_for_missing_tracks() {
        let csv = "songMid,songName,singerName,albumName,durationMs\nA1,甲,乙,丙,9000\nbad/id,乙,甲,丙,12000";
        let (_, songs, missing) = import_text(csv, "csv", String::new(), &[]).unwrap();
        assert_eq!(missing, 2);
        assert_eq!(songs[0].mid, "A1");
        assert_eq!(songs[0].duration, 9.);
        assert!(songs[1].mid.is_empty());
        assert_eq!(songs[1].title, "乙");
        let (_, songs, missing) =
            import_text("3.14 - 甲\n曲目 - 乙", "txt", String::new(), &[]).unwrap();
        assert_eq!(missing, 2);
        assert_eq!(songs[0].title, "3.14");
        assert_eq!(songs[1].artist, "乙");
    }
}
