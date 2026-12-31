//! Resolve a recording for the local lyric reader. No media or sidecar I/O.
use crate::{
    library::{self, QqBinding, QqList, QqSong, Track, path_key},
    qq,
};
use std::path::Path;

/// Manual choices are scoped to case-sensitive song IDs, never to a title.
/// A veto or a stale choice must not silently fall through to a different file.
pub(crate) fn resolve(song: &QqSong, tracks: &[Track], lists: &[QqList]) -> Option<usize> {
    if tracks.is_empty() {
        return None;
    }
    let mut manual = None;
    let mut recording = song.clone();
    let mut supplements = Vec::new();
    if !song.mid.is_empty() {
        if song.mid.len() > 64 || !song.mid.bytes().all(|b| b.is_ascii_alphanumeric()) {
            return None;
        }
        for list in lists {
            for (row, saved) in list.songs.iter().enumerate() {
                if saved.mid != song.mid {
                    continue;
                }
                // binding() checks the original row snapshot, even after edits.
                match list.binding(row) {
                    QqBinding::Disabled | QqBinding::Server(_) => return None,
                    QqBinding::Manual(path) => {
                        let key = path_key(&path);
                        if key.is_empty() || manual.as_ref().is_some_and(|p| p != &key) {
                            return None;
                        }
                        manual = Some(key);
                    }
                    QqBinding::Auto => {}
                }
                // Some imports reuse one ID for a studio and a live recording.
                // A bare online MID must not hide a disagreement between lists.
                if saved != &recording && !same_source(&recording, saved) {
                    return None;
                }
                if saved != song {
                    supplement(&mut recording, saved);
                    supplements.push(saved);
                }
            }
        }
    }

    let index = if let Some(key) = manual {
        let mut matches = tracks
            .iter()
            .enumerate()
            .filter(|(_, t)| path_key(&t.path) == key);
        let (index, track) = matches.next()?;
        if matches.next().is_some() || !compatible(&recording, track, true) {
            return None;
        }
        index
    } else {
        // Rank the whole library before testing availability. A missing sidecar
        // on one of two equal recordings cannot make the other unambiguous.
        let index = qq::resolve(std::slice::from_ref(song), tracks)
            .into_iter()
            .next()??;
        // A sparse online row may omit the length or the album. A saved
        // value may veto a false match, but never break a tie by list order.
        if &recording != song {
            for saved in supplements {
                let mut candidate = song.clone();
                supplement(&mut candidate, saved);
                qq::resolve(&[candidate], std::slice::from_ref(&tracks[index]))[0]?;
            }
        }
        index
    };
    let track = &tracks[index];
    (local_path(&track.path) && track.lyric_file.as_deref().is_none_or(local_path)).then_some(index)
}

fn supplement(recording: &mut QqSong, saved: &QqSong) {
    if recording.title.trim().is_empty() {
        recording.title.clone_from(&saved.title);
    }
    if recording.artist.trim().is_empty() {
        recording.artist.clone_from(&saved.artist);
    }
    if recording.album.trim().is_empty() {
        recording.album.clone_from(&saved.album);
    }
    if recording.duration <= 0. || !recording.duration.is_finite() {
        recording.duration = saved.duration;
    }
}

fn same_source(song: &QqSong, saved: &QqSong) -> bool {
    let row = Track {
        title: saved.title.clone(),
        artist: saved.artist.clone(),
        album: saved.album.clone(),
        duration: saved.duration,
        ..Default::default()
    };
    compatible(song, &row, false)
}

fn compatible(song: &QqSong, track: &Track, manual: bool) -> bool {
    let mut source = song.clone();
    let mut local = track.clone();
    // An explicitly selected file can have an arbitrary filename for its
    // title. Still check explicit editions, performers and recording lengths.
    if source.title.trim().is_empty() || local.title.trim().is_empty() {
        source.title = "未标注".into();
        local.title.clone_from(&source.title);
    }
    if source.album.trim().is_empty() || local.album.trim().is_empty() {
        source.album.clear();
        local.album.clear();
    }
    let compare = |a: &QqSong, b: &Track| {
        qq::match_rows(std::slice::from_ref(a), std::slice::from_ref(b)).remove(0)
    };
    let row = compare(&source, &local);
    if row.kind != qq::MatchKind::Missing {
        return true;
    }
    // If both names have the same base title the mismatch is substantive,
    // including trailing version labels without brackets.
    if !manual
        || !row.candidates.is_empty()
        || qq::has_edition_suffix(&source.title)
        || qq::has_edition_suffix(&local.title)
    {
        return false;
    }
    local.title.clone_from(&source.title);
    compare(&source, &local).kind != qq::MatchKind::Missing
}

