//! A playlist can move between devices. Credentials, server endpoints, user
//! IDs, source playlist IDs and file bindings must stay on their own device.
use super::{MAX_EXPORT_BYTES, ParsedPlaylist, QqList, QqSong, Value, checked_mid};
use crate::library::QqBinding;
use serde::{Deserialize, Serialize};

const FORMAT: &str = "luma-music/qq-playlist";
const VERSION: u32 = 1;
const BAD: &str = "这份 Luma 歌单数据不完整，请重新导出";

// Explicit fields keep future changes to the library schema out of exports.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Document {
    format: String,
    version: u32,
    name: String,
    partial: bool,
    paused_rows: Vec<usize>,
    songs: Vec<Song>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Song {
    title: String,
    artist: String,
    album: String,
    mid: String,
    duration: f32,
}

fn clean(text: &str) -> bool {
    !text.contains('\0')
        && !text
            .as_bytes()
            .windows(4)
            .any(|b| b.eq_ignore_ascii_case(b"qmk-"))
        && !text.contains("://")
        && !text.contains(r"\\")
        && !text.as_bytes().windows(3).any(|chunk| {
            chunk[0].is_ascii_alphabetic() && chunk[1] == b':' && matches!(chunk[2], b'\\' | b'/')
        })
}

impl Document {
    fn validate(&self) -> Result<(), String> {
        if self.format != FORMAT || self.version != VERSION {
            return Err("暂不支持此版本的 Luma 歌单".into());
        }
        if self.name.trim().is_empty()
            || !self.songs.iter().any(|s| !s.title.trim().is_empty())
            || self.paused_rows.windows(2).any(|rows| rows[0] >= rows[1])
            || self
                .paused_rows
                .last()
                .is_some_and(|&row| row >= self.songs.len())
            || self
                .songs
                .iter()
                .any(|s| !s.duration.is_finite() || s.duration < 0. || checked_mid(&s.mid) != s.mid)
        {
            return Err(BAD.into());
        }
        if !clean(&self.name)
            || self
                .songs
                .iter()
                .any(|s| !clean(&s.title) || !clean(&s.artist) || !clean(&s.album))
        {
            return Err("歌单文字中含有授权信息、地址或无效字符，请检查后重试".into());
        }
        Ok(())
    }
}

pub(super) fn is_document(root: &Value) -> bool {
    root.get("format")
        .and_then(Value::as_str)
        .is_some_and(|s| s.starts_with("luma-music/"))
}

/// Export source metadata only. Manual files and server selections both
/// become a pause, so another device cannot silently auto-pick a recording.
pub fn export_playlist(list: &QqList) -> Result<Vec<u8>, String> {
    let doc = Document {
        format: FORMAT.to_owned(),
        version: VERSION,
        name: list.name.clone(),
        partial: list.partial,
        paused_rows: (0..list.songs.len())
            .filter(|&row| !matches!(list.active_binding(row), None | Some(QqBinding::Auto)))
            .collect(),
        songs: list
            .songs
            .iter()
            .map(|s| Song {
                title: s.title.clone(),
                artist: s.artist.clone(),
                album: s.album.clone(),
                mid: s.mid.clone(),
                duration: s.duration,
            })
            .collect(),
    };
    doc.validate()?;
    let bytes = serde_json::to_vec(&doc).map_err(|_| "歌单导出失败")?;
    if bytes.len() > MAX_EXPORT_BYTES {
        return Err("导出的歌单超过 32 MB，请分成较小的歌单".into());
    }
    Ok(bytes)
}

