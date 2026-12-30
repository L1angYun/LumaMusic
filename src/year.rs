//! Opaque playback identities and safe display labels for personal-server tracks.
#[cfg(test)]
use std::path::Path;
use std::path::PathBuf;

const REMOTE_PREFIX: &str = "opensubsonic:";

/// This key identifies a queue or history entry. Never open it as a file.
pub(crate) fn remote_key(digest: &str) -> PathBuf {
    if digest.is_empty() || !digest.bytes().all(|b| b.is_ascii_hexdigit()) {
        return PathBuf::new();
    }
    PathBuf::from(format!("{REMOTE_PREFIX}{digest}"))
}

#[cfg(test)]
pub(crate) fn is_remote(path: &Path) -> bool {
    path.to_str().is_some_and(|s| s.starts_with(REMOTE_PREFIX))
}

/// Keep file paths and stream addresses out of saved server labels.
pub(crate) fn display_tag(tag: &str) -> &str {
    let tag = tag.trim();
    if luma_core::library::ServerBinding::is_display_label(tag) {
        tag
    } else {
        ""
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remote_keys_preserve_the_existing_prefix_and_require_hex() {
        let key = remote_key("1234abCD");
        assert_eq!(key.as_path(), Path::new("opensubsonic:1234abCD"));
        assert!(is_remote(&key));
        assert!(!is_remote(Path::new("music/track.flac")));
        for invalid in ["", "12/34", "aB:cD", "xy"] {
            assert!(remote_key(invalid).as_os_str().is_empty());
        }
    }

    #[test]
    fn privacy_filter_covers_every_desktop_audio_extension() {
        for ext in crate::library::EXTENSIONS {
            let path = format!("private/recording.{}", ext.to_ascii_uppercase());
            assert_eq!(display_tag(&path), "", "{path}");
        }
        assert_eq!(display_tag("https://example.invalid/song"), "");
        assert_eq!(display_tag("  AC/DC  "), "AC/DC");
        assert_eq!(display_tag("  山海  "), "山海");
    }
}
