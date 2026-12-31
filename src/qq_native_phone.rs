//! Pure-Rust data layer for the QQ Music mobile recommendations page.
//!
//! The page is built from the signed-in account's Android home feed and a
//! handful of personal recommendation endpoints. Every request is best-effort:
//! a failing module is skipped instead of failing the whole page, and every
//! network step is bounded by a timeout on the shared Tokio runtime.
//! Only public metadata leaves this module; credentials never do.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use qqmusic_api::modules::song::SongQueryInfo;
use qqmusic_api::{CgiOptions, Client, Platform, Song, SongList};
use serde_json::{Value, json};

use crate::library::QqSong;
use crate::qq_catalog_port::{
    CardKind, PhoneCard, PhoneEntry, PhoneGroup, PhoneHome, PhoneModule, PhonePodcast,
};
use crate::qq_discovery::Collection;

const REQUEST_TIMEOUT: Duration = Duration::from_secs(12);
const FEED_TIMEOUT: Duration = Duration::from_secs(42);
const DETAIL_TIMEOUT: Duration = Duration::from_secs(36);
const DETAIL_CONCURRENCY: usize = 8;

const MAX_MODULES: usize = 20;
const MAX_ENTRIES: usize = 16;
const MAX_CARDS: usize = 12;
const MAX_CARD_SONGS: usize = 6;
const MAX_GROUPS: usize = 4;
const MAX_GROUP_SONGS: usize = 36;
const MAX_PLAYLISTS: usize = 9;
const MAX_PODCASTS: usize = 12;
const MAX_NEW_SONGS: usize = 16;
const MAX_LIST_SONGS: usize = 40;
const MAX_LIST_SONGS_SMALL: usize = 6;

const COVER_HOSTS: [&str; 4] = [
    "y.qq.com",
    "y.gtimg.cn",
    "qpic.y.qq.com",
    "music-file.y.qq.com",
];

/// Mobile recommendations for the signed-in account.
///
/// Returns `None` when no account is signed in, or when nothing could be
/// loaded. Never blocks on interactive login and never panics.
pub(crate) fn home() -> Option<PhoneHome> {
    let api = super::provided_client().ok()?;
    let runtime = super::runtime_ref().ok()?;
    let page = runtime.block_on(build(api));
    page.filter(|page| !page.modules.is_empty())
}

// ---------------------------------------------------------------------------
// Text, number and cover sanitising
// ---------------------------------------------------------------------------

fn unix_seconds() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs() as i64)
        .unwrap_or(0)
}

fn starts_with_ascii_ci(bytes: &[u8], pattern: &[u8]) -> bool {
    bytes.len() >= pattern.len() && bytes[..pattern.len()].eq_ignore_ascii_case(pattern)
}

fn strip_em(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = String::with_capacity(input.len());
    let mut index = 0;
    while index < bytes.len() {
        let rest = &bytes[index..];
        if starts_with_ascii_ci(rest, b"<em>") {
            index += 4;
            continue;
        }
        if starts_with_ascii_ci(rest, b"</em>") {
            index += 5;
            continue;
        }
        let Some(ch) = input[index..].chars().next() else {
            break;
        };
        out.push(ch);
        index += ch.len_utf8();
    }
    out
}

fn decode_entity(entity: &str) -> Option<String> {
    if let Some(hex) = entity
        .strip_prefix("#x")
        .or_else(|| entity.strip_prefix("#X"))
    {
        let code = u32::from_str_radix(hex, 16).ok()?;
        return char::from_u32(code).map(|ch| ch.to_string());
    }
    if let Some(decimal) = entity.strip_prefix('#') {
        let code: u32 = decimal.parse().ok()?;
        return char::from_u32(code).map(|ch| ch.to_string());
    }
    let ch = match entity.to_ascii_lowercase().as_str() {
        "amp" => "&",
        "lt" => "<",
        "gt" => ">",
        "quot" => "\"",
        "apos" => "'",
        "nbsp" => "\u{a0}",
        "ensp" => "\u{2002}",
        "emsp" => "\u{2003}",
        "thinsp" => "\u{2009}",
        "hellip" => "\u{2026}",
        "mdash" => "\u{2014}",
        "ndash" => "\u{2013}",
        "lsquo" => "\u{2018}",
        "rsquo" => "\u{2019}",
        "ldquo" => "\u{201c}",
        "rdquo" => "\u{201d}",
        "middot" => "\u{b7}",
        "copy" => "\u{a9}",
        "reg" => "\u{ae}",
        "trade" => "\u{2122}",
        "times" => "\u{d7}",
        _ => return None,
    };
    Some(ch.to_string())
}

fn decode_entities(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(position) = rest.find('&') {
        out.push_str(&rest[..position]);
        let after = &rest[position + 1..];
        let decoded = after
            .find(';')
            .filter(|&semi| semi <= 10)
            .and_then(|semi| decode_entity(&after[..semi]).map(|text| (text, semi)));
        if let Some((text, semi)) = decoded {
            out.push_str(&text);
            rest = &after[semi + 1..];
        } else {
            out.push('&');
            rest = after;
        }
    }
    out.push_str(rest);
    out
}

/// Clean display text: strip `<em>` markers, decode HTML entities, trim and
/// reject control characters or oversized values.
fn clean_label(input: &str) -> String {
    if input.len() > 4096 {
        return String::new();
    }
    let stripped = strip_em(input);
    let decoded = decode_entities(&stripped);
    let trimmed = decoded.trim();
    if trimmed.is_empty() || trimmed.len() > 1024 {
        return String::new();
    }
    if trimmed.chars().any(char::is_control) {
        return String::new();
    }
    trimmed.to_string()
}

fn cap_bytes(input: &str, max: usize) -> String {
    if input.len() <= max {
        return input.to_string();
    }
    let mut end = max;
    while end > 0 && !input.is_char_boundary(end) {
        end -= 1;
    }
    input[..end].trim_end().to_string()
}

fn label_of(value: &Value) -> String {
    match value {
        Value::String(text) => clean_label(text),
        _ => String::new(),
    }
}

fn label_at(value: Option<&Value>) -> String {
    value.map(label_of).unwrap_or_default()
}

fn label_any(value: &Value, keys: &[&str]) -> String {
    for key in keys {
        if let Some(field) = value.get(*key) {
            let text = label_of(field);
            if !text.is_empty() {
                return text;
            }
        }
    }
    String::new()
}

fn num_of(value: &Value) -> Option<i64> {
    match value {
        Value::Number(number) => {
            if let Some(integer) = number.as_i64() {
                (integer >= 0).then_some(integer)
            } else if let Some(unsigned) = number.as_u64() {
                i64::try_from(unsigned).ok()
            } else if let Some(float) = number.as_f64() {
                (float.is_finite()
                    && float.fract() == 0.0
                    && (0.0..=9_007_199_254_740_991.0).contains(&float))
                .then_some(float as i64)
            } else {
                None
            }
        }
        Value::String(text) => {
            if text.is_empty() || text.len() > 20 || !text.bytes().all(|byte| byte.is_ascii_digit())
            {
                return None;
            }
            text.parse::<i64>().ok()
        }
        _ => None,
    }
}

fn num(value: Option<&Value>) -> Option<i64> {
    value.and_then(num_of)
}

fn big_of(value: &Value) -> Option<u64> {
    match value {
        Value::Number(number) => {
            if let Some(unsigned) = number.as_u64() {
                Some(unsigned)
            } else if let Some(integer) = number.as_i64() {
                (integer >= 0).then_some(integer as u64)
            } else if let Some(float) = number.as_f64() {
                (float.is_finite()
                    && float.fract() == 0.0
                    && (0.0..=9_007_199_254_740_991.0).contains(&float))
                .then_some(float as u64)
            } else {
                None
            }
        }
        Value::String(text) => {
            if text.is_empty() || text.len() > 20 || !text.bytes().all(|byte| byte.is_ascii_digit())
            {
                return None;
            }
            text.parse::<u64>().ok()
        }
        _ => None,
    }
}

fn big(value: Option<&Value>) -> Option<u64> {
    value.and_then(big_of)
}

fn valid_mid(text: &str) -> String {
    if (1..=64).contains(&text.len()) && text.bytes().all(|byte| byte.is_ascii_alphanumeric()) {
        text.to_string()
    } else {
        String::new()
    }
}

