//! Import a plain-text lyric export. Only the lyric tracks and optional
//! song identity are imported. Unknown envelope fields are skipped by serde.
use crate::{
    library::Line,
    qq_native::{join_notes, readable_word_lines},
};
use luma_core::lyrics::MAX_LYRICS;
use serde::Deserialize;

const INVALID: &str = "未识别到有效的 UTF-8 明文歌词 JSON";
const LIMIT: &str = "歌词数量或时间超出可导入范围";
const MAX_ROWS: usize = 4096;
const MAX_WORDS: usize = 50_000;
const MAX_MS: u64 = 86_400_000;

#[derive(Deserialize)]
struct Export {
    ok: Option<bool>,
    mid: Option<String>,
    lines: Option<Vec<Row>>,
    qrc: Option<Track>,
    lrc: Option<Track>,
    trans: Option<Track>,
    roma: Option<Track>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Track {
    Text(String),
    Rows(Vec<Row>),
}

#[derive(Deserialize)]
struct Row {
    #[serde(alias = "timeMs")]
    time_ms: u64,
    #[serde(default, alias = "durationMs")]
    duration_ms: u64,
    text: String,
    #[serde(default)]
    words: Vec<(u64, u64, String)>,
    #[serde(default, alias = "trans")]
    translation: String,
    #[serde(default, alias = "roma")]
    romanization: String,
}

pub(crate) fn parse(bytes: &[u8], expected_mid: Option<&str>) -> Result<Vec<Line>, String> {
    if bytes.len() > MAX_LYRICS {
        return Err("歌词 JSON 不能超过 2 MB".into());
    }
    let source = std::str::from_utf8(bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(bytes))
        .map_err(|_| INVALID)?;
    if !source.trim_start().starts_with('{') {
        return Err(INVALID.into());
    }
    let export: Export = serde_json::from_str(source).map_err(|_| INVALID)?;
    if export.ok == Some(false)
        || (export.lines.is_some() && (export.ok != Some(true) || export.mid.is_none()))
    {
        return Err(INVALID.into());
    }
    if let Some(mid) = export.mid.as_deref() {
        if !(1..=64).contains(&mid.len()) || !mid.bytes().all(|b| b.is_ascii_alphanumeric()) {
            return Err(INVALID.into());
        }
        if expected_mid.is_some_and(|expected| expected != mid) {
            return Err("歌词与当前歌曲的 MID 不一致".into());
        }
    }

    // Select a single vocal track. Combining two versions by row number
    // could assign a syllable to the wrong line after an intro or omission.
    let mut original = Vec::new();
    for track in [export.qrc, export.lrc, export.lines.map(Track::Rows)] {
        let candidate = read(track)?;
        if quality(&candidate) > quality(&original) {
            original = candidate;
        }
    }
    if !original
        .iter()
        .any(|line| line.text.chars().any(char::is_alphanumeric))
    {
        return Err(INVALID.into());
    }
    for (track, romanized) in [(export.trans, false), (export.roma, true)] {
        let notes = read(track)?;
        if !notes.is_empty() {
            join_notes(&mut original, &notes, romanized);
        }
    }
    Ok(original)
}

fn quality(lines: &[Line]) -> (bool, bool, bool, bool, bool) {
    (
        distinct_times(lines),
        lines
            .iter()
            .any(|line| line.word_ends.iter().any(Option::is_some)),
        lines.iter().any(|line| !line.words.is_empty()),
        lines.iter().any(|line| line.time >= 0.),
        !lines.is_empty(),
    )
}

fn distinct_times(rows: &[Line]) -> bool {
    rows.iter().any(|line| {
        let mut marks = line
            .words
            .iter()
            .take_while(|(_, s)| !s.starts_with(" / "))
            .filter(|(_, s)| s.chars().any(char::is_alphanumeric))
            .map(|(t, _)| *t);
        marks.next().is_some_and(|first| marks.any(|t| t > first))
    })
}

fn read(track: Option<Track>) -> Result<Vec<Line>, &'static str> {
    let lines = match track {
        None => return Ok(Vec::new()),
        Some(Track::Text(text)) if text.trim().is_empty() => return Ok(Vec::new()),
        Some(Track::Text(text)) => readable_word_lines(&text).ok_or(INVALID)?,
        Some(Track::Rows(mut rows)) => {
            if rows.len() > MAX_ROWS
                || rows.iter().map(|r| r.words.len()).sum::<usize>() > MAX_WORDS
            {
                return Err(LIMIT);
            }
            rows.sort_by_key(|row| row.time_ms);
            let mut lines = Vec::with_capacity(rows.len());
            for row in rows {
                let line = convert(row)?;
                if !line.text.trim().is_empty() {
                    lines.push(line);
                }
            }
            lines
        }
    };
    let valid = |seconds: f32| (0.0..=MAX_MS as f32 / 1000.).contains(&seconds);
    if lines.len() > MAX_ROWS
        || lines.iter().map(|line| line.words.len()).sum::<usize>() > MAX_WORDS
        || lines.iter().any(|line| {
            (line.time != -1. && !valid(line.time))
                || line.end.is_some_and(|end| !valid(end))
                || line.words.iter().any(|(time, _)| !valid(*time))
                || line.word_ends.iter().flatten().any(|end| !valid(*end))
        })
    {
        return Err(LIMIT);
    }
    Ok(lines)
}

