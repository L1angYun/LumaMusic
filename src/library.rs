//! Local music index and on-demand artwork and lyric readers.

use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::io::{self, BufWriter, Cursor, Read, Write};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use encoding_rs::{GB18030, UTF_16BE, UTF_16LE};
use image::{ImageReader, Limits, RgbaImage};
use lofty::config::{ParseOptions, ParsingMode};
use lofty::file::{AudioFile, FileType, TaggedFile, TaggedFileExt};
use lofty::picture::PictureType;
use lofty::probe::Probe;
use lofty::tag::ItemKey;
use serde::{Deserialize, Serialize};
use walkdir::WalkDir;

pub const EXTENSIONS: &[&str] = &[
    "mp3", "flac", "wav", "m4a", "aac", "ogg", "oga", "aif", "aiff", "alac", "m4b", "mp1", "mp2",
    "wave", "aifc", "mp4",
];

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

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct QqSong {
    pub title: String,
    pub artist: String,
    pub album: String,
    pub mid: String,
    pub duration: f32,
}
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct QqList {
    pub name: String,
    pub songs: Vec<QqSong>,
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
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Library {
    pub tracks: Vec<Track>,
    pub playlists: Vec<Playlist>,
    pub qq_lists: Vec<QqList>,
    pub history: Vec<History>,
    pub settings: serde_json::Value,
    #[serde(skip)]
    pub source_stamp: std::cell::Cell<Option<(SystemTime, u64)>>,
    #[serde(skip)]
    pub load_warning: Option<String>,
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

/// Keep the portable index and assets beside the running executable.
pub fn data_dir() -> PathBuf {
    std::env::current_exe()
        .map(|exe| exe.with_file_name("LumaData"))
        .unwrap_or_default()
}

fn library_path() -> Option<PathBuf> {
    let dir = data_dir();
    dir.is_absolute().then(|| dir.join("library.json"))
}

impl Library {
    pub fn load() -> Self {
        let mut library = Self::default();
        if let Some(path) = library_path() {
            if let Some(loaded) = Self::read(&path) {
                return loaded;
            }
            if !matches!(path.try_exists(), Ok(false)) {
                library.load_warning =
                    Some("曲库索引无法读取，原文件已保留。请检查 LumaData 文件夹。".into());
            }
        }
        library
    }

    fn read(path: &Path) -> Option<Self> {
        let file = File::open(path).ok()?;
        let meta = file.metadata().ok()?;
        let mut library: Self = serde_json::from_reader(std::io::BufReader::new(file)).ok()?;
        // Older imports could store a different Windows spelling in the M3U
        // list than in the index. Keep unavailable entries and repeated rows.
        if cfg!(windows) && !library.playlists.is_empty() {
            let ids = library.track_ids();
            for path in library
                .playlists
                .iter_mut()
                .flat_map(|list| &mut list.paths)
            {
                if let Some(&i) = ids.get(&path_key(path)) {
                    path.clone_from(&library.tracks[i].path);
                }
            }
        }
        library
            .source_stamp
            .set(Some((meta.modified().ok()?, meta.len())));
        Some(library)
    }

    pub fn save(&self) -> Result<(), String> {
        let path = library_path().ok_or("无法定位程序目录")?;
        self.write(&path)
            .map_err(|err| format!("无法保存到程序目录下的 LumaData，{err}"))
    }

    fn write(&self, path: &Path) -> io::Result<()> {
        // Keep the previous file intact until the entire index is on disk.
        static WRITER: std::sync::Mutex<()> = std::sync::Mutex::new(());
        let _lock = WRITER.lock().unwrap_or_else(|err| err.into_inner());
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        // Check the exact revision read by this window while writers are serialized.
        // A second launch must never replace newer favorites or playback records.
        let lock = File::options()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(path.with_extension("lock"))?;
        lock.try_lock().map_err(|_| {
            io::Error::new(
                io::ErrorKind::WouldBlock,
                "另一窗口正在保存曲库，请稍后重试",
            )
        })?;
        let stamp = || -> io::Result<Option<(SystemTime, u64)>> {
            match fs::metadata(path) {
                Ok(m) => Ok(Some((m.modified()?, m.len()))),
                Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
                Err(e) => Err(e),
            }
        };
        if self.source_stamp.get() != stamp()? {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "曲库文件已变化或未能读取，未覆盖文件，请重新打开播放器",
            ));
        }
        let temp = path.with_extension(format!("{}.tmp", std::process::id()));
        let result = (|| {
            let mut writer = BufWriter::new(File::create(&temp)?);
            serde_json::to_writer(&mut writer, self)?;
            writer.flush()?;
            writer.get_ref().sync_all()?;
            drop(writer);
            fs::rename(&temp, path)?;
            self.source_stamp.set(stamp()?);
            Ok(())
        })();
        if result.is_err() {
            let _ = fs::remove_file(&temp);
        }
        result
    }

    /// Keep existing track identities and favorites when folders overlap.
    pub fn merge(&mut self, tracks: Vec<Track>) -> usize {
        self.merge_import(tracks, None).0
    }

    fn track_ids(&self) -> HashMap<String, usize> {
        self.tracks
            .iter()
            .enumerate()
            .map(|(i, t)| (path_key(&t.path), i))
            .collect()
    }

    /// Build a playlist from the paths retained by the library, including
    /// pre-existing tracks whose import paths differ only in case or prefix.
    pub fn merge_import(
        &mut self,
        tracks: Vec<Track>,
        name: Option<String>,
    ) -> (usize, Option<Playlist>) {
        let mut ids = self.track_ids();
        let old_len = self.tracks.len();
        let mut list = name.map(|name| Playlist {
            name,
            paths: Vec::with_capacity(tracks.len()),
        });
        for track in tracks {
            let i = *ids.entry(path_key(&track.path)).or_insert_with(|| {
                let i = self.tracks.len();
                self.tracks.push(track);
                i
            });
            if let Some(list) = &mut list {
                list.paths.push(self.tracks[i].path.clone());
            }
        }
        (self.tracks.len() - old_len, list)
    }
}