fn mid_of(value: &Value) -> String {
    match value {
        Value::String(text) => valid_mid(text),
        _ => String::new(),
    }
}

fn mid_any(value: &Value, keys: &[&str]) -> String {
    for key in keys {
        if let Some(field) = value.get(*key) {
            let mid = mid_of(field);
            if !mid.is_empty() {
                return mid;
            }
        }
    }
    String::new()
}

/// Upgrade to `https://` and keep only QQ Music cover hosts.
fn cover_str(raw: &str) -> Option<String> {
    let raw = raw.trim();
    if raw.is_empty() || raw.len() > 4096 {
        return None;
    }
    if raw.chars().any(|ch| ch.is_control() || ch.is_whitespace()) {
        return None;
    }
    let rest = raw
        .strip_prefix("https://")
        .or_else(|| raw.strip_prefix("http://"))?;
    let (host, path) = rest.split_once('/')?;
    if path.is_empty()
        || !COVER_HOSTS
            .iter()
            .any(|allowed| host.eq_ignore_ascii_case(allowed))
    {
        return None;
    }
    Some(format!("https://{rest}"))
}

fn cover_of(value: &Value) -> Option<String> {
    match value {
        Value::String(text) => cover_str(text),
        _ => None,
    }
}

fn cover_at(value: Option<&Value>) -> Option<String> {
    value.and_then(cover_of)
}

fn album_cover(album_mid: &str) -> Option<String> {
    if album_mid.is_empty()
        || album_mid.len() > 64
        || !album_mid.bytes().all(|byte| byte.is_ascii_alphanumeric())
    {
        return None;
    }
    Some(format!(
        "https://y.gtimg.cn/music/photo_new/T002R300x300M000{album_mid}.jpg"
    ))
}

// ---------------------------------------------------------------------------
// Song conversion
// ---------------------------------------------------------------------------

/// One converted song plus the album mid used for cover fallbacks.
struct Row {
    song: QqSong,
    album_mid: String,
}

fn sanitize_song(row: &mut Song) {
    row.name = clean_label(&row.name);
    row.title = clean_label(&row.title);
    row.album.name = clean_label(&row.album.name);
    row.album.title = clean_label(&row.album.title);
    for singer in &mut row.singer {
        singer.name = clean_label(&singer.name);
        singer.title = clean_label(&singer.title);
    }
}

fn qq_song(row: &Song) -> Option<QqSong> {
    let mut row = row.clone();
    sanitize_song(&mut row);
    super::catalog::song(&row)
}

fn song_from_value(row: &Value) -> Option<QqSong> {
    let parsed: Song = serde_json::from_value(row.clone()).ok()?;
    qq_song(&parsed)
}

fn artist_from(row: &Value) -> String {
    let mut parts: Vec<String> = Vec::new();
    if let Some(singers) = row.get("singer").and_then(Value::as_array) {
        for item in singers.iter().take(64) {
            let name = match item {
                Value::String(text) => clean_label(text),
                _ => label_any(item, &["name", "title", "Name"]),
            };
            if !name.is_empty() {
                parts.push(name);
            }
        }
    }
    if parts.is_empty() {
        for key in ["SingerName", "singerName", "singer"] {
            if let Some(Value::String(text)) = row.get(key) {
                let cleaned = clean_label(text);
                if !cleaned.is_empty() {
                    return cap_bytes(&cleaned, 1024);
                }
            }
        }
    }
    cap_bytes(&parts.join(" / "), 1024)
}

fn album_from(row: &Value) -> String {
    if let Some(album) = row.get("album") {
        match album {
            Value::String(text) => return clean_label(text),
            Value::Object(_) => {
                let name = label_any(album, &["name", "title"]);
                if !name.is_empty() {
                    return name;
                }
            }
            _ => {}
        }
    }
    let other = label_any(row, &["Album"]);
    if !other.is_empty() {
        return other;
    }
    label_any(row, &["album_name"])
}

/// Last-resort manual conversion when the typed `Song` model cannot parse a row.
fn manual_song(row: &Value) -> Option<QqSong> {
    let mid = mid_any(row, &["mid", "MID", "songmid"]);
    if mid.is_empty() {
        return None;
    }
    let title = label_any(row, &["name", "title", "Name"]);
    if title.is_empty() {
        return None;
    }
    let artist = artist_from(row);
    let album = album_from(row);
    let duration = num(row.get("interval")).unwrap_or(0).clamp(0, 86_400) as f32;
    let album_mid = row
        .get("album")
        .and_then(|album| album.get("mid").or_else(|| album.get("pmid")))
        .and_then(Value::as_str)
        .map(crate::qq_cover::clean_album_mid)
        .unwrap_or_default();
    Some(QqSong {
        title,
        artist,
        album,
        mid,
        duration,
        album_mid,
    })
}

fn unwrap_track(item: &Value) -> &Value {
    for key in ["Track", "track", "song"] {
        if let Some(inner) = item.get(key).filter(|value| value.is_object()) {
            return inner;
        }
    }
    item
}

fn row_from_value(track: &Value) -> Option<Row> {
    let song = match song_from_value(track) {
        Some(song) => song,
        None => manual_song(track)?,
    };
    let album_mid = track
        .get("album")
        .and_then(|album| album.get("mid").or_else(|| album.get("pmid")))
        .and_then(Value::as_str)
        .map(valid_mid)
        .unwrap_or_default();
    let album_mid = crate::qq_cover::clean_album_mid(&album_mid);
    let mut song = song;
    if song.album_mid.is_empty() {
        song.album_mid = album_mid.clone();
    }
    Some(Row { song, album_mid })
}

fn row_from_song(song: &Song) -> Option<Row> {
    let album_mid = if !song.album.mid.is_empty() {
        valid_mid(&song.album.mid)
    } else {
        valid_mid(&song.album.pmid)
    };
    let album_mid = crate::qq_cover::clean_album_mid(&album_mid);
    let mut song = qq_song(song)?;
    if song.album_mid.is_empty() {
        song.album_mid = album_mid.clone();
    }
    Some(Row { song, album_mid })
}

fn track_row(item: &Value) -> Option<Row> {
    row_from_value(unwrap_track(item))
}

fn mini_row(item: &Value, details: &HashMap<i64, Song>) -> Option<Row> {
    let id = num(item.get("ID"))
        .or_else(|| num(item.get("id")))
        .unwrap_or(0);
    if id > 0 {
        if let Some(detail) = details.get(&id) {
            if let Some(row) = row_from_song(detail) {
                return Some(row);
            }
        }
    }
    let mid = mid_any(item, &["MID", "mid", "songmid"]);
    let name = label_any(item, &["Name", "name", "title"]);
    if mid.is_empty() || name.is_empty() {
        return None;
    }
    let artist = label_any(item, &["SingerName", "singerName", "singer"]);
    let album = label_any(item, &["Album", "album"]);
    let duration = num(item.get("interval")).unwrap_or(0).clamp(0, 86_400) as f32;
    Some(Row {
        song: QqSong {
            title: name,
            artist,
            album,
            mid,
            duration,
            album_mid: String::new(),
        },
        album_mid: String::new(),
    })
}

// ---------------------------------------------------------------------------
// Raw feed and list parsing
// ---------------------------------------------------------------------------

fn shelf_id(shelf: &Value) -> i64 {
    num(shelf.get("id")).unwrap_or(0)
}

fn cards(shelf: &Value) -> Vec<&Value> {
    shelf
        .get("v_niche")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|niche| niche.get("v_card").and_then(Value::as_array))
        .flatten()
        .collect()
}

/// Candidate arrays holding items: `VecSongs`, `vecSong`, `tracks`, `songlist`, ...
fn vector_songs(data: &Value) -> Vec<&Value> {
    let containers = [
        Some(data),
        data.get("data"),
        data.get("data").and_then(|inner| inner.get("data")),
    ];
    for container in containers.into_iter().flatten() {
        for key in [
            "VecSongs", "vecSong", "vec_song", "tracks", "songlist", "songs",
        ] {
            if let Some(array) = container.get(key).and_then(Value::as_array) {
                if !array.is_empty() {
                    return array.iter().collect();
                }
            }
        }
    }
    if let Some(array) = data.as_array() {
        return array.iter().collect();
    }
    Vec::new()
}