pub(super) fn parse(root: Value) -> Result<ParsedPlaylist, String> {
    let doc: Document = serde_json::from_value(root).map_err(|_| BAD)?;
    doc.validate()?;
    Ok(ParsedPlaylist {
        name: doc.name,
        partial: doc.partial,
        paused_rows: doc.paused_rows,
        songs: doc
            .songs
            .into_iter()
            .map(|s| QqSong {
                title: s.title,
                artist: s.artist,
                album: s.album,
                mid: s.mid,
                duration: s.duration,
                album_mid: String::new(),
            })
            .collect(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::qq::parse_export_bytes;
    use serde_json::json;

    fn sample() -> QqList {
        let mut list = QqList::new(
            "故乡 · 现场".into(),
            vec![
                QqSong {
                    title: "曲目 (Live)".into(),
                    artist: "甲 / 乙".into(),
                    album: "演出一".into(),
                    duration: 261.325,
                    mid: "Abc123".into(),
                    album_mid: String::new(),
                };
                3
            ],
        );
        list.partial = true;
        list.source_id = Some(941853);
        list.set_binding(1, QqBinding::Manual("device-private/a.wav".into()));
        list.set_binding(2, QqBinding::Disabled);
        list
    }

    #[test]
    fn transfer_round_trip_preserves_repetitions_and_cannot_select_a_wrong_recording() {
        let source = sample();
        let bytes = export_playlist(&source).unwrap();
        let raw = std::str::from_utf8(&bytes).unwrap();
        assert!(!raw.contains("941853") && !raw.contains("device-private"));
        let parsed = parse_export_bytes(&bytes, None, None).unwrap();
        assert_eq!(parsed.paused_rows, [1, 2]);
        let dest = parsed.into_list();
        assert_eq!(dest.songs, source.songs);
        assert_eq!(dest.name, source.name);
        assert!(dest.partial && dest.source_id.is_none());
        assert_eq!(dest.binding(0), QqBinding::Auto);
        assert_eq!(dest.binding(1), QqBinding::Disabled);
        assert_eq!(dest.binding(2), QqBinding::Disabled);
        assert_eq!(export_playlist(&dest).unwrap(), bytes);
    }

    #[test]
    fn server_choice_exports_exactly_like_a_pause_without_any_server_metadata() {
        let mut list = sample();
        let paused = export_playlist(&list).unwrap();
        let remote = crate::library::ServerBinding {
            key: "d7".repeat(32),
            title: "服务器上的另一录音".into(),
            artist: "特别嘉宾".into(),
            album: "未发行专辑".into(),
            duration_ms: 191_567,
        };
        assert!(list.set_binding(2, QqBinding::Server(remote.clone())));
        let bytes = export_playlist(&list).unwrap();
        assert_eq!(bytes, paused);
        assert_eq!(list.server_binding(2), Some(&remote));
        let copy = parse_export_bytes(&bytes, None, None).unwrap().into_list();
        assert_eq!(copy.binding(2), QqBinding::Disabled);
        assert_eq!(copy.server_binding(2), None);
    }

    #[test]
    fn unsupported_version_file_and_row_injection_are_rejected() {
        let source: Value = serde_json::from_slice(&export_playlist(&sample()).unwrap()).unwrap();
        for (key, value) in [
            ("version", json!(5)),
            ("paused_rows", json!([1, 1])),
            ("paused_rows", json!([3])),
            ("source_id", json!(350)),
            ("bindings", json!({})),
        ] {
            let mut invalid = source.clone();
            invalid[key] = value;
            assert!(
                parse_export_bytes(&serde_json::to_vec(&invalid).unwrap(), None, None).is_err()
            );
        }
        let mut bad = source;
        bad["songs"][0]["path"] = json!("folder/file.wav");
        assert!(parse(bad).is_err());
    }

    #[test]
    fn invalid_labels_never_enter_an_export_or_error_message() {
        for input in [
            "qmk-example-only",
            "content://audio/example",
            r"X:\local\demo",
        ] {
            let mut list = sample();
            list.songs[0].artist = input.into();
            let err = export_playlist(&list).unwrap_err();
            assert!(!err.contains(input));
        }
        let mut list = sample();
        list.songs[0].duration = f32::NAN;
        assert!(export_playlist(&list).is_err());
    }
}
