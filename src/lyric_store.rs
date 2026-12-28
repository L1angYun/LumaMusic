//! Local lyric editing and conservative, offline matching of user-selected folders.

use crate::library::{self, Track};
use encoding_rs::Encoding;
use std::{
    collections::HashMap,
    fs::{self, File, Metadata},
    io::{self, Read, Write},
    path::{Component, Path, PathBuf},
};

// Match library::lyric_file's limit so every saved file can be opened again.
const MAX_BYTES: usize = 2 * 1024 * 1024;
const MAX_ENTRIES: usize = 100_000;
const MAX_FILES: usize = 12_000;
const MAX_TOTAL: u64 = 256 * 1024 * 1024;
const MAX_DEPTH: usize = 8;

#[derive(Debug, Default, Clone)]
pub struct Batch {
    /// (audio path, lyric path), never transient row indices.
    pub matches: Vec<(PathBuf, PathBuf)>,
    pub scanned: usize,
    pub invalid: usize,
    /// Subset of invalid files with strong evidence of non-text content.
    pub unsupported_binary: usize,
    pub ambiguous: usize,
    pub unmatched: usize,
    pub skipped: usize,
    pub truncated: bool,
}

fn extension(path: &Path) -> Option<&'static str> {
    let ext = path.extension()?;
    ["lrc", "ttml", "qrc"]
        .into_iter()
        .find(|s| ext.eq_ignore_ascii_case(s))
}

fn format_of(text: &str) -> &'static str {
    if text.starts_with('<') {
        return if text.contains("LyricContent") {
            "qrc"
        } else {
            "ttml"
        };
    }
    for line in text.split(['\n', '\r']) {
        let Some((head, _)) = line
            .trim_start()
            .strip_prefix('[')
            .and_then(|s| s.split_once(']'))
        else {
            continue;
        };
        if let Some((a, b)) = head.split_once(',')
            && a.trim().parse::<u32>().is_ok()
            && b.trim().parse::<u32>().is_ok()
        {
            return "qrc";
        }
    }
    "lrc"
}

fn validate(text: &str, expected: Option<&str>) -> Result<&'static str, String> {
    if text.len() > MAX_BYTES {
        return Err("歌词不能超过 2 MB".into());
    }
    let text = text.trim_start_matches('\u{feff}');
    if text.trim().is_empty()
        || text
            .chars()
            .any(|c| c == '\u{fffd}' || (c.is_control() && !matches!(c, '\r' | '\n' | '\t')))
    {
        return Err("请使用可读的歌词文本，文件为空或含有无效字符".into());
    }
    let ext = format_of(text.trim_start());
    if expected.is_some_and(|e| e != ext) {
        return Err("歌词内容与文件扩展名不符".into());
    }
    let lines = match ext {
        "ttml" => crate::ttml::parse(text),
        "qrc" => crate::qrc::parse(text),
        _ => {
            let mut timing = false;
            for line in text.split(['\r', '\n']) {
                if line.len() > 65_536 {
                    return Err("歌词单行过长".into());
                }
                timing |= line
                    .trim_start()
                    .strip_prefix('[')
                    .is_some_and(|s| s.as_bytes().first().is_some_and(u8::is_ascii_digit));
            }
            let parsed = library::parse_lrc(text);
            if timing && parsed.first().is_some_and(|l| l.time < 0.) {
                return Err("没有识别到有效的 LRC 时间标记".into());
            }
            // Playback ignores untimed lines when at least one line is timed.
            // Allow opening unfinished drafts, but guard against saving one.
            if expected.is_none() && parsed.first().is_some_and(|l| l.time >= 0.) {
                for (i, line) in text.lines().flat_map(|s| s.split('\r')).enumerate() {
                    let line = line.trim();
                    if !line.is_empty()
                        && (!line.starts_with('[')
                            || library::parse_lrc(line)
                                .first()
                                .is_some_and(|l| l.time < 0.))
                    {
                        return Err(format!(
                            "第 {} 行缺少时间戳，播放时会被跳过。请补齐时间或全部移除。",
                            i + 1
                        ));
                    }
                }
            }
            parsed
        }
    };
    if !lines
        .iter()
        .any(|l| l.text.chars().any(char::is_alphanumeric))
    {
        return Err("没有识别到有效歌词".into());
    }
    Ok(ext)
}

