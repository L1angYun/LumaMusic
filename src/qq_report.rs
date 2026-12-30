//! Read only the report fields documented by Tencent Music in
//! https://github.com/tencentmusic/qqmusic-skills/blob/main/qqmusic/me.md
//! Device selection is a request parameter. The report cannot confirm which
//! devices were queried, so never infer a device scope from the response.

use std::collections::{BTreeMap, HashSet};

use chrono::{
    DateTime, Datelike, Days, Local, NaiveDate, NaiveDateTime, NaiveTime, TimeDelta, TimeZone,
};
use egui::{Button, RichText, Ui, vec2};
use serde_json::Value;

use crate::{
    design::{ACC, DIM, FG},
    qq_assistant::Devices,
    qqmeta::Hit,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Period {
    Day,
    Week,
    Month,
}

/// The Skills API takes a calendar day or the Monday of a calendar week.
/// It ignores dates on monthly reports.
pub(crate) fn report_date(period: Period, selected: NaiveDate) -> Option<NaiveDate> {
    match period {
        Period::Day => Some(selected),
        Period::Week => selected.checked_sub_days(Days::new(u64::from(
            selected.weekday().num_days_from_monday(),
        ))),
        Period::Month => None,
    }
}

pub(crate) fn report_start_time(period: Period, selected: NaiveDate) -> Result<i64, String> {
    let today = Local::now().date_naive();
    if selected > today {
        return Err("请选择今天或更早的日期".into());
    }
    let date = report_date(period, selected)
        .filter(|date| (1..=9999).contains(&date.year()))
        .ok_or("所选日期超出听歌报告范围")?;
    midnight_seconds(date, &Local)
        .ok_or_else(|| "所选日期在本地时区没有唯一的零点，请更换日期".into())
}

// Resolve the target midnight in its own time zone rules. Subtracting whole
// 24-hour intervals from today's offset is wrong across daylight-saving changes.
fn midnight_seconds(date: NaiveDate, zone: &impl TimeZone) -> Option<i64> {
    zone.from_local_datetime(&date.and_time(NaiveTime::MIN))
        .single()
        .map(|t| t.timestamp())
}

pub(crate) const DEVICES: [Devices; 4] = [
    Devices::All,
    Devices::Pc,
    Devices::Mobile,
    Devices::Standard,
];

pub(crate) fn device_title(device: Devices) -> &'static str {
    match device {
        Devices::All => "全部设备",
        Devices::Pc => "仅 PC/Mac",
        Devices::Mobile => "仅手机",
        Devices::Standard => "手机与车载",
    }
}

fn clock(seconds: u32) -> String {
    format!(
        "{:02}:{:02}:{:02}",
        seconds / 3600,
        seconds / 60 % 60,
        seconds % 60
    )
}

#[derive(Clone, Copy)]
pub(crate) struct Reading {
    time: NaiveTime,
    pub(crate) seconds: u32,
    previous_time: Option<NaiveTime>,
    pub(crate) previous: Option<u32>,
}

impl Reading {
    // Only compare returned counters. Late synchronization, multiple devices
    // and clock changes make some differences unsuitable as listening time.
    fn change(self) -> String {
        let (Some(last), Some(at)) = (self.previous, self.previous_time) else {
            return "再次点击同一范围可复查".into();
        };
        let elapsed = self.time - at;
        if elapsed <= TimeDelta::zero() {
            return "查询时间异常，暂不比较".into();
        }
        let Some(gain) = self.seconds.checked_sub(last) else {
            return "累计时长减少，请稍后复查".into();
        };
        if self.seconds > 24 * 3600 {
            return "累计超过 24 小时，暂不比较".into();
        }
        if TimeDelta::seconds(i64::from(gain)) > elapsed {
            return "增量超过查询间隔，请稍后复查".into();
        }
        if gain == 0 {
            return "与上次查询持平".into();
        }
        format!("较上次查询 +{}", clock(gain))
    }
}

#[derive(Default)]
pub(crate) struct DayComparison {
    pub(crate) date: Option<NaiveDate>,
    pub(crate) readings: [Option<Reading>; DEVICES.len()],
}

