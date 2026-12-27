use crate::library::History;
use chrono::{Datelike, Local, TimeZone};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

#[derive(Debug, Default, Clone)]
pub struct Summary {
    pub seconds: f64,
    pub days: usize,
    pub plays: usize,
    pub top: Vec<(PathBuf, f64)>,
    pub months: [f64; 12],
}

pub fn summarize(items: &[History], year: i32) -> Summary {
    let mut result = Summary::default();
    let mut days = HashSet::new();
    let mut indices = HashMap::new();

    for item in items {
        let seconds = f64::from(item.seconds);
        if !seconds.is_finite() || seconds <= 0.0 || item.path.as_os_str().is_empty() {
            continue;
        }
        let Ok(ts) = i64::try_from(item.started) else {
            continue;
        };
        let Some(time) = Local.timestamp_opt(ts, 0).single() else {
            continue;
        };
        let Some(local) = time.naive_utc().checked_add_offset(*time.offset()) else {
            continue;
        };
        if local.year() != year {
            continue;
        }

        days.insert(local.date());
        result.seconds += seconds;
        result.plays += 1;
        result.months[local.month0() as usize] += seconds;

        let index = *indices.entry(item.path.as_path()).or_insert_with(|| {
            result.top.push((item.path.clone(), 0.0));
            result.top.len() - 1
        });
        result.top[index].1 += seconds;
    }

    result.days = days.len();
    result.top.sort_by(|a, b| b.1.total_cmp(&a.1));
    result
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
    fn skips_invalid_records() {
        let mut items =
            [f32::NAN, f32::INFINITY, -1.0, 0.0, 1.0, 2.0].map(|v| entry("a", 2024, 1, 1, v));
        items[4].started = u64::MAX;
        items[5].path.clear();
        let s = summarize(&items, 2024);
        assert_eq!((s.seconds, s.days, s.plays), (0.0, 0, 0));
        assert!(s.top.is_empty());
        assert_eq!(s.months, [0.0; 12]);
    }
}

/// Publish only complete reports and never replace an existing file, even
/// through a different name for the library or a concurrent export.
pub fn save_report(out: &Path, data: &Path, bytes: &[u8]) -> Result<(), String> {
    use std::io::{self, Write};
    if !out
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("json"))
    {
        return Err("请选择以 .json 结尾的新文件名".into());
    }
    if crate::library::path_key(out) == crate::library::path_key(&data.join("library.json")) {
        return Err("此文件名由曲库索引使用，请更换年报文件名".into());
    }
    let dir = out.parent().ok_or("请选择年报保存目录")?;
    let write = || -> io::Result<()> {
        let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
        tmp.write_all(bytes)?;
        tmp.as_file().sync_all()?;
        tmp.persist_noclobber(out).map_err(|e| e.error)?;
        Ok(())
    };
    write().map_err(|e| {
        if e.kind() == io::ErrorKind::AlreadyExists {
            "文件已存在，未覆盖。请更换年报文件名".to_owned()
        } else {
            format!("年报导出失败，{e}")
        }
    })
}

/// Avoid serializing Library or History here: they contain local paths, playlist
/// membership and exact listening timestamps, none of which the report needs.
pub fn export(library: &crate::library::Library, year: i32) -> Option<Vec<u8>> {
    use serde_json::json;
    let summary = summarize(&library.history, year);
    if summary.plays == 0 {
        return None;
    }
    let tracks: HashMap<_, _> = library.tracks.iter().map(|t| (&t.path, t)).collect();
    let ranked: Vec<_> = summary
        .top
        .iter()
        .enumerate()
        .map(|(rank, (path, seconds))| {
            let track = tracks.get(path);
            json!({"排名":rank+1,"歌曲":track.map_or("已移出曲库",|t|&t.title),
                "歌手":track.map_or("",|t|&t.artist),"专辑":track.map_or("",|t|&t.album),
                "收听秒数":seconds.round() as u64})
        })
        .collect();
    let months: Vec<_> = summary
        .months
        .iter()
        .enumerate()
        .map(|(n, s)| json!({"月份":n+1,"收听秒数":s.round()as u64}))
        .collect();
    serde_json::to_vec_pretty(&json!({"来源":"Luma Music 本地文件","年份":year,
        "总收听秒数":summary.seconds.round()as u64,"听歌天数":summary.days,"歌曲数":ranked.len(),
        "播放次数":summary.plays,"月份统计":months,"歌曲排行":ranked}))
    .ok()
}
#[test]
fn report_does_not_include_private_paths_or_other_years() {
    use crate::library::{Library, Track};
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
