use crate::library::{History, Library};
use chrono::{Datelike, Local, NaiveDate, TimeZone};
use std::collections::HashMap;
use std::path::{Path, PathBuf};

const REMOTE_PREFIX: &str = "opensubsonic:";
pub const LOCAL_LABEL: &str = "本地文件";
pub const REMOTE_LABEL: &str = "个人服务器";

/// A history key only. Never pass it to a filesystem or audio API.
pub fn remote_key(digest: &str) -> PathBuf {
    if digest.is_empty() || !digest.bytes().all(|b| b.is_ascii_hexdigit()) {
        return PathBuf::new();
    }
    PathBuf::from(format!("{REMOTE_PREFIX}{digest}"))
}

pub fn is_remote(path: &Path) -> bool {
    path.to_str().is_some_and(|s| s.starts_with(REMOTE_PREFIX))
}

/// Keep file paths and stream addresses out of saved server labels and reports.
pub fn display_tag(tag: &str) -> &str {
    let tag = tag.trim();
    if tag.contains('\\')
        || tag.starts_with('/')
        || tag.starts_with("../")
        || tag.starts_with("./")
        || tag.contains(":/")
        || tag.contains(REMOTE_PREFIX)
        || tag
            .as_bytes()
            .windows(7)
            .any(|w| w.eq_ignore_ascii_case(b"apikey="))
    {
        ""
    } else {
        tag
    }
}

pub fn remote_labels<'a>(library: &'a Library, path: &Path) -> (&'a str, &'a str) {
    let (title, artist) = library
        .remote_titles
        .get(path)
        .map(|(title, artist)| (display_tag(title), display_tag(artist)))
        .unwrap_or_default();
    let title = if title.is_empty() {
        "个人服务器曲目"
    } else {
        title
    };
    (title, artist)
}

#[derive(Debug, Default, Clone)]
pub struct SourceSummary {
    pub seconds: f64,
    pub plays: usize,
    pub tracks: usize,
    pub months: [f64; 12],
}

#[derive(Debug, Default, Clone)]
pub struct Summary {
    pub seconds: f64,
    pub days: usize,
    pub plays: usize,
    pub top: Vec<(PathBuf, f64)>,
    pub months: [f64; 12],
    pub local: SourceSummary,
    pub remote: SourceSummary,
}

// Local days need not last 24 hours. Use the first occurrence of an ambiguous
// midnight. For a missing midnight, find the first instant on or after the date.
fn day_start(date: NaiveDate) -> Option<i64> {
    let midnight = date.and_hms_opt(0, 0, 0)?;
    if let Some(time) = Local.from_local_datetime(&midnight).earliest() {
        return Some(time.timestamp());
    }
    let utc = midnight.and_utc().timestamp();
    let (mut left, mut right) = (utc - 86_400, utc + 86_400);
    while left < right {
        let mid = left + (right - left) / 2;
        if Local.timestamp_opt(mid, 0).single()?.date_naive() < date {
            left = mid + 1;
        } else {
            right = mid;
        }
    }
    Some(left)
}

/// Include next January's boundary so all days are half-open intervals. This
/// also bounds the work per record even for an implausibly large duration.
fn calendar(year: i32) -> Option<Vec<(i64, usize)>> {
    if !(1970..=9999).contains(&year) {
        return None;
    }
    let jan = NaiveDate::from_ymd_opt(year, 1, 1)?;
    let next = NaiveDate::from_ymd_opt(year + 1, 1, 1)?;
    jan.iter_days()
        .take_while(|date| *date <= next)
        .map(|date| Some((day_start(date)?, date.month0() as usize)))
        .collect()
}