fn songs_from_vector(data: &Value, limit: usize, exclude_id: Option<i64>) -> Vec<QqSong> {
    let mut out: Vec<QqSong> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    for item in vector_songs(data) {
        let track = unwrap_track(item);
        if let Some(excluded) = exclude_id {
            if num(track.get("id")) == Some(excluded) {
                continue;
            }
        }
        let Some(song) = song_from_value(track).or_else(|| manual_song(track)) else {
            continue;
        };
        if song.mid.is_empty() || !seen.insert(song.mid.clone()) {
            continue;
        }
        out.push(song);
        if out.len() >= limit {
            break;
        }
    }
    out
}

fn songs_module(
    key: &str,
    title: &str,
    subtitle: &str,
    songs: Vec<QqSong>,
    limit: usize,
) -> Option<PhoneModule> {
    let mut seen: HashSet<String> = HashSet::new();
    let mut out: Vec<QqSong> = Vec::new();
    let limit = limit.min(MAX_LIST_SONGS).max(1);
    for song in songs {
        if song.mid.is_empty() || !seen.insert(song.mid.clone()) {
            continue;
        }
        out.push(song);
        if out.len() >= limit {
            break;
        }
    }
    if out.is_empty() {
        return None;
    }
    let title = if title.trim().is_empty() {
        "为你推荐".to_string()
    } else {
        title.trim().to_string()
    };
    Some(PhoneModule::Songs {
        key: key.to_string(),
        title,
        subtitle: subtitle.to_string(),
        songs: out,
    })
}

struct DailyCard {
    id: i64,
    dirid: i64,
    title: String,
}

fn collection_from_card(card: &Value) -> Option<Collection> {
    let id = num(card.get("id"))?;
    if id <= 0 {
        return None;
    }
    let title = label_at(card.get("title"));
    if title.is_empty() {
        return None;
    }
    let misc = card.get("miscellany");
    let creator = label_at(card.get("subtitle"));
    let count = misc
        .and_then(|m| num(m.get("song_cnt")).or_else(|| num(m.get("songCount"))))
        .unwrap_or(0)
        .clamp(0, u32::MAX as i64) as u32;
    let plays = big(card.get("cnt")).unwrap_or(0);
    let cover = cover_at(card.get("cover"));
    Some(Collection {
        id,
        title,
        creator,
        plays,
        count,
        cover,
    })
}

/// Split Android feed type-500 cards into the daily card and personal playlists.
fn feed_playlists(shelves: &[Value]) -> (Option<DailyCard>, Vec<Collection>) {
    let mut daily: Option<DailyCard> = None;
    let mut out: Vec<Collection> = Vec::new();
    let mut seen: HashSet<(i64, i64)> = HashSet::new();
    for shelf in shelves {
        let shelf_title = {
            let from_content = label_at(shelf.get("title_content"));
            if from_content.is_empty() {
                label_at(shelf.get("title_template"))
            } else {
                from_content
            }
        };
        for card in cards(shelf) {
            if num(card.get("type")) != Some(500) {
                continue;
            }
            let id = num(card.get("id")).unwrap_or(0);
            if id <= 0 {
                continue;
            }
            let title = label_at(card.get("title"));
            if title.is_empty() {
                continue;
            }
            let misc_dirid = card
                .get("miscellany")
                .and_then(|misc| num(misc.get("dirid")))
                .filter(|dirid| *dirid > 0);
            let dirid = misc_dirid
                .or_else(|| num(card.get("dirid")).filter(|dirid| *dirid > 0))
                .unwrap_or(0);
            let subtype = num(card.get("subtype")).unwrap_or(0);
            if daily.is_none() && (title.contains("每日30首") || subtype == 510) {
                daily = Some(DailyCard { id, dirid, title });
                continue;
            }
            if !seen.insert((id, dirid)) {
                continue;
            }
            let Some(mut collection) = collection_from_card(card) else {
                continue;
            };
            if collection.creator.is_empty() {
                collection.creator = if shelf_title.is_empty() {
                    "根据你的口味".to_string()
                } else {
                    shelf_title.clone()
                };
            }
            out.push(collection);
        }
    }
    (daily, out)
}

/// Shelf 301: only type 500 / 700 music entries; type 900 (games, interactive
/// features and utilities) is always dropped.
fn entries_module(shelves: &[Value]) -> Vec<PhoneEntry> {
    let Some(shelf) = shelves.iter().find(|shelf| shelf_id(shelf) == 301) else {
        return Vec::new();
    };
    let mut out: Vec<PhoneEntry> = Vec::new();
    let mut seen: HashSet<(i64, i64, String)> = HashSet::new();
    for card in cards(shelf) {
        let kind = num(card.get("type")).unwrap_or(0);
        if kind != 500 && kind != 700 {
            continue;
        }
        let id = num(card.get("id")).unwrap_or(0);
        if id <= 0 {
            continue;
        }
        let title = label_at(card.get("title"));
        if title.is_empty() {
            continue;
        }
        if !seen.insert((kind, id, title.clone())) {
            continue;
        }
        let subtype = num(card.get("subtype")).unwrap_or(0);
        let subtitle = label_at(card.get("subtitle"));
        let dirid = card
            .get("miscellany")
            .and_then(|misc| num(misc.get("dirid")))
            .or_else(|| num(card.get("dirid")))
            .unwrap_or(0)
            .clamp(0, u32::MAX as i64) as u32;
        out.push(PhoneEntry {
            id: id as u64,
            kind: kind as u64,
            subtype: subtype as u64,
            title,
            subtitle,
            dirid,
        });
        if out.len() >= MAX_ENTRIES {
            break;
        }
    }
    out
}

fn build_mix_card(
    card: &Value,
    title: &str,
    subtitle: &str,
    cover: Option<String>,
    details: &HashMap<i64, Song>,
) -> Option<PhoneCard> {
    let extra = card.get("card_extra_info");
    let list = extra
        .and_then(|extra| extra.get("SongList"))
        .and_then(Value::as_array);
    let tracks = extra
        .and_then(|extra| extra.get("Tracks"))
        .and_then(Value::as_array);
    let mut fallback_cover: Option<String> = None;
    let mut rows: Vec<Row> = Vec::new();
    let mut mids: HashSet<String> = HashSet::new();
    for raw in list
        .into_iter()
        .flatten()
        .chain(tracks.into_iter().flatten())
    {
        let row = if raw.get("MID").is_some() {
            if fallback_cover.is_none() {
                fallback_cover = cover_at(raw.get("Cover"));
            }
            mini_row(raw, details)
        } else {
            track_row(raw)
        };
        let Some(row) = row else {
            continue;
        };
        if mids.insert(row.song.mid.clone()) {
            rows.push(row);
        }
        if rows.len() >= MAX_CARD_SONGS {
            break;
        }
    }
    if rows.is_empty() {
        return None;
    }
    let cover = cover
        .or(fallback_cover)
        .or_else(|| album_cover(&rows[0].album_mid));
    let title = if title.is_empty() {
        "为你精选的合集".to_string()
    } else {
        title.to_string()
    };
    Some(PhoneCard {
        kind: CardKind::Mix,
        title,
        subtitle: subtitle.to_string(),
        cover,
        songs: rows.into_iter().map(|row| row.song).collect(),
        playlist: None,
    })
}

fn build_song_card(
    card: &Value,
    title: &str,
    subtitle: &str,
    cover: Option<String>,
) -> Option<PhoneCard> {
    let tracks = card
        .get("card_extra_info")
        .and_then(|extra| extra.get("Tracks"))
        .and_then(Value::as_array)?;
    let row = tracks.iter().find_map(track_row)?;
    let cover = cover.or_else(|| album_cover(&row.album_mid));
    let title = if title.is_empty() {
        row.song.title.clone()
    } else {
        title.to_string()
    };
    let subtitle = if subtitle.is_empty() {
        row.song.artist.clone()
    } else {
        subtitle.to_string()
    };
    Some(PhoneCard {
        kind: CardKind::Song,
        title,
        subtitle,
        cover,
        songs: vec![row.song],
        playlist: None,
    })
}

