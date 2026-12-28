//! Optional OpenSubsonic lyrics for a manually selected recording. No external
//! lyric provider, filename, or URL is accepted from metadata.
use super::{Server, Song};
use serde_json::Value;
#[cfg(test)]
use std::path::Path;
use std::{
    fmt::Write as _,
    sync::mpsc::{self, Receiver},
    thread,
    time::Duration,
};

const MAX_TEXT: usize = 512 * 1024;
pub(super) const WAIT: Duration = Duration::from_millis(500);

pub(super) fn begin(server: &Server, song: &Song) -> Receiver<String> {
    let (tx, rx) = mpsc::channel();
    let server = server.clone();
    let song = song.clone();
    let _ = thread::Builder::new()
        .name("Luma lyrics".into())
        .spawn(move || {
            if let Some(text) = lookup(&server, &song) {
                let _ = tx.send(text);
            }
        });
    rx
}

#[cfg(test)]
pub(super) fn text_if_ready(lyrics: Receiver<String>, audio: &Path) -> Option<String> {
    // The audio download already ran concurrently. Never delay playback by more
    // than this final grace period for the network, or write after selection.
    let text = lyrics.recv_timeout(WAIT).ok()?;
    // A sidecar has priority in library::lyrics. Do not replace embedded timing
    // with an untimed transcript from the server.
    let lines = crate::library::parse_lrc(&text);
    if lines.is_empty()
        || (lines[0].time < 0.
            && crate::library::lyrics(audio)
                .iter()
                .any(|line| line.time >= 0.))
    {
        return None;
    }
    Some(text)
}

fn lookup(server: &Server, song: &Song) -> Option<String> {
    // getLyricsBySongId v1 returns main lyrics with line start times in ms.
    // Restrict fallback to an absent extension. Authentication,
    // timeout and redirect failures never cause extra requests.
    if let Some(mut body) = server
        .optional_request("getLyricsBySongId.view", &[("id", &song.id)], 2)
        .ok()?
    {
        let doc: Value = body.with_config().limit(MAX_TEXT as u64).read_json().ok()?;
        let response = &doc["subsonic-response"];
        match response["status"].as_str() {
            Some("ok") => return structured(&response["lyricsList"]["structuredLyrics"]),
            Some("failed") if matches!(response["error"]["code"].as_u64(), Some(0 | 30)) => {}
            _ => return None,
        }
    }
    if song.artist.is_empty()
        || song.title.is_empty()
        || song.artist == "未知艺术家"
        || song.title == "未知曲目"
    {
        return None;
    }
    let mut body = server
        .request(
            "getLyrics.view",
            &[("artist", &song.artist), ("title", &song.title)],
            1,
        )
        .ok()?;
    let doc: Value = body.with_config().limit(MAX_TEXT as u64).read_json().ok()?;
    let response = &doc["subsonic-response"];
    if response["status"] != "ok" {
        return None;
    }
    legacy(&response["lyrics"], song)
}

fn legacy(lyrics: &Value, song: &Song) -> Option<String> {
    // Legacy servers may return the first fuzzy match. Both fields must be
    // present and equal, including any live/version labels.
    if lyrics["title"].as_str()?.trim() != song.title.trim()
        || lyrics["artist"].as_str()?.trim() != song.artist.trim()
    {
        return None;
    }
    let text = lyrics["value"].as_str()?.trim();
    (!text.is_empty() && text.len() <= MAX_TEXT && !text.contains('\0')).then(|| text.to_owned())
}

fn structured(entries: &Value) -> Option<String> {
    let entries = entries.as_array()?;
    // Preserve a complete timeline when available. Otherwise prefer the
    // server's explicit plain text, then salvage an incomplete timed transcript.
    for (declared, timed) in [(true, true), (false, false), (true, false)] {
        for entry in entries {
            if entry["kind"].as_str().is_some_and(|kind| kind != "main")
                || entry["synced"].as_bool() != Some(declared)
            {
                continue;
            }
            if let Some(text) = render(entry, timed) {
                return Some(text);
            }
        }
    }
    None
}

fn render(entry: &Value, timed: bool) -> Option<String> {
    let mut text = String::new();
    let mut has_text = false;
    if timed {
        // OpenSubsonic and the existing LRC reader both advance positive offsets.
        let offset = i32::try_from(entry["offset"].as_i64().unwrap_or(0)).ok()?;
        if offset != 0 {
            writeln!(&mut text, "[offset:{offset}]").ok()?;
        }
    }
    for line in entry["line"].as_array()? {
        let Some(value) = line["value"]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        if value.contains('\0') {
            return None;
        }
        if timed {
            let ms = line["start"].as_u64().filter(|&n| n < 60_000_000_000)?;
            write!(
                &mut text,
                "[{:02}:{:02}.{:03}]",
                ms / 60000,
                ms / 1000 % 60,
                ms % 1000
            )
            .ok()?;
            text.push_str(&value.replace(['\r', '\n'], " "));
        } else {
            text.push_str(value);
        }
        text.push('\n');
        has_text = true;
        if text.len() > MAX_TEXT {
            return None;
        }
    }
    has_text.then_some(text)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn incomplete_only_transcript_becomes_plain_without_dropping_lines() {
        let entries = json!([{"kind":"main","synced":true,"offset":50,"line":[
            {"start":100,"value":"甲"}, {"value":"乙"}, {"start":300,"value":"丙"}
        ]}]);
        let text = structured(&entries).unwrap();
        assert_eq!(text, "甲\n乙\n丙\n");
        let lines = crate::library::parse_lrc(&text);
        assert_eq!(lines.len(), 3);
        assert!(lines.iter().all(|l| l.time < 0.));
    }

    #[test]
    fn complete_timeline_wins_even_if_listed_last() {
        let entries = json!([
            {"synced":true,"line":[{"start":-1,"value":"甲"}]},
            {"synced":false,"line":[{"value":"乙"}]},
            {"synced":true,"line":[{"start":2100,"value":"丙"}]}
        ]);
        assert_eq!(structured(&entries).unwrap(), "[00:02.100]丙\n");
    }

    #[test]
    fn malformed_timing_uses_plain_main_text_without_inventing_times() {
        let entries = json!([
            {"kind":"translation","synced":true,"line":[{"start":9,"value":"附加层"}]},
            {"synced":true,"line":[{"value":"缺少时间戳"}]},
            {"synced":false,"line":[{"value":"示例第一行"},{"value":"示例第二行"}]}
        ]);
        let text = structured(&entries).unwrap();
        let lines = crate::library::parse_lrc(&text);
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0].text, "示例第一行");
        assert!(lines.iter().all(|l| l.time < 0.));
    }

    #[test]
    fn missed_deadline_cannot_write_a_late_sidecar() {
        let dir = super::super::tests::scratch();
        let path = dir.path().join("1.wav");
        let (tx, rx) = mpsc::channel();
        assert!(text_if_ready(rx, &path).is_none());
        assert!(tx.send("[00:01.000]延迟响应".to_string()).is_err());
        assert!(!path.with_extension("lrc").exists());
    }
}
