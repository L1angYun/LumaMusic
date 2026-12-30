// SPDX-License-Identifier: GPL-3.0-or-later
// Adapted from the YAQMC/qm-api-rs contributors' public catalog models
// https://github.com/YAQMC/qm-api-rs/tree/2ebb8d6324e72a3130890831fa0d6b6c750a89fe/src/models
// Modified by Luma Music contributors on 2026-12-28. Reduced to catalog
// metadata, borrowed rows, bounded integer codes and added QqSong conversion.
// See docs/qm-api-notices.md for upstream files and license details.

//! Read songlist details and normalize editions in search and personal queries.
//! Export traversal and support for other formats live in `qq`.

use serde::{Deserialize, Deserializer};
use serde_json::Value;

use crate::{library::QqSong, qq};

// Adapted from models/songlist.rs. Borrow the actual array so a declared size
// (possibly the total for multiple pages) never allocates or truncates rows.
struct GetSonglistDetailResponse<'a> {
    info: SongList<'a>,
    songs: &'a [Value],
}

impl<'a> GetSonglistDetailResponse<'a> {
    fn read(root: &'a Value) -> Option<Self> {
        let info = root.get("dirinfo").or_else(|| root.get("info"))?;
        let songs = root.get("songlist").or_else(|| root.get("songs"))?;
        Some(Self {
            info: SongList::deserialize(info).ok()?,
            songs: songs.as_array()?,
        })
    }
}

