//! Read-only discovery followed by an explicit, in-place repair of library references.
use crate::library::{self, Library, Track, path_key};
use std::{
    collections::{HashMap, HashSet},
    fs::{self, Metadata},
    io,
    path::{Component, Path, PathBuf},
    time::SystemTime,
};

#[derive(Clone, Debug, Default)]
pub(crate) struct Plan {
    pub matches: Vec<Change>,
    /// All missing local rows, including matches and ambiguous rows.
    pub missing: usize,
    pub ambiguous: usize,
}

#[derive(Clone, Debug)]
pub(crate) struct Change {
    pub from: PathBuf,
    pub to: PathBuf,
    pub title: String,
    pub artist: String,
    index: usize,
    recording: Recording,
    stamp: Stamp,
    lyric: Option<Sidecar>,
}

#[derive(Clone, Debug)]
struct Sidecar {
    from: PathBuf,
    to: PathBuf,
    stamp: Stamp,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct Recording {
    title: String,
    artist: String,
    album: String,
    duration: u32,
    extension: &'static str,
}

fn extension(path: &Path) -> Option<&'static str> {
    let ext = path.extension()?;
    library::EXTENSIONS
        .iter()
        .copied()
        .find(|s| ext.eq_ignore_ascii_case(s))
}

impl Recording {
    fn of(t: &Track) -> Option<Self> {
        if t.title.trim().is_empty()
            || t.artist.trim().is_empty()
            || t.album.trim().is_empty()
            || !t.duration.is_finite()
            || t.duration <= 0.
        {
            return None;
        }
        Some(Self {
            title: t.title.clone(),
            artist: t.artist.clone(),
            album: t.album.clone(),
            // The same file decoded by the library should have the same duration.
            duration: t.duration.to_bits(),
            extension: extension(&t.path)?,
        })
    }

    fn compatible_names(&self, from: &Path, to: &Path) -> bool {
        let (Some(a), Some(b)) = (from.file_stem(), to.file_stem()) else {
            return false;
        };
        if a == b || (cfg!(windows) && a.eq_ignore_ascii_case(b)) {
            return true;
        }
        // Filename-derived metadata and explicit version labels need an unchanged
        // name. Fully tagged files can also survive a simple filename change.
        let marked = |name: &std::ffi::OsStr| {
            let name = name.to_string_lossy().to_lowercase();
            crate::qq::has_edition_suffix(&name)
                || name
                    .split(|c: char| !c.is_ascii_alphanumeric())
                    .any(|word| {
                        matches!(
                            word,
                            "live"
                                | "remix"
                                | "mix"
                                | "remaster"
                                | "remastered"
                                | "instrumental"
                                | "karaoke"
                                | "demo"
                                | "cover"
                                | "acoustic"
                                | "unplugged"
                                | "edit"
                                | "version"
                        )
                    })
                || [
                    "现场",
                    "現場",
                    "演唱会",
                    "重制",
                    "重製",
                    "伴奏",
                    "翻唱",
                    "混音",
                    "版",
                ]
                .iter()
                .any(|s| name.contains(s))
        };
        !matches!(self.artist.as_str(), "未知艺术家" | "未知歌手")
            && self.album != "未知专辑"
            && !marked(a)
            && !marked(b)
    }
}

fn local(path: &Path) -> bool {
    if !path.is_absolute()
        || path.to_str().is_none()
        || path.components().any(|p| match p {
            Component::ParentDir => true,
            Component::Normal(name) => name.to_string_lossy().contains(':'),
            _ => false,
        })
    {
        return false;
    }
    #[cfg(windows)]
    {
        use std::path::Prefix;
        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn GetDriveTypeW(root: *const u16) -> u32;
        }
        let Some(Component::Prefix(prefix)) = path.components().next() else {
            return false;
        };
        let (Prefix::Disk(drive) | Prefix::VerbatimDisk(drive)) = prefix.kind() else {
            return false;
        };
        let root = [u16::from(drive), 58, 92, 0];
        // SAFETY: root is a drive letter, colon, backslash and UTF-16 terminator.
        matches!(unsafe { GetDriveTypeW(root.as_ptr()) }, 2 | 3 | 5 | 6)
    }
    #[cfg(not(windows))]
    true
}