fn build_playlist_card(
    card: &Value,
    title: &str,
    subtitle: &str,
    cover: Option<String>,
) -> Option<PhoneCard> {
    let playlist = collection_from_card(card)?;
    let cover = cover.or_else(|| playlist.cover.clone());
    let title = if title.is_empty() {
        playlist.title.clone()
    } else {
        title.to_string()
    };
    let subtitle = if subtitle.is_empty() {
        "歌单".to_string()
    } else {
        subtitle.to_string()
    };
    Some(PhoneCard {
        kind: CardKind::Playlist,
        title,
        subtitle,
        cover,
        songs: Vec::new(),
        playlist: Some(playlist),
    })
}

/// Shelf 315: exclusive cards (0/200 single song, 200/206 mix, 500 playlist).
fn exclusive_cards(shelves: &[Value], details: &HashMap<i64, Song>) -> Vec<PhoneCard> {
    let mut out: Vec<PhoneCard> = Vec::new();
    let mut seen: HashSet<(i64, i64, String)> = HashSet::new();
    'shelves: for shelf in shelves.iter().filter(|shelf| shelf_id(shelf) == 315) {
        for card in cards(shelf) {
            if out.len() >= MAX_CARDS {
                break 'shelves;
            }
            let type_code = num(card.get("type")).unwrap_or(0);
            let subtype = num(card.get("subtype")).unwrap_or(0);
            if !matches!(type_code, 0 | 200 | 206 | 500) {
                continue;
            }
            let id = num(card.get("id")).unwrap_or(0);
            let title = label_at(card.get("title"));
            let key_id = if id > 0 {
                id.to_string()
            } else {
                title.clone()
            };
            if !seen.insert((type_code, subtype, key_id)) {
                continue;
            }
            let subtitle = label_at(card.get("subtitle"));
            let cover = cover_at(card.get("cover"));
            let built = match type_code {
                206 => build_mix_card(card, &title, &subtitle, cover, details),
                200 if subtype == 206 => build_mix_card(card, &title, &subtitle, cover, details),
                200 | 0 => build_song_card(card, &title, &subtitle, cover),
                500 => build_playlist_card(card, &title, &subtitle, cover),
                _ => None,
            };
            if let Some(card) = built {
                out.push(card);
            }
        }
    }
    out
}

/// Shelf 207: minister groups; each card's numeric id is resolved to a song.
fn groups_module(shelves: &[Value], details: &HashMap<i64, Song>) -> Vec<PhoneGroup> {
    let mut out: Vec<PhoneGroup> = Vec::new();
    let mut seen: HashSet<(String, Vec<i64>)> = HashSet::new();
    for shelf in shelves.iter().filter(|shelf| shelf_id(shelf) == 207) {
        let shelf_title = label_at(shelf.get("title_content"));
        let mut ids: Vec<i64> = Vec::new();
        let mut covers: Vec<Option<String>> = Vec::new();
        for card in cards(shelf) {
            if num(card.get("type")) != Some(200) {
                continue;
            }
            let id = num(card.get("id")).unwrap_or(0);
            if id <= 0 || ids.contains(&id) {
                continue;
            }
            ids.push(id);
            covers.push(cover_at(card.get("cover")));
        }
        if ids.is_empty() {
            continue;
        }
        let mut rows: Vec<Row> = Vec::new();
        let mut cover: Option<String> = None;
        for (index, id) in ids.iter().enumerate() {
            let Some(detail) = details.get(id) else {
                continue;
            };
            let Some(row) = row_from_song(detail) else {
                continue;
            };
            if cover.is_none() {
                if let Some(found) = covers.get(index).cloned().flatten() {
                    cover = Some(found);
                }
            }
            if rows.len() < MAX_GROUP_SONGS {
                rows.push(row);
            }
        }
        if rows.is_empty() {
            continue;
        }
        let cover = cover.or_else(|| album_cover(&rows[0].album_mid));
        let title = if shelf_title.is_empty() {
            "为你推荐".to_string()
        } else {
            shelf_title.clone()
        };
        if !seen.insert((title.clone(), ids.clone())) {
            continue;
        }
        out.push(PhoneGroup {
            title,
            cover,
            songs: rows.into_iter().map(|row| row.song).collect(),
        });
        if out.len() >= MAX_GROUPS {
            break;
        }
    }
    out
}

/// Shelves 272/274/308: hot podcasts / programs, display only.
fn podcasts_module(shelves: &[Value]) -> Vec<PhonePodcast> {
    let mut out: Vec<PhonePodcast> = Vec::new();
    let mut seen: HashSet<(u64, u64)> = HashSet::new();
    for shelf in shelves {
        if !matches!(shelf_id(shelf), 272 | 274 | 308) {
            continue;
        }
        for card in cards(shelf) {
            let kind = num(card.get("type")).unwrap_or(0);
            if !matches!(kind, 400 | 410 | 1700) {
                continue;
            }
            let mut title = label_at(card.get("title"));
            let subtitle = label_at(card.get("subtitle"));
            if title.is_empty() {
                title = subtitle.clone();
            }
            if title.is_empty() {
                continue;
            }
            let id = num(card.get("id")).unwrap_or(0) as u64;
            if !seen.insert((id, kind as u64)) {
                continue;
            }
            let cover = cover_at(card.get("cover"));
            out.push(PhonePodcast {
                id,
                title,
                subtitle,
                cover,
            });
            if out.len() >= MAX_PODCASTS {
                return out;
            }
        }
    }
    out
}

// ---------------------------------------------------------------------------
// Network requests
// ---------------------------------------------------------------------------

async fn call_android(api: &Client, module: &str, method: &str, param: Value) -> Option<Value> {
    let opts = CgiOptions {
        platform: Some(Platform::Android),
        credential: Some(api.credential()),
        require_login: true,
        ..Default::default()
    };
    let reply = tokio::time::timeout(
        REQUEST_TIMEOUT,
        api.request_cgi(module, method, param, &opts),
    )
    .await
    .ok()?
    .ok()?;
    reply.require_success().ok()
}

async fn fetch_feed(api: &Client, direction: i64) -> Vec<Value> {
    let param = json!({
        "direction": direction,
        "page": 1,
        "s_num": 0,
        "client_time": unix_seconds(),
        "v_cache": [],
        "v_uniq": [],
        "ext": {"bluetooth": "0", "has_login": "1"},
    });
    let Some(data) = call_android(
        api,
        "music.recommend.RecommendFeed",
        "get_recommend_feed",
        param,
    )
    .await
    else {
        return Vec::new();
    };
    let root = if data.get("v_shelf").is_some_and(Value::is_array) {
        data
    } else if let Some(inner) = data
        .get("data")
        .filter(|inner| inner.get("v_shelf").is_some_and(Value::is_array))
    {
        inner.clone()
    } else {
        return Vec::new();
    };
    root.get("v_shelf")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default()
}

async fn fetch_nickname(api: &Client) -> String {
    let Some(data) = call_android(
        api,
        "music.individuation.ListenReportSvr",
        "GetListenReportHome",
        json!({"date": ""}),
    )
    .await
    else {
        return String::new();
    };
    let mut containers: Vec<&Value> = vec![&data];
    if let Some(inner) = data.get("data") {
        containers.push(inner);
    }
    for container in containers {
        if let Some(info) = container
            .get("userInfo")
            .or_else(|| container.get("UserInfo"))
        {
            let nick = label_any(info, &["nick", "name"]);
            if !nick.is_empty() {
                return nick;
            }
        }
    }
    String::new()
}

async fn fetch_daily_id(api: &Client) -> Option<i64> {
    let credential = api.credential();
    let response = tokio::time::timeout(
        REQUEST_TIMEOUT,
        api.recommend.get_daily_recommendation(Some(&credential)),
    )
    .await
    .ok()?
    .ok()?;
    (response.songlist_id > 0).then_some(response.songlist_id)
}

