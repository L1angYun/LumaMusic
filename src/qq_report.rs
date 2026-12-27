//! Read only the report fields documented by Tencent Music in
//! https://github.com/tencentmusic/qqmusic-skills/blob/main/qqmusic/me.md
//! Device selection is a request parameter. The report cannot confirm which
//! devices were queried, so never infer a device scope from the response.

use std::collections::HashSet;

use serde_json::Value;

use crate::qqmeta::Hit;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Period {
    Day,
    Week,
    Month,
}

#[derive(Clone, Debug)]
pub struct Report {
    pub day_seconds: Option<u32>,
    pub heading: String,
    pub primary: String,
    pub secondary: String,
    pub songs: Vec<Hit>,
}

/// Accept either the decoded /me/report payload or a single data envelope.
/// A missing period or missing total must never be displayed as zero.
pub fn parse(v: &Value, period: Period) -> Result<Report, String> {
    let (key, heading) = match period {
        Period::Day => ("dayData", "听歌日报"),
        Period::Week => ("weekData", "听歌周报"),
        Period::Month => ("monthData", "听歌月报"),
    };
    let data = v
        .get(key)
        .or_else(|| v.get("data")?.get(key))
        .filter(|data| data.as_object().is_some_and(|obj| !obj.is_empty()))
        .ok_or_else(|| format!("QQ 音乐暂未提供{heading}"))?;
    if period == Period::Month {
        return month(data);
    }

    let seconds = nonnegative_i32(&data["listenTime"])
        .ok_or_else(|| format!("{heading}缺少有效的听歌时长"))?;
    let duration = match seconds {
        0 => "0 分钟".to_owned(),
        1..60 => "不足 1 分钟".to_owned(),
        60..3600 => format!("{} 分钟", seconds / 60),
        _ => format!("{} 小时 {} 分钟", seconds / 3600, seconds / 60 % 60),
    };
    let (primary, secondary) = if period == Period::Day {
        let hour = nonnegative_i32(&data["activeHour"])
            .filter(|&h| h < 24 && seconds > 0)
            .map(|h| format!("活跃时段 {h} 点"))
            .unwrap_or_default();
        (format!("当日听歌 {duration}"), hour)
    } else {
        let change = data["floatNumber"]
            .as_f64()
            .filter(|x| (-1.0..=f64::from(i32::MAX)).contains(x))
            .map(|ratio| {
                let percent = ratio * 100.0;
                if percent == 0.0 {
                    "与上周持平".to_owned()
                } else if percent.abs() < 0.1 {
                    let direction = if percent > 0.0 { "增长" } else { "下降" };
                    format!("较上周{direction}不足 0.1%")
                } else {
                    format!("较上周 {percent:+.1}%")
                }
            })
            .unwrap_or_default();
        (format!("日均听歌 {duration}"), change)
    };
    Ok(Report {
        day_seconds: (period == Period::Day).then_some(seconds as u32),
        heading: heading.into(),
        primary,
        secondary,
        songs: songs(items(&data["songListen"]), true),
    })
}

fn nonnegative_i32(v: &Value) -> Option<i32> {
    i32::try_from(v.as_u64()?).ok()
}

// int64 counters can be serialized as decimal strings to preserve precision.
fn listen_count(v: &Value) -> Option<i64> {
    if let Some(s) = v.as_str() {
        if !s.bytes().all(|c| c.is_ascii_digit()) {
            return None;
        }
        return s.parse().ok();
    }
    i64::try_from(v.as_u64()?).ok()
}

fn items(v: &Value) -> &[Value] {
    v.as_array().map_or(&[], Vec::as_slice)
}

fn text(v: &Value) -> Option<&str> {
    let s = v.as_str()?.trim();
    (!s.is_empty()
        && s.len() <= 1024
        && !s.chars().any(|c| {
            c.is_control() || matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
        }))
    .then_some(s)
}

