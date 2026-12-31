//! Anonymous QQ Music catalog reads. These fixed requests never include
//! local library data, search terms, or account information.
//! Public field mappings follow YAQMC/qm-api-rs at
//! 0245f09606b559005835724e3af0a83b0afe5cb1 (see docs/qm-api-notices.md).

// The old public recommendations page is retired; its anonymous discovery
// feed is retained for the catalog-protocol tests, and `Collection` is still
// shared with the mobile recommendations and rankings. Allow the non-test
// dead-code lint for the retired helpers.
#![cfg_attr(not(test), allow(dead_code))]

use std::time::Duration;

use serde_json::{Value, json};
use ureq::Agent;

use crate::library::QqSong;

const ENDPOINT: &str = "https://u.y.qq.com/cgi-bin/musicu.fcg";
const PLAYLISTS: usize = 12;
const RESPONSE_LIMIT: u64 = 2 * 1024 * 1024;
const INVALID: &str = "QQ 音乐推荐内容格式有误，请稍后重试";
const UNAVAILABLE: &str = "QQ 音乐暂时无法提供推荐内容，请稍后重试";

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Collection {
    pub id: i64,
    pub title: String,
    pub creator: String,
    pub plays: u64,
    pub count: u32,
    /// Metadata only. The separate artwork loader decides which origins to trust.
    pub cover: Option<String>,
}

#[derive(Clone, Copy)]
enum Feed {
    Playlists,
    NewSongs,
}

impl Feed {
    fn payload(self) -> Value {
        let (module, method, param) = match self {
            Self::Playlists => (
                "music.playlist.PlaylistSquare",
                "GetRecommendFeed",
                json!({"From": 0, "Size": PLAYLISTS}),
            ),
            Self::NewSongs => (
                "newsong.NewSongServer",
                "get_new_song_info",
                json!({"type": 5}),
            ),
        };
        json!({
            "comm": {"ct": 24, "cv": 0},
            "req_0": {"module": module, "method": method, "param": param}
        })
    }

    fn fetch(self) -> Result<Vec<u8>, String> {
        let agent: Agent = Agent::config_builder()
            .https_only(true)
            .proxy(None)
            .max_redirects(0)
            .http_status_as_error(false)
            .timeout_connect(Some(Duration::from_secs(5)))
            .timeout_global(Some(Duration::from_secs(15)))
            .max_response_header_size(32 * 1024)
            .build()
            .into();
        let mut response = agent
            .post(ENDPOINT)
            .header("Accept", "application/json")
            .header("Accept-Encoding", "identity")
            .send_json(self.payload())
            .map_err(request_error)?;
        match response.status().as_u16() {
            200 => (),
            429 => return Err("获取推荐过于频繁，请稍后重试".into()),
            code => return Err(format!("QQ 音乐推荐暂不可用（HTTP {code}）")),
        }
        response
            .body_mut()
            .with_config()
            .limit(RESPONSE_LIMIT)
            .read_to_vec()
            .map_err(request_error)
    }
}

fn request_error(error: ureq::Error) -> String {
    match error {
        ureq::Error::Timeout(_) => "获取 QQ 音乐推荐超时，请检查网络后重试",
        ureq::Error::BodyExceedsLimit(_) => "QQ 音乐推荐内容超过 2 MiB",
        _ => "无法读取 QQ 音乐推荐，请检查网络后重试",
    }
    .into()
}

fn text(value: &Value) -> Option<&str> {
    let s = value.as_str()?.trim();
    (!s.is_empty() && !s.chars().any(char::is_control)).then_some(s)
}

fn number(value: &Value) -> Option<u64> {
    value.as_u64().or_else(|| {
        let s = text(value)?;
        if !s.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        s.parse().ok()
    })
}

fn rows<T>(
    body: &[u8],
    field: &str,
    limit: usize,
    parse: fn(&Value) -> Option<T>,
) -> Result<Vec<T>, String> {
    let root: Value = serde_json::from_slice(body.strip_prefix(b"\xef\xbb\xbf").unwrap_or(body))
        .map_err(|_| INVALID)?;
    let request = &root["req_0"];
    let data = &request["data"];
    if number(&root["code"]) != Some(0)
        || number(&request["code"]) != Some(0)
        || data
            .get("retcode")
            .is_some_and(|code| number(code) != Some(0))
    {
        return Err(UNAVAILABLE.into());
    }
    let items = data[field].as_array().ok_or(INVALID)?;
    // Skip damaged individual rows without confusing a schema change with
    // an empty result. Never sort or deduplicate a ranked feed.
    let result: Vec<_> = items.iter().filter_map(parse).take(limit).collect();
    if result.is_empty() && !items.is_empty() {
        return Err(INVALID.into());
    }
    Ok(result)
}

