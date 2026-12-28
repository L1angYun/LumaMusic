//! Recognize legacy stream names without touching any files. Only the offline
//! file and device tests still create temporary audio or sidecar handles.
use std::path::Path;
#[cfg(test)]
use std::{
    fs::File,
    io::{self, Write},
    path::{Component, PathBuf},
};

const PREFIX: &str = ".luma-stream-";
const AUDIO_EXTENSIONS: &[&str] = &[".wav", ".aiff", ".flac", ".ogg", ".m4a", ".aac", ".mp3"];

#[cfg(all(test, windows))]
type OwnedFile = File;
#[cfg(all(test, not(windows)))]
type OwnedFile = tempfile::NamedTempFile;

#[cfg(not(test))]
pub(crate) struct StreamCache;

#[cfg(test)]
pub(crate) struct StreamCache {
    path: PathBuf,
    audio: OwnedFile,
    lyrics: Option<OwnedFile>,
    // On Windows, hold each ancestor open without delete sharing. A directory
    // cannot be swapped out between validation, creation and playback.
    _directories: Vec<File>,
}

#[cfg(test)]
impl StreamCache {
    pub(crate) fn create(dir: &Path, ext: &str) -> io::Result<Self> {
        Self::create_with_id(dir, ext, fastrand::u128(..))
    }

    fn create_with_id(dir: &Path, ext: &str, id: u128) -> io::Result<Self> {
        if !AUDIO_EXTENSIONS.contains(&ext)
            || !dir.is_absolute()
            || dir
                .components()
                .any(|c| matches!(c, Component::ParentDir | Component::CurDir))
        {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let directories = guard_directory(dir)?;
        let path = dir.join(format!("{PREFIX}{id:032x}{ext}"));
        let audio = create_new(&path)?;
        // Reserve both names with exclusive creation. On a sidecar collision
        // only the new audio handle is released. Never adopt an existing file.
        let lyrics = create_new(&path.with_extension("lrc"))?;
        Ok(Self {
            path,
            audio,
            lyrics: Some(lyrics),
            _directories: directories,
        })
    }

    pub(crate) fn path(&self) -> &Path {
        &self.path
    }
}

impl StreamCache {
    /// A format check for the decoder fast path only. This never confers
    /// ownership or permission to remove anything by name.
    pub(crate) fn is_stream(path: &Path, data_dir: &Path) -> bool {
        if !data_dir.is_absolute() || path.parent() != Some(data_dir) {
            return false;
        }
        let Some(name) = path
            .file_name()
            .and_then(|s| s.to_str())
            .and_then(|s| s.strip_prefix(PREFIX))
        else {
            return false;
        };
        let Some((id, ext)) = name.split_at_checked(32) else {
            return false;
        };
        id.bytes()
            .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c))
            && AUDIO_EXTENSIONS.contains(&ext)
    }
}

#[cfg(test)]
impl StreamCache {
    pub(super) fn audio(&mut self) -> &mut impl Write {
        &mut self.audio
    }

    pub(super) fn set_lyrics(&mut self, text: Option<String>) {
        if let (Some(file), Some(text)) = (&mut self.lyrics, text)
            && file.write_all(text.as_bytes()).is_ok()
        {
            return;
        }
        // Do not keep a partial sidecar or mask embedded lyrics.
        self.lyrics = None;
    }
}

#[cfg(all(test, windows))]
fn guard_directory(dir: &Path) -> io::Result<Vec<File>> {
    use std::{
        os::windows::fs::{MetadataExt, OpenOptionsExt},
        path::Prefix,
    };
    const FILE_READ_ATTRIBUTES: u32 = 0x80;
    const FILE_SHARE_READ_WRITE: u32 = 3;
    const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
    const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
    const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
    if !matches!(dir.components().next(), Some(Component::Prefix(p))
        if matches!(p.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_)))
    {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let ancestors: Vec<_> = dir.ancestors().collect();
    let mut handles = Vec::with_capacity(ancestors.len());
    for path in ancestors.into_iter().rev() {
        let handle = File::options()
            .access_mode(FILE_READ_ATTRIBUTES)
            .share_mode(FILE_SHARE_READ_WRITE)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
            .open(path)?;
        let meta = handle.metadata()?;
        if !meta.is_dir() || meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        handles.push(handle);
    }
    Ok(handles)
}