fn songs(entries: &[Value], counted: bool) -> Vec<Hit> {
    let mut seen = HashSet::new();
    entries
        .iter()
        .filter_map(|item| {
            // Only a bare song MID can become a link. Never use the provider's
            // URL fields, singer ID, or an unvalidated path component.
            let mid = item["songMid"].as_str()?;
            let title = text(&item["songName"])?;
            if mid.is_empty()
                || mid.len() > 64
                || !mid.bytes().all(|b| b.is_ascii_alphanumeric())
                || !seen.insert(mid)
            {
                return None;
            }
            let album = if counted {
                nonnegative_i32(&item["sum"])
                    .map(|n| format!("{n} 次"))
                    .unwrap_or_default()
            } else {
                String::new()
            };
            Some(Hit {
                numeric_id: None,
                mid: mid.into(),
                title: title.into(),
                artist: text(&item["singerName"]).unwrap_or_default().into(),
                album,
            })
        })
        .collect()
}

// dataTime is a month string. Compare calendar values rather than list order,
// the date the provider exported the data, or lexicographic string order.
fn calendar_month(value: &Value) -> Option<(u16, u8)> {
    let s = value.as_str()?.trim();
    if s.len() > 12 {
        return None;
    }
    let (year, month) = if s.len() == 6 && s.bytes().all(|b| b.is_ascii_digit()) {
        s.split_at(4)
    } else if let Some((y, m)) = s.split_once('年') {
        (y, m.strip_suffix('月')?)
    } else {
        s.split_once(['-', '/', '.'])?
    };
    if year.len() != 4
        || !(1..=2).contains(&month.len())
        || !year
            .bytes()
            .chain(month.bytes())
            .all(|b| b.is_ascii_digit())
    {
        return None;
    }
    let year = year.parse().ok()?;
    let month = month.parse().ok()?;
    (year > 0 && (1..=12).contains(&month)).then_some((year, month))
}

