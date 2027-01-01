use encoding_rs::{Encoding, GBK};
use std::{
    borrow::Cow,
    fs::File,
    io::Read,
    path::{Path, PathBuf},
};

const MAX_SIZE: u64 = 8 * 1024 * 1024;

fn local(path: &Path) -> bool {
    let s = path.to_string_lossy().replace('\\', "/");
    if s.starts_with("//") || s.contains("://") || s.contains('\0') {
        return false;
    }
    match s.split_once(':') {
        None => true,
        Some((d, rest)) => {
            d.len() == 1
                && d.as_bytes()[0].is_ascii_alphabetic()
                && rest.starts_with('/')
                && !rest.contains(':')
        }
    }
}

fn ext(path: &Path) -> String {
    path.extension()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_ascii_lowercase()
}

fn decode(data: &[u8]) -> Option<Cow<'_, str>> {
    if let Some((enc, n)) = Encoding::for_bom(data) {
        return enc.decode_without_bom_handling_and_without_replacement(&data[n..]);
    }
    match std::str::from_utf8(data) {
        Ok(s) => Some(Cow::Borrowed(s)),
        Err(_) => GBK.decode_without_bom_handling_and_without_replacement(data),
    }
}

fn track(base: &Path, line: &str) -> Option<PathBuf> {
    let line = line.trim().trim_matches('"');
    let path = Path::new(line);
    if line.is_empty() || line.starts_with('#') || !local(path) {
        return None;
    }
    match ext(path).as_str() {
        "mp3" | "flac" | "wav" | "ogg" | "opus" | "aac" | "m4a" | "alac" | "aif" | "aiff"
        | "wma" | "ape" | "wv" | "mpc" | "oga" | "m4b" | "dsf" | "dff" | "caf" | "mka" | "dts"
        | "mp4" => Some(base.join(path)),
        _ => None,
    }
}

pub fn expand(paths: Vec<PathBuf>) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for path in paths {
        if !local(&path) {
            continue;
        }
        if !matches!(ext(&path).as_str(), "m3u" | "m3u8") || path.is_dir() {
            out.push(path);
            continue;
        }
        let Ok(meta) = path.metadata() else { continue };
        if !meta.is_file() || meta.len() > MAX_SIZE {
            continue;
        }
        let Ok(file) = File::open(&path) else {
            continue;
        };
        let mut data = Vec::with_capacity(meta.len() as usize);
        if file.take(MAX_SIZE + 1).read_to_end(&mut data).is_err() || data.len() as u64 > MAX_SIZE {
            continue;
        }
        let Some(text) = decode(&data) else { continue };
        let base = path.parent().unwrap_or(Path::new(""));
        out.extend(
            text.lines()
                .filter_map(|s| track(base, s))
                .filter(|p| p.is_file()),
        );
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodings() {
        assert_eq!(decode(b"\xef\xbb\xbfabc").as_deref(), Some("abc"));
        assert_eq!(decode(b"\xd6\xd0\xce\xc4").as_deref(), Some("中文"));
    }

    #[test]
    fn entries() {
        let base = Path::new("music");
        assert_eq!(track(base, " a.FLAC "), Some(base.join("a.FLAC")));
        assert_eq!(track(base, "a.DTS"), Some(base.join("a.DTS")));
        assert_eq!(track(base, "b.mp4"), Some(base.join("b.mp4")));
        for s in [
            "#EXTM3U",
            "https://x/a.mp3",
            r"\\host\a.wav",
            "a.m3u8",
            "dir/",
        ] {
            assert!(track(base, s).is_none());
        }
    }
}