pub(crate) fn path_key(path: &Path) -> String {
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

/// Only exclude this player's transient files from indexing. The live decoder
/// and lyric reader must still be able to open the same files for playback.
pub(crate) fn is_stream_asset(path: &Path) -> bool {
    is_stream_asset_in(path, &data_dir())
}

pub(crate) fn is_stream_asset_in(path: &Path, data: &Path) -> bool {
    const PREFIX: &str = ".luma-stream-";
    let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
        return false;
    };
    if !cfg!(windows)
        || !name
            .get(..PREFIX.len())
            .is_some_and(|s| s.eq_ignore_ascii_case(PREFIX))
        || path
            .parent()
            .is_none_or(|dir| path_key(dir) != path_key(data))
    {
        return false;
    }
    let mut candidate = data.join(name.to_ascii_lowercase());
    // The cache reserves a same-stem .lrc alongside each audio file. Validate
    // its ID with the same exact format check used by the audio decoder.
    if candidate.extension().is_some_and(|ext| ext == "lrc") {
        candidate.set_extension("wav");
    }
    crate::provider::StreamCache::is_stream(&candidate, data)
}

fn read_tags(path: &Path, properties: bool, art: bool) -> Option<TaggedFile> {
    let options = ParseOptions::new()
        .parsing_mode(ParsingMode::Relaxed)
        .read_cover_art(art)
        .read_properties(properties);
    Probe::open(path)
        .ok()?
        .options(options)
        .guess_file_type()
        .ok()?
        .read()
        .ok()
}

fn read_track(path: PathBuf, added: u64) -> Option<Track> {
    let file = read_tags(&path, true, false)?;
    if !matches!(
        file.file_type(),
        FileType::Aac
            | FileType::Aiff
            | FileType::Flac
            | FileType::Mp4
            | FileType::Mpeg
            | FileType::Vorbis
            | FileType::Wav
    ) {
        return None;
    }
    let field = |key: ItemKey| {
        file.primary_tag()
            .into_iter()
            .chain(file.tags())
            .filter_map(|tag| tag.get_string(&key))
            .map(|value| value.trim_matches([' ', '\0', '\r', '\n', '\t']))
            .find(|value| !value.is_empty())
    };
    let stem = path.file_stem()?.to_str()?.trim();
    let (artist, title) = stem
        .split_once(" - ")
        .filter(|(a, t)| !a.trim().is_empty() && !t.trim().is_empty())
        .unwrap_or(("未知艺术家", stem));
    // Vorbis and ID3v2.4 can store separate values for every performer.
    let performers = file
        .primary_tag()
        .into_iter()
        .chain(file.tags())
        .find_map(|tag| {
            let names: Vec<_> = tag
                .get_strings(&ItemKey::TrackArtist)
                .flat_map(|s| s.split('\0'))
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .collect();
            (!names.is_empty()).then(|| names.join(" / "))
        });
    Some(Track {
        title: field(ItemKey::TrackTitle)
            .unwrap_or(title.trim())
            .to_owned(),
        artist: performers.unwrap_or_else(|| {
            field(ItemKey::AlbumArtist)
                .unwrap_or(artist.trim())
                .to_owned()
        }),
        album: field(ItemKey::AlbumTitle).unwrap_or("未知专辑").to_owned(),
        duration: file.properties().duration().as_secs_f32(),
        favorite: false,
        added,
        lyric_file: None,
        lyric_delay_ms: 0,
        path,
    })
}