fn month(data: &Value) -> Result<Report, String> {
    let details = items(&data["monthDetailList"]);
    let (date, detail, count) = details
        .iter()
        .filter_map(|d| {
            Some((
                calendar_month(&d["dataTime"])?,
                d,
                listen_count(&d["listenCount"])?,
            ))
        })
        .max_by_key(|(date, _, _)| *date)
        .ok_or_else(|| "QQ 音乐暂未提供有效的月度听歌明细".to_owned())?;
    // Unlike songListen and topSong, monthDetailList[].songs has no documented
    // unit for sum. Keep its tracks in the service's order without a count.
    let mut tracks = songs(items(&detail["songs"]), false);
    if tracks.is_empty() {
        let tops = items(&data["topDataList"]);
        for top in tops
            .iter()
            .filter(|top| calendar_month(&top["month"]) == Some(date))
        {
            tracks = songs(items(&top["topSong"]), true);
            if !tracks.is_empty() {
                break;
            }
        }
        // An undated summary can only be associated with a single month.
        if tracks.is_empty() && details.len() == 1 && tops.is_empty() {
            tracks = songs(items(&data["topSong"]), true);
        }
    }
    let secondary = text(&detail["exportTime"])
        .filter(|s| {
            s.len() <= 64
                && s.bytes().any(|b| b.is_ascii_digit())
                && s.chars()
                    .all(|c| c.is_ascii_digit() || "-/:. +TZ年月日时分秒".contains(c))
        })
        .map(|s| format!("报告导出时间 {s}"))
        .unwrap_or_default();
    Ok(Report {
        day_seconds: None,
        heading: format!("{} 年 {} 月 · 听歌月报", date.0, date.1),
        primary: format!("当月听歌 {count} 次"),
        secondary,
        songs: tracks,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn zero_duration_is_distinct_from_no_report() {
        let report = parse(
            &json!({"dayData":{"listenTime":0,"activeHour":0}}),
            Period::Day,
        )
        .unwrap();
        assert_eq!(report.primary, "当日听歌 0 分钟");
        assert!(report.secondary.is_empty());
        for v in [
            Value::Null,
            json!({}),
            json!({"dayData":null}),
            json!({"dayData":{}}),
            json!({"weekData":{"listenTime":123}}),
            json!({"dayData":{"songListen":[]}}),
        ] {
            assert!(parse(&v, Period::Day).is_err());
        }
    }

    #[test]
    fn midnight_and_safe_song_links() {
        let report = parse(
            &json!({"data":{"dayData":{
                "listenTime":3721,"activeHour":0,"songListen":[
                    {"songMid":"../x","songName":"跳过"},
                    {"songMid":"A1","songName":"  "},
                    {"songMid":"A1","songName":"甲","singerName":"乙","sum":0},
                    {"songMid":"A1","songName":"重复"},
                    {"songMid":"B2","songName":"丙","sum":-1},
                    {"songMid":"C3","songName":"下一行\n标题"}
                ]
            }}}),
            Period::Day,
        )
        .unwrap();
        assert_eq!(report.primary, "当日听歌 1 小时 2 分钟");
        assert_eq!(report.secondary, "活跃时段 0 点");
        assert_eq!(report.songs.len(), 2);
        assert_eq!(report.songs[0].album, "0 次");
        assert_eq!(report.songs[0].artist, "乙");
        assert!(report.songs[1].album.is_empty());
    }

    #[test]
    fn week_is_a_daily_average_and_change_is_a_ratio() {
        for (ratio, expected) in [
            (0.125, "较上周 +12.5%"),
            (-0.25, "较上周 -25.0%"),
            (0.0, "与上周持平"),
            (-1.5, ""),
        ] {
            let report = parse(
                &json!({"weekData":{"listenTime":1800,"floatNumber":ratio}}),
                Period::Week,
            )
            .unwrap();
            assert_eq!(report.primary, "日均听歌 30 分钟");
            assert_eq!(report.secondary, expected);
        }
    }

    #[test]
    fn invalid_totals_and_optional_fields() {
        for n in [
            json!(-1),
            json!(1.5),
            json!(false),
            json!(2147483648u64),
            json!("NaN"),
        ] {
            assert!(parse(&json!({"weekData":{"listenTime":n}}), Period::Week).is_err());
        }
        let r = parse(
            &json!({"dayData":{"listenTime":35,"activeHour":24}}),
            Period::Day,
        )
        .unwrap();
        assert!(r.secondary.is_empty());
        assert!(r.primary.contains("不足 1 分钟"));
    }

    #[test]
    fn latest_calendar_month_keeps_its_own_tracks_and_export_time() {
        let v = json!({"monthData":{"monthDetailList":[
            {"dataTime":"202601","listenCount":999},
            {"dataTime":"2026-10","listenCount":"0","exportTime":"2026-11-01 09:00",
             "songs":[{"songMid":"A1","songName":"甲","sum":97}]},
            {"dataTime":"2026-9","listenCount":81},
            {"dataTime":"2026-13","listenCount":23},
            {"dataTime":"2025年12月","listenCount":41}
        ]}});
        let r = parse(&v, Period::Month).unwrap();
        assert!(r.heading.contains("2026 年 10 月"));
        assert_eq!(r.primary, "当月听歌 0 次");
        assert!(r.secondary.contains("2026-11-01 09:00"));
        assert_eq!(r.songs[0].title, "甲");
        assert!(r.songs[0].album.is_empty());
    }

    #[test]
    fn counters_preserve_int64_precision_without_guessing_device_coverage() {
        let report = parse(
            &json!({"monthData":{"monthDetailList":[
                {"dataTime":"202601","listenCount":"9007199254740993","exportTime":"not a date"}
            ]}}),
            Period::Month,
        )
        .unwrap();
        assert_eq!(report.primary, "当月听歌 9007199254740993 次");
        assert!(report.secondary.is_empty());
        assert!(!report.heading.contains("全设备"));
        assert_eq!(listen_count(&json!("9223372036854775808")), None);
    }

    #[test]
    fn monthly_top_fallback_does_not_mix_months() {
        let v = json!({"monthData":{
            "monthDetailList":[{"dataTime":"2026/2","listenCount":20}],
            "topDataList":[
                {"month":"202601","topSong":[{"songMid":"A1","songName":"旧"}]},
                {"month":"202602","topSong":[{"songMid":"B2","songName":"新","sum":5}]}
            ]
        }});
        let r = parse(&v, Period::Month).unwrap();
        assert_eq!(r.songs.len(), 1);
        assert_eq!(r.songs[0].mid, "B2");
        assert_eq!(r.songs[0].album, "5 次");
        assert!(r.secondary.is_empty());
        for value in [
            json!({}),
            json!({"monthDetailList":[]}),
            json!({"monthDetailList":[{"dataTime":"2026-01","listenCount":-1}]}),
        ] {
            assert!(parse(&json!({"monthData":value}), Period::Month).is_err());
        }
    }
}
