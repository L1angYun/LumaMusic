//! Listening activity on this device, grouped by local calendar year.

use std::sync::Arc;

use chrono::{Datelike, Local};
use egui::{
    Align2, Color32, CursorIcon, FontFamily, FontId, Painter, Pos2, Rect, Sense, Shape, Stroke, Ui,
    pos2,
    text::{LayoutJob, TextWrapping},
    vec2,
};

use crate::{
    library::Library,
    year::{self, Summary},
};

const BACKGROUND: Color32 = Color32::from_rgb(21, 23, 28);
const PANEL: Color32 = Color32::from_rgb(29, 32, 39);
const HOVER: Color32 = Color32::from_rgb(41, 47, 59);
const RULE: Color32 = Color32::from_rgb(51, 57, 68);
const SUBTLE: Color32 = Color32::from_rgb(164, 174, 192);
const TEXT: Color32 = Color32::from_rgb(243, 246, 252);
const BLUE: Color32 = Color32::from_rgb(137, 180, 255);
const BAR: Color32 = Color32::from_rgb(83, 120, 181);
const MINT: Color32 = Color32::from_rgb(130, 221, 193);
const REMOTE_BAR: Color32 = Color32::from_rgb(65, 147, 126);

fn bold(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name("Bold".into()))
}

fn regular(size: f32) -> FontId {
    FontId::proportional(size)
}

fn elapsed(seconds: f64) -> String {
    if seconds >= 3600. {
        format!("{:.1} 小时", seconds / 3600.)
    } else if seconds >= 60. {
        format!("{:.0} 分钟", seconds / 60.)
    } else if seconds > 0. && seconds < 1. {
        "< 1 秒".into()
    } else {
        format!("{seconds:.0} 秒")
    }
}

fn single_line(p: &Painter, start: Pos2, width: f32, text: &str, font: FontId, color: Color32) {
    let mut job = LayoutJob::simple_singleline(text.to_owned(), font, color);
    job.wrap = TextWrapping::truncate_at_width(width.max(1.));
    let galley = p.layout_job(job);
    p.galley(start - vec2(0., galley.size().y / 2.), galley, color);
}

fn year_picker(ui: &Ui, p: &Painter, r: Rect, year: &mut i32, current: i32) {
    for delta in [-1, 1] {
        let enabled = (1970..=current).contains(&(*year + delta));
        let sign = delta as f32;
        let center = r.center() + vec2(sign * (r.width() / 2. - 20.), 0.);
        let hit = Rect::from_center_size(center, vec2(36., 40.));
        let mut color = RULE;
        if enabled {
            let button = ui
                .interact(
                    hit,
                    ui.make_persistent_id(("report-year", delta)),
                    Sense::click(),
                )
                .on_hover_cursor(CursorIcon::PointingHand)
                .on_hover_text(if delta < 0 { "上一年" } else { "下一年" });
            color = SUBTLE;
            if button.hovered() || button.has_focus() {
                color = BLUE;
                p.circle_filled(center, 16., HOVER);
            }
            if button.clicked() {
                *year += delta;
            }
        }
        p.add(Shape::line(
            vec![
                center + vec2(-sign * 2.5, -5.),
                center + vec2(sign * 2.5, 0.),
                center + vec2(-sign * 2.5, 5.),
            ],
            Stroke::new(1.8_f32, color),
        ));
    }
    p.text(r.center(), Align2::CENTER_CENTER, *year, bold(22.), TEXT);
}

