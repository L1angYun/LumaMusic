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

#[derive(Clone, Copy, Default)]
pub(crate) struct ShowContext {
    pub scrubbing: bool,
    pub energy: f32,
    pub beat: f32,
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum ReanchorMode {
    #[default]
    None,
    Hard,
    Smooth,
    Scrub,
}

#[derive(Clone)]
struct DrawnRow {
    index: usize,
    origin: Pos2,
    galley: Arc<Galley>,
    alpha: f32,
    fade: f32,
}

struct Departing {
    rows: Vec<DrawnRow>,
    elapsed: f32,
    duration: f32,
    direction: f32,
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
    // Continuous visual transition channels ("潮汐聚焦"):
    play_mix: f32,
    play_mix_init: bool,
    browse_mix: f32,
    browse_mix_init: bool,
    line_focus: Vec<f32>,
    companion_focus: Vec<f32>,
    focus_init: bool,
    wait_slot_mix: f32,
    last_wait: Option<(Wait, f32)>,
    hover_rect: Option<Rect>,
    hover_alpha: f32,
    // Purely visual vertical settle offset for nearby seeks / click-to-seek
    // and scrub previews; absorbed into `offset` immediately if the user drags.
    visual_glide: f32,
    reanchor: ReanchorMode,
    last_drawn: Vec<DrawnRow>,
    last_active: Option<usize>,
    departing: Option<Departing>,
    enter_elapsed: f32,
    enter_duration: f32,
    enter_direction: f32,
    pending_swap: bool,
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
        self.visual_glide = 0.0;
        self.reanchor = ReanchorMode::Hard;
    }

    /// Smoothly re-anchor after a user seek or lyric click: glides directly
    /// from the row's last rendered screen Y if visible, or cross-dissolves
    /// across long jumps instead of teleporting in one frame.
    pub(crate) fn smooth_seek(&mut self) {
        self.anchor = None;
        self.velocity = 0.0;
        self.trail = 0.;
        self.offset = 0.0;
        self.browsing_until = 0.0;
        self.pressed_time = None;
        self.fling = 0.;
        self.reanchor = ReanchorMode::Smooth;
    }

    /// Continuous preview while dragging the progress rail.
    pub(crate) fn smooth_scrub(&mut self) {
        self.anchor = None;
        self.velocity = 0.0;
        self.trail = 0.;
        self.offset = 0.0;
        self.browsing_until = 0.0;
        self.pressed_time = None;
        self.fling = 0.;
        self.reanchor = ReanchorMode::Scrub;
    }

    /// Capture currently visible lines as a softly fading outgoing layer
    /// before a track change or lyric replacement so the column never flashes
    /// to an empty void while the background worker loads the next file.
    pub(crate) fn begin_track_change(&mut self) {
        self.pressed_time = None;
        self.browsing_until = 0.0;
        self.fling = 0.0;
        self.velocity = 0.0;
        self.trail = 0.0;
        self.visual_glide = 0.0;
        if self.departing.is_none() && !self.last_drawn.is_empty() {
            self.departing = Some(Departing {
                rows: std::mem::take(&mut self.last_drawn),
                elapsed: 0.0,
                duration: 0.17,
                direction: 1.0,
            });
        }
        self.pending_swap = true;
    }

    /// Reset playback/layout caches for incoming lyrics while preserving any
    /// outgoing ghost layer so old and new verses crossfade continuously.
    pub(crate) fn prepare_for_new_lines(&mut self) {
        self.begin_track_change();
        let departing = self.departing.take();
        let timing = self.timing;
        let play_mix = self.play_mix;
        let play_mix_init = self.play_mix_init;
        *self = Self {
            timing,
            departing,
            play_mix,
            play_mix_init,
            pending_swap: true,
            ..Default::default()
        };
    }

    pub(crate) fn has_departing(&self) -> bool {
        self.departing.is_some()
    }

    /// Paint only the fading outgoing lyrics while waiting for the next
    /// track's lyric file or after switching to an instrumental track.
    pub(crate) fn show_departing(&mut self, ui: &mut Ui, rect: Rect, reduced: bool) {
        let (dt, focused, minimized) = ui.input(|i| {
            (
                i.unstable_dt.clamp(0., 0.065),
                i.focused,
                i.viewport().minimized == Some(true),
            )
        });
        if minimized || rect.width() < 40.0 || rect.height() < 40.0 || !ui.is_rect_visible(rect) {
            self.departing = None;
            return;
        }
        let reduced = reduced || !focused;
        let painter = ui.painter().with_clip_rect(rect);
        if self.step_and_paint_departing(&painter, dt, reduced) && focused {
            ui.ctx().request_repaint();
        }
    }