/// Imports files and directory trees in deterministic order without loading cover art.
pub fn scan(paths: Vec<PathBuf>) -> Vec<Track> {
    scan_in(paths, &data_dir())
}

fn scan_in(paths: Vec<PathBuf>, data: &Path) -> Vec<Track> {
    let mut seen = HashSet::new();
    let mut result = Vec::new();
    let added = now();
    for root in paths {
        let Ok(root) = std::path::absolute(root) else {
            continue;
        };
        let files = WalkDir::new(root)
            .follow_links(false)
            .follow_root_links(false)
            .sort_by_file_name()
            .into_iter()
            .filter_entry(|entry| {
                // Windows junctions are reparse points but need not be symlinks.
                #[cfg(windows)]
                if entry.file_type().is_dir() {
                    use std::os::windows::fs::MetadataExt;
                    const REPARSE_POINT: u32 = 0x400;
                    return entry
                        .metadata()
                        .is_ok_and(|m| m.file_attributes() & REPARSE_POINT == 0);
                }
                !entry.file_type().is_symlink()
            });
        for entry in files
            .filter_map(Result::ok)
            .filter(|e| e.file_type().is_file())
        {
            let path = entry.into_path();
            let Some(ext) = path.extension().and_then(|s| s.to_str()) else {
                continue;
            };
            if EXTENSIONS.iter().any(|fmt| ext.eq_ignore_ascii_case(fmt))
                && path.to_str().is_some()
                && !is_stream_asset_in(&path, data)
                && seen.insert(path_key(&path))
                && let Some(track) = read_track(path, added)
            {
                result.push(track);
            }
        }
    }
    result
}

