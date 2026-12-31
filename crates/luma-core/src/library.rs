//! Serializable track and playlist models shared by clients.
//! A track locator belongs to a single device. Only source IDs identify remote entries.
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
#[path = "qq_bindings.rs"]
mod qq_bindings;
pub use qq_bindings::{QqBinding, QqBindingStatus, ServerBinding};

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Track {
    pub path: PathBuf,
    pub title: String,
    pub artist: String,
    pub album: String,
    pub duration: f32,
    pub favorite: bool,
    pub added: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lyric_file: Option<PathBuf>,
    /// Positive values display a line later.
    pub lyric_delay_ms: i32,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct QqSong {
    pub title: String,
    pub artist: String,
    pub album: String,
    pub mid: String,
    pub duration: f32,
    /// Album cover identifier when the source exposes one. Older library data
    /// and text imports omit it, so rows fall back to the neutral tile.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub album_mid: String,
}
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct QqList {
    pub name: String,
    pub songs: Vec<QqSong>,
    /// Keep only the playlist ID, never an account ID or credentials.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source_id: Option<i64>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub partial: bool,
    /// This flag belongs to the local library, never to a portable playlist
    /// or a title supplied by an import.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub(crate) local_likes: bool,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub(crate) bindings: BTreeMap<usize, qq_bindings::RowBinding>,
}
impl QqList {
    pub fn likes(name: String) -> Self {
        Self {
            name,
            local_likes: true,
            ..Self::default()
        }
    }

    pub fn is_likes(&self) -> bool {
        self.local_likes && self.source_id.is_none() && !self.partial
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Playlist {
    pub name: String,
    pub paths: Vec<PathBuf>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct History {
    pub path: PathBuf,
    pub started: u64,
    pub seconds: f32,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub continuation: bool,
}

pub fn path_key(path: &Path) -> String {
    let key = path.to_string_lossy();
    #[cfg(windows)]
    {
        let key = key.replace('/', "\\").to_lowercase();
        if let Some(unc) = key.strip_prefix(r"\\?\unc\") {
            return format!(r"\\{unc}");
        }
        key.strip_prefix(r"\\?\").map(str::to_owned).unwrap_or(key)
    }
    #[cfg(not(windows))]
    key.into_owned()
}
