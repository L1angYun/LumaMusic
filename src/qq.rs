//! Import a user-selected QQ Music playlist export. All matches refer to the local index.

use std::{
    collections::{HashMap, HashSet},
    fs::File,
    io::Read,
    path::Path,
};

use encoding_rs::{Encoding, GB18030};
use serde_json::Value;

use crate::library::{Playlist, Track};

const TITLES: &[&str] = &[
    "title",
    "songname",
    "song_name",
    "track name",
    "name",
    "歌名",
    "歌曲名",
    "歌曲名称",
    "歌曲",
    "标题",
];
const ARTISTS: &[&str] = &[
    "singer",
    "singers",
    "singername",
    "singer_name",
    "singerlist",
    "artist",
    "artists",
    "artist name",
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
    "专辑",
    "专辑名",
    "专辑名称",
    "所属专辑",
];
const TIMES: &[&str] = &[
    "interval",
    "duration",
    "duration_ms",
    "durationMs",
    "时长",
    "歌曲时长",
];
const LISTS: &[&str] = &[
    "songlist",
    "song_list",
    "songInfoList",
    "songInfo",
    "songs",
    "tracks",
    "tracklist",
    "musiclist",
    "歌曲列表",
    "歌曲",
];

#[derive(Default)]
struct Song {
    title: String,
    artist: String,
    album: String,
    duration: f32,
}

fn duration(s: &str) -> f32 {
    let parsed = s.trim().split(':').try_fold(0_f32, |sum, part| {
        Some(sum * 60. + part.parse::<f32>().ok()?)
    });
    match parsed {
        Some(t) if t.is_finite() && t > 36_000. => t / 1000.,
        Some(t) if t.is_finite() && t > 0. => t,
        _ => 0.,
    }
}

fn field<'a>(value: &'a Value, keys: &[&str]) -> Option<&'a Value> {
    let obj = value.as_object()?;
    keys.iter().find_map(|key| {
        obj.iter()
            .find(|(k, v)| k.eq_ignore_ascii_case(key) && !v.is_null() && v.as_str() != Some(""))
            .map(|(_, v)| v)
    })
}

fn label(v: &Value) -> Option<&str> {
    v.as_str()
        .or_else(|| field(v, &["name", "title", "singername", "albumname"])?.as_str())
}

fn json_song(row: &Value) -> Song {
    if let Some(s) = row.as_str() {
        return text_song(s);
    }
    let track = field(
        row,
        &["track", "musicData", "trackInfo", "songInfo", "song"],
    )
    .filter(|v| v.is_object())
    .unwrap_or(row);
    let get = |keys: &[&str]| field(track, keys).or_else(|| field(row, keys));
    let artist = match get(ARTISTS) {
        Some(Value::Array(list)) => list
            .iter()
            .filter_map(label)
            .collect::<Vec<_>>()
            .join(" / "),
        Some(other) => label(other).unwrap_or_default().to_owned(),
        None => String::new(),
    };
    let seconds = get(TIMES)
        .map(|v| match v.as_str() {
            Some(s) => duration(s),
            None => duration(&v.to_string()),
        })
        .unwrap_or_default();
    Song {
        title: get(TITLES).and_then(label).unwrap_or_default().to_owned(),
        artist,
        album: get(ALBUMS).and_then(label).unwrap_or_default().to_owned(),
        duration: seconds,
    }
}