fn collection(item: &Value) -> Option<Collection> {
    let basic = &item["Playlist"]["basic"];
    let id = ["tid", "dissid", "id"]
        .iter()
        .find_map(|&key| i64::try_from(number(&basic[key])?).ok().filter(|&n| n > 0))?;
    let title = text(&basic["title"]).or_else(|| text(&basic["dissname"]))?;
    let creator = text(&basic["creator"]["nick"])
        .or_else(|| text(&basic["creator_nick"]))
        .unwrap_or_default();
    let cover = &basic["cover"];
    let cover = [
        "medium_url",
        "url",
        "big_url",
        "default_url",
        "small_url",
        "PhotoUrl",
        "photo_url",
    ]
    .iter()
    .find_map(|&key| text(&cover[key]))
    .or_else(|| text(cover))
    .or_else(|| text(&basic["picurl"]))
    .filter(|url| url.len() <= 4096)
    .map(str::to_owned);
    let metric = |keys: &[&str]| {
        keys.iter()
            .find_map(|&key| number(&basic[key]))
            .unwrap_or(0)
    };
    Some(Collection {
        id,
        title: title.to_owned(),
        creator: creator.to_owned(),
        plays: metric(&["play_cnt", "playCnt", "listennum"]),
        count: u32::try_from(metric(&["song_cnt", "songNum", "songnum"])).unwrap_or(0),
        cover,
    })
}

fn name(value: &Value) -> Option<&str> {
    text(value)
        .or_else(|| text(&value["name"]))
        .or_else(|| text(&value["title"]))
}

fn song(row: &Value) -> Option<QqSong> {
    let mid = text(&row["mid"])?;
    if mid.len() > 64 || !mid.bytes().all(|c| c.is_ascii_alphanumeric()) {
        return None;
    }
    let full = text(&row["name"]);
    let base = text(&row["title"]).or(full)?;
    let edition = ["versionName", "songVersion", "version"]
        .iter()
        .find_map(|&key| text(&row[key]).filter(|s| s.chars().any(char::is_alphabetic)));
    let artist = match &row["singer"] {
        Value::Array(credits) => credits
            .iter()
            .filter_map(name)
            .collect::<Vec<_>>()
            .join(" / "),
        single => name(single).unwrap_or_default().to_owned(),
    };
    let duration = row["interval"]
        .as_f64()
        .or_else(|| text(&row["interval"])?.parse().ok())
        .filter(|&s| s > 0.0 && s <= 86_400.0)
        .unwrap_or(0.0) as f32;
    Some(QqSong {
        mid: mid.to_owned(),
        title: crate::qm_catalog::online_title(row, base, full, edition),
        artist,
        album: name(&row["album"]).unwrap_or_default().to_owned(),
        duration,
        album_mid: album_mid(row),
    })
}

fn album_mid(row: &Value) -> String {
    let direct = ["album_mid", "albummid", "albumMid", "pmid"]
        .iter()
        .find_map(|key| text(&row[*key]));
    let nested = row["album"].get("mid").and_then(text);
    direct
        .or(nested)
        .map(crate::qq_cover::clean_album_mid)
        .unwrap_or_default()
}

pub(crate) fn playlists() -> Result<Vec<Collection>, String> {
    if let Some(rows) = crate::qq_catalog_port::playlists() {
        return Ok(rows);
    }
    rows(&Feed::Playlists.fetch()?, "List", PLAYLISTS, collection)
}

