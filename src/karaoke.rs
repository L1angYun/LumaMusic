//! Native lyric layout, clock-driven highlighting and manual browsing.
use std::{
    cell::RefCell,
    sync::{Arc, Weak},
    time::Duration,
};

use egui::{
    Color32, CursorIcon, FontFamily, FontId, Galley, Painter, Pos2, Rect, Sense, Ui, pos2,
    text::{LayoutJob, TextFormat},
    vec2,
};

use crate::library::Line;

/// One calibration snapshot for painting lyrics and seeking in the same frame.
/// Keep the song and output bounds independent. Their sum can exceed the
/// per-song limit, and a negative song correction can cancel a slow output.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct LyricTiming(i32);

impl LyricTiming {
    pub(crate) fn new(song_ms: i32, device_seconds: f32) -> Self {
        let device_ms = if device_seconds.is_finite() {
            (device_seconds.clamp(-2., 2.) * 1000.).round() as i32
        } else {
            0
        };
        Self(song_ms.clamp(-30_000, 30_000) + device_ms)
    }

    // Work at the same millisecond resolution as the parsed cue timestamps.
    // Round once, before the shift, so a seek lands on the cue boundary.
    fn shift(seconds: f32, ms: i32) -> f32 {
        (((f64::from(seconds) * 1000.).round() + f64::from(ms)) / 1000.) as f32
    }

    pub(crate) fn display(self, position: f32) -> f32 {
        // A negative display clock keeps a zero-time lyric dark during latency.
        Self::shift(position, -self.0)
    }

    pub(crate) fn audio(self, cue: f32) -> f32 {
        // Only clamp after applying both offsets. The player caps at duration.
        Self::shift(cue, self.0).max(0.)
    }
}

#[derive(Default)]
pub struct Karaoke {
    // The top of this line is 'offset' points below the reading position.
    anchor: Option<usize>,
    offset: f32,
    velocity: f32,
    trail: f32,
    browsing_until: f64,
    previous_time: f32,
    was_playing: bool,
    pressed_time: Option<f32>,
    pointer_activity: Option<f64>,
    fling: f32,
    timing: LyricTiming,
    // The slice lives in App until a lyric file is replaced. Never carry a
    // pending click or an old scroll anchor across that boundary.
    source: Option<(usize, usize)>,
    // Latest explicit end among the rows preceding the current group.
    covered: usize,
    held_until: f32,
    // Shaped rows outlive a frame: epaint flushes its galley cache after
    // every frame, so a long verse would re-run the balanced two-row search
    // for every visible line over and over. UVs belong to the atlas they
    // were shaped against, so a replaced atlas drops the whole cache.
    shaped: Vec<(usize, Arc<Galley>)>,
    shaped_atlas: Option<Weak<egui::epaint::mutex::Mutex<egui::epaint::TextureAtlas>>>,
    shaped_geometry: (u32, u32),
}

const SHAPED_ROWS: usize = 96;

impl Karaoke {
    /// Scrubbing, including a short scrub inside the current verse, always
    /// leaves manual browsing and re-anchors to the audio clock.
    pub fn follow_position(&mut self) {
        self.anchor = None;
        self.velocity = 0.0;
        self.trail = 0.;
        self.offset = 0.0;
        self.browsing_until = 0.0;
        self.pressed_time = None;
        self.fling = 0.;
    }

    pub(crate) fn set_timing(&mut self, timing: LyricTiming) {
        if timing != self.timing {
            // Even a 50 ms output change can move a syllable under a held
            // pointer. Discard the old click and follow the new clock at once.
            self.follow_position();
            self.timing = timing;
        }
    }

    pub(crate) fn cue(&mut self, lines: &[Line], position: f32) -> Cue {
        let source = (lines.as_ptr() as usize, lines.len());
        if self.source != Some(source) {
            *self = Self {
                source: Some(source),
                timing: self.timing,
                ..Default::default()
            };
        }
        let mut cue = active_group(lines, position);
        if self.covered > cue.first {
            self.covered = 0;
            self.held_until = 0.0;
        }
        // Earlier vocals can extend across several short responses. Scan each
        // finished group once during playback, not on every frame of a rest.
        for line in &lines[self.covered..cue.first] {
            if let Some(end) = explicit_phrase_end(line) {
                self.held_until = self.held_until.max(end);
            }
        }
        self.covered = cue.first;
        if let Some(wait) = &mut cue.wait
            && cue.end > 0
        {
            wait.start = wait.start.max(self.held_until);
            if wait.start > position || wait.end - wait.start < 4.0 {
                cue.wait = None;
            } else {
                cue.first = cue.end;
            }
        }
        cue
    }

    pub fn show(
        &mut self,
        ui: &mut Ui,
        rect: Rect,
        lines: &[Line],
        position: f32,
        playing: bool,
        reduced: bool,
    ) -> Option<f32> {
        let (now, dt, focused, minimized) = ui.input(|i| {
            (
                i.time,
                // Timed frames may arrive at 30, 60, or 120 Hz. stable_dt is
                // the fixed prediction after a delayed egui repaint.
                i.unstable_dt.clamp(0., 0.065),
                i.focused,
                i.viewport().minimized == Some(true),
            )
        });
        if lines.is_empty() {
            *self = Self::default();
            return None;
        }
        if minimized || rect.width() < 40.0 || rect.height() < 40.0 || !ui.is_rect_visible(rect) {
            self.pressed_time = None;
            self.velocity = 0.0;
            self.trail = 0.;
            self.fling = 0.;
            self.pointer_activity = None;
            return None;
        }
        let reduced = reduced || !focused;
        let timed = lines[0].time >= 0.0;
        let cue = self.cue(lines, position);
        let active = cue.first;
        let focus_start = cue
            .wait
            .map_or_else(|| lines[active].time, |wait| wait.start);
        let painter = ui.painter().with_clip_rect(rect);
        let size = (rect.width() / 14.45)
            .min(rect.height() / 12.)
            .clamp(20.0, 52.0)
            .round();
        let gap = size * if timed { 0.93 } else { 0.68 };
        let focus = rect.top()
            + if timed {
                rect.height() * 0.43 - size * 0.61
            } else {
                size * 0.9
            };
        let width = rect.width() - size * 0.72;
        let response = ui.interact(rect, ui.id().with("karaoke"), Sense::click_and_drag());
        let elapsed = position - self.previous_time;
        let jump = !(-0.025..=0.8).contains(&elapsed) || (!playing && elapsed.abs() > 0.025);
        if timed && (jump || (playing && !self.was_playing && self.browsing_until > 0.0)) {
            self.follow_position();
        }
        self.was_playing = playing;
        self.previous_time = position;
        let mut anchor = self.anchor.unwrap_or(active).min(lines.len() - 1);
        let wheel = if response.hovered() {
            ui.input_mut(|i| std::mem::take(&mut i.smooth_scroll_delta.y))
        } else {
            0.0
        };
        // The wheel already has platform smoothing. Give direct drags a short
        // release only, cancelled by a new press, a seek, or reduced motion.
        let (pressed, moved, release_speed) = ui.input(|i| {
            (
                i.pointer.primary_pressed(),
                i.pointer.delta().length_sq() > 0.25,
                i.pointer.velocity().y,
            )
        });
        if reduced || pressed || wheel != 0. || response.dragged() {
            self.fling = 0.;
        } else if response.drag_stopped() {
            self.fling = release_speed.clamp(-3. * rect.height(), 3. * rect.height());
        }
        let coast = if self.fling.abs() > 12. {
            let decay = (-17. * dt).exp();
            let delta = self.fling * (1. - decay) / 17.;
            self.fling *= decay;
            ui.ctx().request_repaint();
            delta
        } else {
            self.fling = 0.;
            0.
        };
        let shift = wheel + response.drag_delta().y + coast;
        if shift != 0.0 || response.dragged() {
            self.offset += shift.clamp(-rect.height(), rect.height());
            self.velocity = 0.0;
            self.trail = 0.;
            self.browsing_until = now + 4.0;
        }
        // While paused the user can read a different passage without a timer
        // pulling it back under the pointer. Playback or a seek restores focus.
        let browsing =
            !timed || (self.browsing_until > 0.0 && (!playing || now < self.browsing_until));
        let wait = cue.wait.filter(|_| !browsing);
        let slot = wait.map_or(0.0, |w| w.visibility(position, reduced) * size * 0.56);
        let extra_gap = |i: usize| if i + 1 == active { slot } else { 0.0 };
        // Scrolling and drawing revisit the same few lines. Keep their shaped
        // rows for the whole lyric, not just this frame: `layout_line` runs
        // `layout_job` (and the balanced two-row search) for every visible
        // row on every frame otherwise. The atlas is rebuilt when nearly full
        // or when the DPI/fonts change, and its UVs move with it: drop the
        // cache as soon as the atlas object is replaced.
        let atlas = ui.fonts(|fonts| fonts.texture_atlas());
        let geometry = (size.to_bits(), width.to_bits());
        let same_atlas = self
            .shaped_atlas
            .as_ref()
            .is_some_and(|stored| std::ptr::eq(stored.as_ptr(), Arc::as_ptr(&atlas)));
        if !same_atlas || self.shaped_geometry != geometry {
            self.shaped.clear();
            self.shaped_atlas = Some(Arc::downgrade(&atlas));
            self.shaped_geometry = geometry;
        }
        let shaped = RefCell::new(std::mem::take(&mut self.shaped));
        let layout = |index: usize| {
            let mut shaped = shaped.borrow_mut();
            if let Some((_, galley)) = shaped.iter().find(|(i, _)| *i == index) {
                return galley.clone();
            }
            let galley = layout_line(&painter, &lines[index], size, width);
            if shaped.len() >= SHAPED_ROWS {
                shaped.remove(0);
            }
            shaped.push((index, galley.clone()));
            galley
        };
        let pitch = |index| layout(index).size().y + gap;
        if browsing {
            // Re-base on the next visible line instead of accumulating a
            // potentially large absolute offset for the whole song.
            if !timed {
                // Plain text stops with the last line above the fade, keeping
                // the screen full even for a short text or one long verse.
                let mut bottom = focus + self.offset;
                for index in anchor..lines.len() {
                    bottom += pitch(index);
                    if bottom >= rect.bottom() {
                        break;
                    }
                }
                self.offset += (rect.bottom() - bottom - 0.3 * size).max(0.0);
            }
            while self.offset > 0.0 && anchor > 0 {
                anchor -= 1;
                self.offset -= pitch(anchor);
            }
            while anchor + 1 < lines.len() && self.offset <= -pitch(anchor) {
                self.offset += pitch(anchor);
                anchor += 1;
            }
            if anchor == 0 && self.offset > 0. {
                self.offset = 0.;
                self.fling = 0.;
            }
            if timed && anchor == lines.len() - 1 {
                let overflow = focus + pitch(anchor) - rect.bottom();
                if self.offset < -overflow.max(0.) {
                    self.offset = -overflow.max(0.);
                    self.fling = 0.;
                }
            }
            if timed && playing && focused {
                ui.ctx()
                    .request_repaint_after(Duration::from_secs_f64(self.browsing_until - now));
            }
        } else {
            self.browsing_until = 0.0;
            // Center the upcoming paragraph during a rest. Only the dots
            // disappear at the onset, without a second vertical correction.
            let group_end = if cue.end > active {
                cue.end
            } else {
                active + lines[active..].partition_point(|l| l.time <= lines[active].time)
            };
            let target = {
                let first = layout(active);
                let mut height = first.size().y;
                // Some formats keep simultaneous vocal lines in separate
                // entries. Center them together and share the next boundary.
                for i in active + 1..group_end {
                    if height >= rect.height() {
                        break;
                    }
                    height += pitch(i);
                }
                let progress = if cue.end > active && height > rect.height() * 0.73 {
                    let line = &lines[active];
                    let fraction = reading_progress(line, position, cue.until);
                    layout_progress(&first, height, fraction, !line.words.is_empty(), reduced)
                } else {
                    0.0
                };
                let first_height = first.rows.first().map_or(size * 1.22, |row| row.height());
                reading_offset(rect, focus, first_height, height, progress)
            };
            if anchor != active {
                if anchor.abs_diff(active) <= 4 {
                    let distance: f32 = (anchor.min(active)..anchor.max(active)).map(pitch).sum();
                    self.offset += if active > anchor { distance } else { -distance };
                } else {
                    // Skip the intervening verses when seeking across the track.
                    self.offset = if active > anchor { size } else { -size };
                    self.velocity = 0.0;
                    self.trail = 0.;
                }
                anchor = active;
            }
            let error = self.offset - target;
            if reduced
                || !playing
                || self.anchor.is_none()
                || error.abs() > rect.height()
                || (error.abs() < 0.08 && self.velocity.abs() < 1.0)
            {
                self.offset = target;
                self.velocity = 0.0;
                self.trail = 0.;
            } else {
                let (next, velocity, trail) =
                    spring_step(error, self.velocity, self.trail, dt, gap);
                self.offset = target + next;
                self.velocity = velocity;
                self.trail = trail;
            }
        }
        self.anchor = Some(anchor);
        let mut first = anchor;
        let mut top = focus + self.offset;
        if let Some(wait) = wait {
            draw_wait(
                &painter,
                pos2(rect.left() + size * 0.36, top - (gap + slot) * 0.5),
                size,
                wait,
                position,
                reduced,
            );
        }
        while first > 0 && top > rect.top() - gap {
            first -= 1;
            top -= pitch(first) + extra_gap(first);
        }
        // Interpolate between the *measured centers* bracketing the reading
        // line. A short lyric followed by a bilingual paragraph still
        // travels exactly one step through the depth curve.
        let depth = if timed && !browsing {
            reading_index(first, lines.len(), top, focus + size * 0.61, |i| {
                (layout(i).size().y, gap + extra_gap(i))
            })
        } else {
            anchor as f32
        };
        let pointer = response
            .interact_pointer_pos()
            .or_else(|| response.hover_pos());
        let pointing = timed && response.hovered() && !response.dragged() && shift == 0.;
        if !pointing || !focused {
            self.pointer_activity = None;
        } else if moved || pressed {
            self.pointer_activity = Some(now);
        }
        // A pointer left over the lyrics should not keep highlighting
        // unrelated rows as they pass beneath it. Hit testing stays live.
        let feedback = if pointing && response.is_pointer_button_down_on() {
            1.
        } else {
            self.pointer_activity.map_or(0., |at| {
                let left = at + 0.92 - now;
                if left > 0.16 || (left > 0. && reduced) {
                    ui.ctx()
                        .request_repaint_after(Duration::from_secs_f64(if reduced {
                            left
                        } else {
                            left - 0.16
                        }));
                    1.
                } else if left > 0. {
                    ui.ctx().request_repaint();
                    smooth(left as f32 / 0.16)
                } else {
                    0.
                }
            })
        };
        let mut pointed_time = None;
        for (index, line) in lines.iter().enumerate().skip(first) {
            if top > rect.bottom() + gap {
                break;
            }
            let galley = layout(index);
            let height = galley.size().y;
            let distance = index as f32 - depth;
            // The lower rows follow a few milliseconds after the upper ones.
            let lag = self.trail * (distance * 0.72).tanh();
            let y = top + lag;
            top += height + gap + extra_gap(index);
            if y + height < rect.top() {
                continue;
            }
            let origin = pos2(rect.left() + size * 0.36, y);
            let hit = Rect::from_min_size(
                pos2(rect.left(), y - gap * 0.26),
                vec2(rect.width(), height + gap * 0.52),
            )
            .intersect(rect);
            let hover = timed
                && (response.hovered() || response.clicked())
                && pointer.is_some_and(|p| hit.contains(p));
            let intent = if hover { feedback } else { 0. };
            if hover {
                ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
                pointed_time = Some(line.time);
            }
            if intent > 0. {
                let bounds = Rect::from_min_size(origin, galley.size())
                    .expand2(vec2(size * 0.30, gap * 0.18))
                    .intersect(hit);
                let strength = if response.is_pointer_button_down_on() {
                    24.
                } else {
                    12.
                };
                painter.rect_filled(
                    bounds,
                    size * 0.32,
                    Color32::from_white_alpha((strength * intent) as u8),
                );
            }

            let selected = cue.selected(index, line, position);
            let focus_amount = if browsing || reduced || !playing || jump {
                f32::from(selected)
            } else if selected {
                entering_focus(position - line.time, !line.words.is_empty())
            } else if index < active {
                let end = explicit_phrase_end(line).map_or(focus_start, |t| t.max(focus_start));
                leaving_focus(position - end, distance)
            } else {
                0.
            };
            let mut alpha = if !timed {
                0.89
            } else if browsing {
                0.72
            } else {
                0.61 - 0.23 * smooth((distance.abs() - 0.8) / 2.3)
            };
            alpha += (1.0 - alpha) * focus_amount;
            alpha += (0.90 - alpha).max(0.) * intent;
            let blur = if browsing || selected || reduced {
                0.0
            } else {
                (1. - intent) * (size * 0.067).min(2.7) * smooth((distance.abs() - 0.62) / 1.92)
            };
            let cursor = if selected && !line.words.is_empty() {
                Some(sweep_at(line, position, cue.until))
            } else {
                None
            };
            let fade = if timed {
                rect.height() * 0.135
            } else {
                size * 0.87
            };
            draw_line(
                &painter,
                origin,
                galley,
                LineStyle {
                    alpha,
                    blur,
                    cursor,
                    reduced,
                    playing,
                    fade,
                },
            );
        }
        // Latch on press so a moving line cannot turn a click into a seek to
        // its neighbour. A drag, discarded press, or replaced file cancels it.
        self.shaped = shaped.into_inner();
        if pressed {
            self.pressed_time = pointed_time;
        }
        if response.dragged() || shift != 0.0 || !focused {
            self.pressed_time = None;
        }
        if response.clicked() && pointer.is_some_and(|p| rect.contains(p)) {
            let seek = self.pressed_time.take();
            if seek.is_some() {
                self.follow_position();
                ui.ctx().request_repaint();
            }
            return seek;
        }
        if !response.is_pointer_button_down_on() {
            self.pressed_time = None;
        }
        // App::tick schedules both the word sweep and the spring while playing.
        None
    }
}