fn decode(bytes: &[u8], ext: &str) -> Result<String, String> {
    let text = luma_core::lyrics::decode(bytes, ext)?;
    validate(&text, Some(ext))?;
    Ok(text)
}

fn link(meta: &Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if meta.file_attributes() & 0x400 != 0 {
            return true;
        }
    }
    meta.is_symlink()
}

fn checked_dir(path: &Path) -> io::Result<()> {
    let meta = fs::symlink_metadata(path)?;
    if !meta.is_dir() || link(&meta) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "请选择普通文件夹",
        ));
    }
    Ok(())
}

#[derive(Debug)]
enum ReadIssue {
    UnsupportedBinary,
    Invalid(String),
}

// Only inspect a bounded prefix of an already rejected file. Neither failure
// to decode as UTF-8 nor an unfamiliar lyric format implies binary content.
fn looks_binary(bytes: &[u8]) -> bool {
    let sample = &bytes[..bytes.len().min(8192)];
    // UTF-16 often contains many zero bytes. Leave declared encodings and
    // plausible BOM-less UTF-16 text in the regular invalid-text bucket.
    if Encoding::for_bom(sample).is_some()
        || matches!(
            sample,
            [lead, 0, ..] | [0, lead, ..] if lead.is_ascii_graphic() || lead.is_ascii_whitespace()
        )
    {
        return false;
    }
    let controls = sample
        .iter()
        .filter(|&&b| b.is_ascii_control() && !matches!(b, b'\n' | b'\r' | b'\t'))
        .count();
    // A stray NUL, a damaged character or a truncated line is inconclusive.
    (controls >= 4 && controls * 20 >= sample.len())
        || (controls >= 2 && controls * 3 >= sample.len())
}

fn read_file(path: &Path, meta: &Metadata, ext: &str) -> Result<String, ReadIssue> {
    if link(meta) || !meta.is_file() || meta.len() == 0 || meta.len() > MAX_BYTES as u64 {
        return Err(ReadIssue::Invalid(
            "请选择非空且不超过 2 MB 的本地歌词文件".into(),
        ));
    }
    let mut bytes = Vec::with_capacity(meta.len() as usize);
    File::open(path)
        .and_then(|f| f.take(MAX_BYTES as u64 + 1).read_to_end(&mut bytes))
        .map_err(|e| ReadIssue::Invalid(format!("无法读取歌词，{e}")))?;
    if bytes.len() > MAX_BYTES {
        return Err(ReadIssue::Invalid("歌词不能超过 2 MB".into()));
    }
    decode(&bytes, ext).map_err(|message| {
        if looks_binary(&bytes) {
            ReadIssue::UnsupportedBinary
        } else {
            ReadIssue::Invalid(message)
        }
    })
}

/// Decode the original editable text, preserving markup, spacing and line breaks.
pub fn read(path: &Path) -> Result<String, String> {
    let ext = extension(path).ok_or("仅支持 LRC、TTML 和明文 QRC")?;
    if library::is_stream_asset(path) {
        return Err("无法关联临时播放歌词，请选择本地歌词文件".into());
    }
    let meta = fs::symlink_metadata(path).map_err(|e| format!("无法读取歌词，{e}"))?;
    read_file(path, &meta, ext).map_err(|issue| match issue {
        ReadIssue::UnsupportedBinary => {
            "文件疑似二进制数据，请选择 LRC、TTML 或 UTF-8 明文 QRC".into()
        }
        ReadIssue::Invalid(message) => message,
    })
}

