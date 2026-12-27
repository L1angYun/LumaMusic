//! Import a user-selected QQ Music playlist export. All matches refer to the local index.

use std::{
    collections::{HashMap, HashSet},
    fs::File,
    io::Read,
    path::Path,
};

use encoding_rs::{Encoding, GB18030};
use serde_json::Value;

use crate::library::{Playlist, QqSong, Track};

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
    let s = s.trim();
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

fn json_song(row: &Value) -> QqSong {
    if let Some(s) = row.as_str() {
        return text_song(s);
    }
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
    let get = |keys: &[&str]| {
        nested
            .into_iter()
            .chain(outer)
            .chain(std::iter::once(row))
            .find_map(|value| field(value, keys))
    };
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
    let mut title = get(TITLES).and_then(label).unwrap_or_default().to_owned();
    // A full display name may carry a version qualifier missing from "title".
    if let Some(full) = get(&["name", "songName", "trackName"]).and_then(label)
        && !title.is_empty()
        && full
            .strip_prefix(title.as_str())
            .is_some_and(|suffix| suffix.trim_start().starts_with(['(', '（', '[', '【']))
    {
        title = full.to_owned();
    }
    if let Some(version) = get(&["versionName", "songVersion", "version"])
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| s.chars().any(char::is_alphabetic))
        && !title.is_empty()
        && !title
            .rsplit_once(['(', '（', '[', '【'])
            .is_some_and(|(_, suffix)| {
                suffix.ends_with([')', '）', ']', '】'])
                    && normalize(suffix.trim_end_matches([')', '）', ']', '】']))
                        == normalize(version)
            })
    {
        title.push_str(&format!(" ({version})"));
    }
    QqSong {
        title,
        artist,
        album: get(ALBUMS).and_then(label).unwrap_or_default().to_owned(),
        mid: song_mid(
            get(MIDS).and_then(Value::as_str),
            get(SHARE_URLS).and_then(Value::as_str),
        ),
        duration: seconds,
    }
}

fn json_list(text: &str, name: &mut String) -> Result<Vec<QqSong>, String> {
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
        let Some(next) = next else { break };
        node = next;
    }
    Err("没有找到 QQ 音乐歌单的歌曲列表".into())
}

fn table(text: &str, delimiter: u8) -> Result<Vec<QqSong>, String> {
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
    let mid = col(MIDS);
    let share = col(SHARE_URLS);
    let millis = col(MILLIS);
    let time = col(TIMES);
    reader
        .records()
        .map(|record| {
            let row = record.map_err(|err| format!("无法读取歌单表格，{err}"))?;
            let ms = millis.and_then(|i| row.get(i)).filter(|s| !s.is_empty());
            Ok(QqSong {
                title: row.get(title).unwrap_or_default().into(),
                artist: row.get(artist).unwrap_or_default().into(),
                album: album.and_then(|i| row.get(i)).unwrap_or_default().into(),
                mid: song_mid(mid.and_then(|i| row.get(i)), share.and_then(|i| row.get(i))),
                duration: ms
                    .or_else(|| time.and_then(|i| row.get(i)))
                    .map(|s| duration(s, ms.is_some()))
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
    let title = normalize(title).replace(" (", "(");
    let mut singers: Vec<_> = normalize(artist)
        .replace(" _ ", "/")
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

fn select(song: &QqSong, tracks: &[Track], candidates: &[usize]) -> Option<usize> {
    let album = normalize(&song.album);
    let mut best = None;
    let mut highest = 0;
    for &i in candidates {
        let track = &tracks[i];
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
            best = Some(i);
            highest = score;
        } else if score == highest {
            // Two recordings with equally strong metadata are ambiguous.
            best = None;
        }
    }
    best
}

/// Return one result per source row, retaining duplicates and unresolved positions.
pub fn resolve(songs: &[QqSong], tracks: &[Track]) -> Vec<Option<usize>> {
    let mut index = HashMap::new();
    for (i, track) in tracks.iter().enumerate() {
        if let Some(k) = key(&track.title, &track.artist) {
            index.entry(k).or_insert_with(Vec::new).push(i);
        }
    }
    songs
        .iter()
        .map(|song| {
            let k = key(&song.title, &song.artist)?;
            select(song, tracks, index.get(&k)?)
        })
        .collect()
}

fn import_text(
    text: &str,
    ext: &str,
    mut name: String,
    tracks: &[Track],
) -> Result<(Playlist, Vec<QqSong>, usize), String> {
    let text = text.trim_start_matches('\u{feff}').trim();
    if text.contains('\0') {
        return Err("请使用可读的歌单文本或 JSON 文件".into());
    }
    let first = text.lines().next().unwrap_or_default();
    let songs = if ext == "json" || text.starts_with(['{', '[']) {
        json_list(text, &mut name)?
    } else if ext == "tsv" || first.contains('\t') {
        table(text, b'\t')?
    } else if ext == "csv" {
        table(text, b',')?
    } else {
        if !text.contains(" - ") && !text.contains(" – ") {
            return Err("文本歌单请按每行“歌名 - 歌手”排列".into());
        }
        text.lines()
            .map(str::trim)
            .filter(|line| !line.is_empty())
            .map(text_song)
            .collect()
    };
    if !songs.iter().any(|song| !song.title.is_empty()) {
        return Err("未识别到歌曲，请选择歌单 JSON、CSV、TSV 或每行“歌名 - 歌手”的文本".into());
    }
    let mut playlist = Playlist {
        name,
        paths: Vec::new(),
    };
    let mut seen = HashSet::new();
    let mut missing = 0;
    for found in resolve(&songs, tracks) {
        match found {
            Some(i) if seen.insert(&tracks[i].path) => playlist.paths.push(tracks[i].path.clone()),
            Some(_) => (),
            None => missing += 1,
        }
    }
    Ok((playlist, songs, missing))
}

/// Keep all imported metadata independently of the currently playable local paths.
pub fn import_export(
    file: &Path,
    tracks: &[Track],
) -> Result<(Playlist, Vec<QqSong>, usize), String> {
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
    import_text(&text, &ext, name, tracks)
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
    fn skills_playlist_preserves_unmatched_and_duplicate_entries() {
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