fn overview(ui: &Ui, p: &Painter, r: Rect, summary: &Summary, compact: bool) {
    let fields = [
        ("收听时长", elapsed(summary.seconds)),
        ("听歌天数", format!("{} 天", summary.days)),
        ("听过的歌", format!("{} 首", summary.top.len())),
        ("播放次数", format!("{} 次", summary.plays)),
    ];
    let step = r.width() / fields.len() as f32;
    for (i, (key, value)) in fields.iter().enumerate() {
        let x = r.left() + step * i as f32;
        let y = r.center().y;
        if i == 3 {
            ui.interact(
                Rect::from_min_size(pos2(x, r.top()), vec2(step, r.height())),
                ui.make_persistent_id("report-plays"),
                Sense::hover(),
            )
            .on_hover_text(
                "按开始播放的年份计次，暂停或缓冲后续播不重复计次。收听时长按实际日期统计。",
            );
        }
        p.line_segment(
            [pos2(x, y - 17.), pos2(x, y + 17.)],
            Stroke::new(1_f32, RULE),
        );
        p.text(
            pos2(x + step / 2., y - 15.),
            Align2::CENTER_CENTER,
            key,
            regular(13.),
            SUBTLE,
        );
        let size = if compact || value.chars().count() > 9 {
            18.
        } else {
            23.
        };
        p.text(
            pos2(x + step / 2., y + 12.),
            Align2::CENTER_CENTER,
            value,
            bold(size),
            if i == 0 { BLUE } else { TEXT },
        );
    }
}

fn chart(ui: &Ui, p: &Painter, rect: Rect, summary: &Summary, compact: bool) {
    let months = &summary.months;
    let pad = if compact { 16. } else { 24. };
    let r = rect.shrink(pad);
    let plot = Rect::from_min_max(
        r.min + vec2(0., if compact { 72. } else { 92. }),
        r.max - vec2(0., if compact { 76. } else { 88. }),
    );
    let step = plot.width() / 12.;
    let peak = (0..12)
        .max_by(|&a, &b| months[a].total_cmp(&months[b]))
        .unwrap_or(0);
    let max = months[peak].max(f64::EPSILON);
    let hit = ui.interact(
        plot.expand2(vec2(0., 10.)),
        ui.make_persistent_id("report-chart"),
        Sense::hover(),
    );
    let hover = hit
        .hover_pos()
        .map(|pos| (((pos.x - plot.left()) / step) as usize).min(11));
    if let Some(month) = hover {
        hit.on_hover_text(format!(
            "{} 月\n{}  {}\n{}  {}",
            month + 1,
            year::LOCAL_LABEL,
            elapsed(summary.local.months[month]),
            year::REMOTE_LABEL,
            elapsed(summary.remote.months[month]),
        ));
    }
    let selected = hover.unwrap_or(peak);
    p.text(r.min, Align2::LEFT_TOP, "每月收听时长", bold(17.), TEXT);
    let detail_y = r.top() + if compact { 41. } else { 52. };
    let note = if selected == peak {
        format!("{} 月听得最多", selected + 1)
    } else {
        format!("{} 月", selected + 1)
    };
    p.text(
        pos2(r.left(), detail_y),
        Align2::LEFT_CENTER,
        note,
        regular(14.),
        SUBTLE,
    );
    p.text(
        pos2(r.right(), detail_y),
        Align2::RIGHT_CENTER,
        elapsed(months[selected]),
        bold(16.),
        BLUE,
    );
    for i in 0..=3 {
        let y = plot.bottom() - i as f32 * plot.height() / 3.;
        p.line_segment(
            [pos2(plot.left(), y), pos2(plot.right(), y)],
            Stroke::new(1_f32, RULE),
        );
    }
    let width = (step * 0.57).min(24.);
    for (i, &seconds) in months.iter().enumerate() {
        let x = plot.left() + (i as f32 + 0.5) * step;
        let active = i == selected;
        if seconds > 0. {
            let h = (plot.height() * (seconds / max) as f32).max(3.);
            let bar = Rect::from_min_size(pos2(x - width / 2., plot.bottom() - h), vec2(width, h));
            if summary.local.months[i] > 0. {
                p.rect_filled(bar, 4, if active { BLUE } else { BAR });
            }
            if summary.remote.months[i] > 0. {
                let part = h * (summary.remote.months[i] / seconds) as f32;
                let cap = Rect::from_min_size(bar.min, vec2(width, part));
                p.with_clip_rect(cap.intersect(p.clip_rect())).rect_filled(
                    bar,
                    4,
                    if active { MINT } else { REMOTE_BAR },
                );
            }
        }
        p.text(
            pos2(x, plot.bottom() + 18.),
            Align2::CENTER_CENTER,
            i + 1,
            regular(12.),
            if active { BLUE } else { SUBTLE },
        );
    }
    let sources = [
        (year::LOCAL_LABEL, BLUE, summary.local.seconds),
        (year::REMOTE_LABEL, MINT, summary.remote.seconds),
    ];
    for (i, (name, color, seconds)) in sources.into_iter().enumerate() {
        let x = r.left() + r.width() * i as f32 / 2.;
        let y = r.bottom() - if compact { 30. } else { 34. };
        p.circle_filled(pos2(x + 4., y), 4., color);
        p.text(
            pos2(x + 16., y),
            Align2::LEFT_CENTER,
            format!("{name} · 全年"),
            regular(12.),
            SUBTLE,
        );
        p.text(
            pos2(x + 16., r.bottom()),
            Align2::LEFT_BOTTOM,
            elapsed(seconds),
            bold(if compact { 14. } else { 16. }),
            color,
        );
    }
}