fn reading_index(
    first: usize,
    count: usize,
    top: f32,
    focus: f32,
    row: impl Fn(usize) -> (f32, f32),
) -> f32 {
    let (mut height, mut gap) = row(first);
    let mut center = top + height * 0.5;
    if center >= focus {
        return first as f32;
    }
    for i in first + 1..count {
        let (next, next_gap) = row(i);
        let pitch = (height + next) * 0.5 + gap;
        if center + pitch >= focus {
            return (i - 1) as f32 + (focus - center) / pitch.max(1.);
        }
        center += pitch;
        height = next;
        gap = next_gap;
    }
    (count - 1) as f32
}

fn two_main_rows(galley: &Galley) -> bool {
    matches!(&galley.rows[..], [a, b, rest @ ..]
        if !a.ends_with_newline && (b.ends_with_newline || rest.is_empty()))
}

// Prefer punctuation in CJK and whole words in Latin text. Split only
// display rows, retaining the exact original glyph count for the word clock.
fn balanced_break(galley: &Galley, width: f32) -> Option<usize> {
    let total = galley.rows[0].size.x + galley.rows[1].size.x;
    let mut best = None;
    let mut difference = (galley.rows[0].size.x - galley.rows[1].size.x).abs();
    let mut bytes = 0;
    let mut left = 0.;
    for row in &galley.rows[..2] {
        for glyph in &row.glyphs {
            bytes += glyph.chr.len_utf8();
            if !glyph.chr.is_whitespace() && !"，。！？、：；—…".contains(glyph.chr) {
                continue;
            }
            let head = left + glyph.pos.x + glyph.advance_width;
            let tail = total - head;
            if head.min(tail) < 0.32 * total || head.max(tail) > width {
                continue;
            }
            let diff = (head - tail).abs();
            if diff < difference {
                best = Some(bytes);
                difference = diff;
            }
        }
        left += row.size.x;
    }
    best
}

fn balanced_paragraph(
    painter: &Painter,
    original: &Galley,
    line: &Line,
    size: f32,
    width: f32,
) -> Arc<Galley> {
    let (main, _) = split_translation(&line.text);
    if let Some(index) = balanced_break(original, width)
        && let Some((first, second)) = main.split_at_checked(index)
    {
        let text = format!("{first}\n{second}");
        let mut job = LayoutJob::simple(
            text,
            original.job.sections[0].format.font_id.clone(),
            Color32::WHITE,
            width,
        );
        job.sections[0].format = original.job.sections[0].format.clone();
        let candidate = painter.layout_job(job);
        if candidate.rows.len() == 2
            && candidate
                .rows
                .iter()
                .map(|row| row.glyphs.len())
                .sum::<usize>()
                == main.chars().count()
        {
            return candidate;
        }
    }
    let mut job = (*original.job).clone();
    let sum = original.rows[0].size.x + original.rows[1].size.x;
    job.wrap.max_width = (0.5 * sum + 0.72 * size).min(width);
    painter.layout_job(job)
}

fn layout_line(painter: &Painter, line: &Line, size: f32, width: f32) -> Arc<Galley> {
    let mut original = painter.layout_job(lyric_job(line, size, width));
    // Balance a dangling last word without narrowing the translation or
    // inserting new characters into the word clock.
    if !two_main_rows(&original) || original.rows[1].size.x >= width * 0.50 {
        return original;
    }
    let (a, b) = (original.rows[0].size.x, original.rows[1].size.x);
    let balanced = balanced_paragraph(painter, &original, line, size, width);
    if !(balanced.rows.len() == 2 || two_main_rows(&balanced))
        || (balanced.rows[0].size.x - balanced.rows[1].size.x).abs() >= (a - b).abs()
        || balanced.rows[1].max_y() != original.rows[1].max_y()
    {
        return original;
    }
    let notes = original.rows[1].ends_with_newline;
    let mixed = Arc::make_mut(&mut original);
    mixed.rows[..2].clone_from_slice(&balanced.rows[..2]);
    // The visual wrap is a continuation. The actual hard break is at the
    // start of the notes, whether they were supplied separately or inline.
    for (row, hard_break) in mixed.rows[..2].iter_mut().zip([false, notes]) {
        if row.ends_with_newline != hard_break {
            Arc::make_mut(&mut row.row).ends_with_newline = hard_break;
        }
    }
    mixed.rect.max.x = mixed
        .rows
        .iter()
        .map(|r| r.pos.x + r.size.x)
        .fold(0., f32::max);
    mixed.mesh_bounds = mixed.mesh_bounds.union(balanced.mesh_bounds);
    mixed.num_vertices = mixed
        .rows
        .iter()
        .map(|r| r.visuals.mesh.vertices.len())
        .sum();
    mixed.num_indices = mixed
        .rows
        .iter()
        .map(|r| r.visuals.mesh.indices.len())
        .sum();
    original
}

// The main spring is integrated analytically. Nearby lines trail only motion
// already travelled, so they cannot take a step backwards at the next cue.
fn spring_step(error: f32, velocity: f32, trail: f32, dt: f32, gap: f32) -> (f32, f32, f32) {
    if dt <= 0. {
        return (error, velocity, trail);
    }
    let omega = 13.4;
    let decay = (-omega * dt).exp();
    let b = velocity + omega * error;
    let next = (error + b * dt) * decay;
    let speed = (velocity - omega * b * dt) * decay;
    // Smooth the displacement over 26 ms. exp_m1 preserves precision on
    // high-refresh screens and behaves consistently for slower frames.
    let t = dt / 0.026;
    let mix = -(-t).exp_m1();
    let lag = (1. - mix) * trail + 0.78 * (error - next) * (mix / t);
    (next, speed, lag.clamp(-gap * 0.46, gap * 0.46))
}

// Brightness changes with the audio cue, not the slower scroll spring. The
// word sweep already shades unsung letters, so don't dim those a second time.
fn entering_focus(elapsed: f32, word_timed: bool) -> f32 {
    if word_timed {
        1.
    } else {
        smooth((elapsed + 0.018) / 0.15)
    }
}

fn leaving_focus(elapsed: f32, distance: f32) -> f32 {
    (1. - smooth(elapsed / 0.095)) * (1. - smooth(distance.abs() / 0.94))
}

