//! Preview a playlist replacement without mutating either list or opening any files.
use crate::library::{QqBinding, QqList, QqSong};
use std::collections::{HashMap, HashSet};

#[derive(Debug)]
pub struct Preview {
    pub added: usize,
    pub removed: usize,
    pub moved: usize,
    pub kept_choices: usize,
    pub newly_paused: usize,
    pub lost_choices: usize,
    pub changed: bool,
    pub updated: QqList,
}

#[derive(Hash, Eq, PartialEq)]
enum Recording<'a> {
    // Identifiers are case-sensitive. Keep explicitly different versions in
    // distinct buckets even when an export repeats a MID across versions.
    Mid(&'a str, Option<String>, Option<String>),
    Tags {
        mid: &'a str,
        title: &'a str,
        artist: &'a str,
        album: &'a str,
        seconds: u32,
    },
}

fn edition(text: &str) -> Option<String> {
    if text.is_empty() {
        return None;
    }
    let text = text.trim().to_lowercase();
    // Also check bare labels in albums and unbracketed export titles.
    let tagged = crate::qq::has_edition_suffix(&text)
        || text.split(|c: char| !c.is_ascii_alphanumeric()).any(|w| {
            matches!(
                w,
                "live"
                    | "remix"
                    | "mix"
                    | "remaster"
                    | "remastered"
                    | "instrumental"
                    | "karaoke"
                    | "cover"
                    | "demo"
                    | "acoustic"
                    | "unplugged"
                    | "edit"
                    | "version"
                    | "sped"
                    | "slowed"
            )
        })
        || [
            "现场",
            "現場",
            "演唱会",
            "伴奏",
            "翻唱",
            "重制",
            "重製",
            "不插电",
            "纯音乐",
            "混音",
            "版本 ",
        ]
        .iter()
        .any(|label| text.contains(label))
        || text
            .trim_end_matches([')', ']', '）', '】'])
            .ends_with('版');
    // Retain qualifiers like the venue, year and named remix, not only "live".
    tagged.then(|| {
        text.replace(['（', '[', '【'], "(")
            .replace(['）', ']', '】'], ")")
            .replace(" (", "(")
    })
}

fn known_artist(s: &str) -> bool {
    let s = s.trim();
    !matches!(s, "" | "未知艺术家" | "未知歌手")
        && !s.eq_ignore_ascii_case("unknown artist")
        && !s.eq_ignore_ascii_case("unknown")
}

fn compatible_credits(old: &str, new: &str) -> bool {
    if old == new || !known_artist(old) || !known_artist(new) {
        return true;
    }
    // A corrected credit order or added collaborator is harmless. A completely
    // different performer can indicate a cover carrying the original's MID.
    fn names(s: &str) -> impl Iterator<Item = String> {
        s.split(['/', '、', ';', ',', '&', '|'])
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_lowercase)
    }
    let credits: HashSet<_> = names(old).collect();
    names(new).any(|name| credits.contains(&name))
}

impl<'a> Recording<'a> {
    fn of(song: &'a QqSong) -> Self {
        let mid = song.mid.as_str();
        if (1..=64).contains(&mid.len()) && mid.bytes().all(|b| b.is_ascii_alphanumeric()) {
            return Self::Mid(mid, edition(&song.title), edition(&song.album));
        }
        Self::Tags {
            mid,
            title: &song.title,
            artist: &song.artist,
            album: &song.album,
            seconds: song.duration.to_bits(),
        }
    }

    fn can_transfer(&self, old: &QqSong, new: &QqSong) -> bool {
        match self {
            Self::Mid(..) => {
                let known = |seconds: f32| seconds.is_finite() && seconds > 0.;
                // Use the same outer duration limit as the local recording matcher.
                let timing_conflict = known(old.duration)
                    && known(new.duration)
                    && (old.duration - new.duration).abs() > 8.;
                !timing_conflict && compatible_credits(&old.artist, &new.artist)
            }
            Self::Tags {
                mid,
                title,
                artist,
                album,
                seconds,
            } => {
                // Two unknown values aren't evidence of the same recording.
                let duration = f32::from_bits(*seconds);
                mid.is_empty()
                    && !title.trim().is_empty()
                    && known_artist(artist)
                    && !matches!(album.trim(), "" | "未知专辑")
                    && !album.trim().eq_ignore_ascii_case("unknown album")
                    && !album.trim().eq_ignore_ascii_case("unknown")
                    && duration.is_finite()
                    && duration > 0.
            }
        }
    }
}