fn ranking(
    ui: &Ui,
    p: &Painter,
    rect: Rect,
    summary: &Summary,
    library: &Library,
    compact: bool,
) -> Option<usize> {
    let pad = if compact { 16. } else { 24. };
    let r = rect.shrink2(vec2(pad, 0.));
    let top = r.top() + pad;
    p.text(
        pos2(r.left(), top),
        Align2::LEFT_TOP,
        "最常听的歌",
        bold(17.),
        TEXT,
    );
    p.text(
        pos2(r.right(), top + 3.),
        Align2::RIGHT_TOP,
        "累计时长",
        regular(12.),
        SUBTLE,
    );
    let start = top + if compact { 32. } else { 44. };
    let height = ((r.bottom() - start - pad * 0.6) / 5.).min(82.);
    let mut play = None;
    for (i, (path, seconds)) in summary.top.iter().take(5).enumerate() {
        let y = start + height * (i as f32 + 0.5);
        let row = Rect::from_center_size(pos2(r.center().x, y), vec2(r.width() + 16., height - 2.));
        let remote = year::is_remote(path);
        let track = if remote {
            None
        } else {
            library
                .tracks
                .iter()
                .enumerate()
                .find(|(_, t)| &t.path == path)
        };
        let response = ui.interact(
            row,
            ui.make_persistent_id(("report-rank", i)),
            if track.is_some() {
                Sense::click()
            } else {
                Sense::hover()
            },
        );
        let hover = track.is_some() && (response.hovered() || response.has_focus());
        let remote_artist;
        let (title, artist) = if let Some((index, t)) = track {
            if response.clicked() {
                play = Some(index);
            }
            if hover {
                response
                    .on_hover_cursor(CursorIcon::PointingHand)
                    .on_hover_text(format!("播放《{}》 · {}", t.title, t.artist));
            }
            (t.title.as_str(), t.artist.as_str())
        } else if remote {
            let (title, artist) = year::remote_labels(library, path);
            remote_artist = if artist.is_empty() {
                year::REMOTE_LABEL.to_owned()
            } else {
                format!("{} · {artist}", year::REMOTE_LABEL)
            };
            response.on_hover_text("请在个人服务器中重新搜索并选择这首歌。");
            (title, remote_artist.as_str())
        } else {
            (
                path.file_stem()
                    .and_then(|s| s.to_str())
                    .unwrap_or("未知歌曲"),
                "已移出曲库",
            )
        };
        let rank = pos2(r.left() + 9., y);
        if hover {
            p.rect_filled(row, 9, HOVER);
            p.add(Shape::convex_polygon(
                vec![
                    rank + vec2(-4., -6.),
                    rank + vec2(6., 0.),
                    rank + vec2(-4., 6.),
                ],
                BLUE,
                Stroke::NONE,
            ));
        } else {
            p.text(
                rank,
                Align2::CENTER_CENTER,
                format!("{:02}", i + 1),
                bold(14.),
                if i == 0 { BLUE } else { SUBTLE },
            );
        }
        let duration = p.text(
            pos2(r.right(), y),
            Align2::RIGHT_CENTER,
            elapsed(*seconds),
            regular(13.),
            SUBTLE,
        );
        let left = r.left() + if compact { 30. } else { 40. };
        let width = duration.left() - left - 12.;
        let offset = if compact { 8. } else { 10. };
        single_line(
            p,
            pos2(left, y - offset),
            width,
            title,
            regular(if compact { 14. } else { 16. }),
            if hover {
                BLUE
            } else if track.is_some() || remote {
                TEXT
            } else {
                SUBTLE
            },
        );
        single_line(
            p,
            pos2(left, y + offset),
            width,
            artist,
            regular(12.),
            SUBTLE,
        );
    }
    play
}