fn smooth(x: f32) -> f32 {
    let x = x.clamp(0.0, 1.0);
    x * x * (3.0 - 2.0 * x)
}

pub(crate) fn split_translation(text: &str) -> (&str, Option<&str>) {
    text.split_once(" / ")
        .or_else(|| text.split_once('\n'))
        .map_or((text, None), |(main, second)| (main, Some(second)))
}

fn lyric_job(line: &Line, size: f32, width: f32) -> LayoutJob {
    let (main, legacy) = split_translation(&line.text);
    let bold = |s| FontId::new(s, FontFamily::Name("Bold".into()));
    let mut job = LayoutJob::simple(main.into(), bold(size), Color32::WHITE, width);
    job.sections[0].format.line_height = Some(size * 1.22);
    // Keep the notes in this paragraph so they wrap, scroll and seek as a
    // unit. The first hard line break ends the main lyric's sweep.
    let mut note = |text: &str, phonetic: bool| {
        if text.is_empty() {
            return;
        }
        let (scale, color) = if phonetic {
            (0.51, Color32::from_white_alpha(168))
        } else {
            (0.61, Color32::from_white_alpha(204))
        };
        let font = FontId::new((size * scale).max(12.), FontFamily::Name("Medium".into()));
        let mut format = TextFormat::simple(font, color);
        format.line_height = Some(format.font_id.size * 1.34);
        job.append("\n", 0.0, format.clone());
        job.append(text, 0.0, format);
    };
    if let Some(second) = legacy {
        for part in second.split(" / ") {
            note(part, false);
        }
    }
    note(&line.translation, false);
    note(&line.romanization, true);
    job
}

#[derive(Clone, Copy, Debug)]
struct Wait {
    start: f32,
    end: f32,
}

impl Wait {
    fn visibility(self, position: f32, reduced: bool) -> f32 {
        if reduced {
            return 1.0;
        }
        let enter = if self.start == 0.0 {
            1.0
        } else {
            smooth((position - self.start) / 0.55)
        };
        enter * smooth((self.end - position) / 0.38)
    }
}

pub(crate) struct Cue {
    // [first, end) is the active group. An empty group means the upcoming
    // line is in view but has not started singing yet.
    pub(crate) first: usize,
    pub(crate) end: usize,
    pub(crate) until: f32,
    wait: Option<Wait>,
}

impl Cue {
    pub(crate) fn selected(&self, index: usize, line: &Line, position: f32) -> bool {
        (self.first..self.end).contains(&index)
            || (index < self.first && explicit_phrase_end(line).is_some_and(|end| position < end))
    }
}

fn active_group(lines: &[Line], position: f32) -> Cue {
    let mut cue = Cue {
        first: 0,
        end: 0,
        until: f32::INFINITY,
        wait: None,
    };
    let Some(first) = lines.first().filter(|l| l.time >= 0.0) else {
        return cue;
    };
    let end = lines.partition_point(|line| line.time <= position);
    if end == 0 {
        if first.time >= 2.4 {
            cue.wait = Some(Wait {
                start: 0.0,
                end: first.time,
            });
        }
        return cue;
    }
    let begin = lines[end - 1].time;
    cue.first = lines[..end].partition_point(|line| line.time < begin);
    cue.end = end;
    if let Some(next) = lines.get(end) {
        cue.until = next.time;
        // Require a generous interval when we have to guess the end of
        // any simultaneous phrase. Explicit ends can pinpoint shorter rests.
        let group = &lines[cue.first..end];
        if next.time - begin >= 9.0
            || (next.time - begin >= 4.0 && group.iter().all(|l| explicit_phrase_end(l).is_some()))
        {
            let start = group.iter().map(phrase_end).fold(begin, f32::max);
            if position >= start && next.time - start >= 4.0 {
                cue.wait = Some(Wait {
                    start,
                    end: next.time,
                });
            }
        }
    }
    cue
}

fn declared_line_end(line: &Line) -> Option<f32> {
    line.end.filter(|&end| {
        end.is_finite()
            && end > line.time
            && line.words.last().is_none_or(|(start, _)| end > *start)
    })
}

fn word_end(line: &Line, index: usize) -> Option<f32> {
    let end = line.word_ends.get(index).copied().flatten()?;
    (end.is_finite() && end > line.words.get(index)?.0).then_some(end)
}

fn explicit_phrase_end(line: &Line) -> Option<f32> {
    if let Some(end) = declared_line_end(line) {
        return Some(end);
    }
    if line.word_ends.is_empty() {
        return None;
    }
    // TTML can time every syllable but omit the containing paragraph's end.
    // An earlier word's end alone says nothing about the last sung word.
    let last = line
        .words
        .iter()
        .rposition(|(_, w)| !w.starts_with(" / "))?;
    let start = line.words[last].0;
    (0..=last)
        .rev()
        .take_while(|&i| line.words[i].0 == start)
        .filter_map(|i| word_end(line, i))
        .filter(|&end| end > line.time)
        .reduce(f32::max)
}

fn phrase_end(line: &Line) -> f32 {
    if let Some(end) = explicit_phrase_end(line) {
        return end;
    }
    if let Some((start, word)) = line.words.iter().rev().find(|(_, w)| !w.starts_with(" / ")) {
        let hold = (word.chars().count() as f32 * 0.25).clamp(1.6, 5.0);
        return (start + hold).max(line.time + 3.0);
    }
    let text = split_translation(&line.text).0;
    let estimate: f32 = text
        .chars()
        .map(|c| if c.is_ascii() { 0.16 } else { 0.39 })
        .sum();
    line.time + estimate.max(5.8)
}

fn draw_wait(p: &Painter, origin: Pos2, size: f32, wait: Wait, position: f32, reduced: bool) {
    let progress = ((position - wait.start) / (wait.end - wait.start)).clamp(0.0, 1.0);
    let alpha = wait.visibility(position, reduced);
    for i in 0..3 {
        let phase = progress * 3.0 - i as f32;
        let fill = if reduced {
            f32::from(phase >= 0.5)
        } else {
            smooth(phase)
        };
        let radius = size * if reduced { 0.12 } else { 0.115 + 0.028 * fill };
        let c = origin + vec2(size * (0.17 + i as f32 * 0.53), 0.0);
        p.circle_filled(
            c,
            radius,
            Color32::from_white_alpha(((96.0 + 150.0 * fill) * alpha) as u8),
        );
    }
}

// For very long paragraphs the reading position needs to advance *within*
// the timed line. Use syllable progress, falling back to its time interval.
fn reading_progress(line: &Line, position: f32, next: f32) -> f32 {
    if !line.words.is_empty() {
        let n = split_translation(&line.text).0.chars().count().max(1);
        return (sweep_at(line, position, next).chars / n as f32).clamp(0.0, 1.0);
    }
    let end = if let Some(end) = declared_line_end(line) {
        end.min(next)
    } else if next.is_finite() {
        next
    } else {
        phrase_end(line)
    };
    ((position - line.time) / (end - line.time).max(0.001)).clamp(0.0, 1.0)
}

// A long translation can be taller than its original. Keep the live sweep on
// screen by measuring its position in the wrapped *original* rows. In reduced
// motion mode, move only when the reading position crosses a row boundary.
fn layout_progress(
    galley: &Galley,
    height: f32,
    fraction: f32,
    timed_words: bool,
    reduced: bool,
) -> f32 {
    let Some(first) = galley.rows.first() else {
        return 0.0;
    };
    let travel = (height - first.height()).max(1.0);
    if !timed_words {
        return if reduced {
            (fraction * travel / first.height()).round() * first.height() / travel
        } else {
            fraction
        };
    }
    let main = &galley.rows[..galley
        .rows
        .iter()
        .position(|r| r.ends_with_newline)
        .map_or(galley.rows.len(), |i| i + 1)];
    let n: usize = main.iter().map(|row| row.glyphs.len()).sum();
    let mut cursor = fraction * n as f32;
    for (i, row) in main.iter().enumerate() {
        let len = row.glyphs.len() as f32;
        if cursor < len || i + 1 == main.len() {
            let within = if reduced {
                0.0
            } else {
                (cursor / len.max(1.0)).clamp(0.0, 1.0)
            };
            return ((row.min_y() + within * row.height()) / travel).clamp(0.0, 1.0);
        }
        cursor -= len;
    }
    0.0
}

fn reading_offset(rect: Rect, focus: f32, first_height: f32, height: f32, progress: f32) -> f32 {
    let inset = rect.height() * 0.135;
    let first_y = rect.top() + inset - focus;
    let last_y = rect.bottom() - inset - focus - height;
    if first_y <= last_y {
        // A translation is part of the singer's current phrase, not another
        // future line. Center the entire block if there is enough room.
        (-0.5 * (height - first_height)).clamp(first_y, last_y)
    } else {
        let from_top = (first_height * 0.5 + progress * (height - first_height)).max(0.0);
        (first_height * 0.5 - from_top).clamp(last_y, first_y)
    }
}

// Work in Unicode scalar units, the same coordinate system as egui's glyphs.
// This preserves inter-word spaces and words split across two visual rows.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Emphasis {
    start: usize,
    end: usize,
    strength: f32,
}

// Apple Music's word-level emphasis: every timed syllable glows while it is
// being sung, and a held note glows stronger than a quick one. Requiring a
// syllable to outlast a beat made the effect vanish for most of a song; only
// a word without a known end stays flat, because it has no span to follow.
fn emphasis_factor(duration: f32, chars: f32, known: bool) -> f32 {
    if !known || chars <= 0. || !duration.is_finite() || duration <= 0. {
        return 0.;
    }
    let held = ((duration - 0.18) / 0.82).clamp(0., 1.);
    EMPHASIS_FLOOR + (1. - EMPHASIS_FLOOR) * held
}

fn faded(span: Emphasis, amount: f32) -> Option<Emphasis> {
    let strength = span.strength * amount;
    (strength > 0.001).then_some(Emphasis { strength, ..span })
}

// The emphasized word grows by at most 7%. Its halo is two rings of offset
// glyph copies, so the whole effect stays on the CPU font atlas and needs no
// off-screen blur. Weights are deliberately small; overlap near the outline
// builds the soft bloom while the center glyphs stay crisp and untouched.
const EMPHASIS_SCALE: f32 = 0.07;
const EMPHASIS_FLOOR: f32 = 0.55;
const EMPHASIS_HALO_INNER: f32 = 0.06;
const EMPHASIS_HALO_OUTER: f32 = 0.025;
const HALO_DIRECTIONS: [(f32, f32); 8] = [
    (1., 0.),
    (-1., 0.),
    (0., 1.),
    (0., -1.),
    (
        std::f32::consts::FRAC_1_SQRT_2,
        std::f32::consts::FRAC_1_SQRT_2,
    ),
    (
        -std::f32::consts::FRAC_1_SQRT_2,
        std::f32::consts::FRAC_1_SQRT_2,
    ),
    (
        std::f32::consts::FRAC_1_SQRT_2,
        -std::f32::consts::FRAC_1_SQRT_2,
    ),
    (
        -std::f32::consts::FRAC_1_SQRT_2,
        -std::f32::consts::FRAC_1_SQRT_2,
    ),
];

#[derive(Clone, Copy, Debug)]
pub(crate) struct Sweep {
    chars: f32,
    moving: bool,
    // Independent of sung character count, so the accent can settle during
    // an explicit rest without illuminating the next word.
    lift: f32,
    // The word being sung when its end is known. The glow fades to zero inside
    // the word, so the next syllable starts from the same zero and the light
    // never steps back to an earlier word. Not part of the sweep clock.
    emphasis: Option<Emphasis>,
}

impl Sweep {
    pub(crate) fn display_chars(self, reduced: bool) -> f32 {
        if reduced && self.moving {
            // Show a sustained syllable at its onset. Waiting for the next
            // whole character would leave a one-note phrase dim until it ends.
            self.chars.floor() + 1.0
        } else {
            self.chars
        }
    }
}