fn sidecar(path: &Path, limit: usize) -> Option<Vec<u8>> {
    let meta = fs::symlink_metadata(path).ok()?;
    if !meta.is_file() || meta.len() > limit as u64 {
        return None;
    }
    let mut bytes = Vec::with_capacity(meta.len() as usize);
    File::open(path)
        .ok()?
        .take(limit as u64 + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    (bytes.len() <= limit).then_some(bytes)
}

fn decode_cover(bytes: &[u8], max_px: u32) -> Option<RgbaImage> {
    let mut reader = ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .ok()?;
    let mut limits = Limits::default();
    limits.max_image_width = Some(8192);
    limits.max_image_height = Some(8192);
    limits.max_alloc = Some(96 * 1024 * 1024);
    reader.limits(limits);
    let image = reader.decode().ok()?;
    if image.width().max(image.height()) <= max_px {
        Some(image.into_rgba8())
    } else {
        Some(image.thumbnail(max_px, max_px).into_rgba8())
    }
}

/// Prefer per-track artwork, followed by the embedded front cover and shared album art.
pub fn cover(path: &Path, max_px: u32) -> Option<RgbaImage> {
    if max_px == 0 {
        return None;
    }
    let local = |base: &Path| {
        ["jpg", "jpeg", "png", "webp", "bmp"]
            .iter()
            .find_map(|ext| {
                let data = sidecar(&base.with_extension(ext), 32 * 1024 * 1024)?;
                decode_cover(&data, max_px)
            })
    };
    if let Some(image) = local(path) {
        return Some(image);
    }
    if let Some(file) = read_tags(path, false, true) {
        let pictures = file.tags().iter().flat_map(|tag| tag.pictures());
        for front in [true, false] {
            if let Some(image) = pictures
                .clone()
                .filter(|pic| (pic.pic_type() == PictureType::CoverFront) == front)
                .find_map(|pic| decode_cover(pic.data(), max_px))
            {
                return Some(image);
            }
        }
    }
    ["cover", "folder", "front", "album"]
        .iter()
        .find_map(|stem| local(&path.with_file_name(stem)))
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Line {
    /// Absolute seconds, or -1 for plain text without timestamps.
    pub time: f32,
    pub text: String,
    /// Absolute syllable start times and their text, including internal spaces.
    pub words: Vec<(f32, String)>,
    /// Absolute end in seconds, only when specified in the source.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub end: Option<f32>,
    /// Indexed like `words`. Empty for formats with no syllable ends.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub word_ends: Vec<Option<f32>>,
    /// Optional TTML companion lines. They never contribute to the sung text.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub translation: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub romanization: String,
}

const MAX_LYRICS: usize = 2 * 1024 * 1024;

fn decode_lyrics(bytes: &[u8]) -> String {
    let encoding = match bytes {
        [0xff, 0xfe, ..] | [b'[', 0, ..] => UTF_16LE,
        [0xfe, 0xff, ..] | [0, b'[', ..] => UTF_16BE,
        _ => match std::str::from_utf8(bytes) {
            Ok(text) => return text.trim_start_matches('\u{feff}').to_owned(),
            Err(_) => GB18030,
        },
    };
    encoding.decode(bytes).0.into_owned()
}

// Parse decimal fractions as milliseconds before converting to the player's clock.
fn timestamp(token: &str) -> Option<i64> {
    fn number(value: &str) -> Option<i64> {
        if value.len() > 6 || !value.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        value.parse().ok()
    }
    let (a, rest) = token.trim().split_once(':')?;
    let mut minutes = number(a)?;
    let (seconds, fraction) = match rest.split_once(['.', ',']) {
        Some((clock, frac)) => {
            if let Some((mm, ss)) = clock.split_once(':') {
                minutes = minutes * 60 + number(mm)?;
                (ss, frac)
            } else {
                (clock, frac)
            }
        }
        // Some legacy players use [mm:ss:xx] instead of a decimal point.
        None => rest.split_once(':').unwrap_or((rest, "")),
    };
    let seconds = number(seconds)?;
    if seconds >= 60 {
        return None;
    }
    let millis = if fraction.is_empty() {
        0
    } else {
        if !fraction.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        let digits = fraction.get(..fraction.len().min(3))?;
        number(digits)? * 10_i64.pow(3 - digits.len() as u32)
    };
    Some((minutes * 60 + seconds) * 1000 + millis)
}

fn split_words(body: &str, start: i64) -> (String, Vec<(i64, String)>) {
    let mut words = Vec::new();
    let mut cursor = 0;
    let mut time = start;
    for (index, _) in body.match_indices('<') {
        let tail = &body[index + 1..];
        let Some(end) = tail.bytes().take(24).position(|b| b == b'>') else {
            continue;
        };
        let token = &tail[..end];
        let Some(next) = timestamp(token) else {
            continue;
        };
        if index > cursor {
            words.push((time, body[cursor..index].to_owned()));
        }
        time = next;
        cursor = index + token.len() + 2;
    }
    if cursor == 0 {
        return (body.to_owned(), words);
    }
    if cursor < body.len() {
        words.push((time, body[cursor..].to_owned()));
    }
    (words.iter().map(|(_, word)| word.as_str()).collect(), words)
}

pub(crate) fn parse_lrc(source: &str) -> Vec<Line> {
    let source = source.trim_matches(['\u{feff}', '\0']);
    let lines = || {
        source
            .split(['\r', '\n'])
            .map(str::trim)
            .filter(|s| !s.is_empty())
    };
    // A positive LRC offset advances the display, even when the tag is at the end.
    let offset = lines()
        .find_map(|line| {
            let (key, value) = line.strip_prefix('[')?.strip_suffix(']')?.split_once(':')?;
            if !key.trim().eq_ignore_ascii_case("offset") {
                return None;
            }
            value.trim().parse::<i32>().ok()
        })
        .unwrap_or(0) as i64;
    let seconds = |ms: i64| (ms - offset).max(0) as f32 / 1000.0;
    let mut timed = Vec::new();
    let mut plain = Vec::new();
    for mut body in lines() {
        let mut times = Vec::new();
        while let Some((token, rest)) = body.strip_prefix('[').and_then(|s| s.split_once(']')) {
            if let Some(ms) = timestamp(token) {
                if times.len() < 32 {
                    times.push(ms);
                }
            } else if !times.is_empty() || !token.contains(':') {
                break;
            }
            body = rest.trim_start();
        }
        if body.is_empty() {
            continue;
        }
        let Some(&first) = times.iter().min() else {
            plain.push(Line {
                time: -1.0,
                text: body.into(),
                ..Default::default()
            });
            continue;
        };
        let (text, words) = split_words(body, first);
        if text.trim().is_empty() {
            continue;
        }
        for start in times {
            timed.push(Line {
                time: seconds(start),
                text: text.clone(),
                words: words
                    .iter()
                    .map(|(ms, word)| (seconds(ms + start - first), word.clone()))
                    .collect(),
                ..Default::default()
            });
        }
    }
    if timed.is_empty() {
        return plain;
    }
    timed.sort_by(|a, b| a.time.total_cmp(&b.time));
    // Most renderers select the last matching line. Keep translations visible too.
    let mut result: Vec<Line> = Vec::with_capacity(timed.len());
    for line in timed {
        if let Some(prev) = result.last_mut()
            && line.time == prev.time
        {
            if prev.text != line.text {
                prev.text.push_str(" / ");
                prev.text.push_str(&line.text);
                if !prev.words.is_empty() {
                    let time = prev.words.last().map_or(prev.time, |word| word.0);
                    prev.words.push((time, format!(" / {}", line.text)));
                }
            }
        } else {
            result.push(line);
        }
    }
    result
}

/// Read same-name LRC files, then embedded ID3 USLT, MP4 or Vorbis lyrics.
/// A missing or empty lyric source yields no lines.
pub fn lyric_file(path: &Path) -> Vec<Line> {
    let Some(bytes) = sidecar(path, MAX_LYRICS) else {
        return vec![];
    };
    if path
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("qrc"))
    {
        let Ok(text) = std::str::from_utf8(&bytes) else {
            return vec![];
        };
        if text.contains('\0') {
            return vec![];
        }
        return crate::qrc::parse(text);
    }
    let raw = decode_lyrics(&bytes);
    if path
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("ttml"))
    {
        return crate::ttml::parse(&raw);
    }
    if !path
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("lrc"))
        || raw.contains('\0')
    {
        return vec![];
    }
    parse_lrc(&raw)
}
pub fn lyrics(path: &Path) -> Vec<Line> {
    let mut appended = path.as_os_str().to_owned();
    appended.push(".lrc");
    for candidate in [path.with_extension("lrc"), PathBuf::from(appended)] {
        if let Some(bytes) = sidecar(&candidate, MAX_LYRICS) {
            let lines = parse_lrc(&decode_lyrics(&bytes));
            if !lines.is_empty() {
                return lines;
            }
        }
    }
    let mut fallback = Vec::new();
    if let Some(file) = read_tags(path, false, false) {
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
                && text.len() <= MAX_LYRICS
            {
                let lines = parse_lrc(text);
                if lines.first().is_some_and(|line| line.time >= 0.) {
                    return lines;
                }
                if fallback.is_empty() {
                    fallback = lines;
                }
            }
        }
    }
    fallback
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch() -> tempfile::TempDir {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("checks/tmp");
        fs::create_dir_all(&root).unwrap();
        tempfile::tempdir_in(root).unwrap()
    }

    #[test]
    fn old_library_import_keeps_original_paths_bindings_and_privacy() {
        let dir = scratch();
        let index = dir.path().join("library.json");
        let original = PathBuf::from(r"E:\Music\One.flac");
        let alias = if cfg!(windows) {
            PathBuf::from(r"\\?\E:\MUSIC\one.FLAC")
        } else {
            original.clone()
        };
        let old = serde_json::json!({
            "tracks": [{"path":original, "favorite":true, "lyric_file":"manual.lrc"}],
            "playlists": [{"name":"旧歌单", "paths":[alias, "offline.flac", alias]}],
            "history": [{"path":original, "started":123, "seconds":17.5}],
            "settings":{"remember":false, "queue":[original]}
        });
        fs::write(&index, serde_json::to_vec(&old).unwrap()).unwrap();
        let mut lib = Library::read(&index).unwrap();
        assert_eq!(
            lib.playlists[0].paths,
            [original.clone(), "offline.flac".into(), original.clone()]
        );
        assert_eq!(lib.tracks[0].lyric_delay_ms, 0);
        assert!(lib.qq_lists.is_empty());
        let (count, list) = lib.merge_import(
            vec![
                Track {
                    path: alias,
                    ..Default::default()
                },
                Track {
                    path: "two.wav".into(),
                    ..Default::default()
                },
            ],
            Some("M3U".into()),
        );
        assert_eq!(count, 1);
        lib.playlists.push(list.unwrap());
        lib.write(&index).unwrap();
        let loaded = Library::read(&index).unwrap();
        assert_eq!(loaded.playlists[1].paths, [original, "two.wav".into()]);
        assert!(loaded.tracks[0].favorite);
        assert_eq!(
            loaded.tracks[0].lyric_file.as_deref(),
            Some(Path::new("manual.lrc"))
        );
        assert_eq!(loaded.history[0].seconds, 17.5);
        assert_eq!(loaded.settings, old["settings"]);
    }

    #[cfg(windows)]
    #[test]
    fn scanning_omits_only_the_players_exact_stream_cache_files() {
        let dir = scratch();
        let data = dir.path().join("LumaData");
        fs::create_dir(&data).unwrap();
        let name = ".luma-stream-0123456789abcdef0123456789abcdef.wav";
        let cached = data.join(name);
        let outside = dir.path().join(name);
        let ordinary = data.join(".luma-stream-my-song.wav");
        let mut wav = b"RIFF\x64\x1f\0\0WAVEfmt \x10\0\0\0\x01\0\x01\0\x40\x1f\0\0\
            \x40\x1f\0\0\x01\0\x08\0data\x40\x1f\0\0"
            .to_vec();
        wav.resize(8044, 128);
        for path in [&cached, &outside, &ordinary] {
            fs::write(path, &wav).unwrap();
        }
        let rows = scan_in(vec![dir.path().into(), cached.clone()], &data);
        let paths: HashSet<_> = rows.into_iter().map(|t| t.path).collect();
        assert_eq!(paths, HashSet::from([outside, ordinary]));
        assert_eq!(fs::read(&cached).unwrap(), wav);
        assert!(is_stream_asset_in(
            &dir.path().join("lumadata").join(name.to_uppercase()),
            &data
        ));
        assert!(!is_stream_asset_in(&cached.with_extension("ttml"), &data));
        assert!(!is_stream_asset_in(
            &data.join(name.replace('f', "z")),
            &data
        ));
    }

    #[test]
    fn decodes_chinese_sidecars_and_untimed_text() {
        let source = "[ti:测试]\r\n[00:02.5]第一句\r\n[00:04.025]第二句";
        let gbk = GB18030.encode(source).0;
        let utf16: Vec<_> = format!("\u{feff}{source}")
            .encode_utf16()
            .flat_map(u16::to_le_bytes)
            .collect();
        for bytes in [source.as_bytes(), &gbk, &utf16] {
            let lines = parse_lrc(&decode_lyrics(bytes));
            assert_eq!(lines.len(), 2);
            assert_eq!(lines[0].text, "第一句");
            assert_eq!(lines[0].time, 2.5);
            assert_eq!(lines[1].time, 4.025);
        }
        assert!(parse_lrc("[ar:未知]\n[00:03.00]").is_empty());
        let plain = parse_lrc("第一行\n\n第二行");
        assert_eq!(plain[1].time, -1.0);
        assert_eq!(plain[1].text, "第二行");
    }

    #[test]
    fn sorts_repeated_syllables_and_keeps_translations() {
        let lines = parse_lrc(
            "[00:06][00:01.10]<00:01.10>甲<00:01.75>乙<00:02.10>\n\
            [00:03:20]丙\n[00:03.2]C\n[offset:+100]",
        );
        assert_eq!(lines.len(), 3);
        assert_eq!(lines[0].text, "甲乙");
        assert_eq!(lines[0].time, 1.0);
        assert_eq!(lines[0].words[1], (1.65, "乙".into()));
        assert_eq!(lines[1].text, "丙 / C");
        assert_eq!(lines[2].words[1].0, 6.55);
        assert!(
            lines
                .iter()
                .all(|l| l.end.is_none() && l.word_ends.is_empty())
        );
    }

    #[test]
    fn old_lyric_data_needs_no_end_timestamps() {
        let json = serde_json::json!({"time":1.0, "text":"甲", "words":[[1.0,"甲"]]});
        let line: Line = serde_json::from_value(json.clone()).unwrap();
        assert_eq!(line.end, None);
        assert!(line.word_ends.is_empty());
        assert!(line.translation.is_empty() && line.romanization.is_empty());
        assert_eq!(serde_json::to_value(line).unwrap(), json);
    }

    #[test]
    fn import_tagged_wav_and_save_user_state() {
        use image::{ImageFormat, Rgba};
        use lofty::config::WriteOptions;
        use lofty::picture::{MimeType, Picture};
        use lofty::tag::{Tag, TagExt, TagType};

        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("checks");
        fs::create_dir_all(&root).unwrap();
        let dir = root.join(format!(
            "luma-index-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir(&dir).unwrap();
        let song = dir.join("歌手 - 样本.WAV");
        // One second of unsigned 8-bit PCM silence.
        let mut wav = b"RIFF\x64\x1f\0\0WAVEfmt \x10\0\0\0\x01\0\x01\0\x40\x1f\0\0\
            \x40\x1f\0\0\x01\0\x08\0data\x40\x1f\0\0"
            .to_vec();
        wav.resize(8044, 128);
        fs::write(&song, wav).unwrap();
        let files = vec![dir.clone(), song.clone()];
        let tracks = scan(files.clone());
        assert_eq!(tracks.len(), 1);
        assert_eq!(tracks[0].artist, "歌手");
        assert_eq!(tracks[0].title, "样本");
        assert_eq!(tracks[0].duration, 1.0);
        assert!(lyrics(&song).is_empty());

        let pic = RgbaImage::from_pixel(8, 4, Rgba([1, 2, 3, 255]));
        let mut bytes = Cursor::new(Vec::new());
        pic.write_to(&mut bytes, ImageFormat::Png).unwrap();
        let mut tag = Tag::new(TagType::Id3v2);
        tag.insert_text(ItemKey::TrackTitle, "标签名称".into());
        tag.insert_text(ItemKey::TrackArtist, "甲\0乙".into());
        tag.insert_text(ItemKey::Lyrics, "[00:00.00]内嵌".into());
        tag.push_picture(Picture::new_unchecked(
            PictureType::CoverFront,
            Some(MimeType::Png),
            None,
            bytes.into_inner(),
        ));
        tag.save_to_path(&song, WriteOptions::default()).unwrap();
        assert_eq!(lyrics(&song)[0].text, "内嵌");
        assert_eq!(cover(&song, 4).unwrap().dimensions(), (4, 2));
        fs::write(song.with_extension("lrc"), "[00:00.00]外置").unwrap();
        assert_eq!(lyrics(&song)[0].text, "外置");

        let mut library = Library::default();
        assert_eq!(library.merge(scan(files)), 1);
        assert_eq!(library.tracks[0].title, "标签名称");
        assert_eq!(library.tracks[0].artist, "甲 / 乙");
        let index = dir.join("library.json");
        library.write(&index).unwrap();
        library.tracks[0].favorite = true;
        library.playlists.push(Playlist {
            name: "列表".into(),
            paths: vec![song.clone()],
        });
        library.history.push(History {
            path: song.clone(),
            started: now(),
            seconds: 0.75,
        });
        library.settings["volume"] = serde_json::json!(0.5);
        library.write(&index).unwrap();
        let mut loaded = Library::read(&index).unwrap();
        assert_eq!(loaded.merge(tracks), 0);
        assert!(loaded.tracks[0].favorite);
        assert_eq!(loaded.playlists[0].paths[0], song);
        assert_eq!(loaded.history[0].seconds, 0.75);
        assert_eq!(loaded.settings["volume"], 0.5);
        for path in [
            index.with_extension("lock"),
            index,
            song.with_extension("lrc"),
            song,
        ] {
            fs::remove_file(path).unwrap();
        }
        fs::remove_dir(dir).unwrap();
    }
}

#[test]
fn stale_window_cannot_overwrite_another_library() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("library.json");
    let a = Library::default();
    a.write(&path).unwrap();
    let mut first = Library::read(&path).unwrap();
    let second = Library::read(&path).unwrap();
    first.playlists.push(Playlist {
        name: "新收藏".into(),
        paths: vec![],
    });
    first.write(&path).unwrap();
    assert!(second.write(&path).is_err());
    assert_eq!(Library::read(&path).unwrap().playlists.len(), 1);
}
#[test]
fn malformed_index_remains_untouched() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("library.json");
    fs::write(&path, b"partial").unwrap();
    assert!(Library::read(&path).is_none());
    assert!(Library::default().write(&path).is_err());
    assert_eq!(fs::read(&path).unwrap(), b"partial");
}