fn local_path(path: &Path) -> bool {
    // The lyric reader may also try a same-name sidecar or embedded tags.
    // Never pass it a server URI, network share or temporary stream.
    let key = path_key(path);
    let name = match key.as_bytes() {
        [letter, b':', b'/' | b'\\', ..] if letter.is_ascii_alphabetic() => &key[2..],
        _ => &key,
    };
    !name.trim().is_empty()
        && !name.contains(':')
        && !name.starts_with(r"\\")
        && !name.starts_with("//")
        && !library::is_stream_asset(path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use luma_core::library::ServerBinding;

    fn song() -> QqSong {
        QqSong {
            mid: "Ab73".into(),
            title: "云层刻度".into(),
            artist: "青瓦 / 小舟".into(),
            album: "纸屋".into(),
            duration: 203.,
            album_mid: String::new(),
        }
    }

    fn local(path: &str) -> Track {
        Track {
            path: path.into(),
            title: song().title,
            artist: "小舟、青瓦".into(),
            album: song().album,
            duration: 204.,
            ..Default::default()
        }
    }

    fn bound(source: QqSong, choice: QqBinding) -> QqList {
        let mut list = QqList::new("练习集".into(), vec![source]);
        assert!(list.set_binding(0, choice));
        list
    }

    #[test]
    fn identical_manual_paths_win_across_lists_and_follow_library_reordering() {
        let chosen = Track {
            title: "本地录音 01".into(),
            artist: String::new(),
            lyric_file: Some("手工校对.ttml".into()),
            ..local("archive/01.flac")
        };
        let list = bound(song(), QqBinding::Manual(chosen.path.clone()));
        let lists = [list.clone(), list];
        let mut tracks = [local("auto.flac"), chosen];
        assert_eq!(resolve(&song(), &tracks, &lists), Some(1));
        tracks.swap(0, 1);
        assert_eq!(resolve(&song(), &tracks, &lists), Some(0));
        let bare = QqSong {
            mid: song().mid,
            ..Default::default()
        };
        assert_eq!(resolve(&bare, &tracks, &lists), Some(0));
        // No filesystem fixture is necessary even when the audio has moved.
        assert_eq!(resolve(&song(), &tracks[1..], &lists), None);
    }

    #[test]
    fn disabled_server_or_conflicting_choices_block_even_an_exact_local_fallback() {
        let tracks = [local("a.wav"), local("b.wav")];
        let server = ServerBinding {
            key: "a".repeat(64),
            title: song().title,
            artist: song().artist,
            album: song().album,
            duration_ms: 203_000,
        };
        let first = bound(song(), QqBinding::Manual(tracks[0].path.clone()));
        for veto in [QqBinding::Disabled, QqBinding::Server(server)] {
            let mut list = first.clone();
            list.songs.push(song());
            assert!(list.set_binding(1, veto.clone()));
            assert_eq!(resolve(&song(), &tracks[..1], &[list]), None);
            assert_eq!(resolve(&song(), &tracks[..1], &[bound(song(), veto)]), None);
        }
        let second = bound(song(), QqBinding::Manual(tracks[1].path.clone()));
        assert_eq!(resolve(&song(), &tracks, &[first.clone(), second]), None);
        assert_eq!(
            resolve(&song(), &[tracks[0].clone(), tracks[0].clone()], &[first]),
            None
        );
    }

    #[test]
    fn same_mid_cannot_bridge_incompatible_editions_or_conflicting_credits() {
        let tracks = [local("studio.flac")];
        let first = bound(song(), QqBinding::Manual(tracks[0].path.clone()));
        for source in [
            QqSong {
                title: "云层刻度（现场版）".into(),
                ..song()
            },
            QqSong {
                album: "纸屋演唱会".into(),
                ..song()
            },
            QqSong {
                artist: "另一位歌手".into(),
                ..song()
            },
            QqSong {
                duration: 244.,
                ..song()
            },
        ] {
            let other = bound(source, QqBinding::Manual(tracks[0].path.clone()));
            let lists = [first.clone(), other];
            assert_eq!(resolve(&song(), &tracks, &lists), None);
            let bare = QqSong {
                mid: song().mid,
                ..Default::default()
            };
            assert_eq!(resolve(&bare, &tracks, &lists), None);
        }
        let live = Track {
            title: "云层刻度 (Live)".into(),
            ..tracks[0].clone()
        };
        assert_eq!(resolve(&song(), &[live], &[first]), None);
    }

    #[test]
    fn auto_requires_one_exact_recording_regardless_of_which_copy_has_lyrics() {
        let exact = local("original.wav");
        let copy = Track {
            lyric_file: Some("selected.lrc".into()),
            ..local("copy.wav")
        };
        let other = Track {
            title: "云层刻度（伴奏）".into(),
            ..local("karaoke.wav")
        };
        assert_eq!(resolve(&song(), std::slice::from_ref(&other), &[]), None);
        assert_eq!(resolve(&song(), &[other, exact.clone()], &[]), Some(1));
        assert_eq!(resolve(&song(), &[exact.clone(), copy], &[]), None);
        for source in [
            QqSong {
                artist: "青瓦".into(),
                ..song()
            },
            QqSong {
                artist: "未知歌手".into(),
                ..song()
            },
            QqSong {
                album: "精选集".into(),
                ..song()
            },
            QqSong {
                duration: 208.,
                ..song()
            },
            QqSong {
                mid: "../bad".into(),
                ..song()
            },
        ] {
            assert_eq!(resolve(&source, std::slice::from_ref(&exact), &[]), None);
        }
        let without_id = QqSong {
            mid: String::new(),
            ..song()
        };
        assert_eq!(resolve(&without_id, &[exact], &[]), Some(0));
        assert_eq!(resolve(&song(), &[], &[]), None);
    }

    #[test]
    fn unrelated_case_or_changed_source_row_does_not_transfer_a_choice() {
        let tracks = [local("a.wav"), local("b.wav")];
        let mut list = bound(song(), QqBinding::Manual(tracks[1].path.clone()));
        let other = QqSong {
            mid: "ab73".into(),
            ..song()
        };
        assert_eq!(resolve(&other, &tracks, std::slice::from_ref(&list)), None);
        list.songs[0] = other.clone();
        assert_eq!(resolve(&other, &tracks, &[list]), None);
        let unrelated = bound(song(), QqBinding::Disabled);
        assert_eq!(resolve(&other, &tracks[..1], &[unrelated]), Some(0));
    }

    #[test]
    fn saved_details_may_rule_out_an_auto_match_but_never_break_a_tie() {
        let online = QqSong {
            duration: 0.,
            ..song()
        };
        let tracks = [
            local("first.wav"),
            Track {
                duration: 257.,
                ..local("second.wav")
            },
        ];
        let lists = [QqList::new("版本".into(), vec![song()])];
        assert_eq!(resolve(&online, &tracks[..1], &lists), Some(0));
        assert_eq!(resolve(&online, &tracks[1..], &lists), None);
        assert_eq!(resolve(&online, &tracks, &lists), None);
        let sparse = QqSong {
            album: String::new(),
            ..online
        };
        let other = QqSong {
            album: "红砖".into(),
            ..song()
        };
        let mut conflicting = [QqList::new("重复录音".into(), vec![song(), other])];
        assert_eq!(resolve(&sparse, &tracks[..1], &conflicting), None);
        conflicting[0].songs.reverse();
        assert_eq!(resolve(&sparse, &tracks[..1], &conflicting), None);
    }

    #[test]
    fn a_provider_uri_or_network_path_never_reaches_the_lyric_reader() {
        for path in [
            "",
            "opensubsonic:track",
            "https://example.invalid/audio",
            r"\\host\music\a.flac",
            "//host/share/b.wav",
        ] {
            assert_eq!(resolve(&song(), &[local(path)], &[]), None);
            let t = Track {
                lyric_file: Some(path.into()),
                ..local("track.wav")
            };
            assert_eq!(resolve(&song(), &[t], &[]), None);
        }
        assert_eq!(
            resolve(&song(), &[local(r"E:\Music\song.wav")], &[]),
            Some(0)
        );
    }
}