pub fn summarize(items: &[History], year: i32) -> Summary {
    let mut result = Summary::default();
    if items.is_empty() {
        return result;
    }
    let Some(days) = calendar(year) else {
        return result;
    };
    let (first, last) = (days[0].0, days[days.len() - 1].0);
    let mut heard = [false; 366];
    let mut indices = HashMap::new();

    for item in items {
        let seconds = f64::from(item.seconds);
        if !seconds.is_finite() || seconds <= 0.0 || item.path.as_os_str().is_empty() {
            continue;
        }
        let Ok(ts) = i64::try_from(item.started) else {
            continue;
        };
        if ts >= last
            || seconds <= (first - ts) as f64
            || seconds > (chrono::DateTime::<chrono::Utc>::MAX_UTC.timestamp() - ts) as f64
        {
            continue;
        }

        let source = if is_remote(&item.path) {
            &mut result.remote
        } else {
            &mut result.local
        };
        let start = days.partition_point(|&(at, _)| at <= ts).saturating_sub(1);
        let mut played = 0.;
        for day in start..days.len() - 1 {
            let (at, month) = days[day];
            let offset = (at - ts).max(0) as f64;
            if offset >= seconds {
                break;
            }
            let part = seconds.min((days[day + 1].0 - ts) as f64) - offset;
            if part > 0. {
                heard[day] = true;
                played += part;
                result.months[month] += part;
                source.months[month] += part;
            }
        }
        if played <= 0. {
            continue;
        }
        // A resumed segment has its own time and date, but only the original
        // segment contributes a play, in the year when playback began.
        let starts = usize::from(!item.continuation && ts >= first);
        source.plays += starts;
        source.seconds += played;
        result.plays += starts;
        result.seconds += played;

        let index = *indices.entry(item.path.as_path()).or_insert_with(|| {
            source.tracks += 1;
            result.top.push((item.path.clone(), 0.0));
            result.top.len() - 1
        });
        result.top[index].1 += played;
    }

    result.days = heard.into_iter().filter(|day| *day).count();
    result.top.sort_by(|a, b| b.1.total_cmp(&a.1));
    result
}

pub fn save_report(out: &Path, data: &Path, bytes: &[u8]) -> Result<(), String> {
    crate::json_export::save_new(out, data, bytes, "年报")
}