impl DayComparison {
    pub(crate) fn record(
        &mut self,
        day: NaiveDate,
        time: NaiveTime,
        device: Devices,
        seconds: u32,
    ) {
        if self.date != Some(day) {
            self.date = Some(day);
            self.readings.fill(None);
        }
        if let Some(i) = DEVICES.iter().position(|&d| d == device) {
            let last = self.readings[i];
            self.readings[i] = Some(Reading {
                time,
                seconds,
                previous_time: last.map(|r| r.time),
                previous: last.map(|r| r.seconds),
            });
        }
    }

    fn reading(&self, selected_day: NaiveDate, device: Devices) -> Option<Reading> {
        if self.date != Some(selected_day) {
            return None;
        }
        self.readings[DEVICES.iter().position(|&d| d == device)?]
    }

    /// Return one explicitly clicked scope. Drawing a report never fetches data.
    pub(crate) fn show(
        &self,
        ui: &mut Ui,
        selected_day: NaiveDate,
        selected: Devices,
        enabled: bool,
    ) -> Option<Devices> {
        let mut request = None;
        ui.scope(|ui| {
            ui.spacing_mut().item_spacing = vec2(8., 4.);
            ui.spacing_mut().interact_size.y = 29.;
            let columns = if ui.available_width() >= 620. { 4 } else { 2 };
            for row in DEVICES.chunks(columns) {
                ui.columns(row.len(), |cells| {
                    for (cell, &device) in cells.iter_mut().zip(row) {
                        let name = device_title(device).trim_start_matches('仅').trim();
                        let reading = self.reading(selected_day, device);
                        let total = reading.map_or_else(|| "—".into(), |r| clock(r.seconds));
                        let color = if device == selected {
                            ACC
                        } else if reading.is_some() {
                            FG
                        } else {
                            DIM
                        };
                        let label = RichText::new(format!("{name}  {total}"))
                            .size(13.)
                            .color(color);
                        let response = cell.add_enabled(
                            enabled,
                            Button::new(label).selected(device == selected).truncate(),
                        );
                        if response.clicked() {
                            request = Some(device);
                        }
                        response.on_hover_ui(|ui| {
                            if let Some(r) = reading {
                                ui.label(format!(
                                    "最近成功查询 {} · {total}",
                                    r.time.format("%H:%M:%S")
                                ));
                                if r.seconds == 0 {
                                    ui.label("QQ 音乐报告返回了 0 秒");
                                }
                                if let (Some(at), Some(last)) = (r.previous_time, r.previous) {
                                    ui.label(format!(
                                        "上次查询 {} · {}",
                                        at.format("%H:%M:%S"),
                                        clock(last)
                                    ));
                                }
                                ui.label(r.change());
                            } else {
                                ui.label(format!("{name} 暂无读数，点击查询"));
                            }
                        });
                    }
                });
            }
            let summary = match self.reading(selected_day, selected) {
                Some(r) => format!(
                    "{} · {} {} 查询成功 · {}",
                    selected_day.format("%m 月 %d 日"),
                    device_title(selected),
                    r.time.format("%H:%M:%S"),
                    r.change()
                ),
                None if self.date == Some(selected_day) => {
                    format!(
                        "{} · 暂无读数，点击对应的设备范围即可查询",
                        device_title(selected)
                    )
                }
                None => "点击 PC/Mac 和手机分别查询，横线表示暂无读数".into(),
            };
            ui.label(
                RichText::new(format!("{summary}  ·  各范围有重叠，请勿相加"))
                    .size(13.)
                    .color(DIM),
            );
        });
        request
    }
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
    i32::try_from(listen_count(v)?).ok()
}