    fn step_and_paint_departing(&mut self, painter: &Painter, dt: f32, reduced: bool) -> bool {
        let Some(dep) = self.departing.as_mut() else {
            return false;
        };
        let duration = if reduced {
            dep.duration.min(0.10)
        } else {
            dep.duration
        };
        dep.elapsed += dt;
        if dep.elapsed >= duration || duration <= 0.0 {
            self.departing = None;
            return false;
        }
        let t = (dep.elapsed / duration).clamp(0.0, 1.0);
        let fade_out = 1.0 - smooth(t);
        let drift = if reduced {
            0.0
        } else {
            -dep.direction * 14.0 * ease_out_cubic(t)
        };
        let blur = if reduced { 0.0 } else { 1.4 * smooth(t) };
        for row in &dep.rows {
            let alpha = row.alpha * fade_out;
            if alpha <= 0.008 {
                continue;
            }
            draw_line(
                painter,
                pos2(row.origin.x, row.origin.y + drift),
                row.galley.clone(),
                LineStyle {
                    alpha,
                    blur,
                    cursor: None,
                    reduced,
                    playing: false,
                    play_mix: 0.0,
                    scale: 1.0,
                    companion_alpha: 1.0,
                    fade: row.fade,
                },
            );
        }
        true
    }

    pub(crate) fn set_timing(&mut self, timing: LyricTiming) {
        if timing != self.timing {
            // Even a 50 ms output change can move a syllable under a held
            // pointer. Discard the old click and follow the new clock at once.
            self.last_drawn.clear();
            self.departing = None;
            self.follow_position();
            self.timing = timing;
        }
    }