fn empty(
    ui: &Ui,
    p: &Painter,
    rect: Rect,
    library: &Library,
    year: &mut i32,
    current: i32,
) -> Option<usize> {
    let can_play = !library.tracks.is_empty() && *year == current;
    let has_button = can_play || *year != current;
    let center = rect.center() - vec2(0., if has_button { 22. } else { 0. });
    let disc = center - vec2(0., 44.);
    p.circle_filled(disc, 42., HOVER);
    for radius in [24., 28., 32., 36.] {
        p.circle_stroke(
            disc,
            radius,
            Stroke::new(1_f32, Color32::from_rgb(65, 77, 97)),
        );
    }
    p.circle_filled(disc, 16., BLUE);
    p.circle_filled(disc, 4., BACKGROUND);
    for (index, height) in [14., 26., 38., 22., 12.].into_iter().enumerate() {
        let c = disc + vec2(28. + index as f32 * 7., 22.);
        p.rect_filled(Rect::from_center_size(c, vec2(4., height)), 2, BLUE);
    }
    let title = if library.history.is_empty() {
        "还没有听歌记录".to_owned()
    } else {
        format!("{} 年没有听歌记录", *year)
    };
    p.text(
        center + vec2(0., 30.),
        Align2::CENTER_CENTER,
        title,
        bold(21.),
        TEXT,
    );
    let hint = if *year != current {
        "切换年份，查看其他年份的本机播放记录。"
    } else if can_play {
        "播放一首歌，这里就会显示收听时长和常听歌曲。"
    } else {
        "播放本地文件或个人服务器里的歌曲，即可生成本机年报。"
    };
    p.text(
        center + vec2(0., 61.),
        Align2::CENTER_CENTER,
        hint,
        regular(14.),
        SUBTLE,
    );
    if has_button {
        let button = Rect::from_center_size(center + vec2(0., 108.), vec2(136., 38.));
        let response = ui
            .interact(
                button,
                ui.make_persistent_id("report-start"),
                Sense::click(),
            )
            .on_hover_cursor(CursorIcon::PointingHand);
        p.rect_filled(
            button,
            19,
            if response.hovered() || response.has_focus() {
                Color32::from_rgb(165, 199, 255)
            } else {
                BLUE
            },
        );
        p.text(
            button.center(),
            Align2::CENTER_CENTER,
            if can_play {
                "播放第一首"
            } else {
                "返回今年"
            },
            bold(14.),
            BACKGROUND,
        );
        if response.clicked() {
            if can_play {
                return Some(0);
            }
            *year = current;
            ui.ctx().request_repaint();
        }
    }
    None
}