fn ordinary(meta: &Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if meta.file_attributes() & 0x400 != 0 {
            return false; // directory junction, symbolic link or other reparse point
        }
    }
    !meta.is_symlink()
}

fn direct_directory(path: &Path) -> bool {
    path.ancestors()
        .all(|dir| fs::symlink_metadata(dir).is_ok_and(|m| m.is_dir() && ordinary(&m)))
}

fn absent(path: &Path) -> bool {
    // An access error, a directory or a dangling link is not a missing recording.
    matches!(fs::symlink_metadata(path), Err(e) if e.kind() == io::ErrorKind::NotFound)
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct Stamp {
    size: u64,
    modified: SystemTime,
    created: Option<SystemTime>,
}

impl Stamp {
    fn of(meta: &Metadata) -> Option<Self> {
        if !meta.is_file() || !ordinary(meta) || meta.len() == 0 {
            return None;
        }
        Some(Self {
            size: meta.len(),
            modified: meta.modified().ok()?,
            created: meta.created().ok(),
        })
    }
}

fn stamp(path: &Path) -> Option<Stamp> {
    Stamp::of(&fs::symlink_metadata(path).ok()?)
}

fn sidecar(track: &Track, to: &Path) -> Option<Sidecar> {
    // Unbound tracks already use the player's automatic sidecar discovery.
    let from = track.lyric_file.as_ref()?;
    let ext = from.extension()?;
    if !local(from)
        || !absent(from)
        || library::is_stream_asset(from)
        || !["lrc", "ttml", "qrc"]
            .iter()
            .any(|s| ext.eq_ignore_ascii_case(s))
    {
        return None;
    }
    let adjacent = |audio: &Path, appended: bool| {
        if appended {
            let mut path = audio.as_os_str().to_owned();
            path.push(".");
            path.push(ext);
            PathBuf::from(path)
        } else {
            audio.with_extension(ext)
        }
    };
    let appended = [false, true]
        .into_iter()
        .find(|&append| path_key(&adjacent(&track.path, append)) == path_key(from))?;
    let to = adjacent(to, appended);
    let before = stamp(&to)?;
    crate::lyric_store::read(&to).ok()?;
    (stamp(&to) == Some(before)).then(|| Sidecar {
        from: from.clone(),
        to,
        stamp: before,
    })
}

/// Abort on traversal errors: an unseen subtree could contain a second match.
fn audio_files(
    root: &Path,
    occupied: &HashSet<String>,
    formats: &HashSet<&str>,
) -> io::Result<HashMap<PathBuf, Stamp>> {
    let mut files = HashMap::new();
    let mut dirs = vec![root.to_owned()];
    while let Some(dir) = dirs.pop() {
        for entry in fs::read_dir(dir)? {
            let entry = entry?;
            let meta = entry.metadata()?;
            if !ordinary(&meta) {
                continue;
            }
            let path = entry.path();
            if meta.is_dir() {
                dirs.push(path);
            } else if meta.is_file()
                && extension(&path).is_some_and(|ext| formats.contains(ext))
                && !occupied.contains(&path_key(&path))
                && meta.len() > 0
            {
                let before =
                    Stamp::of(&meta).ok_or_else(|| io::Error::other("文件已变化，请重新扫描"))?;
                files.insert(path, before);
            }
        }
    }
    Ok(files)
}

#[derive(Default)]
struct Group {
    missing: Vec<usize>,
    targets: Vec<(PathBuf, Stamp)>,
}

pub(crate) fn scan(tracks: Vec<Track>, folder: &Path) -> Result<Plan, String> {
    if !local(folder) || folder.parent().is_none() || !direct_directory(folder) {
        return Err("请选择可访问的本地音乐文件夹".into());
    }
    let mut plan = Plan::default();
    let mut groups = HashMap::<Recording, Group>::new();
    let occupied = tracks.iter().map(|t| path_key(&t.path)).collect();
    let data = library::data_dir();
    for (i, t) in tracks.iter().enumerate() {
        if local(&t.path)
            && extension(&t.path).is_some()
            && !library::is_stream_asset_in(&t.path, &data)
            && absent(&t.path)
        {
            plan.missing += 1;
            if let Some(key) = Recording::of(t) {
                groups.entry(key).or_default().missing.push(i);
            }
        }
    }
    if groups.is_empty() {
        return Ok(plan);
    }
    let formats = groups.keys().map(|key| key.extension).collect();
    let files = audio_files(folder, &occupied, &formats)
        .map_err(|e| format!("无法完整扫描音乐文件夹，{e}"))?;
    for found in library::scan(files.keys().cloned().collect()) {
        if let Some(key) = Recording::of(&found)
            && let Some(group) = groups.get_mut(&key)
        {
            let Some(&before) = files.get(&found.path) else {
                continue;
            };
            if stamp(&found.path) != Some(before) {
                return Err("扫描时文件已变化，请重新扫描".into());
            }
            group.targets.push((found.path, before));
        }
    }
    for (recording, group) in groups {
        if group.targets.is_empty() {
            continue;
        }
        let ([index], [(to, stamp)]) = (group.missing.as_slice(), group.targets.as_slice()) else {
            plan.ambiguous += group.missing.len();
            continue;
        };
        let t = &tracks[*index];
        if !recording.compatible_names(&t.path, to) || !absent(&t.path) {
            continue;
        }
        plan.matches.push(Change {
            from: t.path.clone(),
            to: to.clone(),
            title: t.title.clone(),
            artist: t.artist.clone(),
            index: *index,
            recording,
            stamp: *stamp,
            lyric: sidecar(t, to),
        });
    }
    plan.matches.sort_unstable_by_key(|c| c.index);
    Ok(plan)
}

fn counts<'a>(paths: impl Iterator<Item = &'a PathBuf>) -> HashMap<String, usize> {
    let mut counts = HashMap::new();
    for path in paths {
        *counts.entry(path_key(path)).or_default() += 1;
    }
    counts
}