async fn fetch_playlist(
    api: &Client,
    id: i64,
    dirid: i64,
    limit: i64,
) -> (String, Vec<(i64, QqSong)>) {
    let param = json!({
        "disstid": id,
        "dirid": dirid,
        "tag": 1,
        "song_begin": 0,
        "song_num": limit,
        "userinfo": 1,
        "orderlist": true,
        "onlysonglist": false,
        "optype": 2,
        "is_mobile": 1,
        "censor_status": 1,
        "rec_flag": 1,
    });
    let Some(data) = call_android(api, "music.srfDissInfo.DissInfo", "CgiGetDiss", param).await
    else {
        return (String::new(), Vec::new());
    };
    let header = data.get("dirinfo").or_else(|| data.get("info"));
    let title = header
        .map(|header| label_any(header, &["title", "name"]))
        .filter(|title| !title.is_empty())
        .unwrap_or_else(|| label_any(&data, &["title", "name"]));
    let songs = data
        .get("songlist")
        .or_else(|| data.get("songs"))
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let mut out: Vec<(i64, QqSong)> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    for raw in &songs {
        let Some(song) = song_from_value(raw).or_else(|| manual_song(raw)) else {
            continue;
        };
        if song.mid.is_empty() || !seen.insert(song.mid.clone()) {
            continue;
        }
        let song_id = num(raw.get("id")).unwrap_or(0);
        out.push((song_id, song));
    }
    (title, out)
}

async fn fetch_details(api: &Arc<Client>, ids: &[i64]) -> HashMap<i64, Song> {
    let work = async {
        let semaphore = Arc::new(tokio::sync::Semaphore::new(DETAIL_CONCURRENCY));
        let mut set = tokio::task::JoinSet::new();
        for &id in ids {
            let api = api.clone();
            let semaphore = semaphore.clone();
            set.spawn(async move {
                let Ok(_permit) = semaphore.acquire_owned().await else {
                    return None;
                };
                let info = [SongQueryInfo::by_id(id)];
                let query = api.song.query_song(&info);
                let response = tokio::time::timeout(REQUEST_TIMEOUT, query)
                    .await
                    .ok()?
                    .ok()?;
                response.tracks.into_iter().next().map(|track| (id, track))
            });
        }
        let mut out: HashMap<i64, Song> = HashMap::new();
        while let Some(joined) = set.join_next().await {
            if let Ok(Some((id, song))) = joined {
                out.insert(id, song);
            }
        }
        out
    };
    tokio::time::timeout(DETAIL_TIMEOUT, work)
        .await
        .unwrap_or_default()
}

async fn new_task(api: Arc<Client>) -> Vec<QqSong> {
    let Some(data) = call_android(
        &api,
        "newsong.NewSongServer",
        "get_new_song_info",
        json!({"type": 0}),
    )
    .await
    else {
        return Vec::new();
    };
    songs_from_vector(&data, MAX_NEW_SONGS, None)
}

async fn flow_task(api: Arc<Client>) -> Vec<QqSong> {
    let param = json!({
        "id": 99,
        "num": MAX_LIST_SONGS_SMALL,
        "from": 0,
        "scene": 0,
        "song_ids": [],
    });
    let Some(data) = call_android(
        &api,
        "music.radioProxy.MbTrackRadioSvr",
        "get_radio_track",
        param,
    )
    .await
    else {
        return Vec::new();
    };
    songs_from_vector(&data, MAX_LIST_SONGS_SMALL, None)
}

async fn treasure_task(api: Arc<Client>) -> Vec<QqSong> {
    let param = json!({
        "Page": 1,
        "ReqType": 0,
        "EntranceSongs": [],
        "ExtInfo": {},
        "NeedNum": MAX_LIST_SONGS_SMALL,
    });
    let Some(data) = call_android(
        &api,
        "music.recommend.RecommendFeedUnifiedEntrance",
        "GetRecommendAppendSongs",
        param,
    )
    .await
    else {
        return Vec::new();
    };
    songs_from_vector(&data, MAX_LIST_SONGS_SMALL, None)
}

async fn radar_task(api: Arc<Client>) -> Vec<QqSong> {
    let param = json!({
        "Page": 1,
        "ReqType": 0,
        "FavSongs": [],
        "EntranceSongs": [],
    });
    let Some(data) = call_android(
        &api,
        "music.recommend.TrackRelationServer",
        "GetRadarSong",
        param,
    )
    .await
    else {
        return Vec::new();
    };
    songs_from_vector(&data, MAX_LIST_SONGS_SMALL, None)
}

async fn similar_task(api: Arc<Client>, seed_id: i64) -> Vec<QqSong> {
    let param = json!({
        "from": 0,
        "vecSong": [seed_id],
        "amount": MAX_LIST_SONGS_SMALL,
    });
    let Some(data) = call_android(
        &api,
        "music.recommend.AutoPlayServer",
        "GetAutoPlayList",
        param,
    )
    .await
    else {
        return Vec::new();
    };
    songs_from_vector(&data, MAX_LIST_SONGS_SMALL, Some(seed_id))
}

async fn fallback_playlists(api: &Client) -> Vec<Collection> {
    let response = tokio::time::timeout(
        REQUEST_TIMEOUT,
        api.recommend
            .get_recommend_songlist(1, MAX_PLAYLISTS as i64),
    )
    .await
    .ok()
    .and_then(|result| result.ok());
    let Some(response) = response else {
        return Vec::new();
    };
    let mut out: Vec<Collection> = Vec::new();
    let mut seen: HashSet<i64> = HashSet::new();
    for item in &response.songlists {
        let base = &item.base;
        if base.id <= 0 || !seen.insert(base.id) {
            continue;
        }
        let title = clean_label(&base.title);
        if title.is_empty() {
            continue;
        }
        let cover = cover_str(&base.picurl);
        let creator = clean_label(&item.creator_nick);
        let count = item.songnum.max(base.songnum).clamp(0, u32::MAX as i64) as u32;
        let plays = item.listennum.max(base.listennum).max(0) as u64;
        out.push(Collection {
            id: base.id,
            title,
            creator,
            plays,
            count,
            cover,
        });
        if out.len() >= MAX_PLAYLISTS {
            break;
        }
    }
    out
}

fn own_collection(base: &SongList, fallback_cover: &str, creator: &str) -> Option<Collection> {
    if base.id <= 0 {
        return None;
    }
    let title = clean_label(&base.title);
    if title.is_empty() {
        return None;
    }
    let cover = cover_str(&base.picurl).or_else(|| cover_str(fallback_cover));
    Some(Collection {
        id: base.id,
        title,
        creator: creator.to_string(),
        plays: base.listennum.max(0) as u64,
        count: base.songnum.clamp(0, u32::MAX as i64) as u32,
        cover,
    })
}

/// The signed-in account's created and favorite playlists, for the explicit
/// "我的歌单" section.  Kept best-effort: either kind can fail independently.
async fn mine_task(api: Arc<Client>) -> Vec<Collection> {
    let work = async {
        let credential = api.credential();
        let musicid = credential
            .str_musicid()
            .parse::<i64>()
            .ok()
            .filter(|id| *id > 0)?;
        let mut out: Vec<Collection> = Vec::new();
        let mut seen: HashSet<i64> = HashSet::new();

        if let Ok(Ok(owned)) = tokio::time::timeout(
            REQUEST_TIMEOUT,
            api.user.get_created_songlist(musicid, Some(&credential)),
        )
        .await
        {
            for row in &owned.playlists {
                if out.len() >= MAX_PLAYLISTS {
                    break;
                }
                if row.invalid || owned.deleted_ids.contains(&row.base.id) {
                    continue;
                }
                if let Some(item) = own_collection(&row.base, &row.bigpic_url, "我创建的") {
                    if seen.insert(item.id) {
                        out.push(item);
                    }
                }
            }
        }

        if out.len() < MAX_PLAYLISTS {
            let mut owner = credential.encrypt_uin.trim().to_string();
            if owner.is_empty() {
                if let Ok(Ok(profile)) = tokio::time::timeout(
                    REQUEST_TIMEOUT,
                    api.user
                        .get_current_profile(&credential, qqmusic_api::CancellationToken::new()),
                )
                .await
                {
                    owner = profile.encrypted_uin.unwrap_or_default();
                }
            }
            if !owner.is_empty() {
                if let Ok(Ok(favorites)) = tokio::time::timeout(
                    REQUEST_TIMEOUT,
                    api.user
                        .get_fav_songlist(&owner, 1, MAX_PLAYLISTS as i64, Some(&credential)),
                )
                .await
                {
                    for row in &favorites.playlists {
                        if out.len() >= MAX_PLAYLISTS {
                            break;
                        }
                        if favorites.deleted_ids.contains(&row.base.id)
                            || favorites.failed_ids.contains(&row.base.id)
                        {
                            continue;
                        }
                        if let Some(item) =
                            own_collection(&row.base, &row.album_pic_url, "我收藏的")
                        {
                            if seen.insert(item.id) {
                                out.push(item);
                            }
                        }
                    }
                }
            }
        }
        Some(out)
    };
    tokio::time::timeout(Duration::from_secs(24), work)
        .await
        .ok()
        .flatten()
        .unwrap_or_default()
}

