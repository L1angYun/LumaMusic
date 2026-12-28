//! Two playback observations calibrate a line-timed LRC draft. The source stays
//! immutable while the picker is open, so even repeated previews are lossless.
use super::*;
use std::ops::Range;

pub(super) enum Action {
    Listen(f32),
    Mark(usize, usize),
    Clear,
    Back,
    Apply,
}

struct Cue {
    raw: i64,
    stamp: Range<usize>,
    body: Range<usize>,
}

#[derive(Clone, Copy)]
struct Point {
    row: usize,
    audio: i64,
}

struct Preview {
    text: String,
    audio: Vec<i64>,
    scale: f64,
    clipped: bool,
}

pub(super) struct Alignment {
    // Keep file order for rewriting, chronological order for auditioning.
    cues: Vec<Cue>,
    rows: Vec<usize>,
    offset: i64,
    delay: i64,
    points: [Option<Point>; 2],
    preview: Option<Preview>,
    reset_scroll: bool,
}

fn time(ms: i64) -> String {
    format!("{:02}:{:02}.{:03}", ms / 60_000, ms / 1000 % 60, ms % 1000)
}

fn word_timed(body: &str) -> bool {
    body.match_indices(['<', '[']).any(|(i, mark)| {
        let tail = &body[i + 1..];
        let close = if mark == "<" { b'>' } else { b']' };
        tail.bytes()
            .take(24)
            .position(|b| b == close)
            .is_some_and(|end| library::timestamp(&tail[..end]).is_some())
    })
}

impl Alignment {
    pub(super) fn new(source: &str, delay: i32) -> Result<Self, String> {
        if source.len() > MAX_BYTES {
            return Err("歌词超过 2 MB，无法校准".into());
        }
        let offset = i64::from(lrc_offset(source)?);
        let mut cues = Vec::new();
        let mut rows = Vec::new();
        let mut start = 0;
        for line in source.split_inclusive(['\r', '\n']) {
            if line.trim_end_matches(['\r', '\n']).len() > 65_536 {
                return Err("歌词单行过长，请先拆分".into());
            }
            let end = start + line.trim_end().len();
            let mut body = source[start..end]
                .trim_start_matches('\u{feff}')
                .trim_start();
            start += line.len();
            let first = cues.len();
            while let Some((token, rest)) = body.strip_prefix('[').and_then(|s| s.split_once(']')) {
                if let Some(raw) = library::timestamp(token) {
                    if cues.len() - first >= 32 {
                        return Err("单行时间戳超过 32 个，请先拆分这一行".into());
                    }
                    cues.push(Cue {
                        raw,
                        stamp: end - body.len()..end - rest.len(),
                        body: end..end,
                    });
                } else if token.contains(':')
                    && token.trim_start().starts_with(|c: char| c.is_ascii_digit())
                {
                    return Err("有时间戳格式错误，请先检查歌词原文".into());
                } else if first != cues.len() || !token.contains(':') {
                    break;
                }
                body = rest.trim_start();
            }
            if body.is_empty() {
                continue;
            }
            if first == cues.len() {
                return Err("两点校准需要逐行 LRC，请先为每句歌词打轴".into());
            }
            if word_timed(body) {
                return Err("逐字 LRC 请调整整首歌的时间，以保留逐字同步".into());
            }
            for cue in &mut cues[first..] {
                cue.body = end - body.len()..end;
            }
            rows.extend(first..cues.len());
        }
        rows.sort_by_key(|&i| cues[i].raw);
        if rows.len() < 2 || cues[rows[0]].raw == cues[*rows.last().unwrap()].raw {
            return Err("至少需要两句时间不同的逐行 LRC 歌词".into());
        }
        Ok(Self {
            cues,
            rows,
            offset,
            delay: i64::from(delay),
            points: [None; 2],
            preview: None,
            reset_scroll: true,
        })
    }

    fn audio(&self, raw: i64) -> i64 {
        ((raw - self.offset).max(0) + self.delay).max(0)
    }

    fn original(&self, row: usize) -> i64 {
        self.audio(self.cues[self.rows[row]].raw)
    }