#[derive(Default)]
struct Occurrences {
    old: Vec<usize>,
    new: Vec<usize>,
}

pub fn compare(previous: &QqList, incoming: &QqList) -> Preview {
    let mut updated = incoming.clone();
    // Never adopt another device's paths or server choices. Carry a pause only if
    // this device has no explicit, still-compatible choice of its own.
    updated.bindings.clear();
    let mut preview = Preview {
        added: 0,
        removed: 0,
        moved: 0,
        kept_choices: 0,
        newly_paused: 0,
        lost_choices: 0,
        changed: previous.name != incoming.name
            || previous.source_id != incoming.source_id
            || previous.partial != incoming.partial
            || previous.songs != incoming.songs,
        updated,
    };
    let mut groups: HashMap<Recording<'_>, Occurrences> = HashMap::new();
    for (i, song) in previous.songs.iter().enumerate() {
        groups.entry(Recording::of(song)).or_default().old.push(i);
    }
    for (i, song) in incoming.songs.iter().enumerate() {
        groups.entry(Recording::of(song)).or_default().new.push(i);
    }
    let mut matched = vec![false; previous.songs.len()];
    let mut origins = vec![None; incoming.songs.len()];
    for (key, Occurrences { old, new }) in groups {
        preview.added += new.len().saturating_sub(old.len());
        preview.removed += old.len().saturating_sub(new.len());
        // Adding/removing a repeat leaves no reliable way to tell which
        // occurrence survived, even if one is still at its old position.
        let same_count = old.len() == new.len();
        for (ordinal, row) in old.into_iter().enumerate() {
            if same_count {
                matched[row] = true;
                origins[new[ordinal]] = Some(row);
            }
            let choice = previous.binding(row);
            if choice == QqBinding::Auto {
                continue;
            }
            if same_count
                && key.can_transfer(&previous.songs[row], &incoming.songs[new[ordinal]])
                && preview.updated.set_binding(new[ordinal], choice)
            {
                preview.kept_choices += 1;
            } else {
                preview.lost_choices += 1;
            }
        }
    }
    for &row in incoming.bindings.keys() {
        if incoming.active_binding(row) == Some(&QqBinding::Disabled)
            && preview.updated.active_binding(row).is_none()
        {
            preview.updated.set_binding(row, QqBinding::Disabled);
            preview.newly_paused += 1;
            preview.changed = true;
        }
    }
    // Count changed positions among surviving occurrences. Inserting a song at
    // the top should not report every existing row as reordered.
    preview.moved = (0..matched.len())
        .filter(|&i| matched[i])
        .zip(origins.into_iter().flatten())
        .filter(|(before, after)| before != after)
        .count();
    preview
}

#[cfg(test)]
mod tests {
    use super::*;
    use QqBinding::{Auto, Disabled, Manual};

    fn song(mid: &str, title: &str) -> QqSong {
        QqSong {
            mid: mid.into(),
            title: title.into(),
            artist: "甲".into(),
            album: "录音室".into(),
            duration: 180.25,
            album_mid: String::new(),
        }
    }

    fn list(songs: Vec<QqSong>) -> QqList {
        QqList {
            name: "离线歌单".into(),
            songs,
            ..Default::default()
        }
    }

    #[test]
    fn portable_pauses_are_preserved_without_overriding_device_choices() {
        let mut old = list(vec![song("A", "甲"), song("B", "乙")]);
        let mut imported = old.clone();
        let local = Manual("this-device.wav".into());
        old.set_binding(0, local.clone());
        imported.set_binding(0, Disabled);
        imported.set_binding(1, Disabled);
        let p = compare(&old, &imported);
        assert!(p.changed);
        assert_eq!(p.kept_choices, 1);
        assert_eq!(p.newly_paused, 1);
        assert_eq!(p.updated.binding(0), local);
        assert_eq!(p.updated.binding(1), Disabled);
        assert!(!compare(&p.updated, &imported).changed);
    }