fn json_list(text: &str, name: &mut String) -> Result<Vec<Song>, String> {
    let root: Value =
        serde_json::from_str(text).map_err(|e| format!("JSON 格式有误，第 {} 行", e.line()))?;
    let mut node = &root;
    // Accept the cdlist/dissname and req_0/data/dirinfo layouts, as well as flat exports.
    for _ in 0..12 {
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
            return Ok(rows.iter().map(json_song).collect());
        }
        let info = field(node, &["dirinfo", "dissinfo", "playlistInfo"]).unwrap_or(node);
        if let Some(title) = field(
            info,
            &[
                "dissname",
                "dirname",
                "playlistName",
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
        let next = field(node, LISTS)
            .or_else(|| {
                field(
                    node,
                    &[
                        "cdlist", "playlist", "data", "result", "req_0", "req", "list",
                    ],
                )
            })
            .or_else(|| {
                node.as_object()?
                    .values()
                    .find(|v| field(v, &["data"]).is_some())
            });
        let Some(next) = next else { break };
        node = next;
    }
    Err("没有找到 QQ 音乐歌单的歌曲列表".into())
}

fn table(text: &str, delimiter: u8) -> Result<Vec<Song>, String> {
    let mut reader = csv::ReaderBuilder::new()
        .delimiter(delimiter)
        .trim(csv::Trim::All)
        .flexible(true)
        .from_reader(text.as_bytes());
    let header = reader.headers().map_err(|_| "无法读取歌单表头")?;
    let col = |keys: &[&str]| {
        header
            .iter()
            .position(|s| keys.iter().any(|key| s.eq_ignore_ascii_case(key)))
    };
    let title = col(TITLES).ok_or("歌单表格缺少歌名列")?;
    let artist = col(ARTISTS).ok_or("歌单表格缺少歌手列，无法准确匹配同名歌曲")?;
    let album = col(ALBUMS);
    let time = col(TIMES);
    reader
        .records()
        .map(|record| {
            let row = record.map_err(|err| format!("无法读取歌单表格，{err}"))?;
            Ok(Song {
                title: row.get(title).unwrap_or_default().into(),
                artist: row.get(artist).unwrap_or_default().into(),
                album: album.and_then(|i| row.get(i)).unwrap_or_default().into(),
                duration: time
                    .and_then(|i| row.get(i))
                    .map(duration)
                    .unwrap_or_default(),
            })
        })
        .collect()
}

fn text_song(row: &str) -> Song {
    let Some((title, artist)) = row.rsplit_once(" - ").or_else(|| row.rsplit_once(" – ")) else {
        return Song::default();
    };
    let title = title
        .split_once(['.', '、'])
        .filter(|(idx, _)| idx.parse::<u32>().is_ok())
        .map_or(title, |(_, title)| title);
    Song {
        title: title.trim().into(),
        artist: artist.trim().into(),
        ..Song::default()
    }
}

fn normalize(s: &str) -> String {
    // Preserve version names such as "(Live)" and "(伴奏)".
    let narrow: String = s
        .chars()
        .map(|c| match c {
            '！'..='～' => char::from_u32(c as u32 - 0xfee0).unwrap_or(c),
            _ => c,
        })
        .collect();
    narrow
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

fn key(title: &str, artist: &str) -> Option<(String, Vec<String>)> {
    let title = normalize(title);
    let mut singers: Vec<_> = normalize(artist)
        .split(['/', '、', ';', ',', '&', '|'])
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .collect();
    if title.is_empty()
        || singers.is_empty()
        || singers
            .iter()
            .any(|s| matches!(s.as_str(), "未知艺术家" | "未知歌手" | "unknown artist"))
    {
        return None;
    }
    singers.sort_unstable();
    Some((title, singers))
}

fn select<'a>(song: &Song, candidates: &[&'a Track]) -> Option<&'a Track> {
    let album = normalize(&song.album);
    let mut best = None;
    let mut highest = 0;
    for &track in candidates {
        let known_time = song.duration > 0. && track.duration > 0.;
        if known_time && (track.duration - song.duration).abs() > 3. {
            continue;
        }
        let known_album = !album.is_empty() && !track.album.is_empty() && track.album != "未知专辑";
        if known_album && normalize(&track.album) != album {
            continue;
        }
        let score = 1 + 2 * u8::from(known_album) + u8::from(known_time);
        if score > highest {
            best = Some(track);
            highest = score;
        } else if score == highest {
            // Two recordings with equally strong metadata are ambiguous.
            best = None;
        }
    }
    best
}

fn match_text(
    text: &str,
    ext: &str,
    mut name: String,
    tracks: &[Track],
) -> Result<(Playlist, usize), String> {
    let text = text.trim_start_matches('\u{feff}').trim();
    let first = text.lines().next().unwrap_or_default();
    let songs = if ext == "json" || text.starts_with(['{', '[']) {
        json_list(text, &mut name)?
    } else if ext == "tsv" || first.contains('\t') {
        table(text, b'\t')?
    } else if ext == "csv" {
        table(text, b',')?
    } else {
        text.lines()
            .map(str::trim)
            .filter(|line| !line.is_empty())
            .map(text_song)
            .collect()
    };
    if !songs.iter().any(|song| !song.title.is_empty()) {
        return Err("未识别到歌曲，请选择歌单 JSON、CSV、TSV 或每行“歌名 - 歌手”的文本".into());
    }
    let mut index = HashMap::new();
    for track in tracks {
        if let Some(k) = key(&track.title, &track.artist) {
            index.entry(k).or_insert_with(Vec::new).push(track);
        }
    }
    let mut playlist = Playlist {
        name,
        paths: Vec::new(),
    };
    let mut seen = HashSet::new();
    let mut missing = 0;
    for song in songs {
        let found = key(&song.title, &song.artist)
            .and_then(|k| index.get(&k))
            .and_then(|candidates| select(&song, candidates));
        match found {
            Some(track) if seen.insert(&track.path) => playlist.paths.push(track.path.clone()),
            Some(_) => (),
            None => missing += 1,
        }
    }
    Ok((playlist, missing))
}

/// The second return value counts missing or ambiguous tracks, excluding repeated matches.
pub fn match_export(file: &Path, tracks: &[Track]) -> Result<(Playlist, usize), String> {
    const LIMIT: u64 = 32 * 1024 * 1024;
    let mut bytes = Vec::new();
    File::open(file)
        .and_then(|f| f.take(LIMIT + 1).read_to_end(&mut bytes))
        .map_err(|err| format!("无法读取歌单，{err}"))?;
    if bytes.len() as u64 > LIMIT {
        return Err("歌单文件超过 32 MB".into());
    }
    let (encoding, prefix) = Encoding::for_bom(&bytes).unwrap_or_else(|| {
        (
            if std::str::from_utf8(&bytes).is_ok() {
                encoding_rs::UTF_8
            } else {
                GB18030
            },
            0,
        )
    });
    let text = encoding
        .decode_without_bom_handling_and_without_replacement(&bytes[prefix..])
        .ok_or("无法识别歌单文字编码，请使用 UTF-8 或 GBK")?;
    let name = file
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("QQ 音乐歌单")
        .to_owned();
    let ext = file
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    match_text(&text, &ext, name, tracks)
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
}