    pub(super) fn clear(&mut self) {
        self.points = [None; 2];
        self.preview = None;
    }

    pub(super) fn into_preview(self) -> Option<String> {
        self.preview.map(|p| p.text)
    }

    pub(super) fn mark(
        &mut self,
        source: &str,
        which: usize,
        row: usize,
        position: f32,
    ) -> Result<(), String> {
        self.preview = None;
        self.points[which] = None;
        if !position.is_finite() || position < 0. {
            return Err("当前播放时间无效，请重新定位".into());
        }
        let audio = (f64::from(position) * 1000.).round() as i64;
        if audio.abs_diff(self.original(row)) > LIMIT_MS as u64 {
            return Err("标记偏移超过 30 秒，请检查选中的歌词".into());
        }
        if audio < self.delay || audio - self.delay + self.offset < 0 {
            return Err("当前时间早于可用起点，请检查歌词延时和 offset".into());
        }
        self.points[which] = Some(Point { row, audio });
        if let [Some(a), Some(b)] = self.points {
            self.preview = Some(self.fit(source, a, b)?);
        }
        Ok(())
    }

    fn fit(&self, source: &str, a: Point, b: Point) -> Result<Preview, String> {
        let raw = |p: Point| self.cues[self.rows[p.row]].raw;
        let (a, b) = if raw(a) <= raw(b) { (a, b) } else { (b, a) };
        let span = raw(b) - raw(a);
        if span < 1000 {
            return Err("请选两句相隔至少 1 秒的歌词，间隔越远越准".into());
        }
        let scale = (b.audio - a.audio) as f64 / span as f64;
        if !(0.80..=1.20).contains(&scale) {
            return Err("顺序不符或间隔变化超过 20%，请重新标记".into());
        }
        // Invert the player's offset and per-song delay exactly once. Work
        // from raw stamps to preserve precision even for repeated choruses.
        let target = a.audio - self.delay + self.offset;
        let span = i128::from(span);
        let mut text = String::with_capacity(source.len());
        let mut audio = Vec::with_capacity(self.cues.len());
        let mut clipped = false;
        let mut written = 0;
        for cue in &self.cues {
            // Round once to the closest millisecond, also before the first point.
            let delta = i128::from(cue.raw - raw(a)) * i128::from(b.audio - a.audio);
            let mapped = target + (delta + span / 2).div_euclid(span) as i64;
            if mapped.abs_diff(cue.raw) > LIMIT_MS as u64 {
                return Err("远端偏移超过 30 秒，请用相隔更远的两句重试".into());
            }
            let corrected = mapped.max(0);
            let heard = self.audio(corrected);
            clipped |= !cue.body.is_empty()
                && (mapped < 0 || mapped < self.offset || mapped - self.offset + self.delay < 0);
            audio.push(heard);
            if corrected != cue.raw {
                if corrected / 60_000 > 999_999 {
                    return Err("校准后的时间超出 LRC 范围".into());
                }
                text.push_str(&source[written..cue.stamp.start]);
                text.push_str(&format!("[{}]", time(corrected)));
                written = cue.stamp.end;
            }
        }
        if written == 0 {
            return Err("两点已经对齐，无需校准".into());
        }
        text.push_str(&source[written..]);
        if text.len() > MAX_BYTES {
            return Err("校准后将超过 2 MB，原文已保留".into());
        }
        if self
            .rows
            .windows(2)
            .any(|w| self.cues[w[0]].raw != self.cues[w[1]].raw && audio[w[0]] >= audio[w[1]])
        {
            return Err("校准会使不同的歌词重合，请重新标记".into());
        }
        Ok(Preview {
            text,
            audio,
            scale,
            clipped,
        })
    }

    fn audible_time(&self, cue: usize) -> i64 {
        self.preview
            .as_ref()
            .map_or_else(|| self.audio(self.cues[cue].raw), |p| p.audio[cue])
    }

    fn at(&self, row: usize) -> i64 {
        self.audible_time(self.rows[row])
    }

