//! User choices belong to the original playlist row, including repeated recordings.
use super::{QqList, QqSong, Track, path_key};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::PathBuf;

#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum QqBinding {
    #[default]
    Auto,
    Disabled,
    Manual(PathBuf),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum QqBindingStatus {
    Auto,
    Disabled,
    Manual(usize),
    /// Preserve the chosen path and suppress automatic fallback until the user resets it.
    Missing,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct RowBinding {
    // Never silently apply an old choice to another song in a replaced source row.
    source: QqSong,
    choice: QqBinding,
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

    pub fn binding(&self, row: usize) -> QqBinding {
        self.bindings
            .get(&row)
            .filter(|entry| self.songs.get(row) == Some(&entry.source))
            .map(|entry| entry.choice.clone())
            .unwrap_or_default()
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
            || self.binding(row) == choice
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
    use QqBindingStatus::{Auto, Disabled, Manual, Missing};

    fn media(id: u32) -> Track {
        Track {
            path: format!("content://media/external/audio/media/{id}").into(),
            ..Default::default()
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