    #[test]
    fn server_choices_follow_repeated_occurrences_and_never_arrive_from_another_device() {
        let remote = |digit: &str| {
            QqBinding::Server(crate::library::ServerBinding {
                key: digit.repeat(64),
                title: "另一录音".into(),
                artist: "甲".into(),
                album: "合辑".into(),
                duration_ms: 180_250,
            })
        };
        let a = song("A", "原曲");
        let b = song("B", "另一首");
        let mut old = list(vec![a.clone(), b.clone(), a.clone()]);
        let mut incoming = list(vec![b.clone(), a.clone(), a.clone()]);
        assert!(old.set_binding(0, remote("a")));
        assert!(old.set_binding(2, remote("b")));
        assert!(incoming.set_binding(0, remote("c")));
        assert!(incoming.set_binding(1, Disabled));
        let preview = compare(&old, &incoming);
        assert_eq!((preview.kept_choices, preview.lost_choices), (2, 0));
        assert_eq!(preview.updated.binding(0), Auto);
        assert_eq!(preview.updated.binding(1), remote("a"));
        assert_eq!(preview.updated.binding(2), remote("b"));
        let ambiguous = compare(&old, &list(vec![b, a]));
        assert_eq!((ambiguous.kept_choices, ambiguous.lost_choices), (0, 2));
        assert_eq!(ambiguous.updated.binding(1), Auto);
    }

    #[test]
    fn interleaved_repeats_follow_each_occurrence_including_offline_choices() {
        let rows = |ids: &str| list(ids.split_whitespace().map(|id| song(id, "同名")).collect());
        let mut old = rows("A B A C B A D");
        let mut incoming = rows("C A B B A E A");
        incoming.name = "新歌单名".into();
        incoming.source_id = Some(72);
        incoming.partial = true;
        let first = Manual("offline/第一版.flac".into());
        let second = Manual("offline/第二版.flac".into());
        old.set_binding(0, first.clone());
        old.set_binding(1, Disabled);
        old.set_binding(2, second.clone());
        old.set_binding(5, Disabled);
        old.set_binding(6, Manual("removed.wav".into()));
        let p = compare(&old, &incoming);
        assert!(p.changed);
        assert_eq!((p.added, p.removed, p.moved), (1, 1, 5));
        assert_eq!((p.kept_choices, p.lost_choices), (4, 1));
        assert_eq!(p.updated.name, incoming.name);
        assert_eq!(p.updated.source_id, Some(72));
        assert!(p.updated.partial);
        assert_eq!(p.updated.songs, incoming.songs);
        assert_eq!(old.binding(0), first);
        assert_eq!(incoming.binding(1), Auto);
        let choices: Vec<_> = (0..7).map(|i| p.updated.binding(i)).collect();
        assert_eq!(
            choices,
            [Auto, first, Disabled, Auto, second, Auto, Disabled]
        );
        assert!(!compare(&p.updated, &incoming).changed);
    }

    #[test]
    fn a_changed_repeat_count_never_reuses_the_row_that_happens_to_line_up() {
        let rows = |ids: &str| list(ids.split_whitespace().map(|id| song(id, "同名")).collect());
        let mut old = rows("A A B C D");
        let mut incoming = rows("A B B C");
        for i in 0..5 {
            old.set_binding(i, Disabled);
        }
        incoming.set_binding(0, Manual("obsolete.wav".into()));
        let p = compare(&old, &incoming);
        assert_eq!((p.added, p.removed, p.moved), (1, 2, 0));
        assert_eq!((p.kept_choices, p.lost_choices), (1, 4));
        assert!((0..3).all(|row| p.updated.binding(row) == Auto));
        assert_eq!(p.updated.binding(3), Disabled);
    }

    #[test]
    fn inserts_and_removals_do_not_count_as_reordering_all_later_tracks() {
        let old = list(vec![song("a", "甲"), song("b", "乙"), song("c", "丙")]);
        let mut incoming = old.clone();
        incoming.songs.pop();
        incoming.songs.insert(0, song("d", "丁"));
        let p = compare(&old, &incoming);
        assert_eq!((p.added, p.removed, p.moved), (1, 1, 0));
        incoming.songs.swap(1, 2);
        assert_eq!(compare(&old, &incoming).moved, 2);
    }