/// Avoid serializing Library or History here: they contain local paths, playlist
/// membership and exact listening timestamps, none of which the report needs.
pub fn export(library: &Library, year: i32) -> Option<Vec<u8>> {
    use serde_json::json;
    let summary = summarize(&library.history, year);
    if summary.top.is_empty() {
        return None;
    }
    let tracks: HashMap<_, _> = library.tracks.iter().map(|t| (&t.path, t)).collect();
    let ranked: Vec<_> = summary
        .top
        .iter()
        .enumerate()
        .map(|(rank, (path, seconds))| {
            let (source, title, artist, album) = if is_remote(path) {
                let (title, artist) = remote_labels(library, path);
                (REMOTE_LABEL, title, artist, "")
            } else if let Some(t) = tracks.get(path) {
                let title = display_tag(&t.title);
                let title = if title.is_empty() {
                    "未知歌曲"
                } else {
                    title
                };
                (
                    LOCAL_LABEL,
                    title,
                    display_tag(&t.artist),
                    display_tag(&t.album),
                )
            } else {
                (LOCAL_LABEL, "已移出曲库", "", "")
            };
            json!({
                "排名": rank + 1, "来源": source, "歌曲": title, "歌手": artist,
                "专辑": album, "收听秒数": seconds.round() as u64
            })
        })
        .collect();
    let months: Vec<_> = summary
        .months
        .iter()
        .enumerate()
        .map(|(n, s)| {
            json!({
                "月份": n + 1, "收听秒数": s.round() as u64,
                "本地文件秒数": summary.local.months[n].round() as u64,
                "个人服务器秒数": summary.remote.months[n].round() as u64
            })
        })
        .collect();
    let totals = |source: &SourceSummary| {
        json!({
            "收听秒数": source.seconds.round() as u64,
            "播放次数": source.plays, "歌曲数": source.tracks
        })
    };
    let origin = if summary.remote.tracks == 0 {
        "Luma Music 本地文件"
    } else if summary.local.tracks == 0 {
        "Luma Music 个人服务器"
    } else {
        "Luma Music 本地文件与个人服务器"
    };
    serde_json::to_vec_pretty(&json!({
        "来源": origin, "年份": year,
        "总收听秒数": summary.seconds.round() as u64,
        "听歌天数": summary.days, "歌曲数": ranked.len(), "播放次数": summary.plays,
        "来源统计": {
            (LOCAL_LABEL): totals(&summary.local),
            (REMOTE_LABEL): totals(&summary.remote)
        },
        "月份统计": months, "歌曲排行": ranked
    }))
    .ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reports_never_replace_a_library_or_an_existing_export() {
        use std::fs;
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("checks/tmp");
        fs::create_dir_all(&root).unwrap();
        let dir = tempfile::tempdir_in(root).unwrap();
        let data = dir.path();
        let index = data.join("library.json");
        let report = data.join("report.JSON");
        assert!(save_report(&index, data, b"report").is_err());
        assert!(!index.exists());
        fs::write(&index, b"original library").unwrap();
        #[cfg(windows)]
        assert!(save_report(&data.join("LIBRARY.JSON"), data, b"report").is_err());
        assert_eq!(fs::read(&index).unwrap(), b"original library");
        assert!(save_report(&data.join("report.mp3"), data, b"report").is_err());
        save_report(&report, data, b"first").unwrap();
        assert!(
            save_report(&report, data, b"second")
                .unwrap_err()
                .contains("未覆盖")
        );
        assert_eq!(fs::read(&report).unwrap(), b"first");
        assert_eq!(fs::read_dir(data).unwrap().count(), 2);
    }

    fn entry(path: &str, year: i32, month: u32, day: u32, seconds: f32) -> History {
        History {
            path: path.into(),
            started: Local
                .with_ymd_and_hms(year, month, day, 12, 0, 0)
                .single()
                .unwrap()
                .timestamp() as u64,
            seconds,
            continuation: false,
        }
    }

    #[test]
    fn aggregates_and_preserves_ties() {
        let items = [
            entry("b", 2024, 1, 1, 10.0),
            entry("a", 2024, 1, 1, 30.0),
            entry("b", 2024, 2, 29, 20.0),
            entry("c", 2024, 12, 31, 40.0),
            entry("d", 2025, 1, 1, 50.0),
        ];
        let s = summarize(&items, 2024);
        assert_eq!((s.seconds, s.days, s.plays), (100.0, 3, 4));
        assert_eq!((s.months[0], s.months[1], s.months[11]), (40.0, 20.0, 40.0));
        assert_eq!(
            s.top,
            vec![("c".into(), 40.0), ("b".into(), 30.0), ("a".into(), 30.0),]
        );
    }

    #[test]
    fn midnight_splits_months_and_days_without_duplicating_a_play() {
        let start = Local
            .with_ymd_and_hms(2024, 3, 1, 0, 0, 0)
            .earliest()
            .unwrap()
            .timestamp() as u64;
        let mut event = History {
            path: "local.flac".into(),
            started: start - 2,
            seconds: 2.,
            continuation: false,
        };
        let until = summarize(std::slice::from_ref(&event), 2024);
        assert_eq!((until.days, until.months[1], until.months[2]), (1, 2., 0.));
        event.seconds += 0.25;
        let after = summarize(&[event], 2024);
        assert_eq!((after.days, after.plays, after.seconds), (2, 1, 2.25));
        assert_eq!((after.local.months[1], after.local.months[2]), (2., 0.25));
        assert_eq!(after.local.months, after.months);
        assert_eq!(after.top, vec![("local.flac".into(), 2.25)]);
    }

    #[test]
    fn new_year_carryover_is_available_even_without_a_new_start() {
        let start = Local
            .with_ymd_and_hms(2025, 1, 1, 0, 0, 0)
            .earliest()
            .unwrap()
            .timestamp() as u64;
        let mut library = Library::default();
        library.history.push(History {
            path: remote_key("0011223344556677"),
            started: start - 15,
            seconds: 35.,
            continuation: false,
        });
        let a = summarize(&library.history, 2024);
        let b = summarize(&library.history, 2025);
        assert_eq!((a.days, a.remote.plays, a.remote.months[11]), (1, 1, 15.));
        assert_eq!((b.days, b.remote.plays, b.remote.months[0]), (1, 0, 20.));
        assert_eq!(a.seconds + b.seconds, 35.);
        assert_eq!(a.plays + b.plays, 1);
        let json: serde_json::Value =
            serde_json::from_slice(&export(&library, 2025).unwrap()).unwrap();
        assert_eq!(json["年份"], 2025);
        assert_eq!(json["总收听秒数"], 20);
        assert_eq!(json["播放次数"], 0);
        assert_eq!(json["歌曲排行"][0]["歌曲"], "个人服务器曲目");
        assert!(export(&library, 2026).is_none());
    }

    #[test]
    fn pause_across_new_year_excludes_silence_and_exports_the_resumed_year() {
        let midnight = Local
            .with_ymd_and_hms(2025, 1, 1, 0, 0, 0)
            .earliest()
            .unwrap()
            .timestamp() as u64;
        let mut library = Library::default();
        let path = remote_key("1020304050607080");
        library.history.push(History {
            path: path.clone(),
            started: midnight - 60,
            seconds: 15.,
            continuation: false,
        });
        library.history.push(History {
            path: path.clone(),
            started: midnight + 120,
            seconds: 24.,
            continuation: true,
        });
        let before = summarize(&library.history, 2024);
        let after = summarize(&library.history, 2025);
        assert_eq!(
            (before.seconds, before.plays, before.remote.plays),
            (15., 1, 1)
        );
        assert_eq!(
            (after.seconds, after.plays, after.remote.plays),
            (24., 0, 0)
        );
        assert_eq!(
            (after.days, after.remote.tracks, after.remote.months[0]),
            (1, 1, 24.)
        );
        assert_eq!(after.top, vec![(path, 24.)]);
        let json: serde_json::Value =
            serde_json::from_slice(&export(&library, 2025).unwrap()).unwrap();
        assert_eq!(json["播放次数"], 0);
        assert_eq!(json["来源统计"][REMOTE_LABEL]["播放次数"], 0);
        assert_eq!(json["总收听秒数"], 24);
        assert_eq!(json["歌曲数"], 1);
        assert_eq!(json["听歌天数"], 1);
        assert_eq!(json["歌曲排行"][0]["收听秒数"], 24);
    }

    #[test]
    fn resumed_segment_splits_at_midnight_and_a_fresh_replay_counts_again() {
        let first = entry("song.flac", 2024, 2, 28, 10.);
        let resumed = History {
            path: first.path.clone(),
            started: Local
                .with_ymd_and_hms(2024, 3, 1, 0, 0, 0)
                .earliest()
                .unwrap()
                .timestamp() as u64
                - 2,
            seconds: 12.,
            continuation: true,
        };
        let replay = entry("song.flac", 2024, 3, 1, 15.);
        let summary = summarize(&[first, resumed, replay], 2024);
        assert_eq!(
            (summary.plays, summary.local.plays, summary.local.tracks),
            (2, 2, 1)
        );
        assert_eq!((summary.days, summary.seconds), (3, 37.));
        assert_eq!(
            (summary.local.months[1], summary.local.months[2]),
            (12., 25.)
        );
        assert_eq!(summary.top, vec![("song.flac".into(), 37.)]);
    }

    #[test]
    fn source_totals_and_rankings_exclude_private_keys_and_non_title_tags() {
        use crate::library::Track;
        let mut library = Library::default();
        let digest = "76543210fedcba98";
        let key = remote_key(digest);
        assert!(is_remote(&key));
        assert!(!is_remote(Path::new("library/opensubsonic.flac")));
        assert!(remote_key("https://example.invalid").as_os_str().is_empty());
        library
            .remote_titles
            .insert(key.clone(), ("星海".into(), "山谷".into()));
        let local = entry("private/song.flac", 2024, 6, 4, 11.);
        let started = local.started;
        library.tracks.push(Track {
            path: local.path.clone(),
            title: "山海".into(),
            artist: "山/海".into(),
            album: r"D:\secret\demo".into(),
            ..Default::default()
        });
        library.history.push(local);
        for seconds in [22., 33.] {
            library.history.push(History {
                path: key.clone(),
                started: started + seconds as u64,
                seconds,
                continuation: false,
            });
        }
        let text = String::from_utf8(export(&library, 2024).unwrap()).unwrap();
        let json: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert_eq!(json["总收听秒数"], 66);
        assert_eq!(json["听歌天数"], 1);
        assert_eq!(json["歌曲数"], 2);
        assert_eq!(json["播放次数"], 3);
        assert_eq!(json["来源统计"][REMOTE_LABEL]["歌曲数"], 1);
        assert_eq!(json["来源统计"][REMOTE_LABEL]["播放次数"], 2);
        assert_eq!(json["来源统计"][LOCAL_LABEL]["收听秒数"], 11);
        assert_eq!(json["月份统计"][5]["个人服务器秒数"], 55);
        assert_eq!(json["歌曲排行"][0]["来源"], REMOTE_LABEL);
        assert_eq!(json["歌曲排行"][0]["歌曲"], "星海");
        assert_eq!(json["歌曲排行"][0]["歌手"], "山谷");
        assert_eq!(json["歌曲排行"][1]["歌手"], "山/海");
        for private in [
            REMOTE_PREFIX,
            digest,
            "private",
            "secret",
            &started.to_string(),
        ] {
            assert!(!text.contains(private));
        }
        library.remote_titles.insert(
            key,
            (
                "https://example.invalid/song".into(),
                "apiKey=unsafe".into(),
            ),
        );
        let text = String::from_utf8(export(&library, 2024).unwrap()).unwrap();
        assert!(!text.contains("example.invalid"));
        assert!(!text.contains("unsafe"));
    }

    #[test]
    fn skips_invalid_records() {
        let mut items = [f32::NAN, f32::INFINITY, -1.0, 0.0, 1.0, 2.0, f32::MAX]
            .map(|v| entry("a", 2024, 1, 1, v));
        items[4].started = u64::MAX;
        items[5].path.clear();
        let s = summarize(&items, 2024);
        assert_eq!((s.seconds, s.days, s.plays), (0.0, 0, 0));
        assert!(s.top.is_empty());
        assert_eq!(s.months, [0.0; 12]);
    }

    #[test]
    fn report_does_not_include_private_paths_or_other_years() {
        use crate::library::Track;
        let mut lib = Library::default();
        let path = PathBuf::from("private-folder/unreleased.flac");
        lib.tracks.push(Track {
            path: path.clone(),
            title: "蓝".into(),
            artist: "云".into(),
            ..Default::default()
        });
        assert!(export(&lib, 2024).is_none());
        let started = Local
            .with_ymd_and_hms(2024, 7, 4, 17, 15, 0)
            .unwrap()
            .timestamp() as u64;
        for p in [path, PathBuf::from("deleted-file.wav")] {
            lib.history.push(History {
                path: p,
                started,
                seconds: 33.4,
                continuation: false,
            });
        }
        assert!(export(&lib, 2025).is_none());
        let text = String::from_utf8(export(&lib, 2024).unwrap()).unwrap();
        let value: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert_eq!(value["歌曲数"], 2);
        assert_eq!(value["月份统计"][6]["收听秒数"], 67);
        for private in [
            "private-folder",
            "unreleased.flac",
            "deleted-file.wav",
            &started.to_string(),
        ] {
            assert!(!text.contains(private));
        }
    }
}