/// Keep the original markup, offsets and line breaks when opening an embedded
/// lyric. As in library::lyrics, a synchronized tag wins over plain text.
pub(crate) fn embedded(path: &Path) -> Option<String> {
    use lofty::{
        config::{ParseOptions, ParsingMode},
        file::TaggedFileExt,
        probe::Probe,
        tag::ItemKey,
    };
    let options = ParseOptions::new()
        .parsing_mode(ParsingMode::Relaxed)
        .read_cover_art(false)
        .read_properties(false);
    let file = Probe::open(path)
        .ok()?
        .options(options)
        .guess_file_type()
        .ok()?
        .read()
        .ok()?;
    let mut fallback = None;
    for item in file.tags().iter().flat_map(|tag| tag.items()) {
        let is_lyric = match item.key() {
            ItemKey::Lyrics => true,
            ItemKey::Unknown(key) => ["LYRICS", "UNSYNCEDLYRICS", "SYNCEDLYRICS", "LRC"]
                .iter()
                .any(|name| key.eq_ignore_ascii_case(name)),
            _ => false,
        };
        if is_lyric
            && let Some(text) = item.value().text()
            && text.len() <= MAX_BYTES
            && !text.contains(['\0', '\u{fffd}'])
            && let Some(first) = library::parse_lrc(text).first()
        {
            if first.time >= 0. {
                return Some(text.to_owned());
            }
            fallback.get_or_insert(text);
        }
    }
    fallback.map(str::to_owned)
}

pub fn save(text: &str) -> Result<PathBuf, String> {
    save_in(&library::data_dir(), text)
}

fn save_in(data: &Path, text: &str) -> Result<PathBuf, String> {
    let ext = validate(text, None)?;
    if !data.is_absolute() {
        return Err("无法定位程序目录".into());
    }
    let dir = data.join("lyrics");
    let write = || -> io::Result<PathBuf> {
        for path in [data, dir.as_path()] {
            match fs::create_dir(path) {
                Err(e) if e.kind() != io::ErrorKind::AlreadyExists => return Err(e),
                _ => checked_dir(path)?,
            }
        }
        // Only expose the lyric extension once writing is complete. Never replace
        // a previous version, even if two saves race for the same destination.
        let mut tmp = tempfile::Builder::new()
            .prefix("lyric-")
            .suffix(".part")
            .rand_bytes(16)
            .tempfile_in(&dir)?;
        tmp.write_all(text.as_bytes())?;
        tmp.as_file().sync_all()?;
        let path = tmp.path().with_extension(ext);
        tmp.persist_noclobber(&path).map_err(|e| e.error)?;
        Ok(path)
    };
    write().map_err(|e| format!("无法将歌词保存到 LumaData/lyrics，{e}"))
}