pub fn show(ui: &mut Ui, rect: Rect, library: &Library, year: &mut i32) -> Option<usize> {
    if !rect.is_positive() {
        return None;
    }
    let p = ui.painter().with_clip_rect(rect.intersect(ui.clip_rect()));
    p.rect_filled(rect, 0, BACKGROUND);
    let current = Local::now().year();
    if !(1970..=current).contains(year) || library.history.is_empty() {
        *year = current;
    }
    type Cached = (egui::Id, u32, u64, Arc<Summary>);
    let id = ui.make_persistent_id("report-summary");
    let Some(last) = library.history.last() else {
        ui.data_mut(|data| data.remove::<Cached>(id));
        return empty(ui, &p, rect, library, year, current);
    };
    let compact = rect.width() < 800. || rect.height() < 480.;
    let gap = if compact { 12. } else { 20. };
    let header = Rect::from_min_size(
        rect.min,
        vec2(rect.width(), if compact { 84. } else { 108. }),
    );
    let picker = Rect::from_min_size(
        header.min + vec2(6., 0.),
        vec2(if compact { 136. } else { 164. }, header.height()),
    );
    p.rect_filled(header, 16, PANEL);
    year_picker(ui, &p, picker, year, current);

    // Only the active entry changes in place. Refresh at most once per second
    // and request a final update even if playback pauses before the next tick.
    let stamp = egui::Id::new((
        *year,
        library.history.len(),
        &last.path,
        last.started,
        last.continuation,
    ));
    let progress = last.seconds.to_bits();
    let tick = ui.input(|i| i.time as u64);
    let summary = match ui.data(|data| data.get_temp::<Cached>(id)) {
        Some((old, saved, at, summary)) if old == stamp && (saved == progress || at == tick) => {
            if saved != progress {
                ui.ctx()
                    .request_repaint_after(std::time::Duration::from_secs(1));
            }
            summary
        }
        _ => {
            let summary = Arc::new(year::summarize(&library.history, *year));
            ui.data_mut(|data| data.insert_temp(id, (stamp, progress, tick, summary.clone())));
            summary
        }
    };
    let body = Rect::from_min_max(pos2(rect.left(), header.bottom() + gap), rect.max);
    if summary.top.is_empty() {
        return empty(ui, &p, body, library, year, current);
    }
    overview(
        ui,
        &p,
        Rect::from_min_max(pos2(picker.right() + 6., header.top()), header.max),
        &summary,
        compact,
    );
    let mid = body.left() + body.width() * 0.49;
    let left = Rect::from_min_max(body.min, pos2(mid - gap / 2., body.bottom()));
    let right = Rect::from_min_max(pos2(mid + gap / 2., body.top()), body.max);
    p.rect_filled(left, 16, PANEL);
    p.rect_filled(right, 16, PANEL);
    chart(ui, &p, left, &summary, compact);
    ranking(ui, &p, right, &summary, library, compact)
}

#[test]
fn compact_and_wide_reports_show_server_metadata_without_history_keys() {
    use crate::library::{History, Track};
    use chrono::TimeZone;
    use egui::{CentralPanel, Context, Frame, RawInput};

    let ctx = Context::default();
    crate::design::setup(&ctx);
    let mut library = Library::default();
    let digest = "12345678abcdef00";
    let server = year::remote_key(digest);
    library
        .remote_titles
        .insert(server.clone(), ("星河".into(), "山谷".into()));
    let local = Track {
        path: "private/song.flac".into(),
        title: "远山".into(),
        artist: "云海".into(),
        ..Default::default()
    };
    let mut year = 2024;
    let started = Local
        .with_ymd_and_hms(year, 5, 4, 12, 0, 0)
        .unwrap()
        .timestamp() as u64;
    for (path, seconds) in [(server, 121.), (local.path.clone(), 41.)] {
        library.history.push(History {
            path,
            started,
            seconds,
            continuation: false,
        });
    }
    library.tracks.push(local);
    for (size, resumed) in [
        (vec2(658., 364.), false),
        (vec2(1024., 560.), false),
        (vec2(658., 364.), true),
    ] {
        // The same amounts of listening time must stay visible even if the
        // selected year only contains continuations with zero new starts.
        for item in &mut library.history {
            item.continuation = resumed;
        }
        let area = Rect::from_min_size(Pos2::ZERO, size);
        let output = ctx.run(
            RawInput {
                screen_rect: Some(area),
                ..Default::default()
            },
            |ctx| {
                CentralPanel::default().frame(Frame::NONE).show(ctx, |ui| {
                    assert!(show(ui, area, &library, &mut year).is_none());
                });
            },
        );
        let mut labels = Vec::new();
        for shape in output.shapes {
            if let Shape::Text(t) = shape.shape {
                let label = t.galley.text();
                assert!(!label.contains(digest) && !label.contains("private"));
                let bounds = t.visual_bounding_rect();
                assert!(
                    area.expand(3.).contains_rect(bounds),
                    "{label} at {bounds:?}"
                );
                labels.push(label.to_owned());
            }
        }
        for expected in [
            "本地文件 · 全年",
            "个人服务器 · 全年",
            "星河",
            "个人服务器 · 山谷",
            "远山",
            if resumed { "0 次" } else { "2 次" },
            "3 分钟",
        ] {
            assert!(labels.iter().any(|s| s == expected), "{labels:?}");
        }
    }
}