// ---------------------------------------------------------------------------
// Page assembly
// ---------------------------------------------------------------------------

struct FeedData {
    shelves: Vec<Value>,
    personal: Vec<Collection>,
    details: HashMap<i64, Song>,
    nickname: String,
    daily_title: String,
    daily_songs: Vec<QqSong>,
    seed: Option<(i64, String)>,
}

impl FeedData {
    fn empty() -> Self {
        Self {
            shelves: Vec::new(),
            personal: Vec::new(),
            details: HashMap::new(),
            nickname: String::new(),
            daily_title: String::new(),
            daily_songs: Vec::new(),
            seed: None,
        }
    }
}

async fn feed_task(api: Arc<Client>) -> FeedData {
    let work = async {
        let (first, second, nickname) = tokio::join!(
            fetch_feed(&api, 0),
            fetch_feed(&api, 1),
            fetch_nickname(&api)
        );
        let mut shelves = first;
        shelves.extend(second);
        let (mut daily, personal) = feed_playlists(&shelves);

        if daily.is_none() {
            if let Some(id) = fetch_daily_id(&api).await {
                daily = Some(DailyCard {
                    id,
                    dirid: 0,
                    title: "每日 30 首".to_string(),
                });
            }
        }
        let mut daily_title = String::new();
        let mut daily_songs: Vec<QqSong> = Vec::new();
        let mut seed: Option<(i64, String)> = None;
        if let Some(card) = &daily {
            let (detail_title, rows) = fetch_playlist(&api, card.id, card.dirid, 30).await;
            daily_title = if detail_title.is_empty() {
                card.title.clone()
            } else {
                detail_title
            };
            let mut seen: HashSet<String> = HashSet::new();
            for (song_id, song) in rows {
                if song.mid.is_empty() || !seen.insert(song.mid.clone()) {
                    continue;
                }
                if seed.is_none() && song_id > 0 {
                    seed = Some((song_id, song.title.clone()));
                }
                daily_songs.push(song);
                if daily_songs.len() >= 30 {
                    break;
                }
            }
        }

        let mut ids: Vec<i64> = Vec::new();
        let mut seen_ids: HashSet<i64> = HashSet::new();
        for shelf in shelves.iter().filter(|shelf| shelf_id(shelf) == 207) {
            for card in cards(shelf) {
                if num(card.get("type")) != Some(200) {
                    continue;
                }
                if let Some(id) = num(card.get("id")).filter(|id| *id > 0) {
                    if seen_ids.insert(id) {
                        ids.push(id);
                    }
                }
            }
        }
        for shelf in shelves.iter().filter(|shelf| shelf_id(shelf) == 315) {
            for card in cards(shelf) {
                if num(card.get("type")) != Some(200) || num(card.get("subtype")) != Some(206) {
                    continue;
                }
                let list = card
                    .get("card_extra_info")
                    .and_then(|extra| extra.get("SongList"))
                    .and_then(Value::as_array);
                for raw in list.into_iter().flatten() {
                    if raw.get("MID").is_none() {
                        continue;
                    }
                    if let Some(id) = num(raw.get("ID"))
                        .or_else(|| num(raw.get("id")))
                        .filter(|id| *id > 0)
                    {
                        if seen_ids.insert(id) {
                            ids.push(id);
                        }
                    }
                }
            }
        }
        let details = if ids.is_empty() {
            HashMap::new()
        } else {
            fetch_details(&api, &ids).await
        };

        FeedData {
            shelves,
            personal,
            details,
            nickname,
            daily_title,
            daily_songs,
            seed,
        }
    };
    tokio::time::timeout(FEED_TIMEOUT, work)
        .await
        .unwrap_or_else(|_| FeedData::empty())
}

async fn build(api: Arc<Client>) -> Option<PhoneHome> {
    let (feed, new_songs, flow, treasure, radar, mine) = tokio::join!(
        feed_task(api.clone()),
        new_task(api.clone()),
        flow_task(api.clone()),
        treasure_task(api.clone()),
        radar_task(api.clone()),
        mine_task(api.clone())
    );

    let mut modules: Vec<PhoneModule> = Vec::new();

    // daily: signed-in daily 30 songs; falls back to new songs if unavailable.
    let mut daily_songs = feed.daily_songs.clone();
    let mut daily_title = feed.daily_title.clone();
    if daily_songs.is_empty() {
        daily_songs = new_songs.clone();
        daily_title.clear();
    }
    if daily_title.is_empty() {
        daily_title = "每日 30 首".to_string();
    }
    if let Some(module) = songs_module(
        "daily",
        &daily_title,
        "每日 30 首 · 根据你的口味实时更新",
        daily_songs,
        30,
    ) {
        modules.push(module);
    }

    // Explicitly separate the account's own playlists from public picks.
    let mine_ids: HashSet<i64> = mine.iter().map(|playlist| playlist.id).collect();
    if !mine.is_empty() {
        modules.push(PhoneModule::Playlists {
            title: "我的歌单".to_string(),
            subtitle: format!("创建与收藏 · {} 张", mine.len()),
            playlists: mine,
        });
    }

    // entries: music entries only (type 500 / 700).
    let entries = entries_module(&feed.shelves);
    if !entries.is_empty() {
        modules.push(PhoneModule::Entries {
            title: "专属入口".to_string(),
            subtitle: "手机端推荐页".to_string(),
            entries,
        });
    }

    // treasure
    let treasure_title = if feed.nickname.is_empty() {
        "这是你的宝藏好歌".to_string()
    } else {
        format!("「{}」，这是你的宝藏好歌", feed.nickname)
    };
    if let Some(module) = songs_module(
        "treasure",
        &treasure_title,
        "为你挖掘",
        treasure,
        MAX_LIST_SONGS_SMALL,
    ) {
        modules.push(module);
    }

    // flow: guess-you-like stream
    if let Some(module) = songs_module(
        "flow",
        "猜你喜欢 · 沉浸刷歌",
        "For You",
        flow,
        MAX_LIST_SONGS_SMALL,
    ) {
        modules.push(module);
    }

    // exclusive: shelf 315 cards
    let cards = exclusive_cards(&feed.shelves, &feed.details);
    if !cards.is_empty() {
        let title = if feed.nickname.is_empty() {
            "专属乐流".to_string()
        } else {
            format!("「{}」的专属乐流", feed.nickname)
        };
        modules.push(PhoneModule::Exclusive {
            title,
            subtitle: "越听越懂你".to_string(),
            cards,
        });
    }

    // groups: shelf 207 minister groups
    let groups = groups_module(&feed.shelves, &feed.details);
    if !groups.is_empty() {
        modules.push(PhoneModule::Groups {
            title: "为你推荐".to_string(),
            subtitle: "专属 36 首".to_string(),
            groups,
        });
    }

    // radar
    if let Some(module) = songs_module(
        "radar",
        "雷达推荐",
        "你的私人雷达",
        radar,
        MAX_LIST_SONGS_SMALL,
    ) {
        modules.push(module);
    }

    // similar: autoplay seeded by the first daily song
    if let Some((seed_id, seed_name)) = feed.seed.clone() {
        let similar = similar_task(api.clone(), seed_id).await;
        let title = if seed_name.is_empty() {
            "相似口味".to_string()
        } else {
            format!("听「{seed_name}」也会喜欢")
        };
        if let Some(module) =
            songs_module("similar", &title, "相似口味", similar, MAX_LIST_SONGS_SMALL)
        {
            modules.push(module);
        }
    }

    // playlists: public cards from the feed, public recommendations otherwise.
    // Anything already shown under "我的歌单" is removed to avoid duplicates.
    let mut playlists: Vec<Collection> = feed
        .personal
        .iter()
        .filter(|playlist| {
            playlist.id > 0 && !playlist.title.is_empty() && !mine_ids.contains(&playlist.id)
        })
        .take(MAX_PLAYLISTS)
        .cloned()
        .collect();
    if playlists.is_empty() {
        playlists = fallback_playlists(&api).await;
        playlists.retain(|playlist| !mine_ids.contains(&playlist.id));
    }
    if !playlists.is_empty() {
        modules.push(PhoneModule::Playlists {
            title: "推荐歌单".to_string(),
            subtitle: "根据你的口味".to_string(),
            playlists,
        });
    }

    // new songs
    if let Some(module) = songs_module("new", "新歌速递", "刚刚上线", new_songs, MAX_NEW_SONGS)
    {
        modules.push(module);
    }

    // podcasts: display only
    let podcasts = podcasts_module(&feed.shelves);
    if !podcasts.is_empty() {
        modules.push(PhoneModule::Podcasts {
            title: "热门节目".to_string(),
            subtitle: "听点不一样的".to_string(),
            podcasts,
        });
    }

    modules.truncate(MAX_MODULES);
    (!modules.is_empty()).then_some(PhoneHome { modules })
}

