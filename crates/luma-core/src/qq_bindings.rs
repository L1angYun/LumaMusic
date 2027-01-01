//! User choices belong to the original playlist row, including repeated recordings.
use super::{QqList, QqSong, Track, path_key};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::PathBuf;

/// A device-local selection. Only the digest used by listening history and
/// display metadata survive disconnects. Resolving it requires a fresh match.
#[derive(Clone, Debug, Eq, PartialEq, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ServerBinding {
    pub key: String,
    pub title: String,
    pub artist: String,
    pub album: String,
    pub duration_ms: u64,
}

impl ServerBinding {
    pub fn is_valid(&self) -> bool {
        self.key.len() == 64
            && self
                .key
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
            && self.duration_ms <= 86_400_000
            && !self.title.trim().is_empty()
            && [&self.title, &self.artist, &self.album].iter().all(|s| {
                // The server returns at most 512 characters per label.
                s.len() <= 4 * 512 && s.chars().count() <= 512 && Self::is_display_label(s)
            })
    }

    /// Shared by saved bindings and listening reports. Allow credits such as
    /// AC/DC or 甲 / 乙 while excluding audio paths, URLs and credentials.
    pub fn is_display_label(text: &str) -> bool {
        const AUDIO_EXTENSIONS: &[&str] = &[
            "mp1", "mp2", "mp3", "mp4", "flac", "wav", "wave", "m4a", "m4b", "aac", "ogg", "oga",
            "opus", "aif", "aiff", "aifc", "alac", "dts",
        ];
        if text.chars().any(|c| {
            c.is_control() || matches!(c, '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
        }) {
            return false;
        }
        let tag = text.trim().to_ascii_lowercase();
        !tag.starts_with('/')
            && !tag.starts_with("./")
            && !tag.starts_with("../")
            && !tag.starts_with("~/")
            && !tag.contains('\\')
            && ![
                ":/",
                "//",
                "/../",
                "opensubsonic:",
                "file:",
                "qmk-",
                "apikey=",
                "api_key=",
                "token=",
                "password=",
            ]
            .iter()
            .any(|field| tag.contains(field))
            && !tag.split(['?', '#']).any(|part| {
                part.contains('/')
                    && part
                        .rsplit_once('.')
                        .is_some_and(|(_, ext)| AUDIO_EXTENSIONS.contains(&ext))
            })
    }
}

#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum QqBinding {
    #[default]
    Auto,
    Disabled,
    Manual(PathBuf),
    Server(ServerBinding),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum QqBindingStatus {
    Auto,
    Disabled,
    Manual(usize),
    /// Selected on a personal server; the host still verifies availability.
    Server,
    /// Preserve the chosen path and suppress automatic fallback until the user resets it.
    Missing,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct RowBinding {
    // Never silently apply an old choice to another song in a replaced source row.
    source: QqSong,
    #[serde(deserialize_with = "read_choice")]
    choice: QqBinding,
}

// A malformed server choice must neither prevent opening the library nor
// silently select a different local recording. Discard its payload on load.
fn read_choice<'de, D: serde::Deserializer<'de>>(input: D) -> Result<QqBinding, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Stored {
        Choice(QqBinding),
        InvalidServer {
            #[serde(rename = "server")]
            _payload: serde::de::IgnoredAny,
        },
    }
    Ok(match Stored::deserialize(input)? {
        Stored::Choice(QqBinding::Server(song)) if !song.is_valid() => QqBinding::Disabled,
        Stored::Choice(choice) => choice,
        Stored::InvalidServer { .. } => QqBinding::Disabled,
    })
}

impl QqList {
    /// Build a playlist in source order, with no preselected local recordings.
    pub fn new(name: String, songs: Vec<QqSong>) -> Self {
        Self {
            name,
            songs,
            ..Self::default()
        }
    }

    /// Move active manual choices using the old [path_key] as the lookup key.
    /// Keep source snapshots, disabled rows and repeated songs intact.
    pub fn relocate_bindings(&mut self, paths: &HashMap<String, PathBuf>) {
        for (&row, binding) in &mut self.bindings {
            if self.songs.get(row) == Some(&binding.source)
                && let QqBinding::Manual(path) = &mut binding.choice
                && let Some(target) = paths.get(&path_key(path))
                && !target.as_os_str().is_empty()
            {
                path.clone_from(target);
            }
        }
    }

    pub(crate) fn active_binding(&self, row: usize) -> Option<&QqBinding> {
        self.bindings
            .get(&row)
            .filter(|entry| self.songs.get(row) == Some(&entry.source))
            .map(|entry| &entry.choice)
    }

    pub fn binding(&self, row: usize) -> QqBinding {
        self.active_binding(row).cloned().unwrap_or_default()
    }

    pub fn server_binding(&self, row: usize) -> Option<&ServerBinding> {
        match self.active_binding(row)? {
            QqBinding::Server(song) if song.is_valid() => Some(song),
            _ => None,
        }
    }