// Reduced models/base.rs. Require a playlist name field to leave generic
// exports with unrelated "info" objects to the existing importer.
#[derive(Deserialize)]
struct SongList<'a> {
    #[serde(
        alias = "dissname",
        alias = "dirName",
        alias = "dirname",
        alias = "name"
    )]
    title: &'a str,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Singer<'a> {
    #[serde(
        alias = "singerName",
        alias = "singer_name",
        alias = "singername",
        alias = "artistName"
    )]
    name: &'a str,
    title: &'a str,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Album<'a> {
    #[serde(alias = "albumName")]
    name: &'a str,
    title: &'a str,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Song<'a> {
    name: &'a str,
    title: &'a str,
    #[serde(rename = "songName", alias = "songname", alias = "song_name")]
    song_name: &'a str,
    #[serde(rename = "trackName", alias = "track_name")]
    track_name: &'a str,
    #[serde(deserialize_with = "lenient_int")]
    version: u16,
}

// Adapted from models/mod.rs de::lenient_int. Fractional, negative and
// overflowing numbers cannot be safely interpreted as edition codes.
fn lenient_int<'de, D: Deserializer<'de>>(de: D) -> Result<u16, D::Error> {
    let value = Value::deserialize(de)?;
    Ok(match value {
        Value::Number(number) => number
            .as_u64()
            .and_then(|n| u16::try_from(n).ok())
            .unwrap_or(0),
        Value::String(text) => text.trim().parse::<u16>().unwrap_or(0),
        _ => 0,
    })
}

fn label<'a>(name: &'a str, title: &'a str) -> &'a str {
    let name = name.trim();
    if name.is_empty() { title.trim() } else { name }
}

fn singer_name(value: &Value) -> Option<&str> {
    if let Some(name) = value.as_str() {
        return Some(name.trim());
    }
    let singer = Singer::deserialize(value).ok()?;
    Some(label(singer.name, singer.title))
}

pub(crate) fn song(row: &Value) -> QqSong {
    // Keep one path for validating MIDs, interpreting time units, and reading
    // legacy nested rows. A malformed row must not discard its neighbours.
    let mut track = qq::json_song(row);
    let row = qq::song_layers(row).next().unwrap_or(row);
    let Ok(model) = Song::deserialize(row) else {
        return track;
    };
    let base = label(
        model.title,
        label(model.track_name, label(model.song_name, model.name)),
    );
    if base.is_empty() {
        return track;
    }
    // Some exports mix objects and strings in the same array. Read each
    // independently so a missing singer or album cannot erase a version code.
    if let Some(singers) = row.get("singer").and_then(Value::as_array) {
        let names: Vec<_> = singers
            .iter()
            .filter_map(singer_name)
            .filter(|name| !name.is_empty())
            .collect();
        if !names.is_empty() {
            track.artist = names.join(" / ");
        }
    }
    if let Some(album) = row.get("album").and_then(|v| Album::deserialize(v).ok()) {
        let name = label(album.name, album.title);
        if !name.is_empty() {
            track.album = name.to_owned();
        }
    }
    apply_edition(&mut track.title, base, model.version);
    track
}

/// Online search responses use their own validated strings and identifier rules.
/// A field named "version" can have other meanings in these responses.
/// Only use explicit known edition codes when an edition label is absent.
pub fn online_title(row: &Value, base: &str, full: Option<&str>, edition: Option<&str>) -> String {
    let mut result = qq::display_title(base, full, edition);
    if result == base
        && let Ok(song) = Song::deserialize(row)
        && matches!(song.version, 3 | 52)
    {
        apply_edition(&mut result, base, song.version);
    }
    result
}

pub(crate) fn apply_edition(title: &mut String, base: &str, version: u16) {
    // A supplied edition suffix is more specific than a numeric category.
    // When only a code survives, keep even unknown editions distinct from
    // the studio recording. Codes 3 and 52 are documented on upstream Song.
    if version != 0 && title.as_str() == base && !qq::has_edition_suffix(base) {
        let edition = match version {
            3 => "Live",
            52 => "女声版",
            code => &format!("版本 {code}"),
        };
        *title = qq::display_title(base, None, Some(edition));
    }
}

pub(crate) fn playlist(root: &Value) -> Option<(String, Vec<QqSong>)> {
    let data = GetSonglistDetailResponse::read(root)?;
    let title = data.info.title.trim().to_owned();
    Some((title, data.songs.iter().map(song).collect()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn actual_rows_keep_order_repeats_and_different_editions() {
        let row = json!({
            "mid": " A123 ", "name": "潮声", "version": " 3 ", "interval": "201",
            "singer": [{"singer_name":" 甲 "}, {"title":"乙"}, {"singerName":"丙"}],
            "album": {"albumName":" 室内录音 "}
        });
        let detail = json!({
            "dirinfo": {"dirName":" 测试歌单 "}, "songlist_size": 1,
            "total_song_num": "999999999999999999999999",
            "songlist": [row, {"title":"潮声（现场版）","name":"潮声","version":3},
                {"name":"潮声","version":52}, {"name":"潮声","version":0}, row]
        });
        let (name, songs) = playlist(&detail).unwrap();
        assert_eq!(name, "测试歌单");
        assert_eq!(songs.len(), 5);
        assert_eq!(songs[0], songs[4]);
        assert_eq!(songs[0].title, "潮声 (Live)");
        assert_eq!(songs[0].artist, "甲 / 乙 / 丙");
        assert_eq!(songs[0].album, "室内录音");
        assert_eq!(songs[0].duration, 201.);
        assert_eq!(songs[0].mid, "A123");
        assert_eq!(songs[1].title, "潮声（现场版）");
        assert_eq!(songs[2].title, "潮声 (女声版)");
        assert_eq!(songs[3].title, "潮声");
    }

    #[test]
    fn irregular_rows_fall_back_individually_and_keep_metadata() {
        let detail = json!({"info":{"dissname":"混合"}, "size": -1, "songs":[
            {"track":{"songName":"甲","songH5Url":"https://y.qq.com/n/ryqq/songDetail/Ab1",
                "durationMs":12000,"singerName":"歌手"}},
            null,
            {"name":"乙","version":71,"mid":"../bad","album":{"title":"专辑"}},
            {"title":"丙","name":"丙（伴奏）","version":3},
            {"title":"丁","versionName":"独唱版","version":52}
        ]});
        let (name, songs) = playlist(&detail).unwrap();
        assert_eq!(name, "混合");
        assert_eq!(songs.len(), 5);
        assert_eq!(songs[0].mid, "Ab1");
        assert_eq!(songs[0].duration, 12.);
        assert_eq!(songs[0].artist, "歌手");
        assert_eq!(songs[1], QqSong::default());
        assert_eq!(songs[2].title, "乙 (版本 71)");
        assert!(songs[2].mid.is_empty());
        assert_eq!(songs[2].album, "专辑");
        assert_eq!(songs[3].title, "丙（伴奏）");
        assert_eq!(songs[4].title, "丁 (独唱版)");
    }

    #[test]
    fn numeric_edition_preserves_subtitles_and_avoids_duplicate_version_labels() {
        for (title, expected) in [
            ("曲 (电影片尾曲)", "曲 (电影片尾曲) (Live)"),
            ("Long Live", "Long Live (Live)"),
            ("曲现场版", "曲现场版"),
            ("曲（现场版）", "曲（现场版）"),
            ("曲 (Live at Hall)", "曲 (Live at Hall)"),
        ] {
            let row = song(&json!({"title":title, "version":3}));
            assert_eq!(row.title, expected);
        }
    }

    #[test]
    fn mixed_credits_and_album_strings_keep_the_numeric_edition() {
        let song = song(&json!({
            "name": "合奏", "version": "3", "album": "专辑",
            "singer": ["甲", null, {"singer_name":"乙"}, {"title":" 丙 "}]
        }));
        assert_eq!(song.title, "合奏 (Live)");
        assert_eq!(song.album, "专辑");
        assert_eq!(song.artist, "甲 / 乙 / 丙");
    }

    #[test]
    fn malformed_codes_and_unrelated_exports_do_not_invent_editions() {
        for version in [
            json!(-3),
            json!(3.8),
            json!(65536),
            json!("999999999999999999999"),
            Value::Null,
        ] {
            let detail =
                json!({"info":{"title":"清单"},"songs":[{"title":"曲目","version":version}]});
            assert_eq!(playlist(&detail).unwrap().1[0].title, "曲目");
        }
        assert!(playlist(&json!({"songs":[{"title":"甲"}]})).is_none());
        assert!(playlist(&json!({"dirinfo":{"title":"清单"},"songlist":{}})).is_none());
        assert!(playlist(&json!({"info":{"unrelated":true},"songs":[]})).is_none());
    }
}