    #[test]
    fn a_valid_mid_can_upgrade_metadata_but_cannot_cross_recording_versions() {
        let mut old = list(vec![song("x1", "原名"), song("x1", "原名（Live）")]);
        old.set_binding(0, Disabled);
        old.set_binding(1, Manual("concert.wav".into()));
        let mut incoming = list(vec![song("x1", "原名 (LIVE)"), song("x1", "修正后的歌名")]);
        incoming.songs[1].album = "修正后的专辑名".into();
        incoming.songs[1].duration += 0.25;
        let p = compare(&old, &incoming);
        assert_eq!((p.added, p.removed, p.moved), (0, 0, 2));
        assert_eq!(p.updated.binding(1), Disabled);
        assert_eq!(p.updated.binding(0), old.binding(1));
        assert_eq!(p.updated.songs, incoming.songs);
        for (before, after) in [
            ("原曲", "原曲 (Live)"),
            ("原曲 (Live 2021)", "原曲 (Live 2023)"),
            ("原曲 (伴奏)", "原曲 (女声版)"),
            ("原曲 (版本 7)", "原曲 (版本 8)"),
            ("原曲 - Remix", "原曲 - Remastered"),
        ] {
            let mut old = list(vec![song("a1", before)]);
            old.set_binding(0, Disabled);
            let p = compare(&old, &list(vec![song("a1", after)]));
            assert_eq!(
                (p.kept_choices, p.lost_choices),
                (0, 1),
                "{before} / {after}"
            );
        }
        let mut updated = old.clone();
        updated.songs[0].album = "现场专辑".into();
        let p = compare(&old, &updated);
        assert_eq!(p.updated.binding(0), Auto);
        assert_eq!((p.kept_choices, p.lost_choices), (1, 1));
    }

    #[test]
    fn missing_or_malformed_ids_never_bridge_similar_recordings() {
        let original = song("", "原曲");
        let mut old = list(vec![original.clone()]);
        old.set_binding(0, Disabled);
        let p = compare(&old, &list(vec![song("B", "其他"), original.clone()]));
        assert_eq!(p.updated.binding(1), Disabled);
        let mut variants = vec![original.clone(); 5];
        variants[0].title.push_str(" (Live)");
        variants[1].artist = "乙".into();
        variants[2].album = "精选".into();
        variants[3].duration += 0.01;
        variants[4].mid = "mid1".into();
        for replacement in variants {
            let p = compare(&old, &list(vec![replacement]));
            assert_eq!((p.kept_choices, p.lost_choices), (0, 1));
            assert_eq!(p.updated.binding(0), Auto);
        }
        for (a, b) in [
            ("../bad", "../bad"),
            ("Ab1", "ab1"),
            ("m1", "m2"),
            ("不可用", "不可用"),
            ("m2", ""),
        ] {
            let mut old = list(vec![song(a, "原曲")]);
            old.set_binding(0, Disabled);
            let p = compare(&old, &list(vec![song(b, "原曲")]));
            assert_eq!((p.kept_choices, p.lost_choices), (0, 1));
        }
        let mut incomplete = original;
        incomplete.duration = 0.;
        incomplete.album.clear();
        let mut old = list(vec![incomplete.clone()]);
        old.set_binding(0, Disabled);
        let p = compare(&old, &list(vec![song("B", "其他"), incomplete]));
        assert_eq!((p.kept_choices, p.lost_choices), (0, 1));
    }

    #[test]
    fn contradictory_credits_or_duration_override_a_reused_mid() {
        let mut old = list(vec![song("A", "同名")]);
        old.set_binding(0, Disabled);
        let mut incoming = list(old.songs.clone());
        incoming.songs[0].artist = "乙".into();
        assert_eq!(compare(&old, &incoming).lost_choices, 1);
        incoming.songs[0].artist = "乙 / 甲".into();
        assert_eq!(compare(&old, &incoming).kept_choices, 1);
        incoming.songs[0].duration += 45.;
        assert_eq!(compare(&old, &incoming).lost_choices, 1);
    }

    #[test]
    fn ten_thousand_rows_mix_a_large_repeat_group_with_unique_ids() {
        let rows: Vec<_> = (0..10_000)
            .map(|i| {
                if i % 2 == 0 {
                    song("repeat", "重复")
                } else {
                    song(&i.to_string(), "同名")
                }
            })
            .collect();
        let incoming = list(rows.iter().rev().cloned().collect());
        let mut old = list(rows);
        for i in 0..10_000 {
            old.set_binding(i, Manual(format!("choice-{i}.flac").into()));
        }
        let p = compare(&old, &incoming);
        assert_eq!((p.added, p.removed, p.moved), (0, 0, 10_000));
        assert_eq!((p.kept_choices, p.lost_choices), (10_000, 0));
        for i in 0..10_000 {
            let target = if i % 2 == 0 { i + 1 } else { 9999 - i };
            assert_eq!(p.updated.binding(target), old.binding(i));
        }
    }
}