    pub(super) fn show(
        &mut self,
        ui: &mut Ui,
        r: Rect,
        source: &str,
        position: Option<f32>,
        error: Option<&str>,
    ) -> Option<Action> {
        let mut action = None;
        let x = r.left();
        let top = r.top() + 122.;
        let anchors = r.bottom() - 78.;
        let list = Rect::from_min_max(pos2(x, top + 18.), pos2(r.right(), anchors - 27.));
        let step = if r.width() < 600. { 88. } else { 100. };
        let first = x + 14.;
        let after = first + step;
        let lyric = after + step;
        label(ui, first, top, "原播放时间", 13., 0, DIM, step);
        label(ui, after, top, "校准后", 13., 0, DIM, step);
        label(ui, lyric, top, "歌词", 13., 0, DIM, 80.);
        label(ui, r.right() - 95., top, "标记时间", 13., 0, DIM, 86.);
        ui.painter().rect(
            list,
            12,
            BASE,
            Stroke::new(1_f32, pale(24)),
            StrokeKind::Inside,
        );
        let inner = list.shrink(5.);
        let mut child = ui.new_child(
            UiBuilder::new()
                .max_rect(inner)
                .layout(Layout::top_down(Align::Min)),
        );
        child.set_clip_rect(ui.clip_rect().intersect(inner));
        child.spacing_mut().item_spacing.y = 0.;
        let mut scroll = ScrollArea::vertical()
            .id_salt("lyric-alignment-list")
            .max_height(inner.height())
            .auto_shrink([false, false]);
        let current_row = position.and_then(|t| {
            let ms = (f64::from(t) * 1000.).round() as i64;
            self.rows
                .partition_point(|&cue| self.audible_time(cue) <= ms)
                .checked_sub(1)
        });
        let current = current_row.map(|row| self.at(row));
        let locate = position.is_some()
            && pill(
                ui,
                rect(r.right() - 94., r.top() - 3., 94., 32.),
                None,
                "定位当前",
                false,
            );
        if std::mem::take(&mut self.reset_scroll) || locate {
            let center = (current_row.unwrap_or(0) as f32 + 0.5) * 40.;
            scroll = scroll.vertical_scroll_offset((center - inner.height() / 2.).max(0.));
        }
        scroll.show_rows(&mut child, 40., self.rows.len(), |ui, range| {
            for row in range {
                let (_, slot) = ui.allocate_space(vec2(ui.available_width(), 40.));
                if !ui.is_rect_visible(slot) {
                    continue;
                }
                let y = slot.center().y;
                let buttons = r.right() - 108.;
                let listen = rect(
                    slot.left(),
                    slot.top() + 1.,
                    buttons - slot.left() - 5.,
                    38.,
                );
                let response = hit(ui, listen, ("lyric-listen", row));
                let playing = current == Some(self.at(row));
                if playing || response.hovered() || response.has_focus() {
                    ui.painter().rect_filled(
                        listen,
                        8,
                        if playing {
                            ACC.gamma_multiply(0.13)
                        } else {
                            pale(16)
                        },
                    );
                }
                let body = &source[self.cues[self.rows[row]].body.clone()];
                if response
                    .on_hover_ui(|ui| {
                        ui.set_max_width(360.);
                        ui.label(body.chars().take(200).collect::<String>());
                        ui.weak("从这句前 2 秒试听");
                    })
                    .clicked()
                {
                    action = Some(Action::Listen((self.at(row) - 2000).max(0) as f32 / 1000.));
                }
                label(
                    ui,
                    first,
                    y,
                    time(self.original(row)),
                    13.,
                    0,
                    DIM,
                    step - 4.,
                );
                if self.preview.is_some() {
                    label(ui, after, y, time(self.at(row)), 13., 1, ACC, step - 4.);
                } else {
                    label(ui, after, y, "—", 13., 0, QUIET, step - 4.);
                }
                label(
                    ui,
                    lyric,
                    y,
                    body,
                    15.,
                    1,
                    if playing { ACC } else { FG },
                    listen.right() - lyric - 6.,
                );
                for (which, name) in ["A", "B"].iter().enumerate() {
                    let button = rect(buttons + which as f32 * 48., y - 15., 40., 30.);
                    let chosen = self.points[which].is_some_and(|p| p.row == row);
                    let mark = hit(ui, button, ("lyric-anchor", row, which));
                    let bg = if chosen {
                        ACC
                    } else if mark.hovered() || mark.has_focus() {
                        pale(43)
                    } else {
                        pale(20)
                    };
                    ui.painter().rect_filled(button, 15, bg);
                    txt(
                        ui,
                        button.center(),
                        Align2::CENTER_CENTER,
                        name,
                        14.,
                        1,
                        if chosen { BASE } else { FG },
                        32.,
                    );
                    if mark
                        .on_hover_text(format!("将这句的开始时间标记为当前播放时间（{name}）"))
                        .clicked()
                    {
                        action = Some(Action::Mark(which, row));
                    }
                }
            }
        });
        let width = (r.width() - 42.) / 2.;
        for (i, name) in ["A", "B"].iter().enumerate() {
            let left = x + i as f32 * width;
            label(ui, left, anchors, name, 15., 2, ACC, 20.);
            let value = self.points[i].map_or_else(
                || {
                    if i == 0 {
                        "选靠前的一句"
                    } else {
                        "选靠后的一句"
                    }
                    .to_owned()
                },
                |p| format!("{}  →  {}", time(self.original(p.row)), time(p.audio)),
            );
            label(ui, left + 24., anchors, value, 14., 0, FG, width - 28.);
        }
        if icon(
            ui,
            r.right() - 16.,
            anchors,
            18.,
            S::Reset,
            DIM,
            "清除两个标记",
        ) {
            action = Some(Action::Clear);
        }
        let footer = r.bottom() - 19.;
        let apply = rect(r.right() - 116., footer - 19., 116., 38.);
        let back = rect(apply.left() - 114., footer - 19., 104., 38.);
        let hint = match (error, &self.preview) {
            (Some(msg), _) => msg.to_owned(),
            (_, Some(p)) => format!(
                "预览中 · 间隔 {:+.2}% · {}",
                (p.scale - 1.) * 100.,
                if p.clipped {
                    "首句移至起点"
                } else {
                    "应用后可撤销"
                },
            ),
            _ => "空格播放或暂停，重复点 A、B 可重标".into(),
        };
        let hint_box = rect(x, footer - 17., r.width() - 242., 34.);
        label(
            ui,
            x,
            footer,
            &hint,
            13.,
            0,
            if error.is_some() { HEART } else { DIM },
            hint_box.width(),
        );
        ui.interact(hint_box, Id::new("lyric-alignment-status"), Sense::hover())
            .on_hover_text(hint);
        if pill(ui, back, None, "返回编辑", false) {
            action = Some(Action::Back);
        }
        if self.preview.is_some() {
            if pill(ui, apply, None, "应用到草稿", true) {
                action = Some(Action::Apply);
            }
        } else {
            ui.painter().rect_filled(apply, 19, pale(12));
            txt(
                ui,
                apply.center(),
                Align2::CENTER_CENTER,
                "应用到草稿",
                14.,
                1,
                QUIET,
                100.,
            );
        }
        action
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preview_preserves_metadata_choruses_translations_and_both_offsets() {
        let source = "\u{feff}[ti:测试]\r\n [00:10] [01:50] 甲🌱 \r\n[01:00:00]乙\r\n[01:00,0]译\r\n[offset:+200]\r\n";
        let mut alignment = Alignment::new(source, 500).unwrap();
        assert_eq!(alignment.rows.len(), 4);
        assert_eq!(alignment.original(0), 10_300);
        alignment.mark(source, 0, 0, 10.8).unwrap();
        assert!(alignment.preview.is_none());
        alignment.mark(source, 1, 3, 112.8).unwrap();
        assert_eq!(alignment.at(1), 61_800);
        let text = alignment.into_preview().unwrap();
        assert_eq!(
            text,
            "\u{feff}[ti:测试]\r\n [00:10.500] [01:52.500] 甲🌱 \r\n[01:01.500]乙\r\n[01:01.500]译\r\n[offset:+200]\r\n"
        );
        let parsed = library::parse_lrc(&text);
        assert_eq!(parsed.len(), 3);
        assert_eq!(parsed[1].text, "乙 / 译");
        assert_eq!(lyric_clock::audio(parsed[0].time, 500), 10.8);
        assert_eq!(lyric_clock::audio(parsed[2].time, 500), 112.8);
    }

    #[test]
    fn repeated_measurements_never_compound_an_earlier_preview() {
        let source = "[offset:-300]\r[00:10]甲\r[00:20]乙\r[00:30]丙";
        let mut a = Alignment::new(source, -100).unwrap();
        a.mark(source, 1, 2, 31.2).unwrap();
        a.mark(source, 0, 0, 11.2).unwrap();
        assert_eq!(a.at(1), 21_200);
        a.mark(source, 0, 0, 10.2).unwrap();
        assert_eq!(a.at(1), 20_700);
        assert_eq!(
            a.preview.as_ref().unwrap().text,
            "[offset:-300]\r[00:10]甲\r[00:20.500]乙\r[00:31.000]丙"
        );
        a.clear();
        assert_eq!(a.at(1), 20_200);
        assert!(a.into_preview().is_none());
    }

    #[test]
    fn rejects_unsupported_and_partially_timed_documents() {
        for source in [
            "<tt><body/></tt>",
            "[1200,300]甲(1200,300)",
            "[00:01]<00:01.1>甲<00:01.9>乙\n[00:03]丙",
            "[00:01]甲[00:02]乙\n[00:03]丙",
            "[00:01]甲\n乙\n[00:03]丙",
            "[00:01]甲\n[00:99]乙\n[00:03]丙",
            "[00:01]甲\n[00:01]译",
            "[ti:标题]\n[00:01]\n[00:02]丙",
            "",
        ] {
            assert!(Alignment::new(source, 0).is_err(), "{source}");
        }
    }

    #[test]
    fn marking_in_reverse_order_preserves_millisecond_rounding() {
        let source = "[00:10]甲\n[00:10.005]乙\n[00:20]丙";
        let mut a = Alignment::new(source, 0).unwrap();
        a.mark(source, 0, 0, 11.).unwrap();
        a.mark(source, 1, 2, 20.).unwrap();
        let mut b = Alignment::new(source, 0).unwrap();
        b.mark(source, 0, 2, 20.).unwrap();
        b.mark(source, 1, 0, 11.).unwrap();
        assert_eq!(a.at(1), 11_005);
        assert_eq!(a.into_preview(), b.into_preview());
    }

    #[test]
    fn invalid_or_extreme_measurements_cancel_the_previous_preview() {
        let source = "[00:10]甲\n[00:20]乙\n[10:00]丙";
        let mut a = Alignment::new(source, 0).unwrap();
        a.mark(source, 0, 0, 11.).unwrap();
        for (row, position) in [
            (0, 11.1), // same line
            (1, 11.),  // zero playback interval
            (1, 10.),  // reversed interval
            (1, 25.),  // unreasonable slope
            (1, 22.),  // 10% slope moves the final cue by a minute
            (1, 80.),  // excessive shift
            (1, f32::NAN),
            (1, f32::INFINITY),
            (1, -1.),
        ] {
            a.mark(source, 1, 1, 21.).unwrap();
            assert!(a.preview.is_some());
            assert!(a.mark(source, 1, row, position).is_err());
            assert!(a.preview.is_none());
        }
    }

    #[test]
    fn accepts_zero_but_never_collapses_distinct_lines_at_the_start() {
        let source = "[00:00]甲\n[00:10]乙\n[00:20]丙";
        let mut a = Alignment::new(source, 0).unwrap();
        a.mark(source, 0, 0, 0.).unwrap();
        a.mark(source, 1, 2, 19.).unwrap();
        assert_eq!(a.at(1), 9_500);
        a.mark(source, 0, 1, 9.).unwrap();
        assert!(a.preview.unwrap().clipped);
        let mut delayed = Alignment::new(source, 500).unwrap();
        assert!(delayed.mark(source, 0, 0, 0.).is_err());
        let mut collision = Alignment::new(source, 0).unwrap();
        collision.mark(source, 0, 1, 0.).unwrap();
        assert!(collision.mark(source, 1, 2, 10.).is_err());
    }
}