fn normalize(s: &str) -> String {
    // Keep every version suffix (Live, remix, accompaniment, etc.) intact.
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

fn singers(s: &str) -> String {
    let names = normalize(s).replace(" _ ", "/");
    let mut parts: Vec<_> = names
        .split(['/', '、', '&', ';', ',', '|'])
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect();
    parts.sort_unstable();
    parts.join("\0")
}

fn labels(text: &str) -> (String, String) {
    let mut title = String::new();
    let mut artist = String::new();
    for line in text.split(['\n', '\r']).take(24) {
        let mut rest = line.trim();
        while let Some((token, next)) = rest.strip_prefix('[').and_then(|s| s.split_once(']')) {
            let Some((key, value)) = token.split_once(':') else {
                break;
            };
            if key.eq_ignore_ascii_case("ti") {
                title = normalize(value);
            }
            if key.eq_ignore_ascii_case("ar") {
                artist = singers(value);
            }
            rest = next.trim_start();
        }
    }
    (title, artist)
}

struct Index {
    by_title: HashMap<String, Vec<usize>>,
    artists: Vec<String>,
}

enum Found {
    One(usize, u8),
    Ambiguous,
    None,
}

impl Index {
    fn new(tracks: &[Track]) -> Self {
        let mut by_title = HashMap::<String, Vec<usize>>::new();
        for (i, t) in tracks.iter().enumerate() {
            let title = normalize(&t.title);
            if !title.is_empty() {
                by_title.entry(title).or_default().push(i);
            }
        }
        Self {
            by_title,
            artists: tracks.iter().map(|t| singers(&t.artist)).collect(),
        }
    }

    fn find(&self, path: &Path, text: &str) -> Found {
        let stem = Path::new(path.file_stem().unwrap_or_default());
        let stem = if stem.extension().is_some_and(|ext| {
            library::EXTENSIONS
                .iter()
                .any(|format| ext.eq_ignore_ascii_case(format))
        }) {
            stem.file_stem().unwrap_or_default()
        } else {
            stem.as_os_str()
        };
        let Some(name) = stem.to_str() else {
            return Found::None;
        };
        let name = normalize(name);
        let (tag_title, tag_artist) = labels(text);
        let mut exact = Vec::new();
        let mut consider = |title: &str, artist: &str| {
            if artist.is_empty()
                || (!tag_title.is_empty() && title != tag_title)
                || (!tag_artist.is_empty() && artist != tag_artist)
            {
                return;
            }
            if let Some(ids) = self.by_title.get(title) {
                exact.extend(ids.iter().copied().filter(|&i| self.artists[i] == artist));
            }
        };
        // Both export orders are common. Try every boundary so a title can contain " - ".
        for (at, _) in name.match_indices(" - ") {
            let (a, b) = (&name[..at], &name[at + 3..]);
            consider(a, &singers(b));
            consider(b, &singers(a));
        }
        if !tag_artist.is_empty() {
            consider(&name, &tag_artist);
        }
        // Opaque names generated by the editor have no title of their own.
        if !tag_title.is_empty() && (name.starts_with("lyric-") || name.parse::<u64>().is_ok()) {
            consider(&tag_title, &tag_artist);
        }
        exact.sort_unstable();
        exact.dedup();
        if !exact.is_empty() {
            return if exact.len() == 1 {
                Found::One(exact[0], 2)
            } else {
                Found::Ambiguous
            };
        }
        if !tag_artist.is_empty() || (!tag_title.is_empty() && tag_title != name) {
            return Found::None;
        }
        match self.by_title.get(&name).map(Vec::as_slice) {
            Some([i]) => Found::One(*i, 1),
            Some(_) => Found::Ambiguous,
            None => Found::None,
        }
    }
}

struct Choice {
    rank: u8,
    path: PathBuf,
    count: usize,
}

/// Scan a bounded local directory tree without following links or junctions.
/// A partial scan never auto-binds a candidate whose competing files might be unseen.
pub fn scan(folder: &Path, tracks: &[Track]) -> Result<Batch, String> {
    scan_in(folder, tracks, &library::data_dir())
}

fn scan_in(folder: &Path, tracks: &[Track], data: &Path) -> Result<Batch, String> {
    if tracks.is_empty() {
        return Err("请先导入本地歌曲".into());
    }
    let root = std::path::absolute(folder).map_err(|e| format!("无法定位歌词文件夹，{e}"))?;
    if root.parent().is_none() || root.components().any(|c| matches!(c, Component::ParentDir)) {
        return Err("请指定存放歌词的文件夹，不能扫描整个磁盘".into());
    }
    #[cfg(windows)]
    if !matches!(root.components().next(), Some(Component::Prefix(p)) if matches!(p.kind(),
        std::path::Prefix::Disk(_) | std::path::Prefix::VerbatimDisk(_)))
    {
        return Err("请选择本地歌词文件夹".into());
    }
    for dir in root.ancestors() {
        checked_dir(dir).map_err(|e| format!("无法打开歌词文件夹，{e}"))?;
    }
    let index = Index::new(tracks);
    let mut choices = HashMap::<usize, Choice>::new();
    let mut batch = Batch::default();
    let mut stack = vec![(root, 0usize)];
    let mut entries = 0usize;
    let mut bytes = 0u64;
    'scan: while let Some((dir, depth)) = stack.pop() {
        let files = match fs::read_dir(&dir) {
            Ok(files) => files,
            Err(e) if depth == 0 => return Err(format!("无法打开歌词文件夹，{e}")),
            Err(_) => {
                batch.skipped += 1;
                continue;
            }
        };
        for entry in files {
            entries += 1;
            if entries > MAX_ENTRIES {
                batch.truncated = true;
                break 'scan;
            }
            let Ok(entry) = entry else {
                batch.skipped += 1;
                continue;
            };
            let Ok(meta) = entry.metadata() else {
                batch.skipped += 1;
                continue;
            };
            if link(&meta) {
                batch.skipped += 1;
                continue;
            }
            if meta.is_dir() {
                if depth == MAX_DEPTH {
                    batch.truncated = true;
                    break 'scan;
                }
                stack.push((entry.path(), depth + 1));
                continue;
            }
            let path = entry.path();
            let Some(ext) = extension(&path) else {
                continue;
            };
            if library::is_stream_asset_in(&path, data) {
                batch.skipped += 1;
                continue;
            }
            if meta.len() <= MAX_BYTES as u64 {
                bytes += meta.len();
            }
            if batch.scanned == MAX_FILES || bytes > MAX_TOTAL {
                batch.truncated = true;
                break 'scan;
            }
            batch.scanned += 1;
            let text = match read_file(&path, &meta, ext) {
                Ok(text) => text,
                Err(issue) => {
                    batch.invalid += 1;
                    if matches!(issue, ReadIssue::UnsupportedBinary) {
                        batch.unsupported_binary += 1;
                    }
                    continue;
                }
            };
            match index.find(&path, &text) {
                Found::None => batch.unmatched += 1,
                Found::Ambiguous => batch.ambiguous += 1,
                Found::One(i, _) if tracks[i].lyric_file.is_some() => batch.skipped += 1,
                Found::One(i, rank) => match choices.get_mut(&i) {
                    Some(old) if old.rank > rank => batch.skipped += 1,
                    Some(old) if old.rank == rank => old.count += 1,
                    Some(old) => {
                        batch.skipped += old.count;
                        *old = Choice {
                            rank,
                            path,
                            count: 1,
                        };
                    }
                    None => {
                        choices.insert(
                            i,
                            Choice {
                                rank,
                                path,
                                count: 1,
                            },
                        );
                    }
                },
            }
        }
    }
    for (i, track) in tracks.iter().enumerate() {
        if let Some(choice) = choices.remove(&i) {
            if choice.count > 1 {
                batch.ambiguous += choice.count;
            } else if batch.truncated {
                batch.skipped += 1;
            } else {
                batch.matches.push((track.path.clone(), choice.path));
            }
        }
    }
    Ok(batch)
}