pub(crate) fn sweep_at(line: &Line, position: f32, next: f32) -> Sweep {
    let mut count = 0.0;
    let mut tail = 0.;
    let line_end = declared_line_end(line);
    // A new vocal may start before this one finishes. Keep the explicitly
    // timed tail, but never stretch an untimed syllable over another line.
    let limit = explicit_phrase_end(line).unwrap_or(next);
    let mut words = line
        .words
        .iter()
        .take_while(|(_, w)| !w.starts_with(" / "))
        .enumerate()
        .peekable();
    while let Some((index, (start, word))) = words.next() {
        if position < *start {
            break;
        }
        // Preserve a smooth sweep across simultaneous syllables and across
        // timestamps collapsed to the same instant by an LRC offset.
        let mut len = word.chars().count() as f32;
        let mut explicit = word_end(line, index);
        while let Some((i, (_, part))) = words.next_if(|(_, item)| item.0 <= *start) {
            len += part.chars().count() as f32;
            if let Some(end) = word_end(line, i) {
                explicit = Some(explicit.map_or(end, |old| old.max(end)));
            }
        }
        // Hold the completed sweep through any space before the next word.
        // Overlapping or malformed times cannot delay that next word.
        let following = words.peek().map(|(_, w)| w.0);
        let boundary = following.unwrap_or(limit).min(limit);
        let known = explicit.or(following).or(line_end);
        let end = known
            .unwrap_or_else(|| *start + (len * 0.21).max(1.2))
            .min(boundary);
        if position < end {
            let duration = end - *start;
            // Merged word timing may place the first syllable up to a beat
            // before its line's timestamp. Its glow still rises from zero when
            // the line becomes active, so it never flashes already lit.
            let onset = (*start).max(line.time);
            let attack = smooth((position - onset) / 0.09);
            // Finish the glow inside its own word so the handover to the next
            // syllable starts from the same zero, never from a leftover.
            let release = smooth((end - position) / 0.12);
            let sustain = smooth((duration - 0.55) / 0.65);
            let held = 0.78 + 0.22 * sustain;
            let factor = emphasis_factor(duration, len, known.is_some());
            let emphasis = faded(
                Emphasis {
                    start: count as usize,
                    end: (count + len) as usize,
                    strength: factor * attack * release,
                },
                1.,
            );
            return Sweep {
                chars: count + len * (position - start) / (end - start).max(0.001),
                moving: true,
                lift: (tail + attack * (1. - tail)) * held,
                emphasis,
            };
        }
        count += len;
        tail = 1. - smooth((position - end) / 0.13);
    }
    Sweep {
        chars: count,
        moving: false,
        lift: tail,
        emphasis: None,
    }
}

struct LineStyle {
    alpha: f32,
    blur: f32,
    cursor: Option<Sweep>,
    reduced: bool,
    playing: bool,
    fade: f32,
}

fn draw_line(painter: &Painter, origin: Pos2, mut galley: Arc<Galley>, style: LineStyle) {
    let LineStyle {
        alpha,
        blur,
        cursor,
        reduced,
        playing,
        fade,
    } = style;
    let lift = cursor
        .filter(|_| playing && !reduced)
        .map_or(0., |s| s.lift);
    let sweeping = playing && !reduced && cursor.is_some_and(|s| s.moving);
    // Emphasis follows the vocal position, so a paused word keeps its static
    // highlight. Reduced motion removes both the halo and the scale.
    let active = if reduced {
        None
    } else {
        cursor.and_then(|s| s.emphasis)
    };
    let mut cursor = cursor.map(|s| s.display_chars(reduced));
    let clip = painter.clip_rect();
    let scale = galley.pixels_per_point;
    let snapped = (origin.to_vec2() * scale).round() / scale;
    let offset = origin.to_vec2() - snapped;
    // Determine the visible row slice before mutating the cached Arc<Galley>.
    let first = galley
        .rows
        .partition_point(|row| origin.y + row.max_y() + blur * 2.0 < clip.top());
    let end = galley
        .rows
        .partition_point(|row| origin.y + row.min_y() - blur * 2.0 <= clip.bottom());
    if first >= end {
        return;
    }

    // Fast path: non-sweeping lines safely inside the vertical clip fade band
    // need ZERO per-vertex mesh cloning! Keep Arc<Row> completely shared and
    // apply `alpha` through TextShape::with_opacity_factor.
    let visible_rows = &galley.rows[first..end];
    let safely_inside_fade = cursor.is_none()
        && active.is_none()
        && visible_rows.iter().all(|placed| {
            let top = origin.y + placed.min_y();
            let bottom = origin.y + placed.max_y();
            top >= clip.top() + fade && bottom <= clip.bottom() - fade
        });
    if safely_inside_fade {
        let mut draw_galley = galley;
        if first != 0 || end < draw_galley.rows.len() || offset.length_sq() > 1e-6 {
            let layout = Arc::make_mut(&mut draw_galley);
            if first != 0 || end < layout.rows.len() {
                layout.rows.truncate(end);
                layout.rows.drain(..first);
                layout.num_vertices = layout
                    .rows
                    .iter()
                    .map(|row| row.visuals.mesh.vertices.len())
                    .sum();
                layout.num_indices = layout
                    .rows
                    .iter()
                    .map(|row| row.visuals.mesh.indices.len())
                    .sum();
            }
            if offset.length_sq() > 1e-6 {
                for placed in &mut layout.rows {
                    placed.pos += offset;
                }
            }
        }
        let blend = smooth((blur - 0.16) / 0.86);
        if blend < 0.02 {
            let text = egui::epaint::TextShape::new(snapped.to_pos2(), draw_galley, Color32::WHITE);
            painter.add(text.with_opacity_factor(alpha));
            return;
        }
        let step = blur * 0.84;
        let paint = |g, weight| {
            let text = egui::epaint::TextShape::new(snapped.to_pos2(), g, Color32::WHITE);
            painter.add(text.with_opacity_factor(weight * alpha));
        };
        let spread = |directions: [(f32, f32); 4]| {
            let mut copies = (*draw_galley).clone();
            copies.rows.clear();
            copies
                .rows
                .reserve(draw_galley.rows.len() * directions.len());
            for (x, y) in directions {
                let delta = vec2(x, y) * step;
                copies
                    .rows
                    .extend(draw_galley.rows.iter().cloned().map(|mut row| {
                        row.pos += delta;
                        row
                    }));
            }
            copies.mesh_bounds = copies.mesh_bounds.expand(step);
            copies.num_vertices *= directions.len();
            copies.num_indices *= directions.len();
            Arc::new(copies)
        };
        let weight = 1.22 * blend / 16.;
        paint(spread([(-1., -1.), (1., 1.), (-1., 1.), (1., -1.)]), weight);
        paint(
            spread([(0., 1.), (0., -1.), (1., 0.), (-1., 0.)]),
            2. * weight,
        );
        paint(draw_galley, 1. - blend + 4. * weight);
        return;
    }

    // Only copy the meshes that can actually reach the scissor. This matters
    // for lyrics imported as a single very long paragraph.
    let layout = Arc::make_mut(&mut galley);
    let mut glyph_base = Some(0usize);
    if first != 0 || end < layout.rows.len() {
        layout.rows.truncate(end);
        for row in layout.rows.drain(..first) {
            if row.ends_with_newline {
                cursor = None;
                glyph_base = None;
            } else {
                if let Some(n) = &mut cursor {
                    *n -= row.glyphs.len() as f32;
                }
                if let Some(base) = &mut glyph_base {
                    *base += row.glyphs.len();
                }
            }
        }
        layout.num_vertices = layout
            .rows
            .iter()
            .map(|row| row.visuals.mesh.vertices.len())
            .sum();
        layout.num_indices = layout
            .rows
            .iter()
            .map(|row| row.visuals.mesh.indices.len())
            .sum();
    }
    let glow_radius = layout
        .rows
        .first()
        .map_or(1.5, |row| (row.height() * 0.045).clamp(1.05, 1.9));
    let mut row_char = glyph_base;
    let mut mask: Vec<bool> = Vec::new();
    for placed in &mut layout.rows {
        let y = origin.y + placed.pos.y;
        let height = placed.height();
        placed.pos += offset;
        let row = Arc::make_mut(&mut placed.row);
        let sweep = cursor.map(|n| {
            let i = n.max(0.0) as usize;
            if n < 0.0 {
                -height
            } else if let Some(glyph) = row.glyphs.get(i) {
                glyph.pos.x + glyph.advance_width * n.fract()
            } else if n == row.glyphs.len() as f32 {
                row.size.x
            } else {
                row.size.x + height
            }
        });
        let row_start = row_char;
        if row.ends_with_newline {
            cursor = None; // The translated line follows the original's overall focus.
            row_char = None;
        } else {
            if let Some(n) = &mut cursor {
                *n -= row.glyphs.len() as f32;
            }
            if let Some(base) = &mut row_char {
                *base += row.glyphs.len();
            }
        }
        // epaint emits four vertices per visible glyph. Translate the whole
        // quad together and vary only luminance across the leading edge.
        let glyphs = row.visuals.glyph_vertex_range.clone();
        mask.clear();
        if let (Some(base), Some(span)) = (row_start, active) {
            let row_end = base + row.glyphs.len();
            if span.end > base && span.start < row_end {
                mask.reserve(row.glyphs.len());
                for (index, glyph) in row.glyphs.iter().enumerate() {
                    if glyph.uv_rect.is_nothing() {
                        continue;
                    }
                    mask.push(base + index >= span.start && base + index < span.end);
                }
            }
        }
        // Measure each emphasized word before touching its vertices, then
        // grow the whole word around its center so the tracking stays intact.
        let mut pivot: Option<(f32, f32, f32)> = None;
        if !mask.is_empty()
            && let Some(span) = active
        {
            let quads = row.visuals.mesh.vertices[glyphs.clone()].as_chunks::<4>().0;
            let mut bounds = Rect::NOTHING;
            let mut seen = false;
            for (index, &lit) in mask.iter().enumerate() {
                if !lit {
                    continue;
                }
                let Some(quad) = quads.get(index) else {
                    continue;
                };
                for vertex in &*quad {
                    bounds.extend_with(vertex.pos);
                }
                seen = true;
            }
            if seen {
                let strength = span.strength.clamp(0., 1.);
                let center = bounds.center();
                // A long word is wide enough that 7% would push it into its
                // neighbours; cap the spread at about 2.7 pt on each side.
                let reach = (row.height() * 0.075).max(1.5);
                let grow = (EMPHASIS_SCALE * strength).min(reach / (bounds.width() * 0.5).max(1.));
                pivot = Some((1. + grow, center.x, center.y));
            }
        }
        for (quad_index, quad) in row.visuals.mesh.vertices[glyphs]
            .as_chunks_mut::<4>()
            .0
            .iter_mut()
            .enumerate()
        {
            let lit = mask.get(quad_index).copied().unwrap_or(false);
            let center = (quad[0].pos.x + quad[1].pos.x) * 0.5;
            let dy = if let Some(x) = sweep
                && lift > 0.
                && (sweeping || center < x)
            {
                let distance = ((x - center) / height).abs();
                height * 0.041 * lift * (1. - smooth(distance / 1.18))
            } else {
                0.
            };
            for vertex in quad {
                if lit && let Some((grow, cx, cy)) = pivot {
                    vertex.pos.x = cx + (vertex.pos.x - cx) * grow;
                    vertex.pos.y = cy + (vertex.pos.y - cy) * grow;
                }
                vertex.pos.y -= dy;
                let screen_y = y + vertex.pos.y;
                let edge = (screen_y - clip.top()).min(clip.bottom() - screen_y);
                let mut opacity = alpha * smooth(edge / fade);
                if let Some(x) = sweep {
                    let phase = (x - vertex.pos.x) / height;
                    let floor = if playing { 0.58 } else { 0.78 };
                    let softness = if sweeping { 1.45 } else { 16.0 };
                    let lit = if sweeping {
                        smooth(0.5 + phase * softness)
                    } else {
                        f32::from(center < x)
                    };
                    opacity *= floor + (1.0 - floor) * lit;
                }
                vertex.color = vertex.color.gamma_multiply(opacity);
            }
        }
    }

    // The halo is laid down first, under the crisp main glyphs. Only the
    // emphasized word's quads are copied, never the whole phrase.
    if !reduced
        && alpha > 0.001
        && let (Some(base), Some(span)) = (glyph_base, active)
        && let Some(halo) = emphasis_halo(
            &galley,
            base,
            span,
            glow_radius,
            alpha,
            snapped.y,
            clip,
            fade,
        )
    {
        painter.galley(snapped.to_pos2(), halo, Color32::WHITE);
    }

    // A 3×3 binomial kernel. Pack equal-weight samples into three shapes
    // and shift only PlacedRow, leaving the rasterized glyph meshes shared.
    // Ease in the outer taps to avoid a change in brightness near focus.
    let blend = smooth((blur - 0.16) / 0.86);
    if blend < 0.02 {
        painter.galley(snapped.to_pos2(), galley, Color32::WHITE);
        return;
    }
    let step = blur * 0.84;
    let paint = |g, weight| {
        let text = egui::epaint::TextShape::new(snapped.to_pos2(), g, Color32::WHITE);
        painter.add(text.with_opacity_factor(weight));
    };
    let spread = |directions: [(f32, f32); 4]| {
        let mut copies = (*galley).clone();
        copies.rows.clear();
        copies.rows.reserve(galley.rows.len() * directions.len());
        for (x, y) in directions {
            let delta = vec2(x, y) * step;
            copies
                .rows
                .extend(galley.rows.iter().cloned().map(|mut row| {
                    row.pos += delta;
                    row
                }));
        }
        copies.mesh_bounds = copies.mesh_bounds.expand(step);
        copies.num_vertices *= directions.len();
        copies.num_indices *= directions.len();
        Arc::new(copies)
    };
    let weight = 1.22 * blend / 16.;
    paint(spread([(-1., -1.), (1., 1.), (-1., 1.), (1., -1.)]), weight);
    paint(
        spread([(0., 1.), (0., -1.), (1., 0.), (-1., 0.)]),
        2. * weight,
    );
    paint(galley, 1. - blend + 4. * weight);
}