fn span(start: u64, duration: u64) -> Result<(f32, Option<f32>), &'static str> {
    let end = start
        .checked_add(duration)
        .filter(|&ms| ms <= MAX_MS)
        .ok_or(LIMIT)?;
    let seconds = |ms: u64| (ms as f64 / 1000.) as f32;
    let (start, end) = (seconds(start), seconds(end));
    Ok((start, (end > start).then_some(end)))
}

fn readable(text: &str) -> bool {
    if text.len() > 8192
        || text
            .chars()
            .any(|c| c == '\u{fffd}' || (c.is_control() && c != '\t'))
    {
        return false;
    }
    let text = text.trim();
    !text.starts_with(['{', '<'])
        && !(text.len() >= 32 && text.bytes().all(|b| b.is_ascii_hexdigit()))
        && !(text.len() >= 64
            && text.bytes().all(|b| {
                b.is_ascii_alphanumeric() || matches!(b, b'+' | b'/' | b'=' | b'-' | b'_')
            }))
}

fn convert(row: Row) -> Result<Line, &'static str> {
    if !readable(&row.text) || !readable(&row.translation) || !readable(&row.romanization) {
        return Err(INVALID);
    }
    let (time, end) = span(row.time_ms, row.duration_ms)?;
    let mut line = Line {
        time,
        end,
        text: row.text,
        translation: row.translation,
        romanization: row.romanization,
        ..Default::default()
    };
    let mut rest = line.text.as_str();
    let mut previous = row.time_ms;
    for (ms, duration, part) in row.words {
        let (start, stop) = span(ms, duration)?;
        if !readable(&part) {
            return Err(INVALID);
        }
        let part = part.trim();
        if part.is_empty() {
            continue;
        }
        if ms < previous
            || (row.duration_ms != 0
                && (ms >= row.time_ms + row.duration_ms
                    || ms + duration > row.time_ms + row.duration_ms))
        {
            return Err(INVALID);
        }
        previous = ms;
        // Keep spaces and punctuation exactly as displayed. A word sweep is
        // indexed by character count, so never attach mismatched lyrics.
        let pos = rest.find(part).ok_or(INVALID)?;
        if rest[..pos].chars().any(char::is_alphanumeric) {
            return Err(INVALID);
        }
        let token = if let Some((_, last)) = line.words.last_mut() {
            last.push_str(&rest[..pos]);
            part
        } else {
            &rest[..pos + part.len()]
        };
        line.words.push((start, token.to_owned()));
        line.word_ends.push(stop);
        rest = &rest[pos + part.len()..];
    }
    if let Some((_, last)) = line.words.last_mut() {
        if rest.chars().any(char::is_alphanumeric) {
            return Err(INVALID);
        }
        last.push_str(rest);
    }
    Ok(line)
}

pub(crate) fn extra_extension(path: &std::path::Path) -> bool {
    path.extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("json"))
        || path
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.to_ascii_lowercase().ends_with(".qrc.txt"))
}

pub(crate) fn file(path: &std::path::Path, mid: Option<&str>) -> Result<Vec<Line>, String> {
    if !extra_extension(path) {
        let lines = crate::library::lyric_file(path);
        if !lines.is_empty() {
            return Ok(lines);
        }
        return Err("没有读到可用歌词，请选择 LRC、TTML、明文 QRC 或歌词 JSON".into());
    }
    let bytes = crate::library::sidecar(path, MAX_LYRICS)
        .ok_or("无法读取歌词文件，请选择 2 MB 以内的文件")?;
    if path
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("json"))
    {
        parse(&bytes, mid)
    } else {
        luma_core::lyrics::parse_bytes(&bytes, "qrc")
            .map_err(|_| "所选文件不是可读的 QRC 歌词".to_owned())
    }
}