    pub(crate) fn cue(&mut self, lines: &[Line], position: f32) -> Cue {
        let source = (lines.as_ptr() as usize, lines.len());
        if self.source != Some(source) {
            let had_source = self.source.is_some();
            let old_drawn = std::mem::take(&mut self.last_drawn);
            let old_departing = self.departing.take();
            let pending_swap = self.pending_swap;
            let play_mix = self.play_mix;
            let play_mix_init = self.play_mix_init;
            let departing = if old_departing.is_some() {
                old_departing
            } else if had_source && !old_drawn.is_empty() {
                Some(Departing {
                    rows: old_drawn,
                    elapsed: 0.0,
                    duration: 0.16,
                    direction: 1.0,
                })
            } else {
                None
            };
            let arm_enter = departing.is_some() || pending_swap;
            *self = Self {
                source: Some(source),
                timing: self.timing,
                departing,
                play_mix,
                play_mix_init,
                enter_elapsed: 0.0,
                enter_duration: if arm_enter {
                    crate::design::MOTION_LYRIC_SWAP
                } else {
                    0.0
                },
                enter_direction: 1.0,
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

    #[cfg(test)]
    pub fn show(
        &mut self,
        ui: &mut Ui,
        rect: Rect,
        lines: &[Line],
        position: f32,
        playing: bool,
        reduced: bool,
    ) -> Option<f32> {
        self.show_immersive(
            ui,
            rect,
            lines,
            position,
            playing,
            reduced,
            ShowContext::default(),
        )
    }

    pub(crate) fn show_immersive(
        &mut self,
        ui: &mut Ui,
        rect: Rect,
        lines: &[Line],
        position: f32,
        playing: bool,
        reduced: bool,
        sctx: ShowContext,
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
            if self.departing.is_some() {
                self.show_departing(ui, rect, reduced);
            } else {
                *self = Self::default();
            }
            return None;
        }
        if minimized || rect.width() < 40.0 || rect.height() < 40.0 || !ui.is_rect_visible(rect) {
            self.pressed_time = None;
            self.velocity = 0.0;
            self.trail = 0.;
            self.fling = 0.;
            self.visual_glide = 0.0;
            self.departing = None;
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
        let resuming_from_browse = playing && !self.was_playing && self.browsing_until > 0.0;
        if timed && (jump || resuming_from_browse) && self.reanchor == ReanchorMode::None {
            if sctx.scrubbing {
                self.smooth_scrub();
            } else {
                self.smooth_seek();
            }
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
            // Absorb any residual glide into manual scroll so user input
            // immediately owns the lyric position with zero fight or jump.
            self.offset += self.visual_glide + shift.clamp(-rect.height(), rect.height());
            self.visual_glide = 0.0;
            self.reanchor = ReanchorMode::None;
            self.enter_duration = 0.0;
            self.departing = None;
            self.velocity = 0.0;
            self.trail = 0.;
            self.browsing_until = now + 4.0;
        }
        // While paused the user can read a different passage without a timer
        // pulling it back under the pointer. Playback or a seek restores focus.
        let browsing =
            !timed || (self.browsing_until > 0.0 && (!playing || now < self.browsing_until));

        // Continuous play/pause and browse/follow transition channels.
        let mut needs_repaint = false;
        let target_play = f32::from(playing);
        if !self.play_mix_init || reduced {
            self.play_mix = target_play;
            self.play_mix_init = true;
        } else {
            let (next, moving) = approach_linear(
                self.play_mix,
                target_play,
                dt,
                crate::design::MOTION_LYRIC_PLAY,
                false,
            );
            self.play_mix = next;
            needs_repaint |= moving;
        }
        let play_mix = smooth(self.play_mix);

        let target_browse = f32::from(browsing && timed);
        if !self.browse_mix_init || reduced {
            self.browse_mix = target_browse;
            self.browse_mix_init = true;
        } else {
            let (next, moving) = approach_linear(
                self.browse_mix,
                target_browse,
                dt,
                crate::design::MOTION_LYRIC_BROWSE,
                false,
            );
            self.browse_mix = next;
            needs_repaint |= moving;
        }
        let browse_mix = smooth(self.browse_mix);

        let wait = cue.wait.filter(|_| !browsing);
        if let Some(w) = wait {
            self.last_wait = Some((w, position));
        }
        let target_wait_vis = wait.map_or(0.0, |w| w.visibility(position, reduced));
        let (next_wait_mix, wait_moving) =
            approach_exp(self.wait_slot_mix, target_wait_vis, dt, 0.085, reduced);
        self.wait_slot_mix = next_wait_mix;
        if self.wait_slot_mix <= 0.002 && wait.is_none() {
            self.wait_slot_mix = 0.0;
            self.last_wait = None;
        } else {
            needs_repaint |= wait_moving;
        }
        let slot = self.wait_slot_mix * size * 0.56;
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
        let reanchor = std::mem::take(&mut self.reanchor);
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

            // Handle discontinuous re-anchors (seeks, lyric clicks, browse return)
            // without corrupting anchor/velocity invariants.
            if matches!(reanchor, ReanchorMode::Smooth | ReanchorMode::Scrub)
                && !self.last_drawn.is_empty()
            {
                let direction = match self.last_active {
                    Some(prev) if active > prev => 1.0,
                    Some(prev) if active < prev => -1.0,
                    _ => {
                        if elapsed >= 0.0 {
                            1.0
                        } else {
                            -1.0
                        }
                    }
                };
                if let Some(prev_row) = self.last_drawn.iter().find(|r| r.index == active) {
                    if !reduced {
                        let new_y = focus + target;
                        let delta = (prev_row.origin.y - new_y)
                            .clamp(-rect.height() * 0.85, rect.height() * 0.85);
                        if delta.abs() > 1.5 {
                            self.visual_glide = delta;
                        }
                    }
                } else if reanchor == ReanchorMode::Smooth {
                    // Long-distance jump: fade out previous visible rows and
                    // softly glide in the destination verse instead of flying
                    // across dozens of lines or snapping hard.
                    self.departing = Some(Departing {
                        rows: std::mem::take(&mut self.last_drawn),
                        elapsed: 0.0,
                        duration: 0.15,
                        direction,
                    });
                    self.enter_elapsed = 0.0;
                    self.enter_duration = if reduced {
                        0.10
                    } else {
                        crate::design::MOTION_LYRIC_SWAP
                    };
                    self.enter_direction = direction;
                    self.visual_glide = 0.0;
                } else if !reduced {
                    // Scrubbing across a large gap: light directional micro-drift.
                    self.visual_glide = direction * (size * 0.42);
                }
            }

            if anchor != active {
                if anchor.abs_diff(active) <= 4 {
                    let distance: f32 = (anchor.min(active)..anchor.max(active)).map(pitch).sum();
                    self.offset += if active > anchor { distance } else { -distance };
                } else {
                    // Far change while already anchored: cross-dissolve smoothly.
                    let direction = if active > anchor { 1.0 } else { -1.0 };
                    if !self.last_drawn.is_empty() {
                        self.departing = Some(Departing {
                            rows: std::mem::take(&mut self.last_drawn),
                            elapsed: 0.0,
                            duration: 0.15,
                            direction,
                        });
                        self.enter_elapsed = 0.0;
                        self.enter_duration = if reduced {
                            0.10
                        } else {
                            crate::design::MOTION_LYRIC_SWAP
                        };
                        self.enter_direction = direction;
                    }
                    self.offset = target;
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
                needs_repaint = true;
            }
        }

        // Decay purely visual glide smoothly (responsive during scrub, silky on seeks).
        if reduced || self.visual_glide.abs() <= 0.15 {
            self.visual_glide = 0.0;
        } else if dt > 0.0 {
            let tau = if sctx.scrubbing { 0.052 } else { 0.082 };
            self.visual_glide *= (-dt / tau).exp();
            if self.visual_glide.abs() <= 0.15 {
                self.visual_glide = 0.0;
            } else {
                needs_repaint = true;
            }
        }

        // Advance incoming swap reveal clock.
        let mut enter_active = false;
        if self.enter_duration > 0.0 {
            self.enter_elapsed += dt;
            if self.enter_elapsed >= self.enter_duration {
                self.enter_duration = 0.0;
                self.enter_elapsed = 0.0;
            } else {
                enter_active = true;
                needs_repaint = true;
            }
        }

        // Paint outgoing departing lines underneath incoming lyrics.
        if self.step_and_paint_departing(&painter, dt, reduced) {
            needs_repaint = true;
        }

        self.anchor = Some(anchor);
        self.last_active = Some(active);
        let mut first = anchor;
        let mut top = focus + self.offset + self.visual_glide;
        if self.wait_slot_mix > 0.005
            && let Some((draw_w, wait_pos)) = wait.map(|w| (w, position)).or(self.last_wait)
        {
            draw_wait(
                &painter,
                pos2(rect.left() + size * 0.36, top - (gap + slot) * 0.5),
                size,
                draw_w,
                wait_pos,
                self.wait_slot_mix,
                now as f32,
                if playing {
                    (sctx.energy * 0.65 + sctx.beat * 0.35).clamp(0.0, 1.0)
                } else {
                    0.0
                },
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

        // Ensure per-line focus trackers match line count cleanly.
        if self.line_focus.len() != lines.len() {
            self.line_focus.resize(lines.len(), 0.0);
            self.companion_focus.resize(lines.len(), 0.0);
            self.focus_init = false;
        }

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

        // First pass: collect visible rows so hover pill & scrub marker paint
        // cleanly behind text and `last_drawn` records exact screen origins.
        struct VisibleRow {
            index: usize,
            origin: Pos2,
            galley: Arc<Galley>,
            hit: Rect,
            distance: f32,
            hover: bool,
            selected: bool,
        }
        let mut visible: Vec<VisibleRow> = Vec::with_capacity(14);
        let mut pointed_time = None;
        let mut hover_target: Option<Rect> = None;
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
            if hover {
                ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
                pointed_time = Some(line.time);
                hover_target = Some(
                    Rect::from_min_size(origin, galley.size())
                        .expand2(vec2(size * 0.30, gap * 0.18))
                        .intersect(hit),
                );
            }
            let selected = cue.selected(index, line, position);
            visible.push(VisibleRow {
                index,
                origin,
                galley,
                hit,
                distance,
                hover,
                selected,
            });
        }

        // Smoothly glide and fade the hover glass pill between lyric rows.
        let target_hover_alpha = if hover_target.is_some() {
            feedback
        } else {
            0.0
        };
        let (next_ha, ha_moving) =
            approach_exp(self.hover_alpha, target_hover_alpha, dt, 0.06, reduced);
        self.hover_alpha = next_ha;
        needs_repaint |= ha_moving;
        if let Some(target_r) = hover_target {
            if let Some(cur_r) = self.hover_rect {
                if reduced || self.hover_alpha <= 0.02 {
                    self.hover_rect = Some(target_r);
                } else {
                    let k = -(-dt / 0.055).exp_m1();
                    let next_r = Rect::from_min_max(
                        cur_r.min.lerp(target_r.min, k),
                        cur_r.max.lerp(target_r.max, k),
                    );
                    if (next_r.min - target_r.min).length_sq() > 0.25
                        || (next_r.max - target_r.max).length_sq() > 0.25
                    {
                        needs_repaint = true;
                        self.hover_rect = Some(next_r);
                    } else {
                        self.hover_rect = Some(target_r);
                    }
                }
            } else {
                self.hover_rect = Some(target_r);
            }
        } else if self.hover_alpha <= 0.004 {
            self.hover_rect = None;
        }
        if self.hover_alpha > 0.004
            && let Some(bounds) = self.hover_rect
        {
            let pressed_now = response.is_pointer_button_down_on();
            let strength = if pressed_now { 24.0 } else { 13.0 };
            let radius = size * 0.32;
            painter.rect_filled(
                bounds,
                radius,
                Color32::from_white_alpha((strength * self.hover_alpha) as u8),
            );
            painter.rect_stroke(
                bounds,
                radius,
                egui::Stroke::new(
                    1.0 / ui.pixels_per_point(),
                    Color32::from_white_alpha(
                        ((if pressed_now { 34.0 } else { 18.0 }) * self.hover_alpha) as u8,
                    ),
                ),
                egui::StrokeKind::Inside,
            );
        }

        // Paint visible lyric rows with continuous tidal focus, staggered swap
        // arrival, delayed companion bloom, subtle active scale, and scrub cue.
        self.last_drawn.clear();
        let fade = if timed {
            rect.height() * 0.135
        } else {
            size * 0.87
        };
        for (vis_order, row) in visible.into_iter().enumerate() {
            let index = row.index;
            let line = &lines[index];
            let selected = row.selected;
            let intent = if row.hover { feedback } else { 0.0 };

            // Target line focus: respects word/line timing cues while smoothly
            // damping every state change (word-timed onset, LRC transition,
            // pause/resume, browse exit).
            let raw_target = if browsing || reduced || !playing || jump {
                f32::from(selected)
            } else if selected {
                entering_focus(position - line.time, !line.words.is_empty())
            } else if index < active {
                let end = explicit_phrase_end(line).map_or(focus_start, |t| t.max(focus_start));
                leaving_focus(position - end, row.distance)
            } else {
                0.0
            };
            if !self.focus_init || reduced {
                self.line_focus[index] = raw_target;
                self.companion_focus[index] = raw_target;
            } else {
                let tau = if raw_target >= self.line_focus[index] {
                    crate::design::MOTION_LYRIC_FOCUS_IN
                } else {
                    crate::design::MOTION_LYRIC_FOCUS_OUT
                };
                let (next_f, f_moving) =
                    approach_exp(self.line_focus[index], raw_target, dt, tau, false);
                self.line_focus[index] = next_f;
                needs_repaint |= f_moving;

                // Companion (translation / romanization) trails slightly behind
                // the primary vocal onset so the sung line leads visually.
                let comp_goal = smooth(((next_f - 0.16) / 0.84).clamp(0.0, 1.0));
                let (next_c, c_moving) =
                    approach_exp(self.companion_focus[index], comp_goal, dt, 0.105, false);
                self.companion_focus[index] = next_c;
                needs_repaint |= c_moving;
            }
            let focus_amount = self.line_focus[index];
            let companion_focus = self.companion_focus[index];

            // Staggered entrance during discontinuous swap (long seek / track change).
            let (enter_alpha, enter_shift) = if enter_active {
                let stagger = if reduced {
                    0.0
                } else {
                    (vis_order as f32 * 0.018).min(0.09)
                };
                let span = (self.enter_duration - stagger).max(0.08);
                let local_t = ((self.enter_elapsed - stagger) / span).clamp(0.0, 1.0);
                let eased = ease_out_cubic(local_t);
                let shift = if reduced {
                    0.0
                } else {
                    self.enter_direction * 12.0 * (1.0 - eased)
                };
                (smooth(local_t), shift)
            } else {
                (1.0, 0.0)
            };

            let origin = pos2(row.origin.x, row.origin.y + enter_shift);

            // Cinematic depth-of-field luminance blending smoothly with browse mode.
            let synced_base = if !timed {
                0.89
            } else {
                let depth_drop = 0.28 * smooth((row.distance.abs() - 0.72) / 2.25);
                let past_dim = if row.distance < -0.45 {
                    0.045 * smooth((-row.distance - 0.45) / 1.2)
                } else {
                    0.0
                };
                (0.58 - depth_drop - past_dim).clamp(0.24, 0.62)
            };
            let mut alpha = egui::lerp(synced_base..=0.76, browse_mix);
            alpha += (1.0 - alpha) * focus_amount;
            alpha += (0.92 - alpha).max(0.0) * intent;
            alpha *= enter_alpha;

            // Smooth camera rack-focus defocus: clears smoothly on focus, hover, or browse.
            let blur = if reduced {
                0.0
            } else {
                let raw_blur =
                    (size * 0.068).min(2.75) * smooth((row.distance.abs() - 0.58) / 1.95);
                raw_blur * (1.0 - browse_mix) * (1.0 - focus_amount) * (1.0 - intent)
            };

            // Subtle active-line depth prominence (+3% scale anchored at left-center).
            let row_scale = if reduced || !timed {
                1.0
            } else {
                1.0 + 0.030 * focus_amount * (1.0 - browse_mix)
            };

            // Delayed translation / romanization luminance lift.
            let companion_alpha = if !timed || browsing || reduced {
                1.0
            } else {
                0.78 + 0.22 * companion_focus
            };

            // Scrub preview anchor: slender sky-accent indicator beside the target verse.
            if sctx.scrubbing && index == active && timed {
                let main_h = row
                    .galley
                    .rows
                    .first()
                    .map_or(size * 1.1, |r| r.height())
                    .clamp(16.0, size * 1.35);
                let bar_x = (origin.x - size * 0.26).max(rect.left() + 3.0);
                let bar_rect = Rect::from_center_size(
                    pos2(bar_x, origin.y + main_h * 0.52),
                    vec2(3.0, main_h * 0.72),
                );
                painter.rect_filled(
                    bar_rect.expand(2.5),
                    3.0,
                    crate::design::ACC.gamma_multiply(0.18 * enter_alpha),
                );
                painter.rect_filled(
                    bar_rect,
                    1.5,
                    crate::design::ACC.gamma_multiply(0.92 * enter_alpha),
                );
            }

            let cursor = if selected && !line.words.is_empty() {
                Some(sweep_at(line, position, cue.until))
            } else {
                None
            };

            self.last_drawn.push(DrawnRow {
                index,
                origin: row.origin,
                galley: row.galley.clone(),
                alpha,
                fade,
            });

            draw_line(
                &painter,
                origin,
                row.galley,
                LineStyle {
                    alpha,
                    blur,
                    cursor,
                    reduced,
                    playing,
                    play_mix,
                    scale: row_scale,
                    companion_alpha,
                    fade,
                },
            );
            let _ = row.hit;
        }
        self.focus_init = true;

        if needs_repaint && focused {
            ui.ctx().request_repaint();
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
                self.smooth_seek();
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

fn ease_out_cubic(x: f32) -> f32 {
    let t = 1.0 - x.clamp(0.0, 1.0);
    1.0 - t * t * t
}

fn approach_exp(current: f32, target: f32, dt: f32, tau: f32, instant: bool) -> (f32, bool) {
    let diff = target - current;
    if instant || diff.abs() <= 0.002 || tau <= 0.0 {
        return (target, false);
    }
    if dt <= 0.0 {
        return (current, true);
    }
    let next = current + diff * -(-dt / tau).exp_m1();
    if (target - next).abs() <= 0.002 {
        (target, false)
    } else {
        (next, true)
    }
}

fn approach_linear(
    current: f32,
    target: f32,
    dt: f32,
    duration: f32,
    instant: bool,
) -> (f32, bool) {
    let diff = target - current;
    if instant || diff.abs() <= 0.001 || duration <= 0.0 {
        return (target, false);
    }
    if dt <= 0.0 {
        return (current, true);
    }
    let step = dt / duration;
    let next = if diff > 0.0 {
        (current + step).min(target)
    } else {
        (current - step).max(target)
    };
    if (target - next).abs() <= 0.001 {
        (target, false)
    } else {
        (next, true)
    }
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

fn draw_wait(
    p: &Painter,
    origin: Pos2,
    size: f32,
    wait: Wait,
    position: f32,
    slot_mix: f32,
    clock: f32,
    energy: f32,
    reduced: bool,
) {
    let progress = ((position - wait.start) / (wait.end - wait.start).max(0.001)).clamp(0.0, 1.0);
    let alpha = slot_mix.clamp(0.0, 1.0);
    if alpha <= 0.005 {
        return;
    }
    let beat_lift = if reduced {
        0.0
    } else {
        energy.clamp(0.0, 1.0) * 0.14
    };
    for i in 0..3 {
        let phase = progress * 3.0 - i as f32;
        let fill = if reduced {
            f32::from(phase >= 0.5)
        } else {
            smooth(phase)
        };
        let breath = if reduced {
            0.0
        } else {
            0.5 + 0.5 * (clock * 2.4 - i as f32 * 0.78).sin()
        };
        let radius = size
            * if reduced {
                0.12
            } else {
                0.112 + 0.028 * fill + (0.010 * breath + 0.012 * beat_lift) * (0.4 + 0.6 * fill)
            };
        let lift_y = if reduced {
            0.0
        } else {
            -size * 0.042 * breath * (0.35 + 0.65 * fill)
        };
        let c = origin + vec2(size * (0.17 + i as f32 * 0.53), lift_y);
        if !reduced && fill > 0.04 {
            let halo_a = ((28.0 + 24.0 * breath) * fill * alpha).clamp(0.0, 64.0) as u8;
            p.circle_filled(c, radius * 2.05, Color32::from_white_alpha(halo_a));
        }
        let core_a = ((88.0 + 148.0 * fill + 18.0 * breath) * alpha).clamp(0.0, 255.0) as u8;
        p.circle_filled(c, radius, Color32::from_white_alpha(core_a));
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
    play_mix: f32,
    scale: f32,
    companion_alpha: f32,
    fade: f32,
}

fn draw_line(painter: &Painter, origin: Pos2, mut galley: Arc<Galley>, style: LineStyle) {
    let LineStyle {
        alpha,
        blur,
        cursor,
        reduced,
        playing,
        play_mix,
        scale: row_scale,
        companion_alpha,
        fade,
    } = style;
    let play_mix = play_mix.clamp(0.0, 1.0);
    let row_scale = if reduced { 1.0 } else { row_scale };
    let companion_alpha = companion_alpha.clamp(0.0, 1.0);
    let has_row_scale = (row_scale - 1.0).abs() > 0.0005;
    let has_companion_mod = (companion_alpha - 1.0).abs() > 0.005;
    let lift = cursor
        .filter(|_| !reduced && play_mix > 0.01)
        .map_or(0., |s| s.lift * play_mix);
    let sweeping = !reduced && cursor.is_some_and(|s| s.moving) && (playing || play_mix > 0.01);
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

    // Fast path: non-sweeping, unscaled lines safely inside the vertical clip
    // fade band need ZERO per-vertex mesh cloning! Keep Arc<Row> shared and
    // apply `alpha` through TextShape::with_opacity_factor.
    let visible_rows = &galley.rows[first..end];
    let has_companion_rows = galley.rows.iter().any(|r| r.ends_with_newline);
    let safely_inside_fade = cursor.is_none()
        && active.is_none()
        && !has_row_scale
        && !(has_companion_mod && has_companion_rows)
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
    let total_mid_y = galley.size().y * 0.5;
    let layout = Arc::make_mut(&mut galley);
    let mut glyph_base = Some(0usize);
    let mut in_companion = false;
    if first != 0 || end < layout.rows.len() {
        layout.rows.truncate(end);
        for row in layout.rows.drain(..first) {
            if row.ends_with_newline {
                cursor = None;
                glyph_base = None;
                in_companion = true;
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
        let is_companion = in_companion;
        let row_y_before = placed.pos.y;
        if has_row_scale {
            // Anchor subtle active-line scale at left-center so left alignment
            // stays razor-straight while the phrase gently steps forward.
            placed.pos.y = total_mid_y + (placed.pos.y - total_mid_y) * row_scale;
        }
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
            in_companion = true;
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
        let row_opacity_mult = if is_companion { companion_alpha } else { 1.0 };
        let _ = row_y_before;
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
                let unscaled_x = vertex.pos.x;
                if has_row_scale {
                    vertex.pos.x *= row_scale;
                    vertex.pos.y *= row_scale;
                }
                vertex.pos.y -= dy;
                let screen_y = y + vertex.pos.y;
                let edge = (screen_y - clip.top()).min(clip.bottom() - screen_y);
                let mut opacity = alpha * row_opacity_mult * smooth(edge / fade);
                if let Some(x) = sweep {
                    let phase = (x - unscaled_x) / height;
                    let floor = egui::lerp(0.76..=0.56, play_mix);
                    let lit_factor = if sweeping {
                        let softness = egui::lerp(12.0..=1.32, play_mix);
                        smooth(0.5 + phase * softness)
                    } else if play_mix > 0.01 && play_mix < 0.99 {
                        smooth(0.5 + phase * egui::lerp(14.0..=1.45, play_mix))
                    } else {
                        f32::from(center < x)
                    };
                    opacity *= floor + (1.0 - floor) * lit_factor;
                }
                vertex.color = vertex.color.gamma_multiply(opacity);
            }
        }
        if has_row_scale {
            row.visuals.mesh_bounds = Rect::from_min_max(
                pos2(
                    row.visuals.mesh_bounds.min.x * row_scale,
                    row.visuals.mesh_bounds.min.y * row_scale,
                ),
                pos2(
                    row.visuals.mesh_bounds.max.x * row_scale,
                    row.visuals.mesh_bounds.max.y * row_scale,
                ),
            );
        }
    }
    if has_row_scale {
        let mut bounds = Rect::NOTHING;
        for placed in &layout.rows {
            bounds = bounds.union(placed.visuals.mesh_bounds.translate(placed.pos.to_vec2()));
        }
        if bounds.is_positive() {
            layout.mesh_bounds = bounds;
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
                    play_mix: 1.,
                    scale: 1.,
                    companion_alpha: 1.,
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
                    play_mix: 1.,
                    scale: 1.,
                    companion_alpha: 1.,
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

    #[test]
    fn approach_helpers_hit_endpoints_and_reverse_continuously() {
        assert_eq!(ease_out_cubic(0.0), 0.0);
        assert_eq!(ease_out_cubic(1.0), 1.0);
        assert!(ease_out_cubic(0.5) > 0.8);
        assert_eq!(approach_exp(0.2, 1.0, 0.016, 0.085, true), (1.0, false));
        assert_eq!(approach_linear(0.2, 1.0, 0.016, 0.20, true), (1.0, false));

        for hz in [30, 60, 120] {
            let dt = 1.0 / hz as f32;
            let mut v = 0.0;
            let mut prev = 0.0;
            for _ in 0..hz {
                let (next, _) = approach_exp(v, 1.0, dt, 0.085, false);
                assert!(next >= prev && next <= 1.0);
                prev = next;
                v = next;
            }
            assert_eq!(v, 1.0);
        }

        // Mid-flight reversal picks up from current value without jumping.
        let (mid, moving) = approach_linear(0.0, 1.0, 0.10, 0.20, false);
        assert!(moving && (mid - 0.5).abs() < 1e-5);
        let (back, still) = approach_linear(mid, 0.0, 0.05, 0.20, false);
        assert!(still && back < mid && back > 0.0);
    }

    #[test]
    fn smooth_seek_glides_visible_rows_and_crossfades_far_jumps() {
        let ctx = test_context();
        let area = Rect::from_min_size(Pos2::ZERO, vec2(440., 560.));
        let lines: Vec<Line> = (0..32)
            .map(|i| line(i as f32 * 3.0 + 1.0, &format!("第 {i} 句歌词")))
            .collect();
        let mut state = Karaoke::default();
        let run = |state: &mut Karaoke, time: f64, pos: f32, playing: bool, reduced: bool| {
            let input = egui::RawInput {
                screen_rect: Some(area),
                time: Some(time),
                ..Default::default()
            };
            let _ = ctx.run(input, |ctx| {
                egui::CentralPanel::default()
                    .frame(egui::Frame::NONE)
                    .show(ctx, |ui| {
                        state.show(ui, area, &lines, pos, playing, reduced);
                    });
            });
        };

        // Initial render at line 0 (lines 0..5 visible).
        run(&mut state, 0.0, 1.5, true, false);
        assert_eq!(state.anchor, Some(0));
        assert!(!state.last_drawn.is_empty());

        // Nearby smooth seek to visible line 2 glides smoothly without velocity spike.
        state.smooth_seek();
        run(&mut state, 0.016, 7.5, true, false);
        assert_eq!(state.anchor, Some(2));
        assert_eq!(state.velocity, 0.0);
        let initial_glide = state.visual_glide.abs();
        assert!(initial_glide > 20.0, "expected glide, got {initial_glide}");
        for step in 1..=30 {
            let prev = state.visual_glide.abs();
            run(
                &mut state,
                0.016 * (step + 1) as f64,
                7.5 + 0.016 * step as f32,
                true,
                false,
            );
            assert!(state.visual_glide.abs() <= prev + 0.001);
        }
        assert!(state.visual_glide.abs() < 2.0);

        // Far smooth seek to off-screen line 25 triggers departing ghost + enter reveal.
        state.smooth_seek();
        run(&mut state, 1.0, 76.5, true, false);
        assert_eq!(state.anchor, Some(25));
        assert!(state.departing.is_some());
        assert!(state.enter_duration > 0.0);
        for step in 1..=25 {
            run(
                &mut state,
                1.0 + 0.016 * step as f64,
                76.5 + 0.016 * step as f32,
                true,
                false,
            );
        }
        assert!(state.departing.is_none());
        assert_eq!(state.enter_duration, 0.0);
    }

    #[test]
    fn manual_scroll_immediately_absorbs_glide_and_never_fights_user() {
        let ctx = test_context();
        let area = Rect::from_min_size(Pos2::ZERO, vec2(440., 560.));
        let lines: Vec<Line> = (0..12)
            .map(|i| line(i as f32 * 3.0 + 1.0, &format!("歌词行 {i}")))
            .collect();
        let mut state = Karaoke::default();
        let run = |state: &mut Karaoke, time: f64, pos: f32, events: Vec<egui::Event>| {
            let input = egui::RawInput {
                screen_rect: Some(area),
                time: Some(time),
                events,
                ..Default::default()
            };
            let _ = ctx.run(input, |ctx| {
                egui::CentralPanel::default()
                    .frame(egui::Frame::NONE)
                    .show(ctx, |ui| {
                        state.show(ui, area, &lines, pos, true, false);
                    });
            });
        };
        run(
            &mut state,
            0.0,
            1.5,
            vec![egui::Event::PointerMoved(area.center())],
        );
        state.smooth_seek();
        run(
            &mut state,
            0.016,
            7.5,
            vec![egui::Event::PointerMoved(area.center())],
        );
        assert!(state.visual_glide.abs() > 10.0);

        // User scrolls mid-glide: glide must be absorbed immediately, never fighting scroll.
        run(
            &mut state,
            0.032,
            7.52,
            vec![
                egui::Event::PointerMoved(area.center()),
                egui::Event::MouseWheel {
                    unit: egui::MouseWheelUnit::Point,
                    delta: vec2(0.0, -48.0),
                    modifiers: egui::Modifiers::NONE,
                },
            ],
        );
        assert_eq!(state.visual_glide, 0.0);
        assert!(state.browsing_until > 0.0);
        assert!(state.departing.is_none());
    }

    #[test]
    fn track_change_preserves_departing_ghosts_across_clear_and_new_lines() {
        let ctx = test_context();
        let area = Rect::from_min_size(Pos2::ZERO, vec2(440., 560.));
        let track_a = [line(1.0, "旧歌第一句"), line(4.0, "旧歌第二句")];
        let track_b = [line(1.0, "新歌第一句"), line(4.0, "新歌第二句")];
        let mut state = Karaoke::default();
        let run_lines = |state: &mut Karaoke, time: f64, lines: &[Line]| {
            let input = egui::RawInput {
                screen_rect: Some(area),
                time: Some(time),
                ..Default::default()
            };
            ctx.run(input, |ctx| {
                egui::CentralPanel::default()
                    .frame(egui::Frame::NONE)
                    .show(ctx, |ui| {
                        state.show(ui, area, lines, 1.5, true, false);
                    });
            })
        };

        run_lines(&mut state, 0.0, &track_a);
        state.begin_track_change();
        assert!(state.has_departing());

        // While next track lyrics load (empty slice), outgoing ghosts still render cleanly.
        let out = run_lines(&mut state, 0.03, &[]);
        assert!(
            out.shapes
                .iter()
                .any(|s| matches!(s.shape, egui::Shape::Text(_)))
        );

        // New track lyrics arrive: departing ghosts continue fading while new lines enter.
        state.prepare_for_new_lines();
        assert!(state.has_departing());
        run_lines(&mut state, 0.06, &track_b);
        assert!(state.enter_duration > 0.0);
        for step in 1..=25 {
            run_lines(&mut state, 0.06 + step as f64 * 0.016, &track_b);
        }
        assert!(!state.has_departing());
        assert_eq!(state.enter_duration, 0.0);
    }

    #[test]
    fn pause_resume_and_companion_focus_smooth_normally_and_snap_in_reduced_motion() {
        let ctx = test_context();
        let area = Rect::from_min_size(Pos2::ZERO, vec2(440., 560.));
        let mut l0 = line(1.0, "主唱第一句");
        l0.translation = "First translation".into();
        let mut l1 = line(4.0, "主唱第二句");
        l1.translation = "Second translation".into();
        let lines = [l0, l1];
        let mut state = Karaoke::default();
        let run = |state: &mut Karaoke, time: f64, pos: f32, playing: bool, reduced: bool| {
            let input = egui::RawInput {
                screen_rect: Some(area),
                time: Some(time),
                ..Default::default()
            };
            let _ = ctx.run(input, |ctx| {
                egui::CentralPanel::default()
                    .frame(egui::Frame::NONE)
                    .show(ctx, |ui| {
                        state.show(ui, area, &lines, pos, playing, reduced);
                    });
            });
        };

        // Start playing at line 0.
        run(&mut state, 0.0, 1.5, true, false);
        assert_eq!(state.play_mix, 1.0);
        assert_eq!(state.line_focus[0], 1.0);
        assert_eq!(state.line_focus[1], 0.0);

        // Toggle pause: play_mix eases instead of snapping to 0 in one frame.
        run(&mut state, 0.05, 1.5, false, false);
        assert!(state.play_mix > 0.0 && state.play_mix < 1.0);

        // Advance to line 1 while playing: focus ramps smoothly and companion lags behind.
        run(&mut state, 0.08, 4.05, true, false);
        run(&mut state, 0.12, 4.09, true, false);
        assert!(state.line_focus[1] > 0.0 && state.line_focus[1] < 1.0);
        assert!(state.companion_focus[1] <= state.line_focus[1]);

        // Reduced motion snaps focus/play state immediately with zero glide.
        run(&mut state, 0.16, 4.10, false, true);
        assert_eq!(state.play_mix, 0.0);
        assert_eq!(state.visual_glide, 0.0);
        assert_eq!(state.line_focus[1], 1.0);
    }
}
