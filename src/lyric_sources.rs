//! Explicit, single-track lyric lookups. Run these blocking calls on a worker.
//! https://github.com/amll-dev/amll-ttml-db/wiki/使用歌词
//! https://lrclib.net/docs#api-v2-beta

use serde_json::Value;
use std::{
    sync::{
        Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};
use ureq::{Agent, http::HeaderMap};

const USER_AGENT: &str = concat!(
    "Luma Music v",
    env!("CARGO_PKG_VERSION"),
    " (https://github.com/L1angYun/LumaMusic)"
);
const AMLL: &str =
    "https://raw.githubusercontent.com/amll-dev/amll-ttml-db/refs/heads/main/qq-lyrics";
const SEARCH: &str = "https://lrclib.net/api/v2/search";
const RECORD: &str = "https://lrclib.net/api/get";
const INVALID: &str = "歌词服务返回的数据无法识别";
const MAX_BYTES: usize = 2 * 1024 * 1024;

#[derive(Clone, Debug)]
pub struct Candidate {
    pub id: u64,
    pub title: String,
    pub artist: String,
    pub album: String,
    pub seconds: f32,
    pub synced: bool,
}

enum Kind {
    Ttml,
    Summary,
    Record,
}

// One in-flight request per service. A 429/503 sets a shared deadline for
// subsequent user actions, including both LRCLIB endpoints. Never self-retry.
static NEXT_LRC: Mutex<Option<Instant>> = Mutex::new(None);
static NEXT_AMLL: Mutex<Option<Instant>> = Mutex::new(None);

fn check_status(
    status: u16,
    headers: &HeaderMap,
    next: &mut Option<Instant>,
) -> Result<bool, String> {
    match status {
        200 => Ok(true),
        404 => Ok(false),
        300..=399 => Err("歌词服务要求跳转，已取消请求".into()),
        429 | 503 => {
            let seconds = headers
                .get("retry-after")
                .and_then(|v| v.to_str().ok()?.trim().parse::<u64>().ok())
                .unwrap_or(if status == 429 { 30 } else { 2 })
                .max(1);
            let wait = Duration::from_secs(seconds)
                .saturating_add(Duration::from_millis(fastrand::u64(50..=300)));
            let now = Instant::now();
            *next = Some(
                now.checked_add(wait)
                    .unwrap_or(now + Duration::from_secs(86400)),
            );
            Err(format!(
                "歌词服务繁忙，请在 {} 秒后重试",
                seconds.saturating_add(1)
            ))
        }
        400 => Err("请检查歌曲名称和歌手后重试".into()),
        _ => Err("歌词服务暂不可用，请稍后重试".into()),
    }
}

fn get(url: &str, kind: Kind, active: &AtomicBool) -> Result<Option<Vec<u8>>, String> {
    let json = !matches!(kind, Kind::Ttml);
    let gate = if json { &NEXT_LRC } else { &NEXT_AMLL };
    let mut next = gate.try_lock().map_err(|_| "请等待上一次歌词查询完成")?;
    if let Some(deadline) = *next {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining > Duration::from_millis(300) {
            return Err(format!("请在 {} 秒后再次查询歌词", remaining.as_secs() + 1));
        }
        if !remaining.is_zero() {
            std::thread::sleep(remaining);
        }
    }
    // An in-flight blocking call can finish after its dialog was closed.
    // Do not start another call after a throttle delay or a MID miss.
    if !active.load(Ordering::Relaxed) {
        return Err("已取消查询".into());
    }
    let agent: Agent = Agent::config_builder()
        .https_only(true)
        .proxy(None)
        .max_redirects(0)
        .http_status_as_error(false)
        .timeout_connect(Some(Duration::from_secs(5)))
        .timeout_global(Some(Duration::from_secs(12)))
        .max_response_header_size(32 * 1024)
        .build()
        .into();
    let response = agent
        .get(url)
        .header("User-Agent", USER_AGENT)
        .header("Accept", if json { "application/json" } else { "*/*" })
        .header("Accept-Encoding", "identity")
        .call();
    let pause = || Some(Instant::now() + Duration::from_millis(250));
    if json {
        *next = pause();
    }
    let mut response = response.map_err(|e| match e {
        ureq::Error::Timeout(_) => "歌词查询超时，请稍后重试",
        _ => "无法连接歌词服务，请检查网络",
    })?;
    if !check_status(response.status().as_u16(), response.headers(), &mut next)? {
        return Ok(None);
    }
    if json
        && !response
            .headers()
            .get("content-type")
            .and_then(|v| v.to_str().ok()?.split(';').next())
            .is_some_and(|v| v.trim().eq_ignore_ascii_case("application/json"))
    {
        return Err(INVALID.into());
    }
    let limit = if matches!(kind, Kind::Summary) {
        256 * 1024
    } else {
        MAX_BYTES
    };
    let body = response
        .body_mut()
        .with_config()
        .limit(limit as u64)
        .read_to_vec();
    if json {
        *next = pause();
    }
    Ok(Some(body.map_err(|_| "歌词响应过大或读取失败")?))
}

/// Only an actual miss on all available identifiers is an unlisted version.
pub fn amll(mid: &str, id: Option<u64>, active: &AtomicBool) -> Result<Option<String>, String> {
    amll_with(mid, id, |url| get(url, Kind::Ttml, active))
}

fn amll_with(
    mid: &str,
    id: Option<u64>,
    mut fetch: impl FnMut(&str) -> Result<Option<Vec<u8>>, String>,
) -> Result<Option<String>, String> {
    let numeric = id.filter(|n| *n > 0).map(|n| n.to_string());
    if (mid.is_empty() && numeric.is_none())
        || mid.len() > 64
        || !mid.bytes().all(|b| b.is_ascii_alphanumeric())
    {
        return Err("请提供有效的 QQ 音乐歌曲标识".into());
    }
    for key in [
        (!mid.is_empty()).then_some(mid),
        numeric.as_deref().filter(|s| *s != mid),
    ]
    .into_iter()
    .flatten()
    {
        let Some(bytes) = fetch(&format!("{AMLL}/{key}.ttml"))? else {
            continue; // Only an HTTP 404 permits trying the other identifier.
        };
        let mut text = String::from_utf8(bytes).map_err(|_| INVALID)?;
        if text.starts_with('\u{feff}') {
            text.remove(0);
        }
        let valid = text.len() <= MAX_BYTES
            && roxmltree::Document::parse_with_options(
                &text,
                roxmltree::ParsingOptions {
                    allow_dtd: false,
                    nodes_limit: 100_000,
                },
            )
            .is_ok_and(|doc| doc.root_element().tag_name().name() == "tt");
        if !valid || crate::ttml::parse(&text).is_empty() {
            return Err("AMLL 未返回可用的 TTML 歌词".into());
        }
        return Ok(Some(text));
    }
    Ok(None)
}

fn search_url(title: &str, artist: &str) -> Result<String, String> {
    let (title, artist) = (title.trim(), artist.trim());
    if crate::qqview::contains_key(title) || crate::qqview::contains_key(artist) {
        return Err("请勿在歌词搜索框中输入授权信息".into());
    }
    if title.is_empty() {
        return Err("请输入歌曲名称".into());
    }
    if [title, artist]
        .iter()
        .any(|s| s.chars().count() > 256 || s.chars().any(char::is_control))
    {
        return Err("歌名和歌手各限 256 个字符，请去除换行等特殊字符".into());
    }
    let mut query = url::form_urlencoded::Serializer::new(String::new());
    query.append_pair("track_name", title);
    if !artist.is_empty() {
        query.append_pair("artist_name", artist);
    }
    Ok(format!("{SEARCH}?{}", query.finish()))
}

pub fn search(title: &str, artist: &str, active: &AtomicBool) -> Result<Vec<Candidate>, String> {
    let url = search_url(title, artist)?;
    let Some(bytes) = get(&url, Kind::Summary, active)? else {
        return Ok(Vec::new());
    };
    candidates(&bytes)
}

fn candidates(bytes: &[u8]) -> Result<Vec<Candidate>, String> {
    let doc: Value = serde_json::from_slice(bytes).map_err(|_| INVALID)?;
    let rows = doc.as_array().ok_or(INVALID)?;
    let mut results = Vec::<Candidate>::new();
    for row in rows.iter().take(20) {
        let Some(id) = row["id"].as_u64().filter(|id| *id > 0) else {
            continue;
        };
        let synced = row["hasSyncedLyrics"] == true;
        if row["instrumental"] == true
            || (!synced && row["hasPlainLyrics"] != true)
            || results.iter().any(|c| c.id == id)
        {
            continue;
        }
        let field = |key: &str| row[key].as_str().unwrap_or_default().trim();
        let title = field("trackName");
        let artist = field("artistName");
        let album = field("albumName");
        let seconds = row["duration"].as_f64().unwrap_or(0.) as f32;
        if title.is_empty()
            || !seconds.is_finite()
            || seconds < 0.
            || [title, artist, album]
                .iter()
                .any(|s| s.len() > 2048 || s.chars().any(char::is_control))
        {
            continue;
        }
        results.push(Candidate {
            id,
            title: title.into(),
            artist: artist.into(),
            album: album.into(),
            seconds,
            synced,
        });
    }
    Ok(results)
}

pub fn lrc(id: u64, active: &AtomicBool) -> Result<String, String> {
    if id == 0 {
        return Err("请选择有效的歌词版本".into());
    }
    let bytes = get(&format!("{RECORD}/{id}"), Kind::Record, active)?.ok_or("所选歌词已不可用")?;
    record(&bytes, id)
}

fn record(bytes: &[u8], id: u64) -> Result<String, String> {
    let doc: Value = serde_json::from_slice(bytes).map_err(|_| INVALID)?;
    if doc["id"].as_u64() != Some(id) {
        return Err("返回的歌曲与所选版本不符".into());
    }
    if doc["instrumental"] == true {
        return Err("所选版本为纯音乐".into());
    }
    for (key, timed) in [("syncedLyrics", true), ("plainLyrics", false)] {
        let Some(text) = doc[key].as_str() else {
            continue;
        };
        let text = text.trim_start_matches('\u{feff}');
        if text.len() > 512 * 1024
            || text.trim().is_empty()
            || text.trim_start().starts_with('<')
            || text.split(['\r', '\n']).any(|line| line.len() > 65_536)
            || text
                .chars()
                .any(|c| c == '\u{fffd}' || (c.is_control() && !matches!(c, '\n' | '\r' | '\t')))
        {
            continue;
        }
        if crate::library::parse_lrc(text)
            .first()
            .is_some_and(|l| !timed || l.time >= 0.)
        {
            return Ok(text.to_owned());
        }
    }
    Err("所选版本没有可用的歌词文本".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn amll_trusts_only_alphanumeric_keys_and_uses_numeric_id_after_404() {
        for bad in ["x/y", "../a", "x?z", "甲", " x", &"x".repeat(65)] {
            assert!(amll_with(bad, Some(42), |_| panic!("invalid MID")).is_err());
        }
        for id in [None, Some(0)] {
            assert!(amll_with("", id, |_| panic!("missing ID")).is_err());
        }
        let xml = r#"<tt><body><p begin="1s"><span begin="1.1s">甲</span></p></body></tt>"#;
        let mut seen = Vec::new();
        let result = amll_with("aB02", Some(42), |url| {
            seen.push(url.to_owned());
            Ok((seen.len() == 2).then(|| xml.as_bytes().to_vec()))
        });
        assert_eq!(result.unwrap().as_deref(), Some(xml));
        assert_eq!(
            seen,
            [format!("{AMLL}/aB02.ttml"), format!("{AMLL}/42.ttml")]
        );
        let mut calls = 0;
        assert_eq!(
            amll_with("42", Some(42), |_| {
                calls += 1;
                Ok(None)
            })
            .unwrap(),
            None
        );
        assert_eq!(calls, 1);
    }

    #[test]
    fn numeric_only_qq_links_and_bom_ttml_are_usable_without_an_empty_mid_lookup() {
        let xml = r#"<tt><body><p begin="1s">甲</p></body></tt>"#;
        let found = amll_with("", Some(73), |url| {
            assert_eq!(url, format!("{AMLL}/73.ttml"));
            Ok(Some(format!("\u{feff}{xml}").into_bytes()))
        });
        assert_eq!(found.unwrap().as_deref(), Some(xml));
        let mut seen = Vec::new();
        let miss = amll_with("A77", Some(77), |url| {
            seen.push(url.to_owned());
            Ok(None)
        });
        assert_eq!(miss.unwrap(), None);
        assert_eq!(
            seen,
            [format!("{AMLL}/A77.ttml"), format!("{AMLL}/77.ttml")]
        );
    }

    #[test]
    fn bad_responses_never_trigger_an_alternate_lookup() {
        for answer in [
            Err("网络不可用".to_owned()),
            Ok(Some(vec![0xff])),
            Ok(Some(b"<tt/>".to_vec())),
            Ok(Some(br#"<html><p begin="1s">a</p></html>"#.to_vec())),
        ] {
            let mut calls = 0;
            let result = amll_with("X", Some(2), |_| {
                calls += 1;
                answer.clone()
            });
            assert!(result.is_err());
            assert_eq!(calls, 1);
        }
    }

    #[test]
    fn search_only_sends_encoded_metadata_and_omits_empty_artist() {
        let url = search_url(" 甲 & #? ", "  ").unwrap();
        assert!(url.starts_with(&format!("{SEARCH}?track_name=")));
        let parsed = url::Url::parse(&url).unwrap();
        assert_eq!(parsed.query_pairs().count(), 1);
        assert_eq!(parsed.query_pairs().next().unwrap().1, "甲 & #?");
        assert_eq!(
            search_url("A+B", "02 / 03").unwrap(),
            format!("{SEARCH}?track_name=A%2BB&artist_name=02+%2F+03")
        );
        assert!(search_url(" ", "A").is_err());
        assert!(search_url("A\nB", "").is_err());
        assert!(USER_AGENT.contains(env!("CARGO_PKG_VERSION")));
    }

    #[test]
    fn lightweight_results_preserve_order_and_exclude_unavailable_versions() {
        let rows = json!([
            {"id":1, "trackName":"甲", "instrumental":true, "hasPlainLyrics":true},
            {"id":2, "trackName":"乙", "hasLyricsfile":true, "hasWordSync":true},
            {"id":3, "trackName":"丙", "artistName":"丁", "albumName":"戊",
             "duration":100.5, "hasSyncedLyrics":true, "hasPlainLyrics":false},
            {"id":3, "trackName":"丙", "hasPlainLyrics":true},
            {"id":4, "trackName":"己", "hasPlainLyrics":true, "hasSyncedLyrics":false}
        ]);
        let found = candidates(rows.to_string().as_bytes()).unwrap();
        assert_eq!(found.len(), 2);
        assert_eq!(
            (found[0].id, found[0].seconds, found[0].synced),
            (3, 100.5, true)
        );
        assert_eq!(found[0].title, "丙");
        assert_eq!(found[0].artist, "丁");
        assert_eq!(found[0].album, "戊");
        assert_eq!((found[1].id, found[1].synced), (4, false));
        assert!(candidates(b"{}").is_err());
    }

    #[test]
    fn selected_record_prefers_timings_and_rejects_different_ids() {
        let mut row = json!({"id":8,"syncedLyrics":"[00:01]甲","plainLyrics":"乙"});
        assert_eq!(record(row.to_string().as_bytes(), 8).unwrap(), "[00:01]甲");
        assert!(record(row.to_string().as_bytes(), 9).is_err());
        for invalid in [
            Value::Null,
            json!("  "),
            json!("错误时间"),
            json!("[00:01]\0甲"),
        ] {
            row["syncedLyrics"] = invalid;
            assert_eq!(record(row.to_string().as_bytes(), 8).unwrap(), "乙");
        }
        row["instrumental"] = json!(true);
        assert!(record(row.to_string().as_bytes(), 8).is_err());
    }

    #[test]
    fn redirects_are_rejected_and_retry_after_applies_to_future_actions() {
        let mut headers = HeaderMap::new();
        headers.insert("retry-after", "15".parse().unwrap());
        let mut next = None;
        assert!(!check_status(404, &headers, &mut next).unwrap());
        assert!(check_status(302, &headers, &mut next).is_err());
        assert!(next.is_none());
        for status in [429, 503] {
            let before = Instant::now();
            assert!(check_status(status, &headers, &mut next).is_err());
            assert!(next.unwrap() >= before + Duration::from_secs(15));
        }
    }
}