// Only look under the portable lyric directory, never in another client's
// cache. Match the recording ID exactly, even on case-insensitive storage.
pub(crate) fn for_recording(root: &std::path::Path, mid: &str) -> Option<Vec<Line>> {
    if !root.is_absolute()
        || !(1..=64).contains(&mid.len())
        || !mid.bytes().all(|c| c.is_ascii_alphanumeric())
    {
        return None;
    }
    let folder = root.join("lyrics").join("qq");
    if !folder.is_dir() {
        return None;
    }
    let mut best = None;
    for extension in ["json", "ttml", "qrc", "qrc.txt", "lrc"] {
        let name = format!("{mid}.{extension}");
        let path = folder.join(&name);
        if !std::fs::symlink_metadata(&path).is_ok_and(|m| m.is_file()) {
            continue;
        }
        if let Ok(actual) = std::fs::canonicalize(&path)
            && actual.file_name() == Some(name.as_ref())
            && let Ok(lines) = file(&path, Some(mid))
            && !lines.is_empty()
        {
            if distinct_times(&lines) {
                return Some(lines);
            }
            if best.is_none() {
                best = Some(lines);
            }
        }
    }
    best
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn exact_recording_file_and_plain_text_extension_use_same_times() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("lyrics").join("qq");
        std::fs::create_dir_all(&folder).unwrap();
        let words = "[500,900]样(550,300)本(950,400)";
        let file_path = folder.join("Song001.qrc.txt");
        std::fs::write(&file_path, words).unwrap();
        std::fs::write(
            folder.join("Song001.json"),
            r#"{"mid":"Other","lrc":"[00:00.50]skip"}"#,
        )
        .unwrap();
        let chosen = file(&file_path, None).unwrap();
        let found = for_recording(dir.path(), "Song001").unwrap();
        assert_eq!(found[0].word_ends, chosen[0].word_ends);
        assert!(distinct_times(&found));
        for s in ["", "../Song001", "song001", "Song002", "Song001.qrc"] {
            assert!(for_recording(dir.path(), s).is_none());
        }
    }

    #[test]
    fn line_duration_cannot_outrank_real_marks() {
        let data = json!({"qrc":[{"time_ms":50,"duration_ms":1000,"text":"甲乙","words":[[50,1000,"甲乙"]]}],
            "lrc":[{"time_ms":50,"text":"甲乙","words":[[50,0,"甲"],[600,0,"乙"]]}]});
        let parsed = parse(data.to_string().as_bytes(), None).unwrap();
        assert!(distinct_times(&parsed));
        assert_eq!(parsed[0].words[1].0, 0.6);
    }

    #[test]
    fn parsed_tracks_keep_absolute_syllables_pauses_and_sparse_notes() {
        let input = json!({
            "lrc": [{"time_ms": 1500, "text": "普通行"}],
            "qrc": [
                {"time_ms": 4000, "text": "尾行", "words": []},
                {"time_ms": 1503, "duration_ms": 1600, "text": "甲 乙！",
                 "words": [[1560, 110, "甲"], [1670, 0, " "], [2475, 405, "乙"]]}
            ],
            "trans": [{"time_ms": 100, "text": "Unmatched"}, {"time_ms": 1500, "text": "Pair"}],
            "roma": "[00:04]wei hang\n[00:01.503]jia yi"
        });
        let lines = parse(input.to_string().as_bytes(), Some("test02")).unwrap();
        assert_eq!(lines.len(), 2);
        let first = &lines[0];
        assert_eq!(
            (first.time, first.end, first.text.as_str()),
            (1.503, Some(3.103), "甲 乙！")
        );
        assert_eq!(first.words, [(1.56, "甲 ".into()), (2.475, "乙！".into())]);
        assert_eq!(first.word_ends, [Some(1.67), Some(2.88)]);
        assert_eq!(first.translation, "Pair");
        assert_eq!(first.romanization, "jia yi");
        assert!(lines[1].translation.is_empty() && lines[1].words.is_empty());
        assert_eq!(lines[1].romanization, "wei hang");
    }

    #[test]
    fn readable_tracks_share_the_text_parser_and_ignore_extra_fields() {
        let input = json!({
            "qrc": "[3000,1800]丙(3010,200)丁(4010,400)",
            "lrc": "[00:03]普通行",
            "trans": "[00:03]Test",
            "roma": "[00:03]bing ding",
            "extra": {"lines": [{"timeMs": 0, "text": "跳过"}]}
        });
        let source = format!("\u{feff}{input}");
        let lines = parse(source.as_bytes(), None).unwrap();
        assert_eq!(lines.len(), 1);
        assert_eq!(lines[0].words, [(3.01, "丙".into()), (4.01, "丁".into())]);
        assert_eq!(lines[0].word_ends, [Some(3.21), Some(4.41)]);
        assert_eq!(lines[0].translation, "Test");
        assert_eq!(lines[0].romanization, "bing ding");
    }

    #[test]
    fn bridge_checks_identity_and_never_invents_timing() {
        let input = json!({"ok": true, "mid": "test01", "lines": [
            {"timeMs": 900, "text": "一整行", "translation": "A line"},
            {"timeMs": 2100, "durationMs": 0, "text": "字", "words": [[2100, 0, "字"]]}
        ]})
        .to_string();
        let lines = parse(input.as_bytes(), Some("test01")).unwrap();
        assert_eq!(lines[0].time, 0.9);
        assert!(
            lines[0].end.is_none() && lines[0].words.is_empty() && lines[0].word_ends.is_empty()
        );
        assert_eq!(lines[0].translation, "A line");
        assert_eq!(lines[1].word_ends, [None]);
        assert!(lines[1].end.is_none());
        let error = parse(input.as_bytes(), Some("test02")).unwrap_err();
        assert!(!error.contains("test01") && !error.contains("test02"));
        assert!(parse(input.replace("true", "false").as_bytes(), None).is_err());
    }

    #[test]
    fn empty_optional_tracks_keep_ordinary_and_untimed_text_intact() {
        let input = json!({"lrc": "[00:00.120]行甲", "qrc": "", "trans": [], "roma": ""});
        let lines = parse(input.to_string().as_bytes(), None).unwrap();
        assert_eq!(lines[0].time, 0.12);
        assert!(lines[0].words.is_empty() && lines[0].word_ends.is_empty());

        let input = json!({"lrc": "行甲\n行乙", "qrc": [], "trans": "One\nTwo", "roma": ""});
        let lines = parse(input.to_string().as_bytes(), None).unwrap();
        assert!(
            lines
                .iter()
                .all(|l| l.time == -1. && l.end.is_none() && l.words.is_empty())
        );
        assert_eq!(lines[1].translation, "Two");
    }

    #[test]
    fn reject_unreadable_or_unrelated_data_without_echoing_it() {
        for input in [
            json!({"extra": {"lrc": "[00:03]甲"}}),
            json!({"trans": "[00:03]甲"}),
            json!({"qrc": "deadbeef".repeat(24)}),
            json!({"lrc": [{"time_ms": 0, "text": "QXNk".repeat(40)}]}),
            json!({"lrc": [{"time_ms": 0, "text": "hidden\u{0}marker"}]}),
            json!({"lrc": [{"time_ms": 0, "text": " ".repeat(8192) + "甲"}]}),
            json!({"qrc": [{"time_ms": -20, "text": "甲"}]}),
            json!({"qrc": [{"time_ms": 86_400_001, "text": "甲"}]}),
            json!({"qrc": [{"time_ms": 1, "duration_ms": u64::MAX, "text": "甲"}]}),
            json!({"qrc": [{"time_ms": 800, "text": "甲", "words": [[5, 90, "甲"]]}]}),
            json!({"qrc": [{"time_ms": 0, "text": "甲", "words": [[1, u64::MAX, "甲"]]}]}),
            json!({"qrc": [{"time_ms": 0, "text": "甲乙", "words": [[3, 2, "甲"], [1, 2, "乙"]]}]}),
            json!({"qrc": [{"time_ms": 1, "text": "甲", "words": [[2, 1, "乙"]]}]}),
            json!({"lrc": vec![json!({"time_ms": 0, "text": "甲"}); MAX_ROWS + 1]}),
        ] {
            let error = parse(input.to_string().as_bytes(), None).unwrap_err();
            assert!(matches!(error.as_str(), INVALID | LIMIT));
        }
        assert!(parse(b"{\"lrc\":\"\xff\"}", None).is_err());
        assert!(parse(&vec![b' '; MAX_LYRICS + 1], None).is_err());
    }
}