// Build a single-Row galley containing all 16 directional halo taps (2 rings
// of 8) packed into one Mesh. Preserves exact glow geometry & weights while
// avoiding 16 separate Row/Mesh clones per glowing frame.
fn emphasis_halo(
    galley: &Arc<Galley>,
    base: usize,
    span: Emphasis,
    radius: f32,
    line_alpha: f32,
    scene_y: f32,
    clip: Rect,
    fade: f32,
) -> Option<Arc<Galley>> {
    let mut halo = (**galley).clone();
    let mut rows = Vec::new();
    let mut bounds = Rect::NOTHING;
    let mut num_vertices = 0;
    let mut num_indices = 0;
    let mut row_start = base;
    for placed in &galley.rows {
        let row = &placed.row;
        let row_end = row_start + row.glyphs.len();
        if span.end > row_start && span.start < row_end {
            let local_start = span.start.saturating_sub(row_start);
            let local_end = span.end.saturating_sub(row_start).min(row.glyphs.len());
            let glyph_range = row.visuals.glyph_vertex_range.clone();
            let mut source_verts = Vec::new();
            let mut quad_index = 0;
            for (index, glyph) in row.glyphs.iter().enumerate() {
                if glyph.uv_rect.is_nothing() {
                    continue;
                }
                if index >= local_start && index < local_end {
                    let start = glyph_range.start + quad_index * 4;
                    if let Some(quad) = row.visuals.mesh.vertices.get(start..start + 4) {
                        source_verts.extend_from_slice(quad);
                    }
                }
                quad_index += 1;
            }
            if !source_verts.is_empty() && source_verts.len() % 4 == 0 {
                let taps = HALO_DIRECTIONS.len() * 2;
                let quads_per_tap = source_verts.len() / 4;
                let mut packed_verts = Vec::with_capacity(source_verts.len() * taps);
                let mut packed_indices = Vec::with_capacity(quads_per_tap * 6 * taps);
                let mut mesh_bounds = Rect::NOTHING;
                for (reach, weight) in [
                    (radius, EMPHASIS_HALO_INNER),
                    (radius * 2., EMPHASIS_HALO_OUTER),
                ] {
                    for (dx, dy) in HALO_DIRECTIONS {
                        let delta = vec2(dx, dy) * reach;
                        let base_v = packed_verts.len() as u32;
                        for vertex in &source_verts {
                            let mut v = *vertex;
                            v.pos += delta;
                            let screen_y = scene_y + placed.pos.y + v.pos.y;
                            let edge = (screen_y - clip.top()).min(clip.bottom() - screen_y);
                            let alpha = line_alpha * span.strength * weight * smooth(edge / fade);
                            v.color = crate::design::FG.gamma_multiply(alpha);
                            mesh_bounds.extend_with(v.pos);
                            packed_verts.push(v);
                        }
                        for q in 0..quads_per_tap as u32 {
                            let b = base_v + q * 4;
                            packed_indices.extend_from_slice(&[
                                b,
                                b + 1,
                                b + 2,
                                b + 2,
                                b + 1,
                                b + 3,
                            ]);
                        }
                    }
                }
                let mut packed_row = (**row).clone();
                packed_row.glyphs.clear();
                let vert_count = packed_verts.len();
                let idx_count = packed_indices.len();
                packed_row.visuals.mesh.vertices = packed_verts;
                packed_row.visuals.mesh.indices = packed_indices;
                packed_row.visuals.mesh_bounds = mesh_bounds;
                packed_row.visuals.glyph_index_start = 0;
                packed_row.visuals.glyph_vertex_range = 0..vert_count;
                bounds = bounds.union(mesh_bounds.translate(placed.pos.to_vec2()));
                num_vertices += vert_count;
                num_indices += idx_count;
                rows.push(egui::epaint::text::PlacedRow {
                    pos: placed.pos,
                    row: Arc::new(packed_row),
                });
            }
        }
        if row.ends_with_newline {
            break;
        }
        row_start = row_end;
    }
    if rows.is_empty() {
        return None;
    }
    halo.rows = rows;
    halo.mesh_bounds = bounds;
    halo.num_vertices = num_vertices;
    halo.num_indices = num_indices;
    Some(Arc::new(halo))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cue_at(lines: &[Line], position: f32) -> Cue {
        Karaoke::default().cue(lines, position)
    }

    fn sung_chars(line: &Line, position: f32, next: f32) -> f32 {
        sweep_at(line, position, next).chars
    }

    fn line(time: f32, text: &str) -> Line {
        Line {
            time,
            text: text.into(),
            ..Default::default()
        }
    }

    fn test_context() -> egui::Context {
        let ctx = egui::Context::default();
        let mut fonts = egui::FontDefinitions::default();
        let fallback = fonts.families[&FontFamily::Proportional].clone();
        for name in ["Bold", "Medium"] {
            fonts
                .families
                .insert(FontFamily::Name(name.into()), fallback.clone());
        }
        ctx.set_fonts(fonts);
        ctx
    }

    #[test]
    fn trailing_rows_never_reverse_at_the_start_of_a_cue() {
        for hz in [30, 60, 90, 120, 144, 240] {
            for span in [66., 145., 205.] {
                let (mut offset, mut speed, mut trail) = (span, 0., 0.);
                for _ in 0..hz {
                    let before = offset + trail;
                    (offset, speed, trail) = spring_step(offset, speed, trail, 1. / hz as f32, 26.);
                    assert!(
                        offset + trail <= before + 0.0001,
                        "{hz} Hz: {before} -> {}",
                        offset + trail
                    );
                    assert!(offset >= 0. && trail >= 0.);
                }
                assert!(offset + trail < 0.01);
            }
        }
        assert_eq!(spring_step(100., -0.5, 0.2, 0., 30.), (100., -0.5, 0.2));
    }

    #[test]
    fn the_previous_phrase_fades_before_the_new_line_peaks() {
        assert_eq!(entering_focus(0., true), 1.);
        assert_eq!(leaving_focus(0., 0.), 1.);
        assert_eq!(leaving_focus(0., -1.), 0.);
        assert_eq!(leaving_focus(0.095, 0.), 0.);
        for frame in 0..=25 {
            let t = frame as f32 / 120.;
            let (old, new) = (leaving_focus(t, 0.), entering_focus(t, false));
            assert!(old.min(new) < 0.51);
            assert!(old.max(new) > 0.31);
        }
    }

    #[test]
    fn a_visual_wrap_prefers_a_cjk_pause_and_keeps_the_source_and_note_break() {
        let ctx = test_context();
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            let painter = ctx.layer_painter(egui::LayerId::background());
            let mut phrase = line(1., "下一站是科技馆，左侧车门将会开启。");
            phrase.translation = "Station".into();
            let baseline = painter.layout_job(lyric_job(&phrase, 26., 2000.));
            let width = baseline.rows[0].size.x * 0.76;
            let galley = layout_line(&painter, &phrase, 26., width);
            let rows = &galley.rows;
            assert_eq!(rows.len(), 3);
            assert_eq!(rows[0].glyphs.last().unwrap().chr, '，');
            assert_eq!(rows[1].glyphs.first().unwrap().chr, '左');
            assert!(!rows[0].ends_with_newline);
            assert!(rows[1].ends_with_newline);
            let displayed = rows[..2]
                .iter()
                .flat_map(|r| r.glyphs.iter().map(|g| g.chr))
                .collect::<String>();
            assert_eq!(displayed, phrase.text);
            assert_eq!(galley.job.text, baseline.job.text);
        });
    }

    #[test]
    fn reading_depth_uses_paragraph_centers_including_translations() {
        let row = |i: usize| ([40., 126., 68., 40.][i], 32.);
        for (center, expected) in [(20., 0.), (77.5, 0.5), (135., 1.), (264., 2.), (350., 3.)] {
            assert!((reading_index(0, 4, 0., center, row) - expected).abs() < 0.001);
        }
        assert_eq!(reading_index(2, 4, 230., 264., row), 2.);
    }

    #[test]
    fn inline_and_structured_notes_use_identical_weight_and_leading() {
        let legacy = lyric_job(&line(0., "station / 车站"), 38., 400.);
        let mut structured = line(0., "station");
        structured.translation = "车站".into();
        let other = lyric_job(&structured, 38., 400.);
        assert_eq!(legacy.text, other.text);
        assert_eq!(legacy.sections, other.sections);
        let second = &other.sections.last().unwrap().format;
        assert_eq!(second.font_id.family, FontFamily::Name("Medium".into()));
        assert!(second.font_id.size < 0.64 * 38.);
    }

    #[test]
    fn balancing_preserves_the_word_clock_and_translation_width() {
        let ctx = test_context();
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            let painter = ctx.layer_painter(egui::LayerId::background());
            let mut phrase = line(1., "A station on the north line");
            phrase.translation =
                "Connections to all local tram lines are on the first floor".into();
            let baseline = painter.layout_job(lyric_job(&line(1., &phrase.text), 26., 1000.));
            let width = baseline.size().x - 4.;
            let plain = painter.layout_job(lyric_job(&phrase, 26., width));
            let galley = layout_line(&painter, &phrase, 26., width);
            assert!(two_main_rows(&galley));
            assert!(galley.rows[1].size.x > plain.rows[1].size.x);
            assert_eq!(plain.rows.len(), galley.rows.len());
            for (a, b) in plain.rows[2..].iter().zip(&galley.rows[2..]) {
                assert_eq!(a.size, b.size);
                assert_eq!(a.pos, b.pos);
            }
            assert_eq!(galley.job.text, plain.job.text);
            assert_eq!(
                galley.rows[..2]
                    .iter()
                    .map(|r| r.glyphs.len())
                    .sum::<usize>(),
                phrase.text.chars().count()
            );
        });
    }

    #[test]
    fn the_accent_settles_without_advancing_the_word_clock() {
        let rows = crate::qrc::parse("[1000,4000]甲(1000,1500)乙(3000,1200)");
        let at = |t| sweep_at(&rows[0], t, 6.);
        let first = at(2.50);
        let tail = at(2.57);
        assert!(first.lift > tail.lift && tail.lift > 0.);
        assert_eq!(at(2.65).lift, 0.);
        for sample in [first, tail, at(2.65), at(2.99)] {
            assert_eq!(sample.chars, 1.);
            assert!(!sample.moving);
        }
    }

    fn timed(words: &[(&str, f32, f32)]) -> Line {
        let text = words.iter().map(|(word, _, _)| *word).collect::<String>();
        let mut phrase = line(0., &text);
        phrase.words = words
            .iter()
            .map(|(word, start, _)| (*start, (*word).into()))
            .collect();
        phrase.word_ends = words.iter().map(|(_, _, end)| Some(*end)).collect();
        phrase
    }

    fn emphasis_shapes(
        phrase: &Line,
        at: f32,
        reduced: bool,
        blur: f32,
    ) -> (Vec<egui::epaint::TextShape>, Arc<Galley>) {
        let ctx = test_context();
        let mut baseline = None;
        let out = ctx.run(egui::RawInput::default(), |ctx| {
            let painter = ctx.layer_painter(egui::LayerId::background());
            baseline = Some(layout_line(&painter, phrase, 30., 1200.));
            draw_line(
                &painter,
                pos2(50., 100.),
                layout_line(&painter, phrase, 30., 1200.),
                LineStyle {
                    alpha: 1.,
                    blur,
                    cursor: Some(sweep_at(phrase, at, 99.)),
                    reduced,
                    playing: true,
                    fade: 12.,
                },
            );
        });
        let shapes = out
            .shapes
            .into_iter()
            .filter_map(|s| match s.shape {
                egui::Shape::Text(t) => Some(t),
                _ => None,
            })
            .collect();
        (shapes, baseline.unwrap())
    }

    fn row_span_x(row: &egui::epaint::text::Row) -> (f32, f32) {
        let range = row.visuals.glyph_vertex_range.clone();
        let mut min = f32::INFINITY;
        let mut max = f32::NEG_INFINITY;
        for vertex in &row.visuals.mesh.vertices[range] {
            min = min.min(vertex.pos.x);
            max = max.max(vertex.pos.x);
        }
        (min, max)
    }

    fn word_span_x(row: &egui::epaint::text::Row, start: usize, end: usize) -> (f32, f32) {
        let mut min = f32::INFINITY;
        let mut max = f32::NEG_INFINITY;
        let mut quad = 0;
        for (index, glyph) in row.glyphs.iter().enumerate() {
            if glyph.uv_rect.is_nothing() {
                continue;
            }
            if index >= start && index < end {
                let first = row.visuals.glyph_vertex_range.start + quad * 4;
                if let Some(vertices) = row.visuals.mesh.vertices.get(first..first + 4) {
                    for vertex in vertices {
                        min = min.min(vertex.pos.x);
                        max = max.max(vertex.pos.x);
                    }
                }
            }
            quad += 1;
        }
        (min, max)
    }

    #[test]
    fn emphasis_glows_for_every_known_syllable_and_stronger_when_held() {
        assert_eq!(emphasis_factor(0.9, 4., false), 0.);
        assert_eq!(emphasis_factor(0., 4., true), 0.);
        assert_eq!(emphasis_factor(0.9, 0., true), 0.);
        assert!((emphasis_factor(0.1, 4., true) - EMPHASIS_FLOOR).abs() < 1e-6);
        assert!((emphasis_factor(1.0, 4., true) - 1.).abs() < 1e-6);
        assert_eq!(emphasis_factor(2.5, 4., true), 1.);
        assert_eq!(emphasis_factor(2.5, 8., true), 1.);

        let strength = |duration: f32| {
            let phrase = timed(&[("Hold", 1., 1. + duration)]);
            let at = 1. + 0.5_f32.min(duration * 0.5);
            let sweep = sweep_at(&phrase, at, 99.);
            assert!(sweep.moving);
            sweep.emphasis.map(|span| span.strength)
        };
        // A quick syllable still lights up, just softer than a long note.
        let (a, b, c) = (
            strength(0.3).unwrap(),
            strength(0.8).unwrap(),
            strength(2.2).unwrap(),
        );
        assert!(0. < a && a < b && b < c);
        assert!(a > EMPHASIS_FLOOR && b > a);
        assert!((c - 1.).abs() < 1e-3);
        assert!((strength(3.5).unwrap() - 1.).abs() < 1e-3);

        let cjk = timed(&[("星", 1., 1.4)]);
        let span = sweep_at(&cjk, 1.2, 99.).emphasis.unwrap();
        assert_eq!((span.start, span.end), (0, 1));
        let wide = timed(&[("Wonderful", 1., 3.)]);
        let span = sweep_at(&wide, 2., 99.).emphasis.unwrap();
        assert_eq!((span.start, span.end), (0, 9));

        let mut untimed = line(1., "Hold");
        untimed.words = vec![(1., "Hold".into())];
        let sweep = sweep_at(&untimed, 1.5, 99.);
        assert!(sweep.moving && sweep.emphasis.is_none());
        assert_eq!(emphasis_shapes(&untimed, 1.5, false, 0.).0.len(), 1);
    }

    #[test]
    fn emphasis_halo_only_covers_the_current_word_and_follows_consecutive_words() {
        let phrase = timed(&[("Hold ", 1., 2.4), ("On", 2.4, 4.0)]);
        let before = sweep_at(&phrase, 0.5, 99.);
        assert!(before.emphasis.is_none());
        assert_eq!(emphasis_shapes(&phrase, 0.5, false, 0.).0.len(), 1);

        let (shapes, baseline) = emphasis_shapes(&phrase, 1.3, false, 0.);
        assert_eq!(shapes.len(), 2);
        let halo = &shapes[0].galley;
        let main = &shapes[1].galley;
        assert_eq!(main.rows.len(), 1);
        assert_eq!(halo.rows.len(), 1);
        assert_eq!(halo.num_vertices, 4 * 4 * 16);
        let row = &baseline.rows[0];
        let base_x = row.pos.x;
        let on_x = row
            .glyphs
            .iter()
            .find(|glyph| glyph.chr == 'O')
            .unwrap()
            .pos
            .x
            + base_x;
        let held = sweep_at(&phrase, 1.3, 99.).emphasis.unwrap();
        let (word_min, word_max) = word_span_x(&main.rows[0], held.start, held.end);
        let row_x = main.rows[0].pos.x;
        let (word_min, word_max) = (word_min + row_x, word_max + row_x);
        let radius = (main.rows[0].height() * 0.045).clamp(1.05, 1.9);
        assert!(halo.mesh_bounds.min.x >= word_min - 2. * radius - 0.01);
        assert!(halo.mesh_bounds.max.x > word_max);
        assert!(halo.mesh_bounds.max.x < on_x);

        // The halo moves to the next syllable as soon as it starts, and the
        // finished word never stays lit behind it.
        let (shapes, _) = emphasis_shapes(&phrase, 2.5, false, 0.);
        assert_eq!(shapes.len(), 2);
        assert_eq!(shapes[0].galley.rows.len(), 1);
        assert_eq!(shapes[0].galley.num_vertices, 2 * 4 * 16);
        let (_, first_max) = word_span_x(&main.rows[0], 0, 5);
        let first_max = first_max + main.rows[0].pos.x;
        assert!(shapes[0].galley.mesh_bounds.min.x > first_max);

        // The rest of "On" keeps its own halo, and once the line is finished
        // nothing glows at all.
        for at in [2.7, 3.2] {
            assert!(sweep_at(&phrase, at, 99.).emphasis.is_some());
            assert_eq!(emphasis_shapes(&phrase, at, false, 0.).0.len(), 2);
        }
        for at in [4.1, 5.0] {
            assert!(sweep_at(&phrase, at, 99.).emphasis.is_none());
            assert_eq!(emphasis_shapes(&phrase, at, false, 0.).0.len(), 1);
        }
    }

    #[test]
    fn emphasis_release_finishes_inside_the_word_before_the_next_syllable() {
        let phrase = timed(&[("Hold ", 1., 2.5), ("Fast", 2.5, 4.7)]);
        let at = |t| sweep_at(&phrase, t, 99.);
        let span = at(2.4).emphasis.unwrap();
        assert!(span.strength > 0.8 && span.strength < 1.);
        let mut last = span.strength;
        for t in [2.43, 2.46, 2.49] {
            let now = at(t).emphasis.unwrap();
            assert!(now.strength < last && now.strength > 0.);
            last = now.strength;
        }
        // At the exact handover neither word glows, so the light never jumps
        // back to the finished word when the next one starts quietly.
        assert!(at(2.5).emphasis.is_none());
        let mut previous = 0.;
        for step in [0.01, 0.04, 0.07, 0.10, 0.12] {
            let now = at(2.5 + step);
            let current = now.emphasis.unwrap();
            assert_eq!((current.start, current.end), (5, 9));
            assert!((current.strength - smooth(step / 0.09)).abs() < 1e-3);
            assert!(current.strength >= previous);
            previous = current.strength;
        }
        assert!((previous - 1.).abs() < 1e-3);
        assert!(at(3.5).emphasis.is_some());
    }

    #[test]
    fn a_leading_syllable_glows_from_zero_when_its_line_becomes_active() {
        // Merged word timing may place the first syllable up to 0.6 s before
        // its line's own timestamp (the AMLL projection window). Selecting the
        // line must not pop that syllable in already lit; the attack still
        // starts from zero at the line boundary.
        let mut phrase = line(3., "星河");
        phrase.words = vec![(2.7, "星".into()), (3.4, "河".into())];
        phrase.word_ends = vec![Some(3.2), Some(4.2)];
        let at = |t| sweep_at(&phrase, t, 99.);
        assert!(at(3.).emphasis.is_none());
        let early = at(3.01).emphasis.unwrap();
        assert_eq!((early.start, early.end), (0, 1));
        assert!(early.strength > 0. && early.strength < 0.05);
        let mut last = early.strength;
        for step in [0.02, 0.04, 0.06] {
            let now = at(3.0 + step).emphasis.unwrap();
            assert!(now.strength > last, "the glow must keep rising");
            last = now.strength;
        }
        assert!(last > 0.5, "the glow builds up within the syllable");
        // A syllable whose timing agrees with the line is untouched.
        let mut aligned = line(3., "Hold ");
        aligned.words = vec![(3., "Hold ".into())];
        aligned.word_ends = vec![Some(4.4)];
        let peak = sweep_at(&aligned, 3.5, 99.).emphasis.unwrap();
        assert!((peak.strength - 1.).abs() < 1e-3);
    }

    #[test]
    fn emphasis_grows_within_its_own_box_and_reduced_motion_disables_it() {
        let phrase = timed(&[("Hold ", 1., 3.)]);
        let (shapes, baseline) = emphasis_shapes(&phrase, 2., false, 0.);
        assert_eq!(shapes.len(), 2);
        let sweep = sweep_at(&phrase, 2., 99.);
        assert!((sweep.emphasis.unwrap().strength - 1.).abs() < 1e-3);
        let main = &shapes[1].galley;
        let (base_min, base_max) = row_span_x(&baseline.rows[0]);
        let (min, max) = row_span_x(&main.rows[0]);
        let grow = (max - min) / (base_max - base_min);
        let reach = (baseline.rows[0].height() * 0.075).max(1.5);
        let capped = (EMPHASIS_SCALE).min(reach / ((base_max - base_min) * 0.5).max(1.));
        assert!((grow - (1. + capped)).abs() < 0.002, "grew {grow}");
        assert!(grow <= 1.07 + 0.002);
        assert!((main.rows[0].pos.x - baseline.rows[0].pos.x).abs() < 0.001);

        let (flat, baseline) = emphasis_shapes(&phrase, 2., true, 0.);
        assert_eq!(flat.len(), 1);
        let (min, max) = row_span_x(&flat[0].galley.rows[0]);
        let (base_min, base_max) = row_span_x(&baseline.rows[0]);
        assert!((min - base_min).abs() < 0.001 && (max - base_max).abs() < 0.001);

        let weaker = timed(&[("Hold ", 1., 1.8)]);
        let strength = sweep_at(&weaker, 1.4, 99.).emphasis.unwrap().strength;
        assert!(strength > EMPHASIS_FLOOR && strength < 1.);
        let (shapes, baseline) = emphasis_shapes(&weaker, 1.4, false, 0.);
        let (base_min, base_max) = row_span_x(&baseline.rows[0]);
        let (min, max) = row_span_x(&shapes.last().unwrap().galley.rows[0]);
        let grow = (max - min) / (base_max - base_min);
        assert!(
            (grow - (1. + EMPHASIS_SCALE * strength)).abs() < 0.002,
            "grew {grow} at strength {strength}"
        );

        // A word much wider than the row height is capped instead of
        // spreading into its neighbours.
        let long = timed(&[("UnbreakableWord", 1., 3.)]);
        let (shapes, baseline) = emphasis_shapes(&long, 2., false, 0.);
        let (base_min, base_max) = row_span_x(&baseline.rows[0]);
        let (min, max) = row_span_x(&shapes.last().unwrap().galley.rows[0]);
        let grow = (max - min) / (base_max - base_min);
        let reach = (baseline.rows[0].height() * 0.075).max(1.5);
        let capped = reach / ((base_max - base_min) * 0.5).max(1.);
        assert!(grow < 1.07, "long word grew {grow}");
        assert!((grow - (1. + capped)).abs() < 0.002);
    }

    fn drawn_text(blur: f32, reduced: bool) -> Vec<egui::epaint::TextShape> {
        let ctx = test_context();
        let out = ctx.run(egui::RawInput::default(), |ctx| {
            let painter = ctx.layer_painter(egui::LayerId::background());
            let mut phrase = line(1., "ABC / abc");
            phrase.words = vec![(1., "ABC".into())];
            let galley = layout_line(&painter, &phrase, 30., 400.);
            draw_line(
                &painter,
                pos2(50., 100.),
                galley,
                LineStyle {
                    alpha: 0.9,
                    blur,
                    cursor: Some(sweep_at(&phrase, 1.6, 3.)),
                    reduced,
                    playing: true,
                    fade: 12.,
                },
            );
        });
        out.shapes
            .into_iter()
            .filter_map(|s| match s.shape {
                egui::Shape::Text(t) => Some(t),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn lift_moves_whole_glyphs_and_leaves_translation_in_place() {
        let normal = drawn_text(0., false);
        let flat = drawn_text(0., true);
        let moving = &normal[0].galley.rows;
        let still = &flat[0].galley.rows;
        assert_eq!(moving.len(), 2);
        let mut lifted = 0;
        for (line, (a, b)) in moving.iter().zip(still).enumerate() {
            let a = &a.visuals.mesh.vertices;
            let b = &b.visuals.mesh.vertices;
            for (q, p) in a.as_chunks::<4>().0.iter().zip(b.as_chunks::<4>().0) {
                let delta = p[0].pos.y - q[0].pos.y;
                if delta > 0.01 {
                    assert_eq!(line, 0);
                    lifted += 1;
                }
                for (v, u) in q.iter().zip(p) {
                    assert!((u.pos.y - v.pos.y - delta).abs() < 0.0001);
                    assert_eq!(v.pos.x, u.pos.x);
                }
            }
        }
        assert!(lifted > 0);
    }

    #[test]
    fn defocus_submits_nine_samples_in_three_shared_mesh_groups() {
        let shapes = drawn_text(2., false);
        assert_eq!(shapes.len(), 3);
        let center = &shapes[2].galley;
        assert_eq!(
            shapes.iter().map(|s| s.galley.num_vertices).sum::<usize>(),
            center.num_vertices * 9
        );
        for tap in &shapes[..2] {
            assert_eq!(tap.galley.num_indices, center.num_indices * 4);
            for group in tap.galley.rows.chunks_exact(center.rows.len()) {
                for (a, b) in group.iter().zip(&center.rows) {
                    assert!(Arc::ptr_eq(&a.row, &b.row));
                    assert!(a.pos.distance(b.pos) > 0.);
                }
            }
        }
        assert_eq!(drawn_text(0.16, false).len(), 1);
    }

    #[test]
    fn song_and_output_corrections_combine_before_clamping_or_selecting_a_line() {
        let lines = [line(0., "A"), line(1., "B")];
        let late = LyricTiming::new(125, 0.2);
        assert_eq!(late.display(0.), -0.325);
        assert_eq!(cue_at(&lines, late.display(0.324)).end, 0);
        assert_eq!(cue_at(&lines, late.display(0.325)).end, 1);
        assert_eq!(late.audio(0.), 0.325);
        assert_eq!(late.audio(1.), 1.325);
        let early = LyricTiming::new(-400, 0.35);
        assert_eq!(early.audio(0.01), 0.);
        assert_eq!(early.audio(0.1), 0.05);
        assert_eq!(early.display(0.), 0.05);
        assert_eq!(LyricTiming::new(2000, -2.), LyricTiming::default());
        assert_eq!(LyricTiming::new(i32::MAX, 3.).audio(0.), 32.);
        assert_eq!(LyricTiming::new(i32::MIN, -3.).display(0.), 32.);
        for invalid in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            assert_eq!(LyricTiming::new(225, invalid).audio(1.), 1.225);
        }
        for ms in [-30_000, -175, 0, 25, 30_000] {
            let timing = LyricTiming::new(ms, 0.);
            for p in [0., 0.05, 45.586, 4100.123] {
                assert_eq!(timing.display(p), crate::lyric_clock::display(p, ms));
                assert_eq!(timing.audio(p), crate::lyric_clock::audio(p, ms));
            }
        }
    }

    #[test]
    fn translated_lead_and_backing_syllables_use_one_corrected_playback_position() {
        let lines = crate::ttml::parse(
            r#"<tt><p begin="10" end="14">
                <span begin="10" end="12">甲</span><span begin="12" end="14">乙</span>
                <span role="x-translation">主声</span>
                <span role="x-bg" begin="11" end="12"><span begin="11" end="12">丙</span></span>
            </p><p begin="20">丁</p></tt>"#,
        );
        let timing = LyricTiming::new(-150, 0.4);
        let mut state = Karaoke::default();
        assert_eq!(state.cue(&lines, timing.display(11.249)).end, 1);
        assert_eq!(state.cue(&lines, timing.display(11.25)).end, 2);
        let pos = timing.display(11.75);
        let cue = state.cue(&lines, pos);
        assert_eq!(lines[0].translation, "主声");
        for (i, expected) in [(0, 0.75), (1, 0.5)] {
            assert!(cue.selected(i, &lines[i], pos));
            let sweep = sweep_at(&lines[i], pos, cue.until);
            assert_eq!(sweep.display_chars(false), expected);
            assert_eq!(sweep.display_chars(true), 1.);
        }
        assert!(state.cue(&lines, timing.display(14.249)).wait.is_none());
        assert_eq!(
            state.cue(&lines, timing.display(14.25)).wait.unwrap().start,
            14.
        );
        assert_eq!(state.cue(&lines, timing.display(20.25)).first, 2);
        assert_eq!(state.cue(&lines, timing.display(10.25)).first, 0);
        assert_eq!(timing.audio(lines[1].time), 11.25);
    }

    #[test]
    fn repeated_and_shuffled_100_lyric_clicks_return_the_correct_audio_millisecond() {
        use egui::{CentralPanel, Event, Frame, PointerButton, RawInput};
        let ctx = test_context();
        let area = Rect::from_min_size(Pos2::ZERO, vec2(400., 500.));
        let pos = pos2(50., 215.);
        let button = |pressed| Event::PointerButton {
            pos,
            pressed,
            button: PointerButton::Primary,
            modifiers: Default::default(),
        };
        let mut state = Karaoke::default();
        let start_ms = |i: usize| 40_125 + i as i32 * 1125;
        let lines: Vec<_> = (0..41)
            .map(|i| {
                let start = start_ms(i) as f32 / 1000.;
                let mut row = line(start, "甲乙");
                if i % 2 == 0 {
                    row.words = vec![(start, "甲".into()), (start + 0.5, "乙".into())];
                }
                row
            })
            .collect();
        let calibrations = [
            (-30_000, -2000),
            (125, -450),
            (0, 0),
            (-250, 250),
            (30_000, 2000),
            (17, 50),
        ];
        for n in 0..100 {
            let i = ((n - usize::from(n % 8 == 1)) * 17) % lines.len();
            let (song_ms, device_ms) = calibrations[n % calibrations.len()];
            let timing = LyricTiming::new(song_ms, device_ms as f32 / 1000.);
            let audio_ms = start_ms(i) + song_ms + device_ms;
            let preview = timing.display((audio_ms + 250) as f32 / 1000.);
            state.set_timing(timing);
            state.follow_position();
            for click in [false, true] {
                let events = if click {
                    vec![Event::PointerMoved(pos), button(true), button(false)]
                } else {
                    vec![Event::PointerMoved(pos)]
                };
                let input = RawInput {
                    screen_rect: Some(area),
                    time: Some(n as f64 + if click { 0.1 } else { 0. }),
                    events,
                    ..Default::default()
                };
                let mut seek = None;
                let _ = ctx.run(input, |ctx| {
                    CentralPanel::default().frame(Frame::NONE).show(ctx, |ui| {
                        seek = state.show(ui, area, &lines, preview, n % 3 != 0, n % 2 == 0);
                    });
                });
                if click {
                    let audio = timing.audio(seek.expect("pressed lyric"));
                    assert_eq!(audio, audio_ms as f32 / 1000., "click {n}");
                    assert_eq!(state.cue(&lines, timing.display(audio)).first, i);
                    assert_eq!(timing.display(audio), lines[i].time);
                } else {
                    assert_eq!(seek, None);
                    assert_eq!(state.anchor, Some(i), "preview {n}");
                    assert_eq!(state.velocity, 0.);
                }
            }
        }
    }

    #[test]
    fn small_output_changes_cancel_a_pending_click_without_resetting_an_unchanged_clock() {
        let mut state = Karaoke::default();
        let timing = LyricTiming::new(50, 0.1);
        state.set_timing(timing);
        let lines = [line(0., "A"), line(1., "B")];
        state.cue(&lines, timing.display(1.2));
        state.pressed_time = Some(1.);
        state.browsing_until = 20.;
        state.set_timing(timing);
        assert_eq!(state.pressed_time, Some(1.));
        assert_eq!(state.browsing_until, 20.);
        state.set_timing(LyricTiming::new(50, 0.15));
        assert_eq!(state.pressed_time, None);
        assert_eq!(state.browsing_until, 0.);
    }

    #[test]
    fn overlapping_vocals_keep_their_own_clock_and_postpone_the_rest() {
        let lines = crate::qrc::parse(
            "[1000,8000]甲(1000,8000)\n[2000,1000]乙(2000,1000)\n[4000,1000]丙(4000,1000)\n[15000,1000]丁(15000,1000)",
        );
        let mut state = Karaoke::default();
        assert_eq!(sung_chars(&lines[0], 1.5, 2.), 0.0625);
        let cue = state.cue(&lines, 4.5);
        assert!(cue.selected(0, &lines[0], 4.5));
        assert!(!cue.selected(1, &lines[1], 4.5));
        assert!(cue.selected(2, &lines[2], 4.5));
        assert_eq!(sung_chars(&lines[0], 5., cue.until), 0.5);
        assert!(state.cue(&lines, 6.).wait.is_none());
        assert_eq!(state.cue(&lines, 9.).wait.unwrap().start, 9.);
        assert_eq!(state.cue(&lines, 15.).first, 3);
        assert_eq!(state.cue(&lines, 0.5).end, 0);
        assert_eq!(state.held_until, 0.);
        assert_eq!(state.cue(&lines, 5.5).first, 2);
    }

    #[test]
    fn a_held_cursor_does_not_lift_an_unsung_syllable() {
        let lines = crate::qrc::parse("[1000,6000]甲(2000,1000)乙(5000,1500)");
        let at = |t| sweep_at(&lines[0], t, 9.);
        assert!(!at(1.5).moving);
        assert!(at(2.5).moving);
        assert_eq!(at(2.).display_chars(true), 1.);
        assert_eq!(at(2.5).display_chars(false), 0.5);
        assert_eq!(at(3.).chars, 1.);
        assert!(!at(4.999).moving);
        assert_eq!(at(4.999).display_chars(true), 1.);
        assert!(at(5.).moving);
        assert_eq!(at(5.).display_chars(true), 2.);
        assert!(!at(6.5).moving);
        assert_eq!(at(8.).chars, 2.);
    }

    #[test]
    fn extra_translation_rows_do_not_pull_the_live_syllable_offscreen() {
        let ctx = test_context();
        let mut verse = line(0., &"甲乙丙丁".repeat(32));
        verse.translation = "译文".repeat(300);
        verse.romanization = "jia yi bing ding ".repeat(32);
        let _ = ctx.run(Default::default(), |ctx| {
            let galley = ctx.fonts(|fonts| fonts.layout_job(lyric_job(&verse, 24., 180.)));
            let height = galley.size().y;
            let first_height = galley.rows[0].height();
            let rect = Rect::from_min_size(Pos2::ZERO, vec2(220., 240.));
            let main_end = galley
                .rows
                .iter()
                .position(|r| r.ends_with_newline)
                .unwrap();
            assert!(main_end > 2);
            let mut cursor = 0;
            for row in &galley.rows[..=main_end] {
                let fraction = (cursor as f32 + 0.5) / 128.;
                let progress = layout_progress(&galley, height, fraction, true, false);
                let y = 90. + reading_offset(rect, 90., first_height, height, progress);
                assert!(y + row.min_y() >= 25. && y + row.max_y() <= 215.);
                let reduced = |frac| layout_progress(&galley, height, frac, true, true);
                assert_eq!(reduced(fraction), reduced(fraction + 0.25 / 128.));
                cursor += row.glyphs.len();
            }
            assert_eq!(cursor, 128);
        });
    }

    #[test]
    fn click_keeps_the_pressed_row_across_a_cue_change_and_cancels_on_replacement() {
        use egui::{CentralPanel, Event, Frame, PointerButton, RawInput};
        let ctx = test_context();
        let mut state = Karaoke::default();
        let area = Rect::from_min_size(Pos2::ZERO, vec2(400., 500.));
        let lines = [line(1., "A"), line(2., "B"), line(3., "C")];
        let press = |pressed| Event::PointerButton {
            pos: pos2(50., 215.),
            button: PointerButton::Primary,
            pressed,
            modifiers: Default::default(),
        };
        let mut frame = |lines: &[Line], time, events| {
            let mut seek = None;
            let input = RawInput {
                screen_rect: Some(area),
                events,
                ..Default::default()
            };
            let _ = ctx.run(input, |ctx| {
                CentralPanel::default().frame(Frame::NONE).show(ctx, |ui| {
                    seek = state.show(ui, area, lines, time, true, true);
                });
            });
            seek
        };
        frame(&lines, 1.8, vec![Event::PointerMoved(pos2(50., 215.))]);
        assert_eq!(frame(&lines, 1.95, vec![press(true)]), None);
        assert_eq!(frame(&lines, 2.04, vec![press(false)]), Some(1.));
        assert_eq!(frame(&lines, 2.1, vec![press(true)]), None);
        let replacement = [line(0., "X"), line(1.5, "Y"), line(3., "Z")];
        assert_eq!(frame(&replacement, 2.2, vec![press(false)]), None);
        assert_eq!(
            frame(&replacement, 2.3, vec![press(true), press(false)]),
            Some(1.5)
        );
    }

    #[test]
    fn paused_reduced_and_background_views_do_not_run_the_scroll_spring() {
        let ctx = test_context();
        let area = Rect::from_min_size(Pos2::ZERO, vec2(400., 500.));
        let lines = [line(1., "A"), line(2., "B")];
        for (playing, reduced, focused, minimized) in [
            (false, false, true, false),
            (true, true, true, false),
            (true, false, false, false),
            (true, false, false, true),
        ] {
            let mut state = Karaoke::default();
            state.cue(&lines, 1.99);
            state.anchor = Some(0);
            state.previous_time = 1.99;
            state.was_playing = true;
            state.velocity = -200.;
            let mut input = egui::RawInput {
                screen_rect: Some(area),
                focused,
                ..Default::default()
            };
            input
                .viewports
                .entry(input.viewport_id)
                .or_default()
                .minimized = Some(minimized);
            let out = ctx.run(input, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    state.show(ui, area, &lines, 2.01, playing, reduced);
                });
            });
            assert_eq!(state.velocity, 0.);
            assert_eq!(state.anchor, Some(usize::from(!minimized)));
            let text_visible = out
                .shapes
                .iter()
                .any(|s| matches!(s.shape, egui::Shape::Text(_)));
            assert_eq!(text_visible, !minimized);
        }
    }

    #[test]
    fn companion_layout_keeps_sweep_and_wrap_on_the_original_clock() {
        let mut verse = line(1.0, "甲乙");
        verse.words = vec![(1., "甲".into()), (2., "乙".into())];
        let plain = lyric_job(&verse, 30., 180.);
        assert_eq!(plain.sections.len(), 1);
        assert_eq!(plain.text, "甲乙");
        verse.translation = "丙丁".into();
        verse.romanization = "jia yi".into();
        let job = lyric_job(&verse, 30., 180.);
        assert_eq!(job.text, "甲乙\n丙丁\njia yi");
        assert_eq!(job.wrap.max_width, 180.);
        assert_eq!(job.sections[0].format.font_id.size, 30.);
        assert!(job.sections[2].format.font_id.size < 30.);
        assert!(job.sections[4].format.font_id.size < job.sections[2].format.font_id.size);
        assert_ne!(job.sections[2].format.color, job.sections[4].format.color);
        assert_eq!(sung_chars(&verse, 1.5, 3.), 0.5);
        assert_eq!(reading_progress(&verse, 1.5, 3.), 0.25);
        assert_eq!(
            lyric_job(&line(1., "甲 / 乙 / 丙"), 30., 180.).text,
            "甲\n乙\n丙"
        );
    }

    #[test]
    fn intro_never_highlights_a_future_line() {
        let lines = [line(8.0, "first"), line(11.0, "second")];
        let intro = cue_at(&lines, 2.0);
        assert_eq!((intro.first, intro.end), (0, 0));
        assert_eq!(intro.wait.unwrap().end, 8.0);
        assert_eq!(cue_at(&lines, 8.0).end, 1);
        assert!(cue_at(&[line(0.45, "quick")], 0.1).wait.is_none());
        assert!(cue_at(&[line(-1.0, "untimed")], 100.0).wait.is_none());
    }

    #[test]
    fn simultaneous_rows_share_one_time_interval() {
        let lines = [
            line(2.0, "A"),
            line(2.0, "B"),
            line(2.0, "C"),
            line(6.5, "D"),
        ];
        let cue = cue_at(&lines, 2.0);
        assert_eq!((cue.first, cue.end, cue.until), (0, 3, 6.5));
        let cue = cue_at(&lines, 6.5);
        assert_eq!((cue.first, cue.end), (3, 4));
        assert!(cue.wait.is_none());
    }

    #[test]
    fn interlude_waits_for_last_syllable_and_reverses_on_seek() {
        let mut first = line(1.0, "甲乙");
        first.words = vec![(1.0, "甲".into()), (9.0, "乙".into())];
        let lines = [first, line(18.0, "丙")];
        assert!(cue_at(&lines, 8.9).wait.is_none());
        let gap = cue_at(&lines, 12.0);
        assert_eq!((gap.first, gap.end), (1, 1));
        assert_eq!(gap.wait.unwrap().end, 18.0);
        assert!(cue_at(&lines, 18.0).wait.is_none());
        assert!(cue_at(&lines, 6.0).wait.is_none());
        assert!(cue_at(&lines, 100.0).wait.is_none());
    }

    #[test]
    fn sustained_qrc_note_finishes_before_the_rest_and_seeks_back() {
        let lines = crate::qrc::parse("[1000,10000]啊(1000,10000)\n[16000,1200]乙(16000,1200)");
        let first = &lines[0];
        assert_eq!(first.end, Some(11.0));
        assert_eq!(first.word_ends, [Some(11.0)]);
        assert_eq!(sung_chars(first, 6.0, 16.0), 0.5);
        assert_eq!(reading_progress(first, 6.0, 16.0), 0.5);
        assert!(cue_at(&lines, 10.999).wait.is_none());
        assert_eq!(sung_chars(first, 11.0, 16.0), 1.0);
        let rest = cue_at(&lines, 11.0).wait.unwrap();
        assert_eq!((rest.start, rest.end), (11.0, 16.0));
        assert_eq!(cue_at(&lines, 16.0).first, 1);
        assert_eq!(cue_at(&lines, 7.0).first, 0);
    }

    #[test]
    fn ttml_sweep_holds_between_syllables_and_uses_the_final_duration() {
        let lines = crate::ttml::parse(
            r#"<tt><p begin="1s">
            <span begin="1s" end="2s">甲</span><span begin="5s" dur="6s">乙</span>
            </p><p begin="16s">丙</p></tt>"#,
        );
        let first = &lines[0];
        assert_eq!(sung_chars(first, 1.5, 16.0), 0.5);
        assert_eq!(sung_chars(first, 4.0, 16.0), 1.0);
        assert_eq!(sung_chars(first, 8.0, 16.0), 1.5);
        assert_eq!(reading_progress(first, 8.0, 16.0), 0.75);
        assert_eq!(cue_at(&lines, 11.0).wait.unwrap().start, 11.0);
    }

    #[test]
    fn line_end_controls_paragraph_scroll_and_the_final_untimed_syllable() {
        let lines = crate::ttml::parse(
            r#"<tt>
            <p begin="1s" dur="2s">甲乙丙</p>
            <p begin="1s" end="4s"><span begin="2s">丁</span></p>
            <p begin="8s">戊</p></tt>"#,
        );
        assert_eq!(reading_progress(&lines[0], 2.0, 8.0), 0.5);
        assert_eq!(sung_chars(&lines[1], 3.0, 8.0), 0.5);
        assert!(cue_at(&lines, 3.5).wait.is_none());
        assert_eq!(cue_at(&lines, 4.0).wait.unwrap().start, 4.0);
    }

    #[test]
    fn overlapping_or_invalid_ends_do_not_block_following_words_or_lines() {
        let mut first = line(1.0, "甲乙");
        first.words = vec![(1.0, "甲".into()), (3.0, "乙".into())];
        first.end = Some(2.0);
        first.word_ends = vec![Some(10.0), Some(f32::NAN)];
        assert_eq!(sung_chars(&first, 2.0, 4.0), 0.5);
        assert_eq!(sung_chars(&first, 3.5, 4.0), 1.5);
        first.end = Some(f32::INFINITY);
        first.word_ends.clear();
        assert_eq!(sung_chars(&first, 3.5, 4.0), 1.5);
        assert!(phrase_end(&first).is_finite());
    }

    #[test]
    fn simultaneous_syllables_and_translations_do_not_skip_a_word() {
        let mut words = line(2.0, "甲乙 / A / B");
        words.words = vec![
            (2.0, "甲".into()),
            (2.0, "乙".into()),
            (2.0, " / A".into()),
            (2.0, " / B".into()),
        ];
        assert_eq!(sung_chars(&words, 2.0, 3.0), 0.0);
        assert_eq!(sung_chars(&words, 2.5, 3.0), 1.0);
        assert_eq!(sung_chars(&words, 3.0, 3.0), 2.0);
    }

    #[test]
    fn oversized_verse_reaches_both_edges_of_the_reading_area() {
        let r = Rect::from_min_size(Pos2::ZERO, vec2(480.0, 500.0));
        let offset = |height, progress| reading_offset(r, 200.0, 40.0, height, progress);
        assert_eq!(offset(40.0, 0.0), 0.0);
        assert_eq!(offset(120.0, 0.0), -40.0);
        assert_eq!(offset(1500.0, 0.0) + 200.0, 67.5);
        assert_eq!(offset(1500.0, 1.0) + 200.0 + 1500.0, 432.5);
        assert!(offset(1500.0, 0.4) > offset(1500.0, 0.6));
    }

    #[test]
    fn seeking_discards_the_previous_scroll_velocity() {
        let mut state = Karaoke {
            anchor: Some(4),
            offset: 63.0,
            velocity: 50.0,
            browsing_until: 16.0,
            ..Default::default()
        };
        state.follow_position();
        assert_eq!(state.anchor, None);
        assert_eq!(
            (state.offset, state.velocity, state.browsing_until),
            (0.0, 0.0, 0.0)
        );
    }

    #[test]
    fn timestamped_words_use_character_units() {
        let line = Line {
            time: 2.0,
            text: "云间 星河".into(),
            words: vec![(2.0, "云间 ".into()), (3.0, "星河".into())],
            ..Default::default()
        };
        assert_eq!(sung_chars(&line, 1.0, 4.0), 0.0);
        assert_eq!(sung_chars(&line, 2.5, 4.0), 1.5);
        assert_eq!(sung_chars(&line, 3.5, 4.0), 4.0);
        assert_eq!(sung_chars(&line, 4.0, 4.0), 5.0);
    }
}