// int64 counters can be serialized as decimal strings to preserve precision.
fn listen_count(v: &Value) -> Option<i64> {
    if let Some(s) = v.as_str() {
        if s.len() > 19 || !s.bytes().all(|c| c.is_ascii_digit()) {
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
                album_mid: String::new(),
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
    let numeric;
    let s = if let Some(s) = value.as_str() {
        s.trim()
    } else {
        // Only unambiguous compact calendar dates. Never interpret a Unix
        // timestamp or a lone month number as a year and month.
        numeric = value.as_u64()?.to_string();
        numeric.as_str()
    };
    if s.len() > 48 || !s.get(..4)?.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    // Validate the whole date, including leap days. The written month belongs
    // to the report, so converting a timestamp to UTC could move it a month.
    let date = if s.len() == 8 && s.bytes().all(|b| b.is_ascii_digit()) {
        NaiveDate::parse_from_str(s, "%Y%m%d").ok()
    } else if s.contains(['T', ' ']) {
        DateTime::parse_from_rfc3339(s)
            .map(|v| v.date_naive())
            .ok()
            .or_else(|| {
                [
                    "%Y-%m-%dT%H:%M:%S%.f",
                    "%Y-%m-%d %H:%M:%S%.f",
                    "%Y-%m-%d %H:%M",
                    "%Y/%m/%d %H:%M:%S",
                ]
                .iter()
                .find_map(|fmt| NaiveDateTime::parse_from_str(s, fmt).ok().map(|v| v.date()))
            })
    } else if s.len() >= 8 {
        ["%Y-%m-%d", "%Y/%m/%d", "%Y.%m.%d", "%Y年%m月%d日"]
            .iter()
            .find_map(|fmt| NaiveDate::parse_from_str(s, fmt).ok())
    } else {
        None
    };
    if let Some(date) = date {
        return (1..=9999)
            .contains(&date.year())
            .then_some((date.year() as u16, date.month() as u8));
    }
    let (year, month) = if s.len() == 6 && s.bytes().all(|b| b.is_ascii_digit()) {
        s.split_at(4)
    } else if let Some((y, m)) = s.split_once('年') {
        (y, m.strip_suffix('月')?)
    } else {
        s.split_once(['-', '/', '.'])?
    };
    let (year, month) = (year.trim(), month.trim());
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

#[derive(Default)]
struct MonthSummary {
    count: Option<i64>,
    tracks: Vec<Hit>,
    highlight: Option<String>,
    exported: Option<String>,
}

impl MonthSummary {
    fn has_data(&self) -> bool {
        self.count.is_some() || !self.tracks.is_empty() || self.highlight.is_some()
    }

    fn add_detail(&mut self, detail: &Value) {
        self.count = self.count.or_else(|| listen_count(&detail["listenCount"]));
        // monthDetailList[].songs has no documented unit for sum.
        self.add_songs(items(&detail["songs"]), false);
        if self.exported.is_none() {
            self.exported = text(&detail["exportTime"])
                .filter(|s| {
                    s.len() <= 64
                        && s.bytes().any(|b| b.is_ascii_digit())
                        && s.chars()
                            .all(|c| c.is_ascii_digit() || "-/:. +TZ年月日时分秒".contains(c))
                })
                .map(|s| format!("报告导出时间 {s}"));
        }
    }

    fn add_songs(&mut self, entries: &[Value], counted: bool) {
        if self.tracks.is_empty() {
            self.tracks = songs(entries, counted);
        }
        // A title without a usable song MID is still useful as plain text.
        if self.tracks.is_empty() && self.highlight.is_none() {
            let title = if counted {
                "常听歌曲"
            } else {
                "听过的歌"
            };
            self.highlight = entries
                .iter()
                .find_map(|entry| text(&entry["songName"]))
                .map(|name| format!("{title}《{name}》"))
                .or_else(|| {
                    entries
                        .iter()
                        .find_map(|entry| text(&entry["singerName"]))
                        .map(|name| format!("演唱者 {name}"))
                });
        }
    }

    fn add_top(&mut self, top: &Value) {
        self.add_songs(items(&top["topSong"]), true);
        if self.highlight.is_none() {
            self.highlight = items(&top["topSinger"])
                .iter()
                .find_map(|v| text(&v["singerName"]))
                .map(|name| format!("常听歌手 {name}"));
        }
    }

    fn add_top_data(&mut self, top: &Value) {
        self.add_top(top);
        if self.highlight.is_none() {
            self.highlight = text(&top["favSongName"])
                .map(|name| format!("最爱歌曲《{name}》"))
                .or_else(|| {
                    text(&top["favSingerName"]).map(|name| format!("最爱歌曲的歌手 {name}"))
                })
                .or_else(|| {
                    text(&top["repeatSong"]["songName"]).map(|name| format!("循环最多《{name}》"))
                })
                .or_else(|| {
                    text(&top["midnightSong"]["songName"]).map(|name| format!("深夜单曲《{name}》"))
                })
                .or_else(|| {
                    ["repeatSong", "midnightSong"].iter().find_map(|&field| {
                        text(&top[field]["singerName"]).map(|name| format!("演唱者 {name}"))
                    })
                });
        }
    }

    fn add_overview(&mut self, data: &Value) {
        self.add_top(data);
        let mut facts = self.highlight.take().into_iter().collect::<Vec<_>>();
        if let Some(hour) = nonnegative_i32(&data["preferHour"]["preferHour"]).filter(|&h| h < 24) {
            facts.push(format!("常听时段 {hour} 点"));
        }
        if let Some(days) = nonnegative_i32(&data["consDays"]["conDays"]) {
            facts.push(format!("连续听歌 {days} 天"));
        }
        if let Some(n) = nonnegative_i32(&data["consDays"]["topListen"]) {
            facts.push(format!("单日最多 {n} 首"));
        }
        if let Some(name) = text(&data["consDays"]["singerDay"]["singerName"]) {
            facts.push(format!("连续收听天数最多的歌手 {name}"));
        }
        if let Some(n) = nonnegative_i32(&data["newSongs"]["newSongCount"]) {
            facts.push(format!("新听歌曲 {n} 首"));
        }
        for (key, name) in [("nichePercent", "小众歌曲"), ("hotPercent", "热门歌曲")] {
            if let Some(n) = nonnegative_i32(&data["nicheSongs"][key]).filter(|&n| n <= 100) {
                facts.push(format!("{name} {n}%"));
            }
        }
        if let Some(name) = items(&data["topGenre"]["genre2Count"])
            .iter()
            .find_map(|genre| text(&genre["name"]))
        {
            facts.push(format!("常听流派 {name}"));
        }
        // Display the number of returned cities without putting location
        // names or internal IDs in the summary.
        let cities = items(&data["listenCityInfo"])
            .iter()
            .filter(|city| text(&city["cityName"]).is_some())
            .count();
        if cities != 0 {
            facts.push(format!("听歌城市 {cities} 座"));
        }
        self.highlight = (!facts.is_empty()).then(|| facts.join(" · "));
        // These lists are examples, not additional monthly play counts.
        if self.tracks.is_empty() {
            for (section, field) in [
                ("preferHour", "songListen"),
                ("consDays", "songListen"),
                ("topGenre", "genreSong"),
                ("newSongs", "list"),
                ("nicheSongs", "list"),
            ] {
                self.add_songs(items(&data[section][field]), false);
                if !self.tracks.is_empty() {
                    break;
                }
            }
        }
    }
}

fn month(data: &Value) -> Result<Report, String> {
    let mut months = BTreeMap::<_, MonthSummary>::new();
    let mut undated_detail = MonthSummary::default();
    for detail in items(&data["monthDetailList"]) {
        if let Some(date) = calendar_month(&detail["dataTime"]) {
            months.entry(date).or_default().add_detail(detail);
        } else if !undated_detail.has_data() {
            // A missing or unfamiliar date should not discard a valid count.
            // Do not combine details which cannot be tied to the same month.
            undated_detail = MonthSummary::default();
            undated_detail.add_detail(detail);
        }
    }
    // A top-level summary never identifies a calendar month, even when the
    // response contains a single dated detail. Keep it as a separate fallback.
    let mut undated = MonthSummary::default();
    undated.add_overview(data);
    for top in items(&data["topDataList"]) {
        if let Some(date) = calendar_month(&top["month"]) {
            months.entry(date).or_default().add_top_data(top);
        } else if !undated.has_data() {
            undated.add_top_data(top);
        }
    }
    let (heading, summary) = match months.into_iter().rfind(|(_, summary)| summary.has_data()) {
        Some(((year, month), summary)) => (format!("{year} 年 {month} 月 · 听歌月报"), summary),
        // An explicit total from one detail is stronger than an undated
        // overview. Preserve real zeroes even when other summaries exist.
        None if undated.has_data() && undated_detail.count.is_none() => {
            ("听歌月报 · 未标明月份".into(), undated)
        }
        None if undated_detail.has_data() => ("听歌月报 · 未标明月份".into(), undated_detail),
        None => return Err("QQ 音乐暂未提供有效的月度听歌数据".into()),
    };
    // Neither top-song counts nor individual artist durations are a total.
    let primary = match summary.count {
        Some(count) => format!("当月听歌 {count} 次，未提供总时长"),
        None => "未提供听歌总时长和总次数".into(),
    };
    Ok(Report {
        day_seconds: None,
        heading,
        primary,
        secondary: summary
            .highlight
            .into_iter()
            .chain(summary.exported)
            .collect::<Vec<_>>()
            .join(" · "),
        songs: summary.tracks,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn reports_use_calendar_mondays_and_local_midnight_seconds() {
        let monday = NaiveDate::from_ymd_opt(2020, 12, 28).unwrap();
        for delta in 0..7 {
            let day = monday.checked_add_days(Days::new(delta)).unwrap();
            assert_eq!(report_date(Period::Day, day), Some(day));
            assert_eq!(report_date(Period::Week, day), Some(monday));
            assert_eq!(report_date(Period::Month, day), None);
        }
        let midnight = monday.and_time(NaiveTime::MIN).and_utc().timestamp();
        for offset in [8 * 3600, -5 * 3600, 0, 5 * 3600 + 30 * 60] {
            let zone = chrono::FixedOffset::east_opt(offset).unwrap();
            assert_eq!(
                midnight_seconds(monday, &zone),
                Some(midnight - i64::from(offset))
            );
        }
        assert!(report_start_time(Period::Day, NaiveDate::MIN).is_err());
        assert!(report_start_time(Period::Week, NaiveDate::MAX).is_err());
    }

    #[test]
    fn switching_historical_days_never_carries_over_another_device_or_delta() {
        let first = NaiveDate::from_ymd_opt(2020, 2, 29).unwrap();
        let second = first.succ_opt().unwrap();
        let mut comparison = DayComparison::default();
        comparison.record(first, NaiveTime::MIN, Devices::Pc, 82);
        comparison.record(first, NaiveTime::MIN, Devices::All, 91);
        assert!(comparison.reading(second, Devices::All).is_none());
        comparison.record(second, NaiveTime::MIN, Devices::All, 12);
        assert!(comparison.reading(first, Devices::All).is_none());
        assert!(comparison.reading(second, Devices::Pc).is_none());
        assert_eq!(
            comparison.reading(second, Devices::All).unwrap().previous,
            None
        );
    }

    #[test]
    fn comparisons_use_the_last_success_in_the_same_day_and_scope_only() {
        let today = NaiveDate::from_ymd_opt(2026, 12, 31).unwrap();
        let at = NaiveTime::from_hms_opt(19, 0, 0).unwrap();
        let mut day = DayComparison::default();
        day.record(today, at, Devices::Pc, 0);
        assert!(day.reading(today, Devices::Mobile).is_none());
        assert_eq!(day.reading(today, Devices::Pc).unwrap().seconds, 0);
        day.record(today, at, Devices::Mobile, 42);
        day.record(today, at, Devices::Standard, 180);
        day.record(today, at, Devices::All, 200);
        day.record(today, at + TimeDelta::minutes(2), Devices::Pc, 65);
        let pc = day.reading(today, Devices::Pc).unwrap();
        assert_eq!(pc.change(), "较上次查询 +00:01:05");
        assert_eq!(pc.previous_time, Some(at));
        assert_eq!(day.reading(today, Devices::Mobile).unwrap().seconds, 42);
        assert_eq!(day.reading(today, Devices::Standard).unwrap().seconds, 180);
        assert_eq!(day.reading(today, Devices::All).unwrap().seconds, 200);
        day.record(today, at + TimeDelta::minutes(3), Devices::Pc, 65);
        assert_eq!(
            day.reading(today, Devices::Pc).unwrap().change(),
            "与上次查询持平"
        );
        let tomorrow = today.succ_opt().unwrap();
        assert!(day.reading(tomorrow, Devices::Pc).is_none());
        day.record(tomorrow, NaiveTime::MIN, Devices::Pc, 0);
        assert_eq!(day.reading(tomorrow, Devices::Pc).unwrap().previous, None);
        assert!(day.reading(tomorrow, Devices::All).is_none());
    }

    #[test]
    fn questionable_changes_keep_the_source_counter_without_claiming_playtime() {
        let today = NaiveDate::from_ymd_opt(2026, 10, 4).unwrap();
        let at = NaiveTime::from_hms_opt(12, 0, 0).unwrap();
        for (last, seconds, interval, reason) in [
            (10, 9, 60, "累计时长减少"),
            (0, 120, 8, "增量超过查询间隔"),
            (86_399, 86_401, 10, "累计超过 24 小时"),
            (20, 21, -1, "查询时间异常"),
            (20, 21, 0, "查询时间异常"),
        ] {
            let mut day = DayComparison::default();
            day.record(today, at, Devices::Pc, last);
            day.record(
                today,
                at + TimeDelta::seconds(interval),
                Devices::Pc,
                seconds,
            );
            let r = day.reading(today, Devices::Pc).unwrap();
            assert_eq!(r.seconds, seconds);
            assert!(r.change().contains(reason));
            assert!(!r.change().contains('+'));
        }
    }

    #[test]
    fn compact_day_view_shows_timestamps_and_requires_a_click_to_recheck() {
        use egui::{CentralPanel, Context, Event, Frame, PointerButton, RawInput, Rect, Shape};
        let today = NaiveDate::from_ymd_opt(2026, 12, 31).unwrap();
        let at = NaiveTime::from_hms_opt(19, 10, 0).unwrap();
        let mut day = DayComparison::default();
        day.record(today, at, Devices::Pc, 0);
        day.record(today, at + TimeDelta::minutes(1), Devices::Pc, 32);
        day.record(today, at, Devices::Mobile, 0);
        day.record(today, at, Devices::Standard, 3811);
        let ctx = Context::default();
        crate::design::setup(&ctx);
        let area = Rect::from_min_size(egui::Pos2::ZERO, vec2(658., 58.));
        let render = |events, enabled| {
            let mut request = None;
            let out = ctx.run(
                RawInput {
                    screen_rect: Some(area),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    CentralPanel::default().frame(Frame::NONE).show(ctx, |ui| {
                        request = day.show(ui, today, Devices::Pc, enabled);
                    });
                },
            );
            (request, out)
        };
        let (request, out) = render(vec![], true);
        assert_eq!(request, None);
        let mut labels = Vec::new();
        for clipped in out.shapes {
            if let Shape::Text(t) = clipped.shape {
                let bounds = t.visual_bounding_rect();
                assert!(area.expand(2.).contains_rect(bounds), "{bounds:?}");
                labels.push((t.galley.text().to_owned(), bounds.center()));
            }
        }
        for text in [
            "全部设备  —",
            "手机  00:00:00",
            "手机与车载  01:03:31",
            "19:11:00",
            "+00:00:32",
            "请勿相加",
        ] {
            assert!(
                labels.iter().any(|(label, _)| label.contains(text)),
                "{labels:?}"
            );
        }
        let pos = labels
            .iter()
            .find(|(text, _)| text == "PC/Mac  00:00:32")
            .unwrap()
            .1;
        let click = || {
            vec![
                Event::PointerMoved(pos),
                Event::PointerButton {
                    pos,
                    button: PointerButton::Primary,
                    pressed: true,
                    modifiers: Default::default(),
                },
                Event::PointerButton {
                    pos,
                    button: PointerButton::Primary,
                    pressed: false,
                    modifiers: Default::default(),
                },
            ]
        };
        assert_eq!(render(click(), true).0, Some(Devices::Pc));
        assert_eq!(render(vec![], false).0, None);
        assert_eq!(render(click(), false).0, None);
    }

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
        assert_eq!(r.primary, "当月听歌 0 次，未提供总时长");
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
        assert_eq!(report.primary, "当月听歌 9007199254740993 次，未提供总时长");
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
            json!({"monthDetailList":[{"dataTime":"2026-01","exportTime":"2026-02-01"}]}),
            json!({"topDataList":[{"month":"202601","selectType":1,"topSong":[]}]}),
            json!({"topSong":[{"songMid":"B2","sum":8}],"topSinger":[{"singerName":" "}]}),
        ] {
            assert!(parse(&json!({"monthData":value}), Period::Month).is_err());
        }
    }

    #[test]
    fn monthly_iso_dates_use_the_calendar_month_as_written() {
        for date in [
            "2024-02-29",
            "20240229",
            "2024-02-01T00:01:00+08:00",
            "2024-02-29T23:00:00",
        ] {
            assert_eq!(calendar_month(&json!(date)), Some((2024, 2)), "{date}");
        }
        for date in [
            "2026-02-29",
            "2026-13-01",
            "2024-02-01junk",
            "2024-01-30T26:00:00Z",
        ] {
            assert_eq!(calendar_month(&json!(date)), None, "{date}");
        }
        let report = parse(
            &json!({"monthData":{
                "monthDetailList":[{"dataTime":"2024-02-29","listenCount":"16"}],
                "topDataList":[{"month":"202402","topSong":[{"songMid":"T1","songName":"同月"}]}]
            }}),
            Period::Month,
        )
        .unwrap();
        assert!(report.heading.contains("2024 年 2 月"));
        assert!(report.primary.contains("16 次"));
        assert_eq!(report.songs[0].title, "同月");
    }

    #[test]
    fn compact_numeric_and_written_dates_pair_only_with_their_own_month() {
        for value in [
            json!(202402),
            json!(20240229),
            json!("2024/2/29"),
            json!("2024.02.29"),
            json!("2024年2月29日"),
            json!("2024 年 2 月"),
            json!("2024-02-29 18:35:07"),
            json!("2024-02-01 00:00"),
            json!("2024/02/29 18:35:07"),
        ] {
            assert_eq!(calendar_month(&value), Some((2024, 2)), "{value}");
        }
        for value in [
            json!(20230229),
            json!(202413),
            json!(1709164800),
            json!("2024/02/30"),
            json!("-002-03"),
        ] {
            assert_eq!(calendar_month(&value), None, "{value}");
        }
        let r = parse(
            &json!({"monthData":{
                "monthDetailList":[{"dataTime":"2024-02-01 00:00:00","listenCount":"12"}],
                "topDataList":[
                    {"month":202401,"topSong":[{"songMid":"Old","songName":"上月"}]},
                    {"month":202402,"topSong":[{"songMid":"Now","songName":"当月","sum":"3"}]}
                ]
            }}),
            Period::Month,
        )
        .unwrap();
        assert!(r.heading.starts_with("2024 年 2 月"));
        assert_eq!(r.songs.len(), 1);
        assert_eq!(r.songs[0].mid, "Now");
        assert_eq!(r.songs[0].album, "3 次");
    }

    #[test]
    fn missing_month_keeps_an_individual_detail_without_inferring_its_date() {
        let zero = parse(
            &json!({"monthData":{
                "monthDetailList":[{"listenCount":0}],
                "topSong":[{"songMid":"A","songName":"未标明月份的另一份汇总","sum":4}]
            }}),
            Period::Month,
        )
        .unwrap();
        assert_eq!(zero.primary, "当月听歌 0 次，未提供总时长");
        assert!(zero.songs.is_empty());
        for unknown in [
            Value::Null,
            json!("未指定"),
            json!("2026-13"),
            json!(1709164800),
        ] {
            let r = parse(
                &json!({"monthData":{"monthDetailList":[
                    {"dataTime":unknown,"listenCount":"24","exportTime":"2026-08-01",
                     "songs":[{"songMid":"A","songName":"合成曲","sum":200}]},
                    {"listenCount":777,"songs":[{"songMid":"B","songName":"另一份明细"}]}
                ]}}),
                Period::Month,
            )
            .unwrap();
            assert!(r.heading.contains("未标明月份"));
            assert_eq!(r.primary, "当月听歌 24 次，未提供总时长");
            assert_eq!(r.songs.len(), 1);
            assert_eq!(r.songs[0].mid, "A");
            assert!(r.songs[0].album.is_empty());
        }
        let r = parse(
            &json!({"monthData":{"monthDetailList":[
                {"listenCount":700,"songs":[{"songMid":"B","songName":"缺少日期"}]},
                {"dataTime":"2026/03","songs":[{"songMid":"A","songName":"三月"}]}
            ]}}),
            Period::Month,
        )
        .unwrap();
        assert!(r.heading.contains("2026 年 3 月"));
        assert_eq!(r.primary, "未提供听歌总时长和总次数");
        assert_eq!(r.songs[0].mid, "A");
    }

    #[test]
    fn an_aggregate_without_details_is_useful_and_does_not_imply_a_play_count() {
        for (overview, expected) in [
            (json!({"preferHour":{"preferHour":0}}), "常听时段 0 点"),
            (json!({"consDays":{"conDays":"12"}}), "连续听歌 12 天"),
            (json!({"consDays":{"topListen":18}}), "单日最多 18 首"),
            (json!({"newSongs":{"newSongCount":0}}), "新听歌曲 0 首"),
            (json!({"nicheSongs":{"nichePercent":16}}), "小众歌曲 16%"),
            (
                json!({"topGenre":{"genre2Count":[{"name":"合成风格","sum":4}]}}),
                "常听流派 合成风格",
            ),
            (
                json!({"listenCityInfo":[{"cityName":"合成城市"}]}),
                "听歌城市 1 座",
            ),
        ] {
            let report = parse(&json!({"monthData":overview}), Period::Month).unwrap();
            assert!(report.heading.contains("未标明月份"));
            assert_eq!(report.secondary, expected);
            assert_eq!(report.primary, "未提供听歌总时长和总次数");
            assert!(report.day_seconds.is_none());
        }
        let report = parse(
            &json!({"monthData":{
                "monthDetailList":null, "topSong":null,
                "newSongs":{"list":[{"songMid":"A","songName":"示例","sum":19}]}
            }}),
            Period::Month,
        )
        .unwrap();
        assert_eq!(report.songs.len(), 1);
        assert!(report.songs[0].album.is_empty());
        for value in [
            json!({"consDays":{"conDays":-1}}),
            json!({"preferHour":{"preferHour":24}}),
            json!({"nicheSongs":{"hotPercent":101}}),
            json!({"newSongs":{"newSongCount":"-1"}}),
            json!({"listenCityInfo":[{}],"topGenre":{"genre2Count":[{"sum":10}]}}),
        ] {
            assert!(parse(&json!({"monthData":value}), Period::Month).is_err());
        }
    }

    #[test]
    fn standalone_month_summaries_do_not_imply_totals_or_a_date() {
        for value in [
            json!({"topSong":[{"songMid":"A1","songName":"甲","sum":5}]}),
            json!({"topDataList":[{"topSong":[{"songMid":"A1","songName":"甲","sum":5}]}]}),
        ] {
            let r = parse(&json!({"monthData":value}), Period::Month).unwrap();
            assert!(r.heading.contains("未标明月份"));
            assert_eq!(r.primary, "未提供听歌总时长和总次数");
            assert_eq!(r.songs[0].album, "5 次");
            assert!(r.day_seconds.is_none());
        }
        let r = parse(
            &json!({"monthData":{
                "monthDetailList":[{"dataTime":"202603","listenCount":18}],
                "topSong":[{"songMid":"A1","songName":"未标月份"}]
            }}),
            Period::Month,
        )
        .unwrap();
        assert!(r.heading.contains("2026 年 3 月"));
        assert!(r.songs.is_empty());
        assert!(!r.secondary.contains("未标月份"));
    }

    #[test]
    fn newest_monthly_highlights_do_not_borrow_an_older_total() {
        let r = parse(
            &json!({"monthData":{
                "monthDetailList":[{"dataTime":"202603","listenCount":870}],
                "topDataList":[
                    {"month":"202606","topSong":[]},
                    {"month":"202605","topSong":[{"songMid":"B2","songName":"乙","sum":0}],
                     "topSinger":[{"singerName":"丙","sum":200}]},
                    {"month":"202604","topSong":[{"songMid":"A1","songName":"甲"}]}
                ]
            }}),
            Period::Month,
        )
        .unwrap();
        assert!(r.heading.contains("2026 年 5 月"));
        assert_eq!(r.primary, "未提供听歌总时长和总次数");
        assert_eq!(r.secondary, "常听歌手 丙");
        assert_eq!(r.songs[0].title, "乙");
        assert_eq!(r.songs[0].album, "0 次");
    }

    #[test]
    fn monthly_names_can_be_shown_without_creating_an_unverified_song_link() {
        for (value, expected) in [
            (
                json!({"topSong":[{"songName":"无链接"}]}),
                "常听歌曲《无链接》",
            ),
            (
                json!({"topDataList":[{"month":"2026-01","favSongName":"甲"}]}),
                "最爱歌曲《甲》",
            ),
            (
                json!({"topSinger":[{"singerName":"乙","sum":21}]}),
                "常听歌手 乙",
            ),
            (
                json!({"topDataList":[{"month":"2026-02","topSong":[{"singerName":"丁"}]}]}),
                "演唱者 丁",
            ),
            (
                json!({"monthDetailList":[{"dataTime":"2026-01","songs":[{"songName":"丙","sum":3}]}]}),
                "听过的歌《丙》",
            ),
        ] {
            let r = parse(&json!({"monthData":value}), Period::Month).unwrap();
            assert_eq!(r.secondary, expected);
            assert_eq!(r.primary, "未提供听歌总时长和总次数");
            assert!(r.songs.is_empty());
        }
    }
}