    /// Returns true only when the saved choice changed. Auto removes the override.
    pub fn set_binding(&mut self, row: usize, choice: QqBinding) -> bool {
        let Some(source) = self.songs.get(row) else {
            return false;
        };
        if choice == QqBinding::Auto {
            return self.bindings.remove(&row).is_some();
        }
        if matches!(&choice, QqBinding::Manual(path) if path.as_os_str().is_empty())
            || matches!(&choice, QqBinding::Server(song) if !song.is_valid())
            || self.active_binding(row) == Some(&choice)
        {
            return false;
        }
        self.bindings.insert(
            row,
            RowBinding {
                source: source.clone(),
                choice,
            },
        );
        true
    }

    /// Resolve stored paths against the current index, never a cached track number.
    /// Only stat a file once per explicitly selected path, even for duplicate rows.
    pub fn binding_statuses(&self, tracks: &[Track]) -> Vec<QqBindingStatus> {
        self.binding_statuses_with(tracks, |track| track.path.is_file())
    }

    /// Let the host check availability for identifiers such as media-provider URIs.
    /// Each active manual path is checked at most once, using its first indexed track.
    /// Unavailable recordings stay missing until their binding is changed or restored.
    pub fn binding_statuses_with(
        &self,
        tracks: &[Track],
        mut available: impl FnMut(&Track) -> bool,
    ) -> Vec<QqBindingStatus> {
        let mut result = vec![QqBindingStatus::Auto; self.songs.len()];
        let mut pending = HashMap::<String, Vec<usize>>::new();
        for (&row, entry) in &self.bindings {
            if self.songs.get(row) != Some(&entry.source) {
                continue;
            }
            result[row] = match &entry.choice {
                QqBinding::Auto => QqBindingStatus::Auto,
                QqBinding::Disabled => QqBindingStatus::Disabled,
                QqBinding::Server(_) => QqBindingStatus::Server,
                QqBinding::Manual(path) => {
                    // A damaged saved entry must not match a provider's empty placeholder.
                    if !path.as_os_str().is_empty() {
                        pending.entry(path_key(path)).or_default().push(row);
                    }
                    QqBindingStatus::Missing
                }
            };
        }
        for (id, track) in tracks.iter().enumerate() {
            if pending.is_empty() {
                break;
            }
            if let Some(rows) = pending.remove(&path_key(&track.path))
                && available(track)
            {
                for row in rows {
                    result[row] = QqBindingStatus::Manual(id);
                }
            }
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use QqBindingStatus::{Auto, Disabled, Manual, Missing, Server};

    fn media(id: u32) -> Track {
        Track {
            path: format!("content://media/external/audio/media/{id}").into(),
            ..Default::default()
        }
    }

    fn remote() -> ServerBinding {
        ServerBinding {
            key: "0123456789abcdef".repeat(4),
            title: "另一录音".into(),
            artist: "甲 / 乙 & AC/DC".into(),
            album: String::new(),
            duration_ms: 183_123,
        }
    }

    #[test]
    fn explicit_server_choice_round_trips_and_undo_restores_only_its_row() {
        let mut list = QqList::new("重复曲目".into(), vec![QqSong::default(); 2]);
        let remote = remote();
        assert!(list.set_binding(1, QqBinding::Server(remote.clone())));
        assert!(!list.set_binding(1, QqBinding::Server(remote.clone())));
        assert!(!list.set_binding(2, QqBinding::Server(remote.clone())));
        let bytes = serde_json::to_vec(&list).unwrap();
        let mut saved: QqList = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(saved.server_binding(1), Some(&remote));
        assert_eq!(saved.server_binding(0), None);
        assert_eq!(
            saved.binding_statuses_with(&[media(1)], |_| panic!()),
            [Auto, Server]
        );
        let undo = saved.binding(1);
        assert!(saved.set_binding(1, QqBinding::Manual(media(1).path)));
        assert_eq!(
            saved.binding_statuses_with(&[media(1)], |_| true),
            [Auto, Manual(0)]
        );
        assert!(saved.set_binding(1, undo));
        assert_eq!(saved.server_binding(1), Some(&remote));
        saved.songs[1].mid = "Changed".into();
        assert_eq!(saved.server_binding(1), None);
        assert_eq!(saved.binding_statuses(&[]), [Auto, Auto]);
    }

    #[test]
    fn unsafe_server_metadata_cannot_replace_an_existing_choice() {
        let mut list = QqList::new("测试".into(), vec![QqSong::default()]);
        assert!(list.set_binding(0, QqBinding::Disabled));
        for key in [
            "a".repeat(63),
            "A".repeat(64),
            "g".repeat(64),
            "0".repeat(65),
        ] {
            assert!(!list.set_binding(0, QqBinding::Server(ServerBinding { key, ..remote() })));
        }
        for text in [
            "https://example.invalid/music",
            "  /srv/audio",
            "dir/demo.flac",
            r"C:\Music\demo",
            "../demo",
            "opensubsonic:value",
            "apiKey=test",
            "QMK-test",
            "foo\nbar",
            "foo\u{202e}bar",
            &"字".repeat(513),
        ] {
            let mut bad = remote();
            bad.album = text.into();
            assert!(!list.set_binding(0, QqBinding::Server(bad)), "{text}");
        }
        assert!(
            !ServerBinding {
                title: " ".into(),
                ..remote()
            }
            .is_valid()
        );
        assert!(
            !ServerBinding {
                duration_ms: u64::MAX,
                ..remote()
            }
            .is_valid()
        );
        assert!(
            ServerBinding {
                duration_ms: 0,
                ..remote()
            }
            .is_valid()
        );
        assert_eq!(list.binding(0), QqBinding::Disabled);
    }

    #[test]
    fn relative_audio_paths_are_rejected_without_rejecting_artist_credits() {
        for value in [
            "private/demo.aiff",
            "private/chapter.M4B",
            " recordings/music.AiFc ",
            "saved/title.alac",
            "mix/session.oga",
            "album/track.opus?part=1.2",
            "album/track.mp4#chapter",
        ] {
            let mut song = remote();
            song.title = value.into();
            assert!(!song.is_valid(), "{value}");
        }
        for value in ["AC/DC", "甲 / 乙", "Live / Studio", "Vol. 1 / 2"] {
            assert!(ServerBinding::is_display_label(value), "{value}");
        }
    }

    #[test]
    fn damaged_server_entries_are_paused_and_scrubbed_without_losing_legacy_rows() {
        let old = r#"{"name":"旧歌单","songs":[{},{},{}],"bindings":{
            "0":{"source":{},"choice":{"manual":"old.flac"}},
            "1":{"source":{},"choice":"disabled"}
        }}"#;
        let mut list: QqList = serde_json::from_str(old).unwrap();
        assert_eq!(list.binding_statuses(&[]), [Missing, Disabled, Auto]);
        assert!(list.set_binding(2, QqBinding::Server(remote())));
        let valid = serde_json::to_value(list).unwrap();
        for field in ["key", "title", "duration_ms", "unexpected"] {
            let mut raw = valid.clone();
            raw["bindings"]["2"]["choice"]["server"][field] = "https://example.invalid/a".into();
            let restored: QqList = serde_json::from_value(raw).unwrap();
            assert_eq!(
                restored.binding_statuses(&[]),
                [Missing, Disabled, Disabled]
            );
            assert_eq!(restored.server_binding(2), None);
            assert!(
                !serde_json::to_string(&restored)
                    .unwrap()
                    .contains("example.invalid")
            );
        }
    }