/// Keep track indices and queue occurrences stable. Never rename or write a media file.
pub(crate) fn apply(lib: &mut Library, plan: &Plan) -> usize {
    let occupied = counts(lib.tracks.iter().map(|t| &t.path));
    let sources = counts(plan.matches.iter().map(|c| &c.from));
    let targets = counts(plan.matches.iter().map(|c| &c.to));
    let mut moves = HashMap::new();
    let data = library::data_dir();
    for change in &plan.matches {
        let Some(track) = lib.tracks.get_mut(change.index) else {
            continue;
        };
        let from = path_key(&change.from);
        let to = path_key(&change.to);
        if occupied.get(&from) != Some(&1)
            || occupied.contains_key(&to)
            || sources.get(&from) != Some(&1)
            || targets.get(&to) != Some(&1)
            || track.path != change.from
            || Recording::of(track).as_ref() != Some(&change.recording)
            || !local(&change.to)
            || !change.to.parent().is_some_and(direct_directory)
            || library::is_stream_asset_in(&change.to, &data)
            || stamp(&change.to) != Some(change.stamp)
            || !local(&track.path)
            || !absent(&track.path)
        {
            continue;
        }
        if let Some(lyric) = &change.lyric
            && track.lyric_file.as_ref() == Some(&lyric.from)
            && absent(&lyric.from)
            && stamp(&lyric.to) == Some(lyric.stamp)
        {
            track.lyric_file = Some(lyric.to.clone());
        }
        track.path.clone_from(&change.to);
        moves.insert(from, change.to.clone());
    }
    if moves.is_empty() {
        return 0;
    }
    for path in lib
        .playlists
        .iter_mut()
        .flat_map(|list| &mut list.paths)
        .chain(lib.history.iter_mut().map(|h| &mut h.path))
    {
        if let Some(new) = moves.get(&path_key(path)) {
            path.clone_from(new);
        }
    }
    for list in &mut lib.qq_lists {
        list.relocate_bindings(&moves);
    }
    let remap = |entry: &mut serde_json::Value| {
        if let Some(old) = entry.as_str()
            && let Some(new) = moves.get(&path_key(Path::new(old)))
        {
            *entry = serde_json::Value::String(new.to_string_lossy().into_owned());
        }
    };
    if let Some(current) = lib.settings.get_mut("current") {
        remap(current);
    }
    if let Some(queue) = lib.settings.get_mut("queue").and_then(|v| v.as_array_mut()) {
        queue.iter_mut().for_each(remap);
    }
    moves.len()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::library::{History, Playlist, QqBinding, QqList, QqSong};
    use serde_json::json;

    fn wav(path: &Path) {
        // One second of 8 kHz unsigned PCM silence, read by the real library scanner.
        let mut data = b"RIFF\x64\x1f\0\0WAVEfmt \x10\0\0\0\x01\0\x01\0\x40\x1f\0\0\
            \x40\x1f\0\0\x01\0\x08\0data\x40\x1f\0\0"
            .to_vec();
        data.resize(8044, 128);
        fs::write(path, data).unwrap();
    }

    struct Fixture {
        _dir: tempfile::TempDir,
        lib: Library,
        folder: PathBuf,
        from: PathBuf,
        to: PathBuf,
    }

    impl Fixture {
        fn new() -> Self {
            let root = Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("checks")
                .join("tmp");
            fs::create_dir_all(&root).unwrap();
            let dir = tempfile::tempdir_in(root).unwrap();
            let folder = dir.path().join("移动后");
            let old = dir.path().join("原来");
            fs::create_dir(&folder).unwrap();
            fs::create_dir(&old).unwrap();
            let from = old.join("甲 - 原曲.wav");
            let to = folder.join(from.file_name().unwrap());
            wav(&from);
            let mut lib = Library {
                tracks: library::scan(vec![from.clone()]),
                ..Default::default()
            };
            assert_eq!(lib.tracks.len(), 1);
            lib.tracks[0].favorite = true;
            lib.tracks[0].added = 42;
            lib.tracks[0].lyric_delay_ms = -210;
            fs::rename(&from, &to).unwrap();
            Self {
                _dir: dir,
                lib,
                folder,
                from,
                to,
            }
        }

        fn preview(&self) -> Plan {
            scan(self.lib.tracks.clone(), &self.folder).unwrap()
        }
    }

    #[test]
    fn keeps_track_indices_duplicate_rows_history_queue_and_manual_versions() {
        let mut f = Fixture::new();
        let before = fs::read(&f.to).unwrap();
        let old = if cfg!(windows) {
            f.from.with_extension("WAV")
        } else {
            f.from.clone()
        };
        let other = f.from.with_file_name("乙 - 其他.wav");
        wav(&other);
        f.lib
            .tracks
            .insert(0, library::scan(vec![other.clone()]).remove(0));
        let remote = PathBuf::from("opensubsonic:ab12");
        f.lib
            .remote_titles
            .insert(remote.clone(), ("原曲".into(), "甲".into()));
        f.lib.history = [&old, &remote, &f.from]
            .into_iter()
            .map(|path| History {
                path: path.clone(),
                started: 70,
                seconds: 10.25,
                continuation: false,
            })
            .collect();
        f.lib.history[2].continuation = true;
        f.lib.playlists.push(Playlist {
            name: "列表".into(),
            paths: vec![old.clone(), other.clone(), f.from.clone()],
        });
        f.lib.settings = json!({
            "queue": [old, other, f.from], "current": old, "occurrence": 1,
            "seconds": 25, "remember": false, "untouched": old
        });
        let mut list = QqList::new(String::new(), vec![QqSong::default(); 4]);
        list.set_binding(0, QqBinding::Manual(old.clone()));
        list.set_binding(1, QqBinding::Disabled);
        list.set_binding(3, QqBinding::Manual(f.from.clone()));
        f.lib.qq_lists.push(list);
        f.lib.tracks[1].lyric_file = Some(f.from.with_extension("lrc"));
        let lyric = f.to.with_extension("lrc");
        fs::write(&lyric, "[00:00.10]第一句").unwrap();
        let plan = f.preview();
        assert_eq!(
            (plan.missing, plan.ambiguous, plan.matches.len()),
            (1, 0, 1)
        );
        assert_eq!(plan.matches[0].title, "原曲");
        assert_eq!(plan.matches[0].artist, "甲");
        assert_eq!(f.lib.tracks[1].path, f.from);
        assert_eq!(apply(&mut f.lib, &plan), 1);
        assert_eq!(apply(&mut f.lib, &plan), 0);
        let saved: Library = serde_json::from_slice(&serde_json::to_vec(&f.lib).unwrap()).unwrap();
        assert_eq!(saved.tracks[0].path, other);
        let track = &saved.tracks[1];
        assert_eq!(track.path, f.to);
        assert!(track.favorite);
        assert_eq!((track.added, track.lyric_delay_ms), (42, -210));
        assert_eq!(track.lyric_file.as_ref(), Some(&lyric));
        assert_eq!(saved.history[0].path, f.to);
        assert_eq!(saved.history[1].path, remote);
        assert_eq!(saved.remote_titles, f.lib.remote_titles);
        assert_eq!(saved.history[2].path, f.to);
        assert!(!saved.history[0].continuation && saved.history[2].continuation);
        assert!(
            saved
                .history
                .iter()
                .all(|h| h.started == 70 && h.seconds == 10.25)
        );
        assert_eq!(
            saved.playlists[0].paths,
            [f.to.clone(), other.clone(), f.to.clone()]
        );
        assert_eq!(
            saved.settings,
            json!({
                // The scanner canonicalizes Windows separators. The intended
                // pathname is checked separately with Path equality above.
                "queue": [track.path, other, track.path], "current": track.path, "occurrence": 1,
                "seconds": 25, "remember": false, "untouched": old
            })
        );
        let choices = &saved.qq_lists[0];
        assert_eq!(choices.binding(0), QqBinding::Manual(f.to.clone()));
        assert_eq!(choices.binding(1), QqBinding::Disabled);
        assert_eq!(choices.binding(2), QqBinding::Auto);
        assert_eq!(choices.binding(3), QqBinding::Manual(f.to.clone()));
        assert_eq!(fs::read(&f.to).unwrap(), before);
        assert_eq!(fs::read_to_string(lyric).unwrap(), "[00:00.10]第一句");
        assert!(!f.from.exists());
    }

    #[test]
    fn requires_both_a_unique_source_and_a_unique_unindexed_destination() {
        let mut f = Fixture::new();
        let sub = f.folder.join("另一个目录");
        fs::create_dir(&sub).unwrap();
        let duplicate = sub.join(f.to.file_name().unwrap());
        fs::copy(&f.to, &duplicate).unwrap();
        let p = f.preview();
        assert!(p.matches.is_empty());
        assert_eq!(p.ambiguous, 1);
        fs::remove_file(duplicate).unwrap();
        let mut same = f.lib.tracks[0].clone();
        same.path = f.from.with_file_name("另一份.wav");
        f.lib.tracks.push(same);
        let p = f.preview();
        assert!(p.matches.is_empty());
        assert_eq!(p.ambiguous, 2);
        f.lib.tracks[1].path = f.to.clone();
        let p = f.preview();
        assert!(p.matches.is_empty());
        assert_eq!(p.missing, 1);
    }

    #[test]
    fn only_checked_rows_move_and_unselected_references_are_left_alone() {
        let mut f = Fixture::new();
        let second = f.from.with_file_name("乙 - 另一首.wav");
        let moved = f.folder.join(second.file_name().unwrap());
        wav(&second);
        f.lib.tracks.extend(library::scan(vec![second.clone()]));
        fs::rename(&second, &moved).unwrap();
        f.lib.playlists.push(Playlist {
            paths: vec![f.from.clone(), second.clone(), f.from.clone()],
            ..Default::default()
        });
        let mut p = f.preview();
        assert_eq!(p.matches.len(), 2);
        assert_eq!(p.matches[0].from, f.from);
        assert_eq!(p.matches[1].from, second);
        p.matches.remove(0);
        assert_eq!(apply(&mut f.lib, &p), 1);
        assert_eq!(f.lib.tracks[0].path, f.from);
        assert_eq!(f.lib.tracks[1].path, moved);
        assert_eq!(f.lib.playlists[0].paths, [f.from.clone(), moved, f.from]);
    }

    #[test]
    fn rejects_incomplete_changed_and_cross_source_metadata() {
        let mut f = Fixture::new();
        let original = f.lib.tracks[0].clone();
        let mut invalid = vec![original; 10];
        invalid[0].title.push_str(" (Live)");
        invalid[1].artist = "乙".into();
        invalid[2].album = "现场版".into();
        invalid[3].duration += 0.1;
        invalid[4].duration = 0.;
        invalid[5].path.set_extension("flac");
        invalid[6].path = PathBuf::from("opensubsonic:1234");
        invalid[7].path = PathBuf::from("https://example.invalid/remote.wav");
        invalid[8].duration = f32::NAN;
        invalid[9].artist.clear();
        for track in invalid {
            f.lib.tracks = vec![track];
            assert!(f.preview().matches.is_empty());
        }
        assert!(scan(vec![], &f.to).is_err());
        assert!(scan(vec![], &f.folder.join("不存在")).is_err());
        assert!(scan(vec![], Path::new("opensubsonic:abc")).is_err());
    }

    #[test]
    fn tagged_renames_still_reject_conflicting_version_names() {
        let mut t = Track {
            path: "原曲.wav".into(),
            title: "原曲".into(),
            artist: "甲".into(),
            album: "专辑".into(),
            duration: 10.,
            ..Default::default()
        };
        let key = Recording::of(&t).unwrap();
        assert!(key.compatible_names(&t.path, Path::new("01 - 原曲.WAV")));
        assert!(!key.compatible_names(&t.path, Path::new("原曲 (Live).wav")));
        t.album = "未知专辑".into();
        assert!(
            !Recording::of(&t)
                .unwrap()
                .compatible_names(&t.path, Path::new("其他.wav"))
        );
    }

    #[test]
    fn rechecks_restored_original_destination_collisions_and_stale_entries() {
        let mut f = Fixture::new();
        let plan = f.preview();
        assert_eq!(plan.matches.len(), 1);
        fs::copy(&f.to, &f.from).unwrap();
        assert!(f.preview().matches.is_empty());
        assert_eq!(apply(&mut f.lib, &plan), 0);
        fs::remove_file(&f.from).unwrap();
        let mut duplicate = plan.clone();
        duplicate.matches.push(duplicate.matches[0].clone());
        assert_eq!(apply(&mut f.lib, &duplicate), 0);
        f.lib.tracks.extend(library::scan(vec![f.to.clone()]));
        assert_eq!(apply(&mut f.lib, &plan), 0);
        f.lib.tracks.pop();
        f.lib.tracks[0].title = "已重新编辑".into();
        assert_eq!(apply(&mut f.lib, &plan), 0);
        f.lib.tracks[0].title = "原曲".into();
        fs::write(&f.to, b"replaced").unwrap();
        assert_eq!(apply(&mut f.lib, &plan), 0);
        fs::remove_file(&f.to).unwrap();
        assert_eq!(apply(&mut f.lib, &plan), 0);
        assert_eq!(f.lib.tracks[0].path, f.from);
    }

    #[test]
    fn restores_only_a_missing_adjacent_lyric_and_respects_intervening_edits() {
        for mode in 0..6 {
            let mut f = Fixture::new();
            let old = f.from.with_extension("wav.lrc");
            let moved = f.to.with_extension("wav.lrc");
            let manual = f.from.with_file_name("手动关联.lrc");
            f.lib.tracks[0].lyric_file = Some(old.clone());
            fs::write(&moved, "[00:00.20]新位置").unwrap();
            match mode {
                1 => fs::write(&old, "[00:00.00]原来的歌词").unwrap(),
                2 => f.lib.tracks[0].lyric_file = Some(manual.clone()),
                3 => fs::write(&moved, b"\0\0\0").unwrap(),
                _ => {}
            }
            let plan = f.preview();
            match mode {
                4 => fs::write(&old, "[00:00.00]恢复的歌词").unwrap(),
                5 => f.lib.tracks[0].lyric_file = Some(manual.clone()),
                _ => {}
            }
            let expected = if mode == 0 {
                Some(moved)
            } else {
                f.lib.tracks[0].lyric_file.clone()
            };
            f.lib.tracks[0].lyric_delay_ms = 430;
            assert_eq!(apply(&mut f.lib, &plan), 1);
            assert_eq!(f.lib.tracks[0].lyric_file, expected, "mode {mode}");
            assert_eq!(f.lib.tracks[0].lyric_delay_ms, 430);
        }
    }
}