#[cfg(all(test, windows))]
fn create_new(path: &Path) -> io::Result<OwnedFile> {
    use std::os::windows::fs::OpenOptionsExt;
    const FILE_SHARE_READ: u32 = 1;
    const FILE_ATTRIBUTE_TEMPORARY: u32 = 0x100;
    const FILE_FLAG_DELETE_ON_CLOSE: u32 = 0x0400_0000;
    const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
    // Rust File::open shares read, write and delete, as required by a
    // delete-on-close handle. Other writers and renames remain disallowed.
    File::options()
        .create_new(true)
        .read(true)
        .write(true)
        .share_mode(FILE_SHARE_READ)
        .custom_flags(
            FILE_ATTRIBUTE_TEMPORARY | FILE_FLAG_DELETE_ON_CLOSE | FILE_FLAG_OPEN_REPARSE_POINT,
        )
        .open(path)
}

#[cfg(all(test, not(windows)))]
fn guard_directory(dir: &Path) -> io::Result<Vec<File>> {
    for path in dir.ancestors() {
        if !path.symlink_metadata()?.is_dir() {
            return Err(io::ErrorKind::InvalidInput.into());
        }
    }
    Ok(Vec::new())
}

#[cfg(all(test, not(windows)))]
fn create_new(path: &Path) -> io::Result<OwnedFile> {
    tempfile::Builder::new()
        .prefix(path.file_name().ok_or(io::ErrorKind::InvalidInput)?)
        .rand_bytes(0)
        .tempfile_in(path.parent().ok_or(io::ErrorKind::InvalidInput)?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::provider::tests::scratch;
    use std::{fs, io::Read};

    #[test]
    fn names_are_exact_and_limited_to_the_data_directory() {
        let dir = scratch();
        let root = dir.path();
        let name = ".luma-stream-0123456789abcdef0123456789abcdef.m4a";
        assert!(StreamCache::is_stream(&root.join(name), root));
        for other in [
            format!("nested/{name}"),
            format!("{name}.tmp"),
            name.to_uppercase(),
            name.replace("a", "x"),
            name.replace(".m4a", ".lrc"),
            name.replace("0123456789", "0"),
            name.replace("abcdef", "αβγ"),
        ] {
            assert!(!StreamCache::is_stream(&root.join(other), root));
        }
        for ext in [".lrc", ".mp3/../other", "/other", ""] {
            assert!(StreamCache::create(root, ext).is_err());
        }
        assert!(StreamCache::create(&root.join(".."), ".wav").is_err());
        assert_eq!(fs::read_dir(root).unwrap().count(), 0);
    }

    #[test]
    fn collisions_leave_existing_files_and_similarly_named_directories_untouched() {
        let dir = scratch();
        let root = dir.path();
        let existing = root.join(format!("{PREFIX}{:032x}.wav", 1));
        let sidecar = root.join(format!("{PREFIX}{:032x}.lrc", 2));
        let other = root.join("stream-old");
        fs::create_dir(&other).unwrap();
        fs::write(other.join("keep"), b"directory").unwrap();
        fs::write(&existing, b"audio").unwrap();
        fs::write(&sidecar, b"text").unwrap();
        for id in [1, 2] {
            assert!(StreamCache::create_with_id(root, ".wav", id).is_err());
        }
        assert_eq!(fs::read(&existing).unwrap(), b"audio");
        assert_eq!(fs::read(&sidecar).unwrap(), b"text");
        assert_eq!(fs::read(other.join("keep")).unwrap(), b"directory");
        assert_eq!(fs::read_dir(root).unwrap().count(), 3);
    }

    #[test]
    fn replacement_preserves_open_readers_and_the_other_instance() {
        let dir = scratch();
        let root = dir.path();
        let mut first = StreamCache::create_with_id(root, ".wav", 11).unwrap();
        first.audio().write_all(b"offline test").unwrap();
        first.set_lyrics(Some("测试文本".into()));
        let path = first.path().to_owned();
        let mut playback = File::open(&path).unwrap();
        let mut lyrics = File::open(path.with_extension("lrc")).unwrap();
        assert!(StreamCache::create_with_id(root, ".wav", 11).is_err());
        let mut next = StreamCache::create_with_id(root, ".flac", 12).unwrap();
        next.set_lyrics(None);
        drop(first);
        let mut text = String::new();
        playback.read_to_string(&mut text).unwrap();
        assert_eq!(text, "offline test");
        text.clear();
        lyrics.read_to_string(&mut text).unwrap();
        assert_eq!(text, "测试文本");
        drop((playback, lyrics));
        assert!(!path.exists() && !path.with_extension("lrc").exists());
        assert!(next.path().is_file() && !next.path().with_extension("lrc").exists());
        drop(next);
        assert_eq!(fs::read_dir(root).unwrap().count(), 0);
    }

    #[cfg(windows)]
    #[test]
    fn windows_rejects_a_reparse_point_above_the_destination() {
        let dir = scratch();
        let real = dir.path().join("real");
        let link = dir.path().join("alias");
        fs::create_dir_all(real.join("data")).unwrap();
        match std::os::windows::fs::symlink_dir(&real, &link) {
            Ok(()) => {}
            // Developer Mode or a symlink privilege is optional. Never
            // elevate the test process or modify the machine's configuration.
            Err(e)
                if e.raw_os_error() == Some(1314)
                    || e.kind() == io::ErrorKind::PermissionDenied =>
            {
                return;
            }
            Err(e) => panic!("could not create the offline directory fixture: {e}"),
        }
        assert!(StreamCache::create(&link.join("data"), ".wav").is_err());
        assert_eq!(fs::read_dir(real.join("data")).unwrap().count(), 0);
    }

    #[cfg(windows)]
    #[test]
    fn windows_exit_without_destructors_removes_only_our_handles() {
        use std::{env, os::windows::process::CommandExt, process::Command};
        const CHILD: &str = "LUMA_STREAM_CACHE_TEST_DIR";
        if let Some(dir) = env::var_os(CHILD) {
            let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("checks/tmp");
            assert_eq!(Path::new(&dir).parent(), Some(root.as_path()));
            let mut cache = StreamCache::create(Path::new(&dir), ".wav").unwrap();
            cache.audio().write_all(b"partial").unwrap();
            cache.set_lyrics(Some("测试".into()));
            assert_eq!(fs::read_dir(&dir).unwrap().count(), 3);
            // Model a worker still blocked when the process exits. Rust never
            // drops this cache. Only the operating system closes its handles.
            std::mem::forget(cache);
            println!("held-stream-handles");
            return;
        }
        let dir = scratch();
        fs::write(dir.path().join("keep"), b"keep").unwrap();
        let module = module_path!().split_once("::").unwrap().1;
        let test = format!("{module}::windows_exit_without_destructors_removes_only_our_handles");
        let output = Command::new(env::current_exe().unwrap())
            .args(["--exact", &test, "--nocapture"])
            .creation_flags(0x0800_0000)
            .env(CHILD, dir.path())
            .env("TEMP", dir.path())
            .env("TMP", dir.path())
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(String::from_utf8_lossy(&output.stdout).contains("held-stream-handles"));
        assert_eq!(fs::read(dir.path().join("keep")).unwrap(), b"keep");
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
    }
}
