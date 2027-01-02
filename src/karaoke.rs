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
    line_scale_mix: Vec<f32>,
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
    // Monotonic forward display clock during continuous playback so tiny audio
    // jitter inside (-0.025..=0.8) never steps word progress backwards.
    mono_position: Option<f32>,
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
        self.mono_position = None;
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
        self.mono_position = None;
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
        self.mono_position = None;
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
        self.mono_position = None;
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
                    unlit_alpha: alpha,
                    lit_alpha: alpha,
                    halo_alpha: 0.0,
                    blur,
                    cursor: None,
                    reduced,
                    play_mix: 0.0,
                    scale: 1.0,
                    energy: 0.0,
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
        // Keep a forward-monotonic display position during continuous playback
        // so sub-25ms audio clock jitter never walks word progress backwards.
        // Explicit seeks, scrubs, jumps, or track swaps reset it immediately.
        let sweep_position = if jump || sctx.scrubbing || self.reanchor != ReanchorMode::None {
            self.mono_position = Some(position);
            position
        } else {
            let clamped = self
                .mono_position
                .map_or(position, |prev| prev.max(position));
            self.mono_position = Some(clamped);
            clamped
        };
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
            self.line_scale_mix.resize(lines.len(), 0.0);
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
        // arrival, delayed companion bloom, gentle active-line breathing, and scrub cue.
        self.last_drawn.clear();
        let pause_dim = egui::lerp(0.92..=1.0, play_mix);
        let live_energy = if playing && !reduced {
            (sctx.energy * 0.7 + sctx.beat * 0.3).clamp(0.0, 1.0)
        } else {
            0.0
        };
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
                entering_focus(sweep_position - line.time, !line.words.is_empty())
            } else if index < active {
                let end = explicit_phrase_end(line).map_or(focus_start, |t| t.max(focus_start));
                leaving_focus(sweep_position - end, row.distance)
            } else {
                0.0
            };
            let scale_target = if timed && !browsing && !reduced {
                f32::from(selected)
            } else {
                0.0
            };
            if !self.focus_init || reduced {
                self.line_focus[index] = raw_target;
                self.line_scale_mix[index] = if reduced { 0.0 } else { scale_target };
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

                // Dedicated unhurried damping for the subtle active-line focus
                // prominence (+0.8%) so line width unfurls organically with zero pop.
                let scale_tau = if scale_target >= self.line_scale_mix[index] {
                    LINE_SCALE_TAU_IN
                } else {
                    LINE_SCALE_TAU_OUT
                };
                let (next_s, s_moving) = approach_exp(
                    self.line_scale_mix[index],
                    scale_target,
                    dt,
                    scale_tau,
                    false,
                );
                self.line_scale_mix[index] = next_s;
                needs_repaint |= s_moving;

                // Companion (translation / romanization) trails slightly behind
                // the primary vocal onset so the sung line leads visually.
                let comp_goal = smooth(((next_f - 0.16) / 0.84).clamp(0.0, 1.0));
                let (next_c, c_moving) =
                    approach_exp(self.companion_focus[index], comp_goal, dt, 0.105, false);
                self.companion_focus[index] = next_c;
                needs_repaint |= c_moving;
            }
            let focus_amount = self.line_focus[index];
            let scale_mix = smootherstep(self.line_scale_mix[index]);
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
            // Peak matches UNLIT_FLOOR (0.50) so entering a word-timed line never
            // double-dims unsung characters.
            let synced_base = if !timed {
                0.89
            } else {
                let depth_drop = 0.24 * smooth((row.distance.abs() - 0.72) / 2.25);
                let past_dim = if row.distance < -0.45 {
                    0.035 * smooth((-row.distance - 0.45) / 1.2)
                } else {
                    0.0
                };
                (UNLIT_FLOOR - depth_drop - past_dim).clamp(0.24, 0.56)
            };
            let base_alpha = egui::lerp(synced_base..=0.76, browse_mix);
            let active_dim = if selected && timed { pause_dim } else { 1.0 };
            let mut alpha = base_alpha + (1.0 - base_alpha) * focus_amount;
            alpha += (0.92 - alpha).max(0.0) * intent;
            alpha *= enter_alpha * active_dim;

            // Smooth camera rack-focus defocus: clears smoothly on focus, hover, or browse.
            let blur = if reduced {
                0.0
            } else {
                let raw_blur =
                    (size * 0.068).min(2.75) * smooth((row.distance.abs() - 0.58) / 1.95);
                raw_blur * (1.0 - browse_mix) * (1.0 - focus_amount) * (1.0 - intent)
            };

            // Gentle, unhurried active-line prominence (+0.8% left-center anchored).
            let row_scale = if reduced || !timed {
                1.0
            } else {
                1.0 + LINE_FOCUS_SCALE * scale_mix * (1.0 - browse_mix)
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
                Some(sweep_at(line, sweep_position, cue.until))
            } else {
                None
            };

            // Word-timed line luminance: unsung characters remain seamlessly at
            // `base_alpha` -> `UNLIT_FLOOR` (no double-dimming dip on entry),
            // while sung characters rise cleanly to `lit_alpha` with a luminous
            // active frontier core, afterglow exhale, and settled sung brightness.
            // Pausing gently settles the whole active line uniformly (0.92..1.0)
            // without shifting or erasing the sung/unsung boundary.
            let (unlit_alpha, lit_alpha, halo_alpha) = if let Some(sweep) = cursor {
                let onset_mix = if reduced { 1.0 } else { sweep.onset };
                let unlit_target = egui::lerp(UNLIT_FLOOR..=0.76, browse_mix);
                let unlit =
                    egui::lerp(base_alpha..=unlit_target, focus_amount) * enter_alpha * pause_dim;
                let peak = (enter_alpha * pause_dim).max(unlit);
                let lit = egui::lerp(unlit..=peak, onset_mix);
                let halo = enter_alpha * pause_dim * onset_mix;
                (unlit, lit, halo)
            } else {
                (alpha, alpha, 0.0)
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
                    unlit_alpha,
                    lit_alpha,
                    halo_alpha,
                    blur,
                    cursor,
                    reduced,
                    play_mix,
                    scale: row_scale,
                    energy: live_energy,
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

/// C2-continuous Perlin smootherstep (zero velocity and acceleration at both
/// endpoints) so gentle word swells and lifts never exhibit a sudden onset kick.
fn smootherstep(x: f32) -> f32 {
    let x = x.clamp(0.0, 1.0);
    x * x * x * (x * (x * 6.0 - 15.0) + 10.0)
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

// Soft, layered word-by-word motion ("柔和版" + 慢速逐字扫光增强):
// - Slow C2 smootherstep word swell (<= +3.0% over 0.28..0.40s) and subtle
//   active-line focus scale (+0.8% over tau=0.22s).
// - Whisper-gentle vertical float (<= 0.62pt, ~0.93px @ 150% DPI) synced with
//   each word's breathing envelope and seamless afterglow relay.
// - Four-tone luminous sweep: unsung base (0.50) -> velvety leading feather
//   -> radiant active core (1.00) + warm dual-ring aura -> warm afterglow ->
//   settled bright sung white (0.90) + quiet sheen.
// - Adaptive slow-word sweep enhancement (activates smoothly only when per-char
//   pace > 0.45s/char or sustained word > 0.85s; fast words stay 0.0, identical
//   to 0.11.3): dual-layer crisp core inside wide feather, progressive halo bloom
//   past 0.35s, and a gentle trailing luminous ripple across the sung prefix —
//   all inside the same single 16-tap Mesh with zero extra layout/scale.
// - Strictly non-retreating progress frontier: `glyph_lit` stays C1-continuous
//   at 0 and 1 and strictly monotonic across each word independent of `play_mix`.
const UNLIT_FLOOR: f32 = 0.50;
const SUNG_SETTLED_LEVEL: f32 = 0.90;
const SWEEP_SOFTNESS_BASE: f32 = 1.48;
const SWEEP_SOFTNESS_BREATH: f32 = 0.34;
const SWEEP_CORE_SOFTNESS: f32 = 0.40;
const SWEEP_SLOW_CORE_MIX: f32 = 0.68;
const SLOW_CHAR_PACE_START: f32 = 0.45;
const SLOW_CHAR_PACE_SPAN: f32 = 1.00;
const SLOW_WORD_DUR_START: f32 = 0.85;
const SLOW_WORD_DUR_SPAN: f32 = 1.15;
const SLOW_CHARGE_DELAY: f32 = 0.35;
const SLOW_CHARGE_BUILD: f32 = 0.60;
const SLOW_HALO_RADIUS_BOOST: f32 = 0.18;
const SLOW_HALO_OUTER_REACH_BOOST: f32 = 0.18;
const SLOW_HALO_INNER_GAIN_BOOST: f32 = 0.32;
const SLOW_HALO_OUTER_GAIN_BOOST: f32 = 0.56;
const SLOW_HALO_ACTIVE_BOOST: f32 = 0.66;
const SLOW_HALO_FRONTIER_BOOST: f32 = 0.44;
const SLOW_HALO_PREFIX_RIPPLE: f32 = 0.34;
const SLOW_PREFIX_MAIN_LIFT: f32 = 0.055;
const WORD_SWELL_SCALE: f32 = 0.030;
const LINE_FOCUS_SCALE: f32 = 0.008;
const LINE_SCALE_TAU_IN: f32 = 0.22;
const LINE_SCALE_TAU_OUT: f32 = 0.28;
const WORD_FLOAT_RATIO: f32 = 0.014;
const WORD_FLOAT_MAX_PT: f32 = 0.62;
const WORD_AFTERGLOW_CARRY: f32 = 0.35;
const WORD_AFTERGLOW_DURATION: f32 = 0.28;
const WORD_SLOW_AFTERGLOW_EXTRA: f32 = 0.10;
const SUNG_HALO_INNER: f32 = 0.048;
const SUNG_HALO_OUTER: f32 = 0.021;
const HALO_STEADY_SHARE: f32 = 0.34;
const HALO_ACTIVE_SHARE: f32 = 0.66;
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

/// Softly breathing word span in Unicode scalar units (same coordinate space
/// as `row.glyphs`). Used for both the active word and the exhaling afterglow
/// relay so consecutive words hand off continuously without collapsing to zero.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct WordAccent {
    start: usize,
    end: usize,
    strength: f32,
}

impl WordAccent {
    fn contains(self, char_index: usize) -> bool {
        char_index >= self.start && char_index < self.end
    }
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct Sweep {
    chars: f32,
    moving: bool,
    // Smooth 0..1 onset ramp from `line.time` over 70ms so merged word timing
    // that starts slightly before the line boundary still enters smoothly.
    onset: f32,
    // Constant per-word envelope factor (0.58..1.0) so sweep softness never
    // shrinks mid-word during a long slow note.
    word_factor: f32,
    // Continuous 0..1 slowness of the current word (0 for fast/normal words,
    // rising smoothly for slow ballad syllables >= 0.45s/char or >= 0.85s word).
    slowness: f32,
    // Progressive luminous surge (0..1) that builds gently after ~0.35s inside
    // a slow word and carries seamlessly through the afterglow relay.
    slow_charge: f32,
    // Active word breathing envelope (slow smootherstep swell, mid-word crest).
    current: Option<WordAccent>,
    // Immediately finished word exhaling softly from WORD_AFTERGLOW_CARRY -> 0
    // over WORD_AFTERGLOW_DURATION for seamless overlapping word handovers.
    afterglow: Option<WordAccent>,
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

    fn accent_at(self, char_index: usize) -> f32 {
        if let Some(w) = self.current
            && w.contains(char_index)
        {
            return w.strength;
        }
        if let Some(w) = self.afterglow
            && w.contains(char_index)
        {
            return w.strength;
        }
        0.0
    }
}

fn word_envelope_params(duration: f32, known: bool) -> (f32, f32, f32) {
    let duration = duration.max(0.001);
    let held = ((duration - 0.25) / 0.85).clamp(0.0, 1.0);
    let factor = if known {
        0.58 + 0.42 * smootherstep(held)
    } else {
        0.62
    };
    let rise = 0.28 + 0.12 * held; // 0.28s .. 0.40s slow silky inhale
    let fall = 0.30 + 0.12 * held; // 0.30s .. 0.42s gentle exhale toward carry
    (factor, rise, fall)
}

fn word_slowness(duration: f32, chars: f32, known: bool) -> f32 {
    if !known || duration <= 0.0 || !duration.is_finite() {
        return 0.0;
    }
    let char_pace = (duration / chars.max(1.0)).max(0.0);
    let by_char = smootherstep((char_pace - SLOW_CHAR_PACE_START) / SLOW_CHAR_PACE_SPAN);
    let by_word = smootherstep((duration - SLOW_WORD_DUR_START) / SLOW_WORD_DUR_SPAN) * 0.55;
    by_char.max(by_word).clamp(0.0, 1.0)
}

/// Monotonic per-vertex illumination in [0, 1] for glyph `char_index` at
/// normalized horizontal coordinate `frac_x` in [0, 1].
///
/// For fast/normal words (`slowness == 0`), uses a single velvety wide feather.
/// For slow words (`slowness > 0`), blends a clear flowing luminous core inside
/// the wide soft feather so slow moving edges remain vividly readable.
/// Continuous at u=0 (0.0 across entire glyph, zero bleed into next unsung
/// word) and u=1 (1.0 across entire glyph, zero unfinished trailing edge
/// before rests), and strictly non-decreasing in `local_cursor` independent
/// of `moving` or `play_mix`.
fn glyph_lit(
    local_cursor: f32,
    char_index: usize,
    frac_x: f32,
    softness: f32,
    slowness: f32,
    reduced: bool,
) -> f32 {
    let u = local_cursor - char_index as f32;
    if u <= 0.0 {
        return 0.0;
    }
    if u >= 1.0 {
        return 1.0;
    }
    if reduced {
        return f32::from(u >= 0.5);
    }
    let s = softness.max(0.25);
    let wide = smooth((u * (1.0 + s) - frac_x) / s);
    let slow = slowness.clamp(0.0, 1.0);
    if slow <= 0.001 {
        return wide;
    }
    let core = smooth((u * (1.0 + SWEEP_CORE_SOFTNESS) - frac_x) / SWEEP_CORE_SOFTNESS);
    egui::lerp(wide..=core, SWEEP_SLOW_CORE_MIX * slow)
}

pub(crate) fn sweep_at(line: &Line, position: f32, next: f32) -> Sweep {
    let mut count = 0.0;
    let mut afterglow: Option<WordAccent> = None;
    let mut tail_slow_charge = 0.0f32;
    let line_end = declared_line_end(line);
    let onset_line = smooth(((position - line.time) / 0.07).clamp(0.0, 1.0));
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
        let span_start = count as usize;
        let span_end = (count + len) as usize;
        let word_onset = (*start).max(line.time);
        let word_dur = (end - word_onset).max(0.001);
        let (factor, rise, fall) = word_envelope_params(word_dur, known.is_some());
        let slowness = word_slowness(word_dur, len, known.is_some());
        if position < end {
            let frac = ((position - *start) / (end - *start).max(0.001)).clamp(0.0, 1.0);
            let elapsed = (position - word_onset).max(0.0);
            let remaining = (end - position).max(0.0);
            let attack = smootherstep(elapsed / rise);
            let release = WORD_AFTERGLOW_CARRY
                + (1.0 - WORD_AFTERGLOW_CARRY) * smootherstep(remaining / fall);
            let progress = (elapsed / word_dur).clamp(0.0, 1.0);
            let breath = 0.90 + 0.10 * (progress * std::f32::consts::PI).sin();
            let strength = (factor * attack * release * breath).clamp(0.0, 1.0);
            let current = (strength > 0.001 && span_end > span_start).then_some(WordAccent {
                start: span_start,
                end: span_end,
                strength,
            });
            // Progressive slow-word surge builds gently past ~0.35s and breathes
            // softly through long sustained notes, carrying smoothly into afterglow.
            let slow_charge = if slowness > 0.001 {
                let build = smootherstep((elapsed - SLOW_CHARGE_DELAY) / SLOW_CHARGE_BUILD);
                let ease_end = 0.42 + 0.58 * smootherstep(remaining / 0.45);
                let surge_wave = 0.90 + 0.10 * ((elapsed - SLOW_CHARGE_DELAY).max(0.0) * 2.0).sin();
                (slowness * build * ease_end * surge_wave).clamp(0.0, 1.0)
            } else {
                0.0
            };
            return Sweep {
                chars: count + len * frac,
                moving: true,
                onset: onset_line,
                word_factor: factor,
                slowness,
                slow_charge: slow_charge.max(tail_slow_charge),
                current,
                afterglow,
            };
        }
        // Compute exact continuous handoff strength at `position == end` and
        // exhale smoothly over the afterglow span so adjacent words overlap
        // gracefully with zero snap or brightness valley.
        let since_end = position - end;
        let tail_dur = WORD_AFTERGLOW_DURATION + WORD_SLOW_AFTERGLOW_EXTRA * slowness;
        if since_end >= 0.0 && since_end < tail_dur && span_end > span_start {
            let end_attack = smootherstep(word_dur / rise);
            let carry = factor * end_attack * WORD_AFTERGLOW_CARRY * 0.90;
            let tail_fade = smootherstep(1.0 - since_end / tail_dur);
            let tail = carry * tail_fade;
            afterglow = (tail > 0.001).then_some(WordAccent {
                start: span_start,
                end: span_end,
                strength: tail,
            });
            if slowness > 0.001 {
                let end_build = smootherstep((word_dur - SLOW_CHARGE_DELAY) / SLOW_CHARGE_BUILD);
                let end_wave = 0.90 + 0.10 * ((word_dur - SLOW_CHARGE_DELAY).max(0.0) * 2.0).sin();
                tail_slow_charge =
                    (slowness * end_build * 0.42 * end_wave * tail_fade).clamp(0.0, 1.0);
            } else {
                tail_slow_charge = 0.0;
            }
        } else {
            afterglow = None;
            tail_slow_charge = 0.0;
        }
        count += len;
    }
    Sweep {
        chars: count,
        moving: false,
        onset: onset_line,
        word_factor: 0.62,
        slowness: 0.0,
        slow_charge: tail_slow_charge,
        current: None,
        afterglow,
    }
}

struct LineStyle {
    alpha: f32,
    unlit_alpha: f32,
    lit_alpha: f32,
    halo_alpha: f32,
    blur: f32,
    cursor: Option<Sweep>,
    reduced: bool,
    play_mix: f32,
    scale: f32,
    energy: f32,
    companion_alpha: f32,
    fade: f32,
}

fn word_pivot_for_row(
    row: &egui::epaint::text::Row,
    row_base: usize,
    accent: WordAccent,
    play_mix: f32,
) -> Option<(f32, f32, f32)> {
    let strength = (accent.strength * play_mix).clamp(0.0, 1.0);
    if strength <= 0.001 {
        return None;
    }
    let row_end = row_base + row.glyphs.len();
    if accent.end <= row_base || accent.start >= row_end {
        return None;
    }
    let glyphs = row.visuals.glyph_vertex_range.clone();
    let quads = row.visuals.mesh.vertices[glyphs].as_chunks::<4>().0;
    let mut bounds = Rect::NOTHING;
    let mut seen = false;
    let mut quad_index = 0usize;
    for (local_i, glyph) in row.glyphs.iter().enumerate() {
        if glyph.uv_rect.is_nothing() {
            continue;
        }
        let abs_i = row_base + local_i;
        if accent.contains(abs_i)
            && let Some(quad) = quads.get(quad_index)
        {
            for v in quad {
                bounds.extend_with(v.pos);
            }
            seen = true;
        }
        quad_index += 1;
    }
    if !seen {
        return None;
    }
    let center = bounds.center();
    // Gently cap horizontal spread on extra-long words so neighbours never touch.
    let reach = (row.height() * 0.058).max(1.3);
    let grow = (WORD_SWELL_SCALE * strength).min(reach / (bounds.width() * 0.5).max(1.0));
    Some((1.0 + grow, center.x, center.y))
}

fn draw_line(painter: &Painter, origin: Pos2, mut galley: Arc<Galley>, style: LineStyle) {
    let LineStyle {
        alpha,
        unlit_alpha,
        lit_alpha,
        halo_alpha,
        blur,
        cursor,
        reduced,
        play_mix,
        scale: row_scale,
        energy,
        companion_alpha,
        fade,
    } = style;
    let play_mix = play_mix.clamp(0.0, 1.0);
    let row_scale = if reduced { 1.0 } else { row_scale };
    let has_row_scale = (row_scale - 1.0).abs() > 0.0004;
    let companion_alpha = companion_alpha.clamp(0.0, 1.0);
    let has_companion_mod = (companion_alpha - 1.0).abs() > 0.005;
    let energy = if reduced {
        0.0
    } else {
        energy.clamp(0.0, 1.0) * play_mix
    };
    let sweep_meta = cursor;
    let slowness = if reduced {
        0.0
    } else {
        sweep_meta.map_or(0.0, |s| s.slowness)
    };
    let slow_charge = if reduced {
        0.0
    } else {
        sweep_meta.map_or(0.0, |s| s.slow_charge)
    };
    let softness = if reduced {
        SWEEP_SOFTNESS_BASE
    } else {
        // Keep wide feather width constant within each word (driven by per-word
        // `word_factor`, independent of `play_mix` or `release`) so ultra-slow
        // held notes remain strictly monotonic across every frame.
        let word_factor = sweep_meta.map_or(0.62, |s| s.word_factor);
        SWEEP_SOFTNESS_BASE + SWEEP_SOFTNESS_BREATH * word_factor
    };
    let mut cursor_chars = cursor.map(|s| s.display_chars(reduced));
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
    let safely_inside_fade = cursor_chars.is_none()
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
                cursor_chars = None;
                glyph_base = None;
                in_companion = true;
            } else {
                if let Some(n) = &mut cursor_chars {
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
        .map_or(1.4, |row| (row.height() * 0.044).clamp(1.10, 1.85));
    let halo_cursor = if !in_companion { cursor_chars } else { None };
    let halo_base = glyph_base.unwrap_or(0);
    let mut row_char = glyph_base;
    let settled_peak = if reduced {
        lit_alpha
    } else {
        (lit_alpha * SUNG_SETTLED_LEVEL).max(unlit_alpha)
    };
    let active_accent = if reduced {
        None
    } else {
        sweep_meta.and_then(|s| s.current)
    };
    let afterglow_accent = if reduced {
        None
    } else {
        sweep_meta.and_then(|s| s.afterglow)
    };

    for placed in &mut layout.rows {
        let is_companion = in_companion;
        if has_row_scale {
            // Left-center anchor keeps left alignment razor-straight while the
            // active verse breathes forward subtly (+0.8%).
            placed.pos.y = total_mid_y + (placed.pos.y - total_mid_y) * row_scale;
        }
        let y = origin.y + placed.pos.y;
        let height = placed.height();
        placed.pos += offset;
        let row = Arc::make_mut(&mut placed.row);
        let local_cursor = if is_companion { None } else { cursor_chars };
        let row_start = row_char;
        if row.ends_with_newline {
            cursor_chars = None; // The translated line follows the original's overall focus.
            row_char = None;
            in_companion = true;
        } else {
            if let Some(n) = &mut cursor_chars {
                *n -= row.glyphs.len() as f32;
            }
            if let Some(base) = &mut row_char {
                *base += row.glyphs.len();
            }
        }
        let cur_pivot = row_start.and_then(|base| {
            active_accent.and_then(|acc| word_pivot_for_row(row, base, acc, play_mix))
        });
        let tail_pivot = row_start.and_then(|base| {
            afterglow_accent.and_then(|acc| word_pivot_for_row(row, base, acc, play_mix))
        });
        let max_float = if reduced {
            0.0
        } else {
            (height * WORD_FLOAT_RATIO).min(WORD_FLOAT_MAX_PT) * play_mix
        };
        let glyphs = row.visuals.glyph_vertex_range.clone();
        let row_opacity_mult = if is_companion { companion_alpha } else { 1.0 };
        let mut row_bounds = Rect::NOTHING;
        let mut modified_pos = has_row_scale;

        if let Some(n) = local_cursor {
            let quads = row.visuals.mesh.vertices[glyphs].as_chunks_mut::<4>().0;
            let mut quad_index = 0usize;
            for (char_index, glyph) in row.glyphs.iter().enumerate() {
                if glyph.uv_rect.is_nothing() {
                    continue;
                }
                let Some(quad) = quads.get_mut(quad_index) else {
                    break;
                };
                quad_index += 1;
                let abs_char = row_start.unwrap_or(0) + char_index;
                // Measure untouched quad X bounds BEFORE scaling so word/row
                // scaling can never shift or reverse the sweep frontier!
                let mut x_min = f32::INFINITY;
                let mut x_max = f32::NEG_INFINITY;
                for v in quad.iter() {
                    x_min = x_min.min(v.pos.x);
                    x_max = x_max.max(v.pos.x);
                }
                let span_x = x_max - x_min;

                let word_pivot = if active_accent.is_some_and(|w| w.contains(abs_char)) {
                    cur_pivot
                } else if afterglow_accent.is_some_and(|w| w.contains(abs_char)) {
                    tail_pivot
                } else {
                    None
                };
                let word_strength = if reduced {
                    0.0
                } else {
                    sweep_meta.map_or(0.0, |s| s.accent_at(abs_char))
                };
                // Gentle vertical float (<= 0.62pt) moves the whole glyph quad
                // uniformly so strokes stay crisp and upright with zero shear.
                let center_lit = glyph_lit(n, char_index, 0.5, softness, slowness, reduced);
                let dy = if max_float > 0.0 && word_strength > 0.001 {
                    max_float * word_strength * (0.35 + 0.65 * center_lit)
                } else {
                    0.0
                };
                if word_pivot.is_some() || dy > 0.0 {
                    modified_pos = true;
                }
                // Soft luminous frontier kiss right around the active singing edge.
                // Driven purely by sweep position (not `play_mix`) so pausing
                // preserves the exact lit/unlit frontier with only uniform `pause_dim`.
                let frontier_dist = (n - (char_index as f32 + 0.5)).abs();
                let frontier_reach = 1.15 + 0.45 * slow_charge;
                let frontier_kiss = if reduced {
                    0.0
                } else {
                    1.0 - smooth(frontier_dist / frontier_reach)
                };
                let behind_dist = (n - (char_index as f32 + 0.5)).max(0.0);
                // During slow sustained notes, a subtle luminous wave washes back
                // across the already-sung prefix without ever dimming settled text.
                let prefix_wave = if slow_charge > 0.001 && !reduced {
                    slow_charge * (-behind_dist / 2.8).exp() * 0.48
                } else {
                    0.0
                };
                let core_boost = word_strength
                    .max(frontier_kiss * (0.82 + 0.18 * slow_charge))
                    .max(prefix_wave)
                    .clamp(0.0, 1.0);

                for vertex in quad.iter_mut() {
                    let frac_x = if span_x > 1e-4 {
                        ((vertex.pos.x - x_min) / span_x).clamp(0.0, 1.0)
                    } else {
                        0.5
                    };
                    let lit = glyph_lit(n, char_index, frac_x, softness, slowness, reduced);
                    if let Some((grow, cx, cy)) = word_pivot {
                        vertex.pos.x = cx + (vertex.pos.x - cx) * grow;
                        vertex.pos.y = cy + (vertex.pos.y - cy) * grow;
                    }
                    if has_row_scale {
                        vertex.pos.x *= row_scale;
                        vertex.pos.y *= row_scale;
                    }
                    vertex.pos.y -= dy;
                    row_bounds.extend_with(vertex.pos);
                    let screen_y = y + vertex.pos.y;
                    let edge = (screen_y - clip.top()).min(clip.bottom() - screen_y);
                    // Layered brightness: calm unsung -> dual-layer velvety feather
                    // -> radiant active core (1.00) -> afterglow -> steady sung (0.90)
                    // (+ gentle slow-note prefix lift).
                    let prefix_lift = if slow_charge > 0.001 && !reduced {
                        (lit_alpha - settled_peak)
                            * SLOW_PREFIX_MAIN_LIFT
                            * slow_charge
                            * (-behind_dist / 2.6).exp()
                    } else {
                        0.0
                    };
                    let settled = egui::lerp(
                        unlit_alpha..=(settled_peak + prefix_lift).min(lit_alpha),
                        lit,
                    );
                    let base = settled + (lit_alpha - settled_peak).max(0.0) * lit * core_boost;
                    let opacity = base.min(lit_alpha) * smooth(edge / fade);
                    vertex.color = vertex.color.gamma_multiply(opacity);
                }
            }
        } else {
            for quad in row.visuals.mesh.vertices[glyphs].as_chunks_mut::<4>().0 {
                for vertex in quad.iter_mut() {
                    if has_row_scale {
                        vertex.pos.x *= row_scale;
                        vertex.pos.y *= row_scale;
                    }
                    row_bounds.extend_with(vertex.pos);
                    let screen_y = y + vertex.pos.y;
                    let edge = (screen_y - clip.top()).min(clip.bottom() - screen_y);
                    let opacity = alpha * row_opacity_mult * smooth(edge / fade);
                    vertex.color = vertex.color.gamma_multiply(opacity);
                }
            }
        }
        if modified_pos && row_bounds.is_positive() {
            row.visuals.mesh_bounds = row.visuals.mesh_bounds.union(row_bounds);
        }
    }
    if has_row_scale || active_accent.is_some() || afterglow_accent.is_some() {
        let mut bounds = Rect::NOTHING;
        for placed in &layout.rows {
            bounds = bounds.union(placed.visuals.mesh_bounds.translate(placed.pos.to_vec2()));
        }
        if bounds.is_positive() {
            layout.mesh_bounds = layout.mesh_bounds.union(bounds);
        }
    }

    // A 3×3 binomial kernel. Pack equal-weight samples into three shapes
    // and shift only PlacedRow, leaving the rasterized glyph meshes shared.
    // Ease in the outer taps to avoid a change in brightness near focus.
    let blend = smooth((blur - 0.16) / 0.86);

    // Layered dual-ring luminous aura underneath the crisp glyphs:
    // - Steady quiet sheen behind all already-sung glyphs (never drops to 0)
    // - Warmer breathing emphasis bloom on the active word & exhaling afterglow
    // - Soft frontier spark right at the moving sweep edge
    // Built from post-transform galley vertices so glow hugs swelling/floating
    // glyphs subpixel-exact. Disabled in reduced motion or when defocused.
    let effective_halo = halo_alpha * (1.0 - blend);
    if !reduced
        && effective_halo > 0.001
        && let (Some(n), Some(meta)) = (halo_cursor, sweep_meta)
        && n > 0.0
        && let Some(halo) = layered_sung_halo(
            &galley,
            halo_base,
            n,
            meta,
            softness,
            play_mix,
            energy,
            glow_radius,
            effective_halo,
            snapped.y,
            clip,
            fade,
        )
    {
        painter.galley(snapped.to_pos2(), halo, Color32::WHITE);
    }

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
// of 8) packed into one Mesh. Combines a steady quiet sheen behind already-sung
// characters with a warmer breathing aura on the active word, overlapping
// afterglow relay, and luminous frontier kiss — never lighting unsung text and
// never collapsing to zero at word boundaries.
#[allow(clippy::too_many_arguments)]
fn layered_sung_halo(
    galley: &Arc<Galley>,
    base_char: usize,
    mut local_cursor: f32,
    sweep: Sweep,
    softness: f32,
    play_mix: f32,
    energy: f32,
    radius: f32,
    halo_alpha: f32,
    scene_y: f32,
    clip: Rect,
    fade: f32,
) -> Option<Arc<Galley>> {
    let mut halo = (**galley).clone();
    let mut rows = Vec::new();
    let mut bounds = Rect::NOTHING;
    let mut num_vertices = 0;
    let mut num_indices = 0;
    let mut row_start = base_char;
    let energy_charge = 1.0 + 0.08 * energy;
    let halo_presence = egui::lerp(0.75..=1.0, play_mix);
    let slowness = sweep.slowness;
    let slow_bloom = sweep.slow_charge * halo_presence;
    // On slow sustained words, smoothly expand the single 16-tap halo's reach
    // and outer atmospheric weight — zero extra vertices or draw calls, yet a
    // noticeably warmer, broader moonlight aura as the slow syllable unfolds.
    let inner_reach = radius * (1.0 + SLOW_HALO_RADIUS_BOOST * slow_bloom);
    let outer_reach = inner_reach * (2.0 + SLOW_HALO_OUTER_REACH_BOOST * slow_bloom);
    let inner_weight = SUNG_HALO_INNER * (1.0 + SLOW_HALO_INNER_GAIN_BOOST * slow_bloom);
    let outer_weight = SUNG_HALO_OUTER * (1.0 + SLOW_HALO_OUTER_GAIN_BOOST * slow_bloom);
    for placed in &galley.rows {
        let row = &placed.row;
        if local_cursor <= 0.0 {
            break;
        }
        let glyph_range = row.visuals.glyph_vertex_range.clone();
        let mut source_verts: Vec<(egui::epaint::Vertex, f32)> = Vec::new();
        let mut quad_index = 0usize;
        for (char_index, glyph) in row.glyphs.iter().enumerate() {
            if glyph.uv_rect.is_nothing() {
                continue;
            }
            if char_index as f32 >= local_cursor {
                break;
            }
            let start = glyph_range.start + quad_index * 4;
            quad_index += 1;
            let Some(quad) = row.visuals.mesh.vertices.get(start..start + 4) else {
                break;
            };
            let abs_char = row_start + char_index;
            let accent = sweep.accent_at(abs_char);
            let frontier_dist = (local_cursor - (char_index as f32 + 0.5)).abs();
            let frontier_span = 1.05 + 0.40 * slow_bloom;
            let frontier_spark = (1.0 - smooth(frontier_dist / frontier_span))
                * (0.22 + SLOW_HALO_FRONTIER_BOOST * slow_bloom);
            // Active sweeping glyph gets a crisp moving beam emphasis across its
            // mid-character sweep (vanishing cleanly at u=0 and u=1) so slow notes
            // visibly flow without any step at character or rest boundaries.
            let u = (local_cursor - char_index as f32).clamp(0.0, 1.0);
            let moving_beam = if u > 0.0 && u < 1.0 && slowness > 0.001 {
                0.42 * slowness * (4.0 * u * (1.0 - u))
            } else {
                0.0
            };
            let behind_dist = (local_cursor - (char_index as f32 + 0.5)).max(0.0);
            let prefix_ripple = if slow_bloom > 0.001 {
                SLOW_HALO_PREFIX_RIPPLE * slow_bloom * (-behind_dist / 3.2).exp()
            } else {
                0.0
            };
            let active_glow = (HALO_ACTIVE_SHARE + SLOW_HALO_ACTIVE_BOOST * slow_bloom) * accent;
            let glyph_glow_gain = (HALO_STEADY_SHARE
                + (active_glow + frontier_spark + moving_beam + prefix_ripple)
                    * halo_presence
                    * energy_charge)
                .min(1.85);

            let mut x_min = f32::INFINITY;
            let mut x_max = f32::NEG_INFINITY;
            for v in quad {
                x_min = x_min.min(v.pos.x);
                x_max = x_max.max(v.pos.x);
            }
            let span_x = x_max - x_min;
            let mut weights = [0.0f32; 4];
            let mut any_lit = false;
            for (slot, v) in weights.iter_mut().zip(quad) {
                let frac_x = if span_x > 1e-4 {
                    ((v.pos.x - x_min) / span_x).clamp(0.0, 1.0)
                } else {
                    0.5
                };
                let lit = glyph_lit(local_cursor, char_index, frac_x, softness, slowness, false);
                let w = lit * glyph_glow_gain;
                *slot = w;
                if w > 0.002 {
                    any_lit = true;
                }
            }
            if any_lit {
                for (v, w) in quad.iter().zip(weights) {
                    source_verts.push((*v, w));
                }
            }
        }
        if !source_verts.is_empty() && source_verts.len() % 4 == 0 {
            let taps = HALO_DIRECTIONS.len() * 2;
            let quads_per_tap = source_verts.len() / 4;
            let mut packed_verts = Vec::with_capacity(source_verts.len() * taps);
            let mut packed_indices = Vec::with_capacity(quads_per_tap * 6 * taps);
            let mut mesh_bounds = Rect::NOTHING;
            for (reach, weight) in [(inner_reach, inner_weight), (outer_reach, outer_weight)] {
                for (dx, dy) in HALO_DIRECTIONS {
                    let delta = vec2(dx, dy) * reach;
                    let base_v = packed_verts.len() as u32;
                    for &(vertex, glow) in &source_verts {
                        let mut v = vertex;
                        v.pos += delta;
                        let screen_y = scene_y + placed.pos.y + v.pos.y;
                        let edge = (screen_y - clip.top()).min(clip.bottom() - screen_y);
                        let alpha = halo_alpha * glow * weight * smooth(edge / fade);
                        v.color = crate::design::FG.gamma_multiply(alpha);
                        mesh_bounds.extend_with(v.pos);
                        packed_verts.push(v);
                    }
                    for q in 0..quads_per_tap as u32 {
                        let b = base_v + q * 4;
                        packed_indices.extend_from_slice(&[b, b + 1, b + 2, b + 2, b + 1, b + 3]);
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
        if row.ends_with_newline {
            break;
        }
        row_start += row.glyphs.len();
        local_cursor -= row.glyphs.len() as f32;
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
    fn rest_between_syllables_holds_word_clock_and_exhales_afterglow_smoothly() {
        let rows = crate::qrc::parse("[1000,4000]甲(1000,1500)乙(3000,1200)");
        let at = |t| sweep_at(&rows[0], t, 6.);
        let mut prev_tail = at(2.50).afterglow.map_or(0.0, |w| w.strength);
        assert!(
            prev_tail > 0.15,
            "expected gentle afterglow right after word end"
        );
        for t in [2.57, 2.65, 2.75, 2.85, 2.99] {
            let sample = at(t);
            assert_eq!(sample.chars, 1.);
            assert!(!sample.moving);
            let cur_tail = sample.afterglow.map_or(0.0, |w| w.strength);
            assert!(cur_tail <= prev_tail + 1e-6);
            prev_tail = cur_tail;
        }
        assert_eq!(prev_tail, 0.0);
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

    fn sweep_shapes_with_play_mix(
        phrase: &Line,
        at: f32,
        reduced: bool,
        blur: f32,
        play_mix: f32,
    ) -> (Vec<egui::epaint::TextShape>, Arc<Galley>) {
        let ctx = test_context();
        let mut baseline = None;
        let pause_dim = egui::lerp(0.92..=1.0, play_mix.clamp(0.0, 1.0));
        let sweep = sweep_at(phrase, at, 99.);
        let onset_mix = if reduced { 1.0 } else { sweep.onset };
        let unlit_alpha = UNLIT_FLOOR * pause_dim;
        let lit_alpha = egui::lerp(unlit_alpha..=pause_dim, onset_mix);
        let halo_alpha = pause_dim * onset_mix;
        let out = ctx.run(egui::RawInput::default(), |ctx| {
            let painter = ctx.layer_painter(egui::LayerId::background());
            baseline = Some(layout_line(&painter, phrase, 30., 1200.));
            draw_line(
                &painter,
                pos2(50., 100.),
                layout_line(&painter, phrase, 30., 1200.),
                LineStyle {
                    alpha: pause_dim,
                    unlit_alpha,
                    lit_alpha,
                    halo_alpha,
                    blur,
                    cursor: Some(sweep),
                    reduced,
                    play_mix,
                    scale: 1.0,
                    energy: 0.25,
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

    fn emphasis_shapes(
        phrase: &Line,
        at: f32,
        reduced: bool,
        blur: f32,
    ) -> (Vec<egui::epaint::TextShape>, Arc<Galley>) {
        sweep_shapes_with_play_mix(phrase, at, reduced, blur, 1.0)
    }

    fn row_bbox(row: &egui::epaint::text::Row) -> (f32, f32, f32, f32) {
        let range = row.visuals.glyph_vertex_range.clone();
        let mut min_x = f32::INFINITY;
        let mut max_x = f32::NEG_INFINITY;
        let mut min_y = f32::INFINITY;
        let mut max_y = f32::NEG_INFINITY;
        for vertex in &row.visuals.mesh.vertices[range] {
            min_x = min_x.min(vertex.pos.x);
            max_x = max_x.max(vertex.pos.x);
            min_y = min_y.min(vertex.pos.y);
            max_y = max_y.max(vertex.pos.y);
        }
        (min_x, max_x, min_y, max_y)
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

    fn quad_alphas(row: &egui::epaint::text::Row) -> Vec<[u8; 4]> {
        row.visuals.mesh.vertices[row.visuals.glyph_vertex_range.clone()]
            .as_chunks::<4>()
            .0
            .iter()
            .map(|q| {
                [
                    q[0].color.a(),
                    q[1].color.a(),
                    q[2].color.a(),
                    q[3].color.a(),
                ]
            })
            .collect()
    }

    fn quad_mean_alpha(row: &egui::epaint::text::Row, quad_idx: usize) -> f32 {
        let start = row.visuals.glyph_vertex_range.start + quad_idx * 4;
        let quad = &row.visuals.mesh.vertices[start..start + 4];
        quad.iter().map(|v| f32::from(v.color.a())).sum::<f32>() * 0.25
    }

    #[test]
    fn sung_halo_has_layered_active_bloom_and_never_collapses_at_handover() {
        let phrase = timed(&[("Hold ", 1., 2.4), ("On", 2.4, 4.0)]);
        // Before the first word starts, no halo is emitted.
        assert_eq!(emphasis_shapes(&phrase, 0.5, false, 0.).0.len(), 1);

        // Mid-word in "Hold ": halo stays strictly behind the live cursor and
        // never lights up the unsung word "On".
        let (shapes, baseline) = emphasis_shapes(&phrase, 1.3, false, 0.);
        assert_eq!(shapes.len(), 2);
        let halo = &shapes[0].galley;
        let main = &shapes[1].galley;
        assert_eq!(main.rows.len(), 1);
        assert_eq!(halo.rows.len(), 1);
        let on_x = baseline.rows[0]
            .glyphs
            .iter()
            .find(|glyph| glyph.chr == 'O')
            .unwrap()
            .pos
            .x
            + baseline.rows[0].pos.x;
        assert!(halo.mesh_bounds.max.x < on_x);

        // At word handover into "On" (t=2.45): "Hold" seamlessly carries
        // afterglow while staying brightly lit, and the halo never vanishes.
        let (shapes, _) = emphasis_shapes(&phrase, 2.45, false, 0.);
        assert_eq!(shapes.len(), 2);
        let halo = &shapes[0].galley;
        let main = &shapes[1].galley;
        let (first_min, _) = word_span_x(&main.rows[0], 0, 4);
        assert!(halo.mesh_bounds.min.x <= first_min + main.rows[0].pos.x);
        for q in 0..4 {
            assert!(
                quad_mean_alpha(&main.rows[0], q) >= 225.0,
                "finished word must remain brightly lit at handover"
            );
        }

        // Mid-word in "On" (t=3.2): active "On" has a brighter core than the
        // settled already-sung word "Hold" (layered depth, not a flat bar!).
        let (shapes, _) = emphasis_shapes(&phrase, 3.2, false, 0.);
        assert_eq!(shapes.len(), 2);
        let main = &shapes[1].galley;
        let settled_h = quad_mean_alpha(&main.rows[0], 0);
        let active_o = quad_mean_alpha(&main.rows[0], 4);
        assert!(
            settled_h >= 224.0 && active_o > settled_h + 12.0,
            "expected luminous active core above settled sung white: settled={settled_h}, active={active_o}"
        );

        // After finishing the line and afterglow, all sung glyphs settle calmly bright.
        for at in [4.0, 4.5] {
            let (shapes, _) = emphasis_shapes(&phrase, at, false, 0.);
            assert_eq!(shapes.len(), 2);
            let main = &shapes[1].galley;
            for q in 0..6 {
                assert!(quad_mean_alpha(&main.rows[0], q) >= 224.0);
            }
        }

        // Reduced motion disables the halo completely while keeping crisp progress.
        let (flat, _) = emphasis_shapes(&phrase, 3.2, true, 0.);
        assert_eq!(flat.len(), 1);
    }

    #[test]
    fn layered_sweep_has_depth_and_never_regresses_progress_frontier() {
        // Exercises rapid syllables, sustained note, trailing space, direct
        // handover ("Hold " -> "On"), 180ms inter-word rest, and simultaneous timestamps.
        let phrase = timed(&[
            ("星", 1.20, 1.55),
            ("光", 1.55, 1.90),
            ("落", 1.90, 3.25),
            (" Hold ", 3.25, 4.40),
            ("On", 4.40, 5.25),
            ("微", 5.43, 6.08),
            ("光", 5.43, 6.08),
            ("夜", 6.08, 6.80),
        ]);
        // Verify exact handover continuity for Hold -> On at t = 4.40s.
        let just_before = sweep_at(&phrase, 4.399, 99.).accent_at(4);
        let just_after = sweep_at(&phrase, 4.401, 99.).accent_at(4);
        assert!(
            (just_before - just_after).abs() < 0.015,
            "handover discontinuity at word end: {just_before} -> {just_after}"
        );

        let mut prev_chars = 0.0f32;
        let mut prev_lit_quads = 0usize;
        let mut prev_halo_verts = 0usize;
        let mut prev_halo_max_x = f32::NEG_INFINITY;
        let mut saw_bright_core_above_settled = false;

        // Step every 10ms across the entire phrase including every boundary & rest.
        for step in 115..=700 {
            let t = step as f32 * 0.01;
            let sweep = sweep_at(&phrase, t, 99.);
            assert!(
                sweep.chars >= prev_chars - 1e-6,
                "sweep.chars stepped back at t={t:.2}: {prev_chars} -> {}",
                sweep.chars
            );
            prev_chars = sweep.chars;

            let (shapes, _) = emphasis_shapes(&phrase, t, false, 0.);
            let main = &shapes.last().unwrap().galley.rows[0];
            let alphas = quad_alphas(main);
            // Count quads solidly past the settled sung threshold (>= 224 alpha).
            let lit_quads = alphas
                .iter()
                .filter(|q| q.iter().all(|&a| a >= 224))
                .count();
            assert!(
                lit_quads >= prev_lit_quads,
                "lit frontier stepped back at t={t:.2}: {prev_lit_quads} -> {lit_quads}"
            );
            // Every already-lit quad at index < prev_lit_quads must stay solidly lit.
            for (qi, q) in alphas.iter().take(prev_lit_quads).enumerate() {
                assert!(
                    q.iter().all(|&a| a >= 224),
                    "sung quad {qi} dimmed below settled level at t={t:.2}: {q:?}"
                );
            }
            prev_lit_quads = lit_quads;

            if lit_quads >= 3 {
                let first_mean = quad_mean_alpha(main, 0);
                let max_mean = (0..alphas.len())
                    .map(|q| quad_mean_alpha(main, q))
                    .fold(0.0f32, f32::max);
                if max_mean > first_mean + 12.0 {
                    saw_bright_core_above_settled = true;
                }
            }

            if shapes.len() == 2 {
                let halo = &shapes[0].galley;
                assert!(
                    halo.num_vertices >= prev_halo_verts,
                    "halo vertex count dropped at t={t:.2}: {prev_halo_verts} -> {}",
                    halo.num_vertices
                );
                assert!(
                    halo.mesh_bounds.max.x >= prev_halo_max_x - 2.0,
                    "halo frontier stepped back at t={t:.2}: {prev_halo_max_x} -> {}",
                    halo.mesh_bounds.max.x
                );
                prev_halo_verts = halo.num_vertices;
                prev_halo_max_x = prev_halo_max_x.max(halo.mesh_bounds.max.x);
            } else {
                assert_eq!(
                    prev_halo_verts, 0,
                    "halo vanished mid-phrase at t={t:.2} (handover valley!)"
                );
            }
        }
        assert!(prev_halo_verts > 0);
        assert!(
            saw_bright_core_above_settled,
            "expected luminous active core brighter than settled sung text"
        );
        // Every visible glyph ends solidly lit.
        let (final_shapes, _) = emphasis_shapes(&phrase, 7.2, false, 0.);
        let final_row = &final_shapes.last().unwrap().galley.rows[0];
        for q in 0..quad_alphas(final_row).len() {
            assert!(quad_mean_alpha(final_row, q) >= 224.0);
        }
    }

    #[test]
    fn a_leading_syllable_enters_smoothly_when_its_line_becomes_active() {
        // Merged word timing may place the first syllable up to 0.6 s before
        // its line's own timestamp (the AMLL projection window). Selecting the
        // line must not pop that syllable in already at full brightness; `onset`
        // starts at zero at `line.time` and rises monotonically to 1.0.
        let mut phrase = line(3., "星河");
        phrase.words = vec![(2.7, "星".into()), (3.4, "河".into())];
        phrase.word_ends = vec![Some(3.2), Some(4.2)];
        let at = |t| sweep_at(&phrase, t, 99.);
        assert_eq!(at(3.0).onset, 0.0);
        assert!(at(3.0).current.is_none());
        let mut last = 0.0;
        for step in [0.01, 0.02, 0.04, 0.06, 0.08] {
            let now = at(3.0 + step).onset;
            assert!(now >= last, "onset must rise monotonically");
            last = now;
        }
        assert_eq!(last, 1.0);
        // A syllable well inside the line has full onset == 1.0 and gentle swell.
        let mut aligned = line(3., "Hold ");
        aligned.words = vec![(3., "Hold ".into())];
        aligned.word_ends = vec![Some(4.4)];
        let mid = sweep_at(&aligned, 3.7, 99.);
        assert_eq!(mid.onset, 1.0);
        assert!(mid.current.unwrap().strength > 0.9);
    }

    #[test]
    fn word_swell_peaks_gently_and_changes_slowly_per_frame() {
        let phrase = timed(&[("Hold ", 1.0, 2.4), ("On", 2.4, 3.4)]);
        let (_, baseline) = emphasis_shapes(&phrase, 0.5, false, 0.);
        let (base_min, base_max) = word_span_x(&baseline.rows[0], 0, 4);
        let base_w = base_max - base_min;

        // Sample at 60fps across the entire "Hold " swell + exhale.
        let mut peak_ratio = 1.0f32;
        let mut prev_ratio = 1.0f32;
        let mut max_frame_step = 0.0f32;
        for frame in 0..=105 {
            let t = 1.0 + frame as f32 / 60.0;
            let (shapes, _) = emphasis_shapes(&phrase, t, false, 0.);
            let main = &shapes.last().unwrap().galley.rows[0];
            let (min_x, max_x) = word_span_x(main, 0, 4);
            let ratio = (max_x - min_x) / base_w;
            if frame > 0 {
                max_frame_step = max_frame_step.max((ratio - prev_ratio).abs());
            }
            peak_ratio = peak_ratio.max(ratio);
            prev_ratio = ratio;
        }
        // Soft, visible breathing swell (~+3.0%): >1.015 and <1.04 (never 0.11.1's +7%!)
        assert!(
            peak_ratio > 1.020 && peak_ratio < 1.038,
            "word swell peak out of soft band: {peak_ratio:.4}"
        );
        // Bounded per-frame size increment at 60fps: never pops suddenly!
        assert!(
            max_frame_step < 0.004,
            "single-frame scale delta too abrupt: {max_frame_step:.5}"
        );
        // After afterglow completes (t=2.75), word settles cleanly back to 1.000.
        assert!(
            (prev_ratio - 1.0).abs() < 0.001,
            "word did not return to 1.0: {prev_ratio:.4}"
        );

        // Reduced motion disables all word scaling completely.
        let (flat, base) = emphasis_shapes(&phrase, 1.7, true, 0.);
        let (fmin, fmax) = word_span_x(&flat[0].galley.rows[0], 0, 4);
        let (bmin, bmax) = word_span_x(&base.rows[0], 0, 4);
        assert!((fmin - bmin).abs() < 1e-4 && (fmax - bmax).abs() < 1e-4);

        // Verify subtle active-line focus scale (+0.5% ~ +1.0%) on a plain LRC line
        // via full Karaoke::show, and verify it stays 1.0 in reduced motion.
        let ctx = test_context();
        let area = Rect::from_min_size(Pos2::ZERO, vec2(520., 600.));
        let lines = [line(1.0, "First LRC Verse"), line(4.0, "Second LRC Verse")];
        let mut state = Karaoke::default();
        let sample_w = |state: &mut Karaoke, frame_t: f64, pos: f32, reduced: bool| -> f32 {
            let input = egui::RawInput {
                screen_rect: Some(area),
                time: Some(frame_t),
                ..Default::default()
            };
            let out = ctx.run(input, |ctx| {
                egui::CentralPanel::default()
                    .frame(egui::Frame::NONE)
                    .show(ctx, |ui| {
                        state.show(ui, area, &lines, pos, true, reduced);
                    });
            });
            for shape in &out.shapes {
                if let egui::Shape::Text(text) = &shape.shape
                    && text.galley.job.text == "First LRC Verse"
                    && !text.galley.rows[0].glyphs.is_empty()
                {
                    let (min_x, max_x, _, _) = row_bbox(&text.galley.rows[0]);
                    return max_x - min_x;
                }
            }
            0.0
        };
        let rest_w = sample_w(&mut state, 0.0, 0.5, false);
        let mut prev_w = rest_w;
        let mut max_w_step = 0.0f32;
        let mut peak_w = rest_w;
        for step in 1..=60 {
            let w = sample_w(
                &mut state,
                step as f64 / 60.0,
                1.0 + step as f32 / 60.0,
                false,
            );
            max_w_step = max_w_step.max((w - prev_w).abs() / rest_w);
            peak_w = peak_w.max(w);
            prev_w = w;
        }
        let line_ratio = peak_w / rest_w;
        assert!(
            line_ratio > 1.005 && line_ratio < 1.012,
            "active line focus scale out of +0.5%..+1.0% band: {line_ratio:.4}"
        );
        assert!(
            max_w_step < 0.002,
            "active line scale jumped too fast per frame: {max_w_step:.5}"
        );
        let reduced_w = sample_w(&mut state, 1.5, 2.5, true);
        assert!((reduced_w - rest_w).abs() < 1e-3);
    }

    #[test]
    fn play_mix_pause_and_resume_preserve_sweep_frontier_and_never_dim_sung_chars() {
        let phrase = timed(&[("Hold ", 1.0, 2.5), ("On", 2.5, 4.0)]);
        // Mid-word at t=2.0: 'H','o','l' are sung, 'd' is mid-sweep, 'O','n' unsung.
        let (playing_shapes, _) = sweep_shapes_with_play_mix(&phrase, 2.0, false, 0., 1.0);
        let playing_row = &playing_shapes.last().unwrap().galley.rows[0];
        let playing_alphas = quad_alphas(playing_row);

        // Pausing gently settles overall luminance (~92%) while preserving the exact
        // sung/unsung boundary and ratio — unsung chars NEVER brighten above playing!
        let (paused_shapes, _) = sweep_shapes_with_play_mix(&phrase, 2.0, false, 0., 0.0);
        let paused_row = &paused_shapes.last().unwrap().galley.rows[0];
        let paused_alphas = quad_alphas(paused_row);

        // Sung 'H' (quad 0) stays clearly brighter than unsung 'O' (quad 4) when paused.
        let paused_sung = quad_mean_alpha(paused_row, 0);
        let paused_unsung = quad_mean_alpha(paused_row, 4);
        assert!(
            paused_sung > paused_unsung + 75.0,
            "pause erased sung/unsung contrast: sung={paused_sung}, unsung={paused_unsung}"
        );
        // Unsung 'O' must NOT brighten on pause (regression guard for old 0.76 floor bug).
        assert!(paused_unsung <= quad_mean_alpha(playing_row, 4) + 1.0);

        // Resuming (play_mix: 0.0 -> 1.0) strictly brightens every sung/unsung vertex;
        // already-sung glyphs NEVER dim and the frontier NEVER steps backwards.
        let mut prev = paused_alphas;
        for step in 1..=10 {
            let mix = step as f32 * 0.1;
            let (shapes, _) = sweep_shapes_with_play_mix(&phrase, 2.0, false, 0., mix);
            let cur = quad_alphas(&shapes.last().unwrap().galley.rows[0]);
            for (qi, (p, c)) in prev.iter().zip(&cur).enumerate() {
                for vi in 0..4 {
                    assert!(
                        c[vi] >= p[vi].saturating_sub(1),
                        "resume dimmed vertex at play_mix={mix:.1} quad={qi} v={vi}: {} -> {}",
                        p[vi],
                        c[vi]
                    );
                }
            }
            prev = cur;
        }
        assert_eq!(prev, playing_alphas);
    }

    #[test]
    fn slow_word_sweep_enhances_front_and_halo_progressively_and_monotonically() {
        // Ballad phrase: slow 1.2s..2.2s/char words with a 200ms rest after 慢.
        let slow_phrase = timed(&[
            ("星", 1.00, 2.20),
            ("海", 2.20, 3.60),
            ("慢", 3.60, 5.80),
            ("光", 6.00, 7.40),
        ]);
        // Confirm slowness & progressive slow_charge build past ~0.35s on fresh
        // slow onset (星), relay continuously from 海 into 慢, and carry
        // seamlessly across the end of 慢 into the 200ms rest.
        let fresh_early = sweep_at(&slow_phrase, 1.15, 99.);
        let fresh_late = sweep_at(&slow_phrase, 1.85, 99.);
        let relay_early = sweep_at(&slow_phrase, 3.75, 99.);
        let mid = sweep_at(&slow_phrase, 4.70, 99.);
        let just_before_rest = sweep_at(&slow_phrase, 5.799, 99.);
        let just_after_rest = sweep_at(&slow_phrase, 5.801, 99.);
        assert!(fresh_early.slowness > 0.85);
        assert!(fresh_early.slow_charge < 0.01);
        assert!(fresh_late.slow_charge > 0.55);
        assert!(
            relay_early.slow_charge > 0.05,
            "consecutive slow words should relay slow_charge smoothly: {}",
            relay_early.slow_charge
        );
        assert!(
            mid.slow_charge > 0.70,
            "slow_charge should bloom mid-sustain: {}",
            mid.slow_charge
        );
        assert!(
            (just_before_rest.slow_charge - just_after_rest.slow_charge).abs() < 0.02,
            "slow_charge discontinuity across word end: {} -> {}",
            just_before_rest.slow_charge,
            just_after_rest.slow_charge
        );

        // Dual-layer glyph_lit must be exact at endpoints, strictly monotonic
        // in local_cursor, and produce sharper left-vs-right contrast than the
        // fast baseline (slowness == 0.0).
        let softness = SWEEP_SOFTNESS_BASE + SWEEP_SOFTNESS_BREATH;
        assert_eq!(glyph_lit(2.0, 2, 0.0, softness, 1.0, false), 0.0);
        assert_eq!(glyph_lit(3.0, 2, 1.0, softness, 1.0, false), 1.0);
        let mut prev_l = 0.0f32;
        let mut prev_r = 0.0f32;
        for step in 0..=100 {
            let cur = 2.0 + step as f32 * 0.01;
            let l = glyph_lit(cur, 2, 0.0, softness, 1.0, false);
            let r = glyph_lit(cur, 2, 1.0, softness, 1.0, false);
            assert!(l >= prev_l - 1e-6 && r >= prev_r - 1e-6);
            assert!(l >= r - 1e-6);
            prev_l = l;
            prev_r = r;
        }
        let slow_early = glyph_lit(2.25, 2, 0.0, softness, 1.0, false)
            - glyph_lit(2.25, 2, 1.0, softness, 1.0, false);
        let fast_early = glyph_lit(2.25, 2, 0.0, softness, 0.0, false)
            - glyph_lit(2.25, 2, 1.0, softness, 0.0, false);
        assert!(
            slow_early > fast_early + 0.25,
            "slow dual-layer front should light up clearly earlier: slow={slow_early:.3} vs fast={fast_early:.3}"
        );
        let slow_lr_contrast = glyph_lit(2.5, 2, 0.0, softness, 1.0, false)
            - glyph_lit(2.5, 2, 1.0, softness, 1.0, false);
        let fast_lr_contrast = glyph_lit(2.5, 2, 0.0, softness, 0.0, false)
            - glyph_lit(2.5, 2, 1.0, softness, 0.0, false);
        assert!(
            slow_lr_contrast > fast_lr_contrast + 0.14,
            "slow dual-layer front should have clearly richer mid-char L/R contrast: slow={slow_lr_contrast:.3} vs fast={fast_lr_contrast:.3}"
        );

        // Step every 20ms across the slow ballad: strictly non-retreating
        // frontier, zero sung dimming, single packed halo Mesh, and scale <= +3.8%.
        let (_, base) = emphasis_shapes(&slow_phrase, 0.5, false, 0.);
        let (bmin, bmax) = word_span_x(&base.rows[0], 2, 3);
        let base_char_w = (bmax - bmin).max(1.0);

        let mut prev_lit_quads = 0usize;
        let mut prev_halo_verts = 0usize;
        let mut prev_halo_max_x = f32::NEG_INFINITY;
        let mut peak_char_scale = 1.0f32;
        let mut peak_slow_halo_alpha = 0u8;
        for step in 50..=375 {
            let t = step as f32 * 0.02;
            let (shapes, _) = emphasis_shapes(&slow_phrase, t, false, 0.);
            assert!(shapes.len() <= 2, "halo must remain a single packed Mesh");
            let main = &shapes.last().unwrap().galley.rows[0];
            let alphas = quad_alphas(main);
            let lit_quads = alphas
                .iter()
                .filter(|q| q.iter().all(|&a| a >= 224))
                .count();
            assert!(
                lit_quads >= prev_lit_quads,
                "slow lit frontier stepped back at t={t:.2}: {prev_lit_quads} -> {lit_quads}"
            );
            for (qi, q) in alphas.iter().take(prev_lit_quads).enumerate() {
                assert!(
                    q.iter().all(|&a| a >= 224),
                    "slow sung quad {qi} dimmed at t={t:.2}: {q:?}"
                );
            }
            prev_lit_quads = lit_quads;

            let (cmin, cmax) = word_span_x(main, 2, 3);
            peak_char_scale = peak_char_scale.max((cmax - cmin) / base_char_w);

            if shapes.len() == 2 {
                let halo = &shapes[0].galley;
                assert!(halo.num_vertices >= prev_halo_verts);
                assert!(
                    halo.mesh_bounds.max.x >= prev_halo_max_x - 2.0,
                    "slow halo max_x retracted too far at t={t:.2}: {prev_halo_max_x} -> {}",
                    halo.mesh_bounds.max.x
                );
                prev_halo_verts = halo.num_vertices;
                prev_halo_max_x = prev_halo_max_x.max(halo.mesh_bounds.max.x);
                if (4.2..=5.4).contains(&t) {
                    let max_a = halo.rows[0]
                        .visuals
                        .mesh
                        .vertices
                        .iter()
                        .map(|v| v.color.a())
                        .max()
                        .unwrap_or(0);
                    peak_slow_halo_alpha = peak_slow_halo_alpha.max(max_a);
                }
            }
        }
        assert!(
            peak_char_scale > 1.020 && peak_char_scale < 1.038,
            "slow word scale must stay in 0.11.3 soft band: {peak_char_scale:.4}"
        );
        assert!(
            peak_slow_halo_alpha >= 18,
            "expected richer slow-word halo alpha mid-sustain, got {peak_slow_halo_alpha}"
        );
    }

    #[test]
    fn fast_syllables_keep_zero_slow_enhancement_and_match_baseline() {
        let fast_phrase = timed(&[
            ("快", 1.00, 1.20),
            ("速", 1.20, 1.40),
            ("节", 1.40, 1.60),
            ("拍", 1.60, 1.82),
            ("轻", 1.82, 2.02),
            ("跃", 2.02, 2.24),
        ]);
        let slow_phrase = timed(&[("快", 1.00, 2.20), ("速", 2.20, 3.60), ("节", 3.60, 5.80)]);
        for step in 50..=115 {
            let t = step as f32 * 0.02;
            let s = sweep_at(&fast_phrase, t, 99.);
            assert_eq!(s.slowness, 0.0, "fast syllable got slowness at t={t:.2}");
            assert_eq!(
                s.slow_charge, 0.0,
                "fast syllable got slow_charge at t={t:.2}"
            );
        }
        // At mid-3rd-char (char index 2, u = 0.5), slow sustain has visibly
        // stronger halo vertex alpha and wider halo bounds than fast staccato.
        let (fast_shapes, _) = emphasis_shapes(&fast_phrase, 1.50, false, 0.);
        let (slow_shapes, _) = emphasis_shapes(&slow_phrase, 4.70, false, 0.);
        let fast_halo = &fast_shapes[0].galley;
        let slow_halo = &slow_shapes[0].galley;
        let fast_max_a = fast_halo.rows[0]
            .visuals
            .mesh
            .vertices
            .iter()
            .map(|v| v.color.a())
            .max()
            .unwrap_or(0);
        let slow_max_a = slow_halo.rows[0]
            .visuals
            .mesh
            .vertices
            .iter()
            .map(|v| v.color.a())
            .max()
            .unwrap_or(0);
        assert!(
            slow_max_a > fast_max_a + 4,
            "slow sustain halo should be clearly richer than fast staccato: slow={slow_max_a}, fast={fast_max_a}"
        );
        assert!(
            slow_halo.mesh_bounds.height() > fast_halo.mesh_bounds.height() + 1.0,
            "slow sustain halo should bloom slightly wider than fast staccato: slow={:.2}, fast={:.2}",
            slow_halo.mesh_bounds.height(),
            fast_halo.mesh_bounds.height()
        );
    }

    #[test]
    fn slow_word_reduced_motion_and_pause_preserve_frontier_without_regression() {
        let slow_phrase = timed(&[
            ("停", 1.00, 2.20),
            ("顿", 2.20, 3.40),
            ("长", 3.40, 5.60),
            ("音", 5.60, 6.80),
        ]);
        // Mid-sustain of 长 (t = 4.50, u = 0.5, high slow_charge).
        let (reduced_shapes, base) = emphasis_shapes(&slow_phrase, 4.50, true, 0.);
        assert_eq!(reduced_shapes.len(), 1, "reduced motion must disable halo");
        let (rmin, rmax) = word_span_x(&reduced_shapes[0].galley.rows[0], 2, 3);
        let (bmin, bmax) = word_span_x(&base.rows[0], 2, 3);
        assert!(
            (rmin - bmin).abs() < 1e-4 && (rmax - bmax).abs() < 1e-4,
            "reduced motion must disable slow word scaling"
        );

        // Pausing mid-slow-word must keep the exact frontier and never brighten
        // unsung char 音 (quad 3); resuming monotonically brightens every vertex.
        let (playing, _) = sweep_shapes_with_play_mix(&slow_phrase, 4.50, false, 0., 1.0);
        let (paused, _) = sweep_shapes_with_play_mix(&slow_phrase, 4.50, false, 0., 0.0);
        let play_row = &playing.last().unwrap().galley.rows[0];
        let pause_row = &paused.last().unwrap().galley.rows[0];
        assert!(quad_mean_alpha(pause_row, 0) > quad_mean_alpha(pause_row, 3) + 75.0);
        assert!(quad_mean_alpha(pause_row, 3) <= quad_mean_alpha(play_row, 3) + 1.0);

        let mut prev = quad_alphas(pause_row);
        for step in 1..=10 {
            let mix = step as f32 * 0.1;
            let (shapes, _) = sweep_shapes_with_play_mix(&slow_phrase, 4.50, false, 0., mix);
            let cur = quad_alphas(&shapes.last().unwrap().galley.rows[0]);
            for (qi, (p, c)) in prev.iter().zip(&cur).enumerate() {
                for vi in 0..4 {
                    assert!(
                        c[vi] >= p[vi].saturating_sub(1),
                        "slow resume dimmed quad {qi} v{vi} at mix={mix:.1}: {} -> {}",
                        p[vi],
                        c[vi]
                    );
                }
            }
            prev = cur;
        }
        assert_eq!(prev, quad_alphas(play_row));
    }

    #[test]
    fn word_timed_line_entry_never_double_dims_unsung_characters() {
        let ctx = test_context();
        let area = Rect::from_min_size(Pos2::ZERO, vec2(520., 600.));
        let mut l0 = timed(&[("星", 1.2, 1.6), ("光", 1.6, 2.0), ("夜", 2.0, 2.8)]);
        l0.time = 1.2;
        let lines = [l0, line(4.0, "下一句")];
        let mut state = Karaoke::default();

        let sample_last_char_alpha = |state: &mut Karaoke, frame_t: f64, pos: f32| -> Option<f32> {
            let input = egui::RawInput {
                screen_rect: Some(area),
                time: Some(frame_t),
                ..Default::default()
            };
            let out = ctx.run(input, |ctx| {
                egui::CentralPanel::default()
                    .frame(egui::Frame::NONE)
                    .show(ctx, |ui| {
                        state.show(ui, area, &lines, pos, true, false);
                    });
            });
            for shape in out.shapes.iter().rev() {
                if let egui::Shape::Text(t) = &shape.shape
                    && t.galley.job.text == "星光夜"
                    && !t.galley.rows[0].glyphs.is_empty()
                {
                    let base = quad_mean_alpha(&t.galley.rows[0], 2);
                    return Some(base * t.opacity_factor);
                }
            }
            None
        };

        let before = sample_last_char_alpha(&mut state, 0.0, 1.10).unwrap();
        for step in 1..=20 {
            let pos = 1.20 + step as f32 * 0.016;
            let after = sample_last_char_alpha(&mut state, step as f64 * 0.016, pos).unwrap();
            assert!(
                after >= before - 2.0,
                "unsung char double-dimmed at pos={pos:.3}: before={before:.1} -> after={after:.1}"
            );
        }
    }

    #[test]
    fn small_negative_clock_jitter_does_not_regress_sweep_while_seek_resets_it() {
        let ctx = test_context();
        let area = Rect::from_min_size(Pos2::ZERO, vec2(520., 600.));
        let mut l0 = timed(&[("Hold ", 1.0, 2.5), ("On", 2.5, 4.0)]);
        l0.time = 1.0;
        let lines = [l0];
        let mut state = Karaoke::default();
        let run = |state: &mut Karaoke, frame_t: f64, pos: f32| {
            let input = egui::RawInput {
                screen_rect: Some(area),
                time: Some(frame_t),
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

        run(&mut state, 0.0, 2.00);
        assert_eq!(state.mono_position, Some(2.00));
        // Tiny -18ms audio jitter inside (-0.025..=0.8) must NOT walk sweep backwards.
        run(&mut state, 0.016, 1.982);
        assert_eq!(state.mono_position, Some(2.00));
        // Explicit seek backwards resets mono_position cleanly.
        state.smooth_seek();
        run(&mut state, 0.032, 1.20);
        assert_eq!(state.mono_position, Some(1.20));
    }

    fn drawn_text(blur: f32, reduced: bool) -> Vec<egui::epaint::TextShape> {
        let ctx = test_context();
        let out = ctx.run(egui::RawInput::default(), |ctx| {
            let painter = ctx.layer_painter(egui::LayerId::background());
            let mut phrase = line(1., "ABC / abc");
            phrase.words = vec![(1., "ABC".into())];
            phrase.word_ends = vec![Some(2.6)];
            let galley = layout_line(&painter, &phrase, 30., 400.);
            draw_line(
                &painter,
                pos2(50., 100.),
                galley,
                LineStyle {
                    alpha: 0.9,
                    unlit_alpha: 0.9 * UNLIT_FLOOR,
                    lit_alpha: 0.9,
                    halo_alpha: 0.9,
                    blur,
                    cursor: Some(sweep_at(&phrase, 1.8, 3.)),
                    reduced,
                    play_mix: 1.0,
                    scale: 1.0,
                    energy: 0.2,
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
    fn gentle_float_lifts_main_glyphs_within_bound_and_leaves_translation_in_place() {
        let normal = drawn_text(0., false);
        let flat = drawn_text(0., true);
        let moving = &normal.last().unwrap().galley.rows;
        let still = &flat.last().unwrap().galley.rows;
        assert_eq!(moving.len(), 2);

        // Main row gently floats upward (<= 1.0pt, zero shear per glyph) while
        // keeping its translation row 100% stationary.
        let mut max_center_lift = 0.0f32;
        for (q, p) in moving[0]
            .visuals
            .mesh
            .vertices
            .as_chunks::<4>()
            .0
            .iter()
            .zip(still[0].visuals.mesh.vertices.as_chunks::<4>().0)
        {
            let cy_moving = (q[0].pos.y + q[2].pos.y) * 0.5;
            let cy_still = (p[0].pos.y + p[2].pos.y) * 0.5;
            max_center_lift = max_center_lift.max(cy_still - cy_moving);
        }
        assert!(
            max_center_lift > 0.20 && max_center_lift <= WORD_FLOAT_MAX_PT + 0.05,
            "gentle float out of restrained range: {max_center_lift:.3}pt"
        );

        for (v, u) in moving[1]
            .visuals
            .mesh
            .vertices
            .iter()
            .zip(&still[1].visuals.mesh.vertices)
        {
            assert!((v.pos.x - u.pos.x).abs() < 1e-4);
            assert!((v.pos.y - u.pos.y).abs() < 1e-4);
        }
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
        // Focused word-timed line emits quiet sung halo + 1 crisp text shape (no blur taps).
        assert_eq!(drawn_text(0.16, false).len(), 2);
        assert_eq!(drawn_text(0.16, true).len(), 1);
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
    fn departing_ghost_rows_never_carry_sweep_cursor_or_halo() {
        let ctx = test_context();
        let area = Rect::from_min_size(Pos2::ZERO, vec2(440., 560.));
        let mut l0 = timed(&[("Hold ", 1.0, 2.5), ("On", 2.5, 4.0)]);
        l0.time = 1.0;
        let lines = [l0];
        let mut state = Karaoke::default();
        // Render active mid-word line first so `last_drawn` captures it.
        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(area),
                time: Some(0.0),
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default()
                    .frame(egui::Frame::NONE)
                    .show(ctx, |ui| {
                        state.show(ui, area, &lines, 2.0, true, false);
                    });
            },
        );
        state.begin_track_change();
        assert!(state.has_departing());

        // Render departing ghost rows: must have uniform glyph alpha (no partial
        // sweep cursor) and zero halo mesh (exactly one text shape per row).
        let out = ctx.run(
            egui::RawInput {
                screen_rect: Some(area),
                time: Some(0.03),
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default()
                    .frame(egui::Frame::NONE)
                    .show(ctx, |ui| {
                        state.show_departing(ui, area, false);
                    });
            },
        );
        let texts: Vec<_> = out
            .shapes
            .iter()
            .filter_map(|s| match &s.shape {
                egui::Shape::Text(t) => Some(t),
                _ => None,
            })
            .collect();
        assert!(!texts.is_empty());
        // None of the departing shapes may be a packed halo (empty glyphs vec).
        for t in &texts {
            for r in &t.galley.rows {
                assert!(
                    !r.glyphs.is_empty(),
                    "departing ghost must never emit a halo mesh"
                );
                let alphas = quad_alphas(r);
                let first = alphas[0];
                for a in &alphas {
                    assert_eq!(
                        *a, first,
                        "departing ghost must stay uniformly shaded without a sweep frontier"
                    );
                }
            }
        }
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