// ---------------------------------------------------------------------------
// Tests (pure parsing, no network, no account)
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    fn shelf(id: i64, cards: Vec<Value>) -> Value {
        json!({"id": id, "v_niche": [{"v_card": cards}]})
    }

    fn track(id: i64, mid: &str, name: &str) -> Value {
        json!({
            "id": id,
            "mid": mid,
            "name": name,
            "title": name,
            "version": 0,
            "interval": 200,
            "singer": [{"name": "歌手"}],
            "album": {"name": "专辑", "mid": "albumMid123456"},
        })
    }

    #[test]
    fn labels_strip_markup_entities_and_controls() {
        assert_eq!(clean_label("  <em>晴天</em> &amp; 雨天 "), "晴天 & 雨天");
        assert_eq!(clean_label("<EM>A</EM>&#39;B&#x2F;"), "A'B/");
        assert_eq!(clean_label("a\u{0007}b"), "");
        assert_eq!(clean_label(&"x".repeat(1025)), "");
        assert_eq!(clean_label("正常 标题"), "正常 标题");
    }

    #[test]
    fn covers_upgrade_to_https_and_keep_qq_hosts_only() {
        assert_eq!(
            cover_str("http://y.gtimg.cn/music/photo_new/T002R300x300M000abc.jpg").as_deref(),
            Some("https://y.gtimg.cn/music/photo_new/T002R300x300M000abc.jpg")
        );
        assert_eq!(
            cover_str("https://y.qq.com/music/common/upload/a.jpg").as_deref(),
            Some("https://y.qq.com/music/common/upload/a.jpg")
        );
        assert_eq!(
            cover_str("https://qpic.y.qq.com/music_cover/a.jpg").as_deref(),
            Some("https://qpic.y.qq.com/music_cover/a.jpg")
        );
        assert_eq!(
            cover_str("https://music-file.y.qq.com/songlist/a.jpg").as_deref(),
            Some("https://music-file.y.qq.com/songlist/a.jpg")
        );
        assert_eq!(cover_str("https://evil.example.com/a.jpg"), None);
        assert_eq!(cover_str("ftp://y.gtimg.cn/a.jpg"), None);
        assert_eq!(cover_str("https://y.gtimg.cn/"), None);
        assert_eq!(cover_str("https://y.gtimg.cn.evil.com/a.jpg"), None);
        assert_eq!(cover_str("https://user@y.gtimg.cn/a.jpg"), None);
    }

    #[test]
    fn numbers_reject_negatives_and_overflow() {
        assert_eq!(num_of(&json!(-1)), None);
        assert_eq!(num_of(&json!("123")), Some(123));
        assert_eq!(num_of(&json!("12x")), None);
        assert_eq!(num_of(&json!(u64::MAX)), None);
        assert_eq!(big_of(&json!(42)), Some(42));
        assert_eq!(big_of(&json!(-3)), None);
    }

    #[test]
    fn entries_drop_type_900_and_keep_music_entries() {
        let shelves = vec![shelf(
            301,
            vec![
                json!({
                    "type": 900, "id": 77, "title": "在听", "subtitle": "好友",
                    "cover": "http://y.gtimg.cn/a.jpg"
                }),
                json!({
                    "type": 500, "id": 12, "subtype": 1, "title": "每日30首",
                    "subtitle": "推荐", "cover": "http://y.qq.com/music/common/upload/a.jpg",
                    "miscellany": {"dirid": 5}
                }),
                json!({"type": 700, "id": 0, "title": "无效"}),
                json!({"type": 700, "id": 9, "title": "   "}),
                json!({
                    "type": 700, "id": 13, "title": "电台", "subtitle": "听",
                    "miscellany": {"dirid": 3}
                }),
            ],
        )];
        let out = entries_module(&shelves);
        assert_eq!(out.len(), 2);
        assert_eq!(
            (out[0].id, out[0].kind, out[0].subtype, out[0].dirid),
            (12, 500, 1, 5)
        );
        assert_eq!((out[1].id, out[1].kind, out[1].dirid), (13, 700, 3));
        assert!(out.iter().all(|entry| entry.kind != 900));
        assert_eq!(out[1].subtitle, "听");
    }

    #[test]
    fn songs_are_converted_with_seconds_and_clean_text() {
        let row = json!({
            "id": 1001,
            "mid": "0039MnYb0qxYhV",
            "name": "晴天",
            "title": "晴天",
            "version": 0,
            "interval": 269,
            "singer": [{"name": "周杰伦"}, {"name": "五月天"}],
            "album": {"name": "叶惠美 &amp; 精选"},
        });
        let song = song_from_value(&row).expect("song");
        assert_eq!(song.mid, "0039MnYb0qxYhV");
        assert_eq!(song.title, "晴天");
        assert_eq!(song.artist, "周杰伦 / 五月天");
        assert_eq!(song.album, "叶惠美 & 精选");
        assert_eq!(song.duration, 269.0);
        assert!(song_from_value(&json!({"mid": "abc", "interval": 10})).is_none());
        assert!(song_from_value(&json!({"mid": "bad mid", "name": "x", "interval": 10})).is_none());
    }

    #[test]
    fn vector_songs_unwrap_track_and_skip_seed() {
        let data = json!({
            "data": {
                "vecSong": [
                    {"track": track(5, "seedMid", "Seed")},
                    {"track": track(6, "nextMid", "Next &amp; More")},
                ]
            }
        });
        let songs = songs_from_vector(&data, 6, Some(5));
        assert_eq!(songs.len(), 1);
        assert_eq!(songs[0].mid, "nextMid");
        assert_eq!(songs[0].title, "Next & More");

        let radio = json!({"tracks": [track(7, "radioMid", "Radio")]});
        let songs = songs_from_vector(&radio, 6, None);
        assert_eq!(songs.len(), 1);
        assert_eq!(songs[0].mid, "radioMid");
    }

    #[test]
    fn exclusive_cards_parse_mix_song_and_playlist() {
        let shelves = vec![shelf(
            315,
            vec![
                json!({
                    "type": 200, "subtype": 206, "id": 1, "title": "合集",
                    "cover": "https://y.qq.com/music/common/upload/c.jpg",
                    "card_extra_info": {
                        "SongList": [{
                            "MID": "m1", "Name": "A", "SingerName": "S", "Album": "AL",
                            "Cover": "https://y.qq.com/music/common/upload/row.jpg"
                        }],
                        "Tracks": []
                    }
                }),
                json!({
                    "type": 200, "subtype": 0, "id": 2, "title": "",
                    "card_extra_info": {"Tracks": [{"track": track(7, "m2", "Single")}]}
                }),
                json!({
                    "type": 500, "subtype": 0, "id": 3, "title": "歌单", "subtitle": "张三",
                    "cover": "http://qpic.y.qq.com/music_cover/a.jpg",
                    "cnt": 42, "miscellany": {"song_cnt": 10}
                }),
            ],
        )];
        let cards = exclusive_cards(&shelves, &HashMap::new());
        assert_eq!(cards.len(), 3);

        assert_eq!(cards[0].kind, CardKind::Mix);
        assert_eq!(cards[0].title, "合集");
        assert_eq!(cards[0].songs.len(), 1);
        assert_eq!(cards[0].songs[0].mid, "m1");
        assert_eq!(
            cards[0].cover.as_deref(),
            Some("https://y.qq.com/music/common/upload/c.jpg")
        );

        assert_eq!(cards[1].kind, CardKind::Song);
        assert_eq!(cards[1].title, "Single");
        assert_eq!(cards[1].subtitle, "歌手");
        assert_eq!(cards[1].songs[0].mid, "m2");
        assert_eq!(
            cards[1].cover.as_deref(),
            Some("https://y.gtimg.cn/music/photo_new/T002R300x300M000albumMid123456.jpg")
        );

        assert_eq!(cards[2].kind, CardKind::Playlist);
        assert!(cards[2].songs.is_empty());
        let playlist = cards[2].playlist.as_ref().expect("playlist");
        assert_eq!((playlist.id, playlist.count, playlist.plays), (3, 10, 42));
        assert_eq!(playlist.creator, "张三");
        assert_eq!(
            playlist.cover.as_deref(),
            Some("https://qpic.y.qq.com/music_cover/a.jpg")
        );
        assert_eq!(
            cards[2].cover.as_deref(),
            Some("https://qpic.y.qq.com/music_cover/a.jpg")
        );
    }

    #[test]
    fn exclusive_mix_prefers_fetched_details() {
        let detail: Song = serde_json::from_value(json!({
            "id": 21, "mid": "detailMid", "name": "详情歌名", "interval": 123,
            "singer": [{"name": "详情歌手"}],
            "album": {"name": "详情专辑", "mid": "albumMid123456"}
        }))
        .expect("detail");
        let mut details = HashMap::new();
        details.insert(21, detail);
        let shelves = vec![shelf(
            315,
            vec![json!({
                "type": 200, "subtype": 206, "id": 9, "title": "合集",
                "card_extra_info": {"SongList": [{"ID": 21, "MID": "rawMid", "Name": "Raw"}], "Tracks": []}
            })],
        )];
        let cards = exclusive_cards(&shelves, &details);
        assert_eq!(cards.len(), 1);
        assert_eq!(cards[0].songs[0].mid, "detailMid");
        assert_eq!(cards[0].songs[0].duration, 123.0);
        assert_eq!(
            cards[0].cover.as_deref(),
            Some("https://y.gtimg.cn/music/photo_new/T002R300x300M000albumMid123456.jpg")
        );
    }

    #[test]
    fn groups_fill_songs_from_details() {
        let mut details = HashMap::new();
        details.insert(
            21,
            serde_json::from_value::<Song>(json!({
                "id": 21, "mid": "g1", "name": "G1", "interval": 100,
                "singer": [{"name": "A"}], "album": {"name": "B"}
            }))
            .expect("song"),
        );
        details.insert(
            22,
            serde_json::from_value::<Song>(json!({
                "id": 22, "mid": "g2", "name": "G2", "interval": 100
            }))
            .expect("song"),
        );
        let shelves = vec![
            shelf(
                207,
                vec![
                    json!({"type": 200, "id": 21, "cover": "https://y.qq.com/music/common/upload/g.jpg"}),
                    json!({"type": 200, "id": 22, "cover": ""}),
                    json!({"type": 200, "id": 23}),
                ],
            ),
            shelf(
                207,
                vec![
                    json!({"type": 200, "id": 21, "cover": "https://y.qq.com/music/common/upload/g.jpg"}),
                    json!({"type": 200, "id": 22, "cover": ""}),
                    json!({"type": 200, "id": 23}),
                ],
            ),
        ];
        let out = groups_module(&shelves, &details);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].title, "为你推荐");
        assert_eq!(out[0].songs.len(), 2);
        assert_eq!(
            out[0].cover.as_deref(),
            Some("https://y.qq.com/music/common/upload/g.jpg")
        );
    }

    #[test]
    fn podcasts_keep_only_audio_card_types() {
        let shelves = vec![shelf(
            272,
            vec![
                json!({
                    "type": 400, "id": 1, "title": "节目一", "subtitle": "主播",
                    "cover": "http://y.gtimg.cn/p.jpg"
                }),
                json!({"type": 500, "id": 2, "title": "歌单", "subtitle": "x"}),
                json!({
                    "type": 1700, "id": 3, "title": "", "subtitle": "节目二",
                    "cover": "https://evil.example.com/x.jpg"
                }),
            ],
        )];
        let out = podcasts_module(&shelves);
        assert_eq!(out.len(), 2);
        assert_eq!(out[0].id, 1);
        assert_eq!(out[0].cover.as_deref(), Some("https://y.gtimg.cn/p.jpg"));
        assert_eq!(out[1].title, "节目二");
        assert_eq!(out[1].cover, None);
    }

    #[test]
    fn daily_card_is_split_from_personal_playlists() {
        let shelves = vec![shelf(
            300,
            vec![
                json!({
                    "type": 500, "subtype": 0, "id": 100, "title": "每日30首",
                    "subtitle": "推荐", "cover": "https://y.qq.com/music/common/upload/d.jpg",
                    "miscellany": {"dirid": 7, "song_cnt": 30}
                }),
                json!({
                    "type": 500, "subtype": 0, "id": 101, "title": "我的歌单",
                    "subtitle": "", "cover": "http://y.qq.com/music/common/upload/p.jpg",
                    "cnt": "9", "miscellany": {"song_cnt": 20}
                }),
            ],
        )];
        let (daily, personal) = feed_playlists(&shelves);
        let daily = daily.expect("daily");
        assert_eq!((daily.id, daily.dirid), (100, 7));
        assert_eq!(personal.len(), 1);
        assert_eq!(personal[0].id, 101);
        assert_eq!(personal[0].creator, "根据你的口味");
        assert_eq!(personal[0].count, 20);
        assert_eq!(personal[0].plays, 9);
        assert_eq!(
            personal[0].cover.as_deref(),
            Some("https://y.qq.com/music/common/upload/p.jpg")
        );
    }

    #[test]
    fn own_playlists_keep_metadata_and_only_accept_public_covers() {
        let base = SongList {
            id: 42,
            title: "Ryō的2026年度歌单".into(),
            picurl: "http://y.gtimg.cn/music/photo_new/T002R300x300M000abc.jpg".into(),
            songnum: 12,
            listennum: 34,
            ..Default::default()
        };
        let item = own_collection(&base, "", "我创建的").expect("collection");
        assert_eq!(item.id, 42);
        assert_eq!(item.title, "Ryō的2026年度歌单");
        assert_eq!(item.creator, "我创建的");
        assert_eq!(item.count, 12);
        assert_eq!(item.plays, 34);
        assert_eq!(
            item.cover.as_deref(),
            Some("https://y.gtimg.cn/music/photo_new/T002R300x300M000abc.jpg")
        );

        let fallback = SongList {
            id: 7,
            title: "收藏歌单".into(),
            picurl: "https://evil.invalid/cover.jpg".into(),
            ..Default::default()
        };
        let item = own_collection(
            &fallback,
            "http://y.qq.com/music/common/upload/fallback.jpg",
            "我收藏的",
        )
        .expect("collection");
        assert_eq!(
            item.cover.as_deref(),
            Some("https://y.qq.com/music/common/upload/fallback.jpg")
        );
        assert!(own_collection(&SongList::default(), "", "我创建的").is_none());
    }

    #[test]
    fn songs_module_dedupes_and_caps() {
        let song = |mid: &str| QqSong {
            title: "T".into(),
            artist: "A".into(),
            album: "B".into(),
            mid: mid.into(),
            duration: 1.0,
            album_mid: String::new(),
        };
        let module = songs_module(
            "flow",
            "",
            "For You",
            vec![song("a"), song("a"), song(""), song("b")],
            6,
        )
        .expect("module");
        match module {
            PhoneModule::Songs {
                key, title, songs, ..
            } => {
                assert_eq!(key, "flow");
                assert_eq!(title, "为你推荐");
                assert_eq!(songs.len(), 2);
            }
            _ => panic!("expected songs module"),
        }
        assert!(songs_module("flow", "t", "s", Vec::new(), 6).is_none());
    }

    #[test]
    fn home_without_login_is_none() {
        if super::super::provided_client().is_ok() {
            return;
        }
        assert!(home().is_none());
    }
}