#[cfg(test)]
mod tests {
    use super::*;
    use encoding_rs::GB18030;

    fn sandbox() -> tempfile::TempDir {
        let base = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("checks")
            .join("tmp");
        fs::create_dir_all(&base).unwrap();
        tempfile::tempdir_in(base).unwrap()
    }

    fn track(artist: &str) -> Track {
        Track {
            title: "甲".into(),
            artist: artist.into(),
            path: format!("{artist}.wav").into(),
            ..Default::default()
        }
    }

    #[test]
    fn saves_unique_versions_preserving_original_bytes() {
        let dir = sandbox();
        let root = dir.path().join("LumaData");
        for (ext, text) in [
            ("lrc", "\u{feff}[00:00.00]甲\r\n[00:01.50]乙\r\n"),
            ("ttml", r#"<tt><body><p begin="1s">甲</p></body></tt>"#),
            ("qrc", "[1200,100]乙(1200,100)"),
            (
                "qrc",
                r#"<QrcInfos><Lyric_1 LyricContent="[1200,100]乙(1200,100)"/></QrcInfos>"#,
            ),
        ] {
            let a = save_in(&root, text).unwrap();
            let b = save_in(&root, text).unwrap();
            assert_ne!(a, b);
            assert_eq!(a.parent().unwrap(), root.join("lyrics"));
            assert_eq!(extension(&a), Some(ext));
            assert_eq!(fs::read(&a).unwrap(), text.as_bytes());
            assert_eq!(read(&b).unwrap(), text.trim_start_matches('\u{feff}'));
            assert!(!library::lyric_file(&a).is_empty());
        }
    }

    #[cfg(windows)]
    #[test]
    fn cached_lyrics_are_playable_but_never_indexed_for_local_tracks() {
        let dir = sandbox();
        let folder = dir.path();
        let cache = folder.join(".luma-stream-0123456789abcdef0123456789abcdef.lrc");
        let local = folder.join("乙 - 甲.lrc");
        let text = "[ti:甲]\n[ar:乙]\n[00:01]本地样本";
        fs::write(&cache, text).unwrap();
        fs::write(&local, text).unwrap();
        let tracks = [track("乙")];
        let batch = scan_in(folder, &tracks, folder).unwrap();
        assert_eq!(batch.scanned, 1);
        assert_eq!(batch.skipped, 1);
        assert_eq!(batch.matches, vec![(tracks[0].path.clone(), local)]);
        assert_eq!(library::lyric_file(&cache)[0].text, "本地样本");
    }

    #[test]
    fn mixed_timing_keeps_the_draft_readable_and_blocks_partial_playback() {
        let dir = sandbox();
        let root = dir.path().join("LumaData");
        let draft = "[ti:测试]\r\n[00:01.00]甲\r\n\r\n乙\r\n[00:03.00]丙";
        assert_eq!(decode(draft.as_bytes(), "lrc").unwrap(), draft);
        assert!(save_in(&root, draft).unwrap_err().contains("第 4 行"));
        assert!(!root.exists());
        assert!(validate("甲\n乙", None).is_ok());
        assert!(validate("[00:01]甲\r[00:75]乙", None).is_err());
        assert!(validate("[offset:+20]\n[00:00]\n[00:01][00:02]甲\n[00:03]乙", None).is_ok());
    }

    #[test]
    fn rejects_invalid_text_and_decodes_without_loss() {
        for text in ["", "\0", "[ar:甲]", "[01:90]乙", "<tt>", "甲\u{fffd}"] {
            assert!(validate(text, None).is_err());
        }
        assert!(validate(&"a".repeat(MAX_BYTES + 1), None).is_err());
        let sample = "[00:00.10]甲";
        let utf16: Vec<u8> = format!("\u{feff}{sample}")
            .encode_utf16()
            .flat_map(u16::to_le_bytes)
            .collect();
        assert_eq!(decode(&utf16, "lrc").unwrap(), sample);
        assert_eq!(decode(&GB18030.encode(sample).0, "lrc").unwrap(), sample);
        assert!(decode(&[0xff, 0xfe, 0xd8], "lrc").is_err());
        assert!(decode("[00:01]甲\0乙".as_bytes(), "lrc").is_err());
        assert!(decode(&[0, 0xff, 0x80], "qrc").is_err());
    }

    #[test]
    fn bomless_utf16_ttml_preserves_the_draft_and_still_checks_its_format() {
        let source = "<tt>\r\n  <body><p begin=\"1s\">甲🌿乙</p></body>\r\n</tt>";
        for bytes in [
            source
                .encode_utf16()
                .flat_map(u16::to_le_bytes)
                .collect::<Vec<_>>(),
            source
                .encode_utf16()
                .flat_map(u16::to_be_bytes)
                .collect::<Vec<_>>(),
        ] {
            assert_eq!(decode(&bytes, "ttml").unwrap(), source);
            assert!(decode(&bytes, "lrc").is_err());
            assert!(decode(&bytes[..bytes.len() - 1], "ttml").is_err());
        }
    }

    #[test]
    fn binary_is_a_subset_of_invalid_even_when_nothing_matches() {
        let dir = sandbox();
        let folder = dir.path();
        let tracks = [track("乙")];
        let binary = folder.join("乙 - 甲.QRC");
        fs::write(&binary, (0..=255u8).collect::<Vec<_>>()).unwrap();
        fs::write(folder.join("空字节.lrc"), [0; 64]).unwrap();
        fs::write(folder.join("混合.ttml"), [0, 0xff, 1]).unwrap();
        let batch = scan_in(folder, &tracks, folder).unwrap();
        assert!(batch.matches.is_empty());
        assert_eq!(
            (batch.scanned, batch.invalid, batch.unsupported_binary),
            (3, 3, 3)
        );
        assert_eq!(batch.unmatched, 0);
        assert!(read(&binary).unwrap_err().contains("疑似二进制"));

        fs::write(folder.join("空文件.qrc"), b"").unwrap();
        fs::write(folder.join("错扩展名.qrc"), "[00:01]歌词").unwrap();
        fs::write(folder.join("结构错误.ttml"), "<tt>").unwrap();
        fs::write(folder.join("坏字符.lrc"), "[00:01]歌词\0").unwrap();
        fs::write(folder.join("截断.lrc"), [0xff, 0xfe, 0xd8]).unwrap();
        fs::write(folder.join("乙 - 甲.lrc"), "[00:01]正常歌词").unwrap();
        let batch = scan_in(folder, &tracks, folder).unwrap();
        assert_eq!(
            (batch.scanned, batch.invalid, batch.unsupported_binary),
            (9, 8, 3)
        );
        assert_eq!(
            batch.matches,
            vec![(tracks[0].path.clone(), folder.join("乙 - 甲.lrc"))]
        );
    }

    #[test]
    fn supported_text_and_unsupported_text_encodings_are_not_binary() {
        let dir = sandbox();
        let folder = dir.path();
        let tracks = [track("乙")];
        let line = "[00:01]中文歌词";
        let qrc = "[1000,300]甲(1000,300)";
        let ttml = r#"<tt><body><p begin="1s">甲</p></body></tt>"#;
        let utf16le: Vec<_> = line.encode_utf16().flat_map(u16::to_le_bytes).collect();
        let utf16be: Vec<_> = format!("\u{feff}{ttml}")
            .encode_utf16()
            .flat_map(u16::to_be_bytes)
            .collect();
        fs::write(folder.join("乙 - 甲.qrc"), qrc).unwrap();
        fs::write(folder.join("普通.lrc"), GB18030.encode(line).0).unwrap();
        fs::write(folder.join("小端.lrc"), &utf16le).unwrap();
        fs::write(folder.join("大端.ttml"), &utf16be).unwrap();
        // QRC playback only accepts UTF-8, even for otherwise readable text.
        fs::write(folder.join("其他编码.qrc"), GB18030.encode(qrc).0).unwrap();
        fs::write(folder.join("小端.qrc"), utf16le).unwrap();
        fs::write(folder.join("大端.qrc"), utf16be).unwrap();
        fs::write(folder.join("无标记.qrc"), b"L\0i\0n\0e\0").unwrap();
        let batch = scan_in(folder, &tracks, folder).unwrap();
        assert_eq!(
            (batch.scanned, batch.invalid, batch.unsupported_binary),
            (8, 4, 0)
        );
        assert_eq!(batch.unmatched, 3);
        assert_eq!(
            batch.matches,
            vec![(tracks[0].path.clone(), folder.join("乙 - 甲.qrc"))]
        );
    }

    #[test]
    fn matching_prefers_exact_artist_preserves_versions_and_refuses_ties() {
        let dir = sandbox();
        let folder = dir.path();
        let mut tracks = [track("乙")];
        for name in [
            "甲.lrc",
            "乙 - 甲.LRC",
            "丙 - 甲.lrc",
            "乙 - 甲（Live）.lrc",
        ] {
            fs::write(folder.join(name), "[00:00]甲").unwrap();
        }
        fs::write(folder.join("无效.qrc"), [0, 0xff, 1]).unwrap();
        let batch = scan(folder, &tracks).unwrap();
        assert_eq!(
            batch.matches,
            vec![(tracks[0].path.clone(), folder.join("乙 - 甲.LRC"))]
        );
        assert_eq!(
            (batch.scanned, batch.skipped, batch.invalid, batch.unmatched),
            (5, 1, 1, 2)
        );
        assert_eq!(batch.unsupported_binary, 1);
        fs::write(folder.join("甲 - 乙.qrc"), "[1,100]甲(1,100)").unwrap();
        let batch = scan(folder, &tracks).unwrap();
        assert!(batch.matches.is_empty());
        assert_eq!(batch.ambiguous, 2);
        tracks[0].lyric_file = Some(folder.join("原文.lrc"));
        assert_eq!(scan(folder, &tracks).unwrap().skipped, 3);
    }

    #[test]
    fn repeated_titles_need_artist_and_disk_roots_are_rejected() {
        let dir = sandbox();
        let tracks = [track("乙"), track("丙")];
        let path = dir.path().join("甲.lrc");
        fs::write(&path, "[00:01]甲").unwrap();
        assert_eq!(scan(dir.path(), &tracks).unwrap().ambiguous, 1);
        fs::write(&path, "[ti:甲]\n[ar:丙]\n[00:01]乙").unwrap();
        assert_eq!(
            scan(dir.path(), &tracks).unwrap().matches,
            vec![(tracks[1].path.clone(), path)]
        );
        assert!(scan(dir.path().ancestors().last().unwrap(), &tracks).is_err());
        let mut deep = dir.path().to_owned();
        for _ in 0..=MAX_DEPTH {
            deep.push("sub");
        }
        fs::create_dir_all(deep).unwrap();
        let batch = scan(dir.path(), &tracks).unwrap();
        assert!(batch.truncated && batch.matches.is_empty());
    }
}
