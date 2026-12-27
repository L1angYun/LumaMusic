//! Pair explicit file drops without guessing between same-named releases.
use crate::library::Track;
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
};
fn stem(p: &Path) -> Option<String> {
    let name = p.file_stem()?.to_str()?.trim().to_lowercase();
    (!name.is_empty()).then_some(name)
}
fn unique<'a>(paths: impl Iterator<Item = &'a PathBuf>) -> HashMap<String, Option<&'a PathBuf>> {
    let mut map = HashMap::new();
    for path in paths {
        if let Some(key) = stem(path) {
            map.entry(key)
                .and_modify(|v| *v = None)
                .or_insert(Some(path));
        }
    }
    map
}
pub fn pairs(tracks: &[Track], lyrics: &[PathBuf]) -> Vec<(PathBuf, PathBuf)> {
    if lyrics.is_empty() {
        return vec![];
    }
    if let ([track], [lyric]) = (tracks, lyrics) {
        return vec![(track.path.clone(), lyric.clone())];
    }
    let music = unique(tracks.iter().map(|t| &t.path));
    unique(lyrics.iter())
        .into_iter()
        .filter_map(|(key, lyric)| Some((music.get(&key)?.as_ref()?.to_path_buf(), lyric?.clone())))
        .collect()
}
#[cfg(test)]
mod tests {
    use super::*;
    fn track(p: &str) -> Track {
        Track {
            path: p.into(),
            ..Track::default()
        }
    }
    #[test]
    fn pair_different_names_when_there_are_only_two_files() {
        assert_eq!(
            pairs(&[track("test.flac")], &["new.lrc".into()]),
            vec![("test.flac".into(), "new.lrc".into())]
        );
    }
    #[test]
    fn resolve_unique_file_stems_in_either_order() {
        let tracks = [track("one.flac"), track("two.mp3"), track("dir/two.wav")];
        let input = ["TWO.lrc".into(), "ONE.ttml".into()];
        assert_eq!(
            pairs(&tracks, &input),
            vec![("one.flac".into(), "ONE.ttml".into())]
        );
        assert!(pairs(&tracks, &["one.lrc".into(), "ONE.ttml".into()]).is_empty());
    }
}