    #[test]
    fn provider_checks_only_active_unique_identifiers_and_keeps_row_order() {
        let mut list = QqList::new("重复曲目".into(), vec![QqSong::default(); 9]);
        let tracks = [media(9), media(3), media(1), media(1), media(2), media(2)];
        for (row, id) in [(0, 1), (1, 1), (3, 2), (4, 2), (5, 4), (6, 3), (8, 9)] {
            assert!(list.set_binding(row, QqBinding::Manual(media(id).path)));
        }
        assert!(list.set_binding(2, QqBinding::Disabled));
        list.songs[6].title = "替换后的歌曲".into();
        list.songs.truncate(8);
        let mut checked = Vec::new();
        let statuses = list.binding_statuses_with(&tracks, |track| {
            checked.push(track.path.clone());
            track.path == tracks[2].path
        });
        assert_eq!(checked, [media(1).path, media(2).path]);
        assert_eq!(
            statuses,
            [
                Manual(2),
                Manual(2),
                Disabled,
                Missing,
                Missing,
                Missing,
                Auto,
                Auto
            ]
        );
        assert_eq!(list.binding(3), QqBinding::Manual(media(2).path));
        assert_eq!(list.binding(6), QqBinding::Auto);
    }

    #[test]
    fn relocation_preserves_disabled_and_stale_rows_without_opening_media() {
        let mut list = QqList::new("迁移".into(), vec![QqSong::default(); 4]);
        let old = media(1);
        let new = media(8);
        for row in [0, 1, 2] {
            assert!(list.set_binding(row, QqBinding::Manual(old.path.clone())));
        }
        assert!(list.set_binding(3, QqBinding::Disabled));
        list.relocate_bindings(&HashMap::from([(path_key(&old.path), PathBuf::new())]));
        assert_eq!(list.binding(0), QqBinding::Manual(old.path.clone()));
        list.songs[2].mid = "replacement".into();
        list.relocate_bindings(&HashMap::from([(path_key(&old.path), new.path.clone())]));
        list.songs[2].mid.clear();
        assert_eq!(
            list.binding_statuses_with(&[old, new], |_| true),
            [Manual(1), Manual(1), Manual(0), Disabled]
        );
    }
}