pub(crate) fn new_songs() -> Result<Vec<QqSong>, String> {
    if let Some(rows) = crate::qq_catalog_port::new_songs() {
        return Ok(rows);
    }
    rows(&Feed::NewSongs.fetch()?, "songlist", usize::MAX, song)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn response(data: Value) -> Vec<u8> {
        serde_json::to_vec(&json!({"code": 0, "req_0": {"code": "0", "data": data}})).unwrap()
    }

    #[test]
    fn requests_contain_only_the_public_feed_selection() {
        assert_eq!(
            Feed::Playlists.payload(),
            json!({
                "comm": {"ct": 24, "cv": 0},
                "req_0": {"module": "music.playlist.PlaylistSquare", "method": "GetRecommendFeed",
                    "param": {"From": 0, "Size": 12}}
            })
        );
        assert_eq!(
            Feed::NewSongs.payload(),
            json!({
                "comm": {"ct": 24, "cv": 0},
                "req_0": {"module": "newsong.NewSongServer", "method": "get_new_song_info",
                    "param": {"type": 5}}
            })
        );
    }

    #[test]
    fn playlist_cards_keep_order_aliases_counts_and_the_medium_cover() {
        let cover = "http://qpic.y.qq.com/music_cover/sample/600?n=1";
        let mut items = vec![
            json!({"Playlist":{"basic":{
                "tid":"9012","title":" 初雪 ","creator":{"nick":"甲"},
                "play_cnt":"4294967300","song_cnt":15,
                "cover":{"url":"other","medium_url":cover}
            }}}),
            json!({"Playlist":{"basic":{"tid":-1,"title":"无效编号"}}}),
            json!({"Playlist":{"basic":{
                "dissid":42,"dissname":"早晨","creator_nick":"乙",
                "listennum":51,"songnum":"9","picurl":"fallback"
            }}}),
        ];
        items.extend((1..=15).map(|id| json!({"Playlist":{"basic":{"id":id,"title":"合辑"}}})));
        let result = rows(
            &response(json!({"List":items})),
            "List",
            PLAYLISTS,
            collection,
        )
        .unwrap();
        assert_eq!(result.len(), 12);
        assert_eq!(
            result[0],
            Collection {
                id: 9012,
                title: "初雪".into(),
                creator: "甲".into(),
                plays: 4_294_967_300,
                count: 15,
                cover: Some(cover.into()),
            }
        );
        assert_eq!(result[1].id, 42);
        assert_eq!(result[1].creator, "乙");
        assert_eq!((result[1].plays, result[1].count), (51, 9));
        assert_eq!(result[1].cover.as_deref(), Some("fallback"));
        assert_eq!(result[11].id, 10);
        assert!(result[11].cover.is_none());
    }

    #[test]
    fn songs_preserve_distinct_editions_repeated_mids_and_credits() {
        let input = response(json!({"songlist":[
            {"mid":"T1","title":"季节","name":"季节 (Live in Shanghai)","version":3,
             "singer":[{"name":"甲"},{"title":"乙"}],"album":{"name":"新专辑"},"interval":"201.5"},
            {"mid":"../wrong","title":"无效"},
            {"mid":"T2","name":"河流","version":"3","singer":"丙","album":"夜晚","interval":-1},
            {"title":"无歌曲标识","album":{"mid":"AB"}},
            {"mid":"T1","title":"季节","version":0,"interval":210}
        ]}));
        let result = rows(&input, "songlist", usize::MAX, song).unwrap();
        assert_eq!(result.len(), 3);
        assert_eq!(result[0].title, "季节 (Live in Shanghai)");
        assert_eq!(result[0].artist, "甲 / 乙");
        assert_eq!(result[0].album, "新专辑");
        assert_eq!(result[0].duration, 201.5);
        assert_eq!(result[1].title, "河流 (Live)");
        assert_eq!(result[1].artist, "丙");
        assert_eq!(result[1].duration, 0.);
        assert_eq!(result[2].mid, result[0].mid);
        assert_eq!(result[2].title, "季节");
    }

    #[test]
    fn malformed_and_failed_responses_do_not_masquerade_as_empty_success() {
        let parse = |bytes: &[u8]| rows(bytes, "songlist", usize::MAX, song);
        assert!(parse(&response(json!({"songlist":[]}))).unwrap().is_empty());
        assert!(parse(b"bad json").is_err());
        assert!(parse(&response(json!({"songlist":{}}))).is_err());
        assert!(parse(&response(json!({"songlist":[null,{"mid":""}]}))).is_err());
        assert!(parse(&response(json!({"List":[]}))).is_err());
        assert!(parse(&response(json!({"retcode":8,"songlist":[]}))).is_err());
        for (outer, inner) in [(1, 0), (0, 8)] {
            let body = json!({"code":outer,"req_0":{"code":inner,"data":{"songlist":[]}},
                "message":"internal service detail"});
            assert_eq!(parse(body.to_string().as_bytes()).unwrap_err(), UNAVAILABLE);
        }
    }

    #[test]
    #[ignore = "reads the two public QQ Music metadata feeds"]
    fn public_discovery() {
        let cards = playlists().unwrap();
        let songs = new_songs().unwrap();
        assert!((1..=PLAYLISTS).contains(&cards.len()));
        assert!(cards.iter().all(|c| c.id > 0 && !c.title.is_empty()));
        assert!(!songs.is_empty());
        assert!(
            songs
                .iter()
                .all(|s| !s.mid.is_empty() && !s.title.is_empty())
        );
        println!(
            "QQ Music public metadata: {} playlists, {} new songs",
            cards.len(),
            songs.len()
        );
    }
}
