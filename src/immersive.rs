//! Landscape now playing. Lyrics, artwork, and controls share the album backdrop.
use super::*;

use crate::scenes::{Frame as SceneFrame, Lenses, NAMES};

/// Links the cover actually clicked on the desktop to the full player.
/// The desktop offers its cover geometry on the frame it paints; the motion
/// itself is an interruptible tween, so the desktop never has to be laid out
/// again while the cover is travelling.
#[derive(Default)]
pub(super) struct Reveal {
    value: f32,
    tween: Option<Tween>,
    open: bool,
    armed: bool,
    pub from_banner: bool,
    /// Where the cover took off; kept while open so the exit returns there.
    source: Option<(Rect, f32)>,
    source_banner: bool,
    /// Cover geometry offered by the desktop on the frame it was painted.
    candidate_banner: Option<(u64, Rect, f32)>,
    candidate_dock: Option<(u64, Rect, f32)>,
    frame: u64,
    pub lifted_banner: Option<bool>,
    // Keep the departing panel visible until the transport changes sides.
    last_queue: bool,
    // Smooth immersive crossfade channels (cover, metadata, right-panel swap).
    cover_current: Option<TextureHandle>,
    cover_prev: Option<TextureHandle>,
    cover_mix: f32,
    cover_init: bool,
    meta_current: (String, String),
    meta_prev: Option<(String, String)>,
    meta_mix: f32,
    meta_init: bool,
    queue_mix: f32,
    queue_mix_init: bool,
    scene_queue_mix: f32,
    scene_queue_init: bool,
    // Slow, rate-limited album breathing. Kept separate from the cover
    // handoff tween so a musical accent can never make the artwork jerk.
    breath: f32,
}

#[derive(Clone, Copy)]
struct Tween {
    from: f32,
    to: f32,
    elapsed: f32,
    duration: f32,
}

/// Enter and exit budgets. A reversed tween scales its duration down to the
/// distance it still has to cover, so an interrupted entrance never replays
/// the full trip back.
const OPEN_SECONDS: f32 = crate::design::MOTION_ENTER;
const CLOSE_SECONDS: f32 = crate::design::MOTION_EXIT;
const ALBUM_BREATH_RISE: f32 = 0.50;
const ALBUM_BREATH_FALL: f32 = 0.85;
const ALBUM_BREATH_SLEW: f32 = 0.65;
const ALBUM_BREATH_GAIN: f32 = 0.012;

/// Solves a CSS-style cubic Bézier timing curve for `x` in 0..=1.
fn cubic_bezier(x: f32, x1: f32, y1: f32, x2: f32, y2: f32) -> f32 {
    let x = f64::from(x);
    if x <= 0. {
        return 0.;
    }
    if x >= 1. {
        return 1.;
    }
    let [x1, y1, x2, y2] = [x1, y1, x2, y2].map(f64::from);
    let axis = |t: f64, a: f64, b: f64| {
        3. * (1. - t) * (1. - t) * t * a + 3. * (1. - t) * t * t * b + t * t * t
    };
    // x(t) is monotonic for handles inside 0..=1, so bisection inverts it.
    // Solve in f64 so the f32 result stays monotonic at every input sample.
    let (mut low, mut high) = (0.0f64, 1.0f64);
    for _ in 0..40 {
        let mid = 0.5 * (low + high);
        if axis(mid, x1, x2) < x {
            low = mid;
        } else {
            high = mid;
        }
    }
    axis(0.5 * (low + high), y1, y2).clamp(0., 1.) as f32
}

/// Eased travel: a soft take-off, a quicker middle and a gentle landing.
/// Linear motion feels abrupt at both ends; this keeps the cover readable
/// for the whole entrance without overshooting the target.
fn standard(x: f32) -> f32 {
    cubic_bezier(x, 0.4, 0., 0.2, 1.)
}

impl Reveal {
    pub fn advance(&mut self, open: bool, instant: bool, dt: f32) -> f32 {
        self.frame = self.frame.wrapping_add(1);
        let goal = f32::from(open);
        if instant {
            // Reduced motion: swap the two pages outright, no travel or lift.
            self.armed = true;
            self.open = open;
            self.value = goal;
            self.tween = None;
            self.source = None;
            self.source_banner = false;
            self.lifted_banner = None;
            return goal;
        }
        if !self.armed {
            // The first frame adopts the caller's state without animating in.
            self.armed = true;
            self.open = open;
            self.value = goal;
            self.tween = None;
            return goal;
        }
        if open != self.open {
            self.open = open;
            self.retarget(goal);
        }
        if let Some(tween) = self.tween.as_mut() {
            // Clamp a late update after the window has been in the background.
            tween.elapsed += dt.clamp(0., 1. / 30.);
            let done = tween.elapsed >= tween.duration;
            let progress = if tween.duration > 0. {
                (tween.elapsed / tween.duration).min(1.)
            } else {
                1.
            };
            self.value = if done {
                tween.to
            } else {
                tween.from + (tween.to - tween.from) * standard(progress)
            };
            if done {
                self.tween = None;
                if !self.open {
                    // Back on the desktop: the next entrance reads fresh geometry.
                    self.source = None;
                    self.source_banner = false;
                }
            }
        }
        self.lifted_banner = if self.lifting() {
            self.source.map(|_| self.source_banner)
        } else {
            None
        };
        self.value
    }

    fn retarget(&mut self, goal: f32) {
        let remaining = (goal - self.value).abs();
        if remaining <= f32::EPSILON {
            self.tween = None;
            return;
        }
        // Entering: the cover comes from the sleeve the desktop offered on the
        // frame before this one. Reopening mid-exit keeps that same origin.
        if goal > self.value
            && self.source.is_none()
            && let Some((rect, radius, banner)) = self.fresh_source()
        {
            self.source = Some((rect, radius));
            self.source_banner = banner;
        }
        let base = if goal > self.value {
            OPEN_SECONDS
        } else {
            CLOSE_SECONDS
        };
        self.tween = Some(Tween {
            from: self.value,
            to: goal,
            elapsed: 0.,
            duration: base * remaining,
        });
    }

    fn fresh_source(&self) -> Option<(Rect, f32, bool)> {
        let fresh = self.frame.wrapping_sub(1);
        let banner = self
            .candidate_banner
            .filter(|(frame, _, _)| *frame == fresh);
        let dock = self.candidate_dock.filter(|(frame, _, _)| *frame == fresh);
        // The banner is offered first. Fall back to the dock if it no longer
        // exists (search, another page, or the last local track was removed).
        if self.from_banner
            && let Some((_, rect, radius)) = banner
        {
            return Some((rect, radius, true));
        }
        dock.map(|(_, rect, radius)| (rect, radius, false))
    }

    pub fn lifting(&self) -> bool {
        self.tween.is_some()
    }

    /// True while the cover is flying into the immersive view. Entering uses
    /// a softer control fade than the accelerating exit.
    pub fn entering(&self) -> bool {
        self.tween.is_some_and(|tween| tween.to > tween.from)
    }

    pub fn lift(&mut self, banner: bool, r: Rect, radius: f32) -> bool {
        let stamp = (self.frame, r, radius);
        if banner {
            self.candidate_banner = Some(stamp);
        } else {
            self.candidate_dock = Some(stamp);
        }
        // Fallback for callers that keep painting the desktop while the scene
        // is in flight: only the clicked sleeve may take over the motion.
        if self.lifting() && self.source.is_none() && (!banner || self.from_banner) {
            self.source = Some((r, radius));
            self.source_banner = banner;
            return true;
        }
        false
    }

    fn paint_cover(
        &mut self,
        ui: &Ui,
        current: Option<&TextureHandle>,
        r: Rect,
        corner: f32,
        reduced: bool,
        dt: f32,
    ) {
        let cur_id = current.map(TextureHandle::id);
        let shown_id = self.cover_current.as_ref().map(TextureHandle::id);
        if !self.cover_init {
            self.cover_init = true;
            self.cover_current = current.cloned();
            self.cover_prev = None;
            self.cover_mix = 1.0;
        } else if cur_id != shown_id {
            self.cover_prev = self.cover_current.take();
            self.cover_current = current.cloned();
            self.cover_mix = if reduced { 1.0 } else { 0.0 };
        }
        if self.cover_mix < 1.0 {
            let dur = crate::design::MOTION_COVER_FADE;
            if reduced || dur <= 0.0 {
                self.cover_mix = 1.0;
            } else {
                self.cover_mix = (self.cover_mix + dt.clamp(0., 1. / 30.) / dur).min(1.0);
                if self.cover_mix < 1.0 && ui.input(|i| i.focused) {
                    ui.ctx().request_repaint();
                }
            }
            if self.cover_mix >= 1.0 {
                self.cover_prev = None;
            }
        }
        let draw_layer = |tex: Option<&TextureHandle>, alpha: f32| {
            if alpha <= 0.002 {
                return;
            }
            if let Some(t) = tex {
                image_rect_alpha(ui, r, t, corner, 0.5, alpha);
            } else {
                ui.painter().rect_filled(
                    r,
                    corner,
                    crate::design::ARTWORK_FALLBACK.gamma_multiply(alpha),
                );
                draw(
                    ui,
                    r.center().x,
                    r.center().y,
                    r.width() * 0.44,
                    S::Music,
                    pale((165. * alpha) as u8),
                );
            }
        };
        if self.cover_mix < 1.0 {
            let t = standard(self.cover_mix);
            draw_layer(self.cover_prev.as_ref(), 1.0);
            draw_layer(self.cover_current.as_ref(), t);
        } else {
            draw_layer(self.cover_current.as_ref(), 1.0);
        }
    }

    fn advance_meta(
        &mut self,
        ui: &Ui,
        title: &str,
        artist: &str,
        reduced: bool,
        dt: f32,
    ) -> (Option<(String, String)>, f32) {
        if !self.meta_init {
            self.meta_init = true;
            self.meta_current = (title.to_owned(), artist.to_owned());
            self.meta_prev = None;
            self.meta_mix = 1.0;
        } else if self.meta_current.0 != title || self.meta_current.1 != artist {
            self.meta_prev = Some(std::mem::replace(
                &mut self.meta_current,
                (title.to_owned(), artist.to_owned()),
            ));
            self.meta_mix = 0.0;
        }
        if self.meta_mix < 1.0 {
            let dur = if reduced { 0.10 } else { 0.20 };
            self.meta_mix = (self.meta_mix + dt.clamp(0., 1. / 30.) / dur).min(1.0);
            if self.meta_mix < 1.0 && ui.input(|i| i.focused) {
                ui.ctx().request_repaint();
            } else if self.meta_mix >= 1.0 {
                self.meta_prev = None;
            }
        }
        (self.meta_prev.clone(), self.meta_mix)
    }

    fn advance_queue(&mut self, ui: &Ui, open: bool, reduced: bool, dt: f32) -> f32 {
        let goal = f32::from(open);
        if !self.queue_mix_init {
            self.queue_mix_init = true;
            self.queue_mix = goal;
            return goal;
        }
        let dur = if reduced {
            0.10
        } else {
            crate::design::MOTION_PANEL_SWAP
        };
        let diff = goal - self.queue_mix;
        if diff.abs() <= 0.001 || dur <= 0.0 {
            self.queue_mix = goal;
        } else {
            let step = dt.clamp(0., 1. / 30.) / dur;
            self.queue_mix = if diff > 0. {
                (self.queue_mix + step).min(goal)
            } else {
                (self.queue_mix - step).max(goal)
            };
            if (goal - self.queue_mix).abs() > 0.001 && ui.input(|i| i.focused) {
                ui.ctx().request_repaint();
            } else {
                self.queue_mix = goal;
            }
        }
        self.queue_mix
    }

    fn advance_scene_queue(&mut self, ui: &Ui, open: bool, reduced: bool, dt: f32) -> f32 {
        let goal = f32::from(open);
        if !self.scene_queue_init {
            self.scene_queue_init = true;
            self.scene_queue_mix = goal;
            return goal;
        }
        let dur = if reduced { 0.10 } else { 0.22 };
        let diff = goal - self.scene_queue_mix;
        if diff.abs() <= 0.001 || dur <= 0.0 {
            self.scene_queue_mix = goal;
        } else {
            let step = dt.clamp(0., 1. / 30.) / dur;
            self.scene_queue_mix = if diff > 0. {
                (self.scene_queue_mix + step).min(goal)
            } else {
                (self.scene_queue_mix - step).max(goal)
            };
            if (goal - self.scene_queue_mix).abs() > 0.001 && ui.input(|i| i.focused) {
                ui.ctx().request_repaint();
            } else {
                self.scene_queue_mix = goal;
            }
        }
        self.scene_queue_mix
    }

    fn advance_breath(
        &mut self,
        ui: &Ui,
        analysis: Option<&audio::Analysis>,
        playing: bool,
        reduced: bool,
        dt: f32,
    ) -> f32 {
        if reduced {
            self.breath = 0.0;
            return 0.0;
        }
        let target = if playing {
            analysis
                .map(|a| (a.beat * 0.45 + a.energy * 0.55).clamp(0.0, 1.0))
                .unwrap_or(0.0)
        } else {
            0.0
        };
        let dt = dt.clamp(0.0, 1. / 30.);
        let tau = if target > self.breath {
            ALBUM_BREATH_RISE
        } else {
            ALBUM_BREATH_FALL
        };
        let wanted = (target - self.breath) * (1.0 - (-dt / tau).exp());
        let limit = ALBUM_BREATH_SLEW * dt;
        self.breath += wanted.clamp(-limit, limit);
        if self.breath < 0.001 && target == 0.0 {
            self.breath = 0.0;
        }
        if (target - self.breath).abs() > 0.001 {
            ui.ctx().request_repaint();
        }
        self.breath
    }
}

// Compose two scene passes over the desktop. Their total coverage is always
// 'reveal', even when Esc reverses the entrance during a scene dissolve.
fn scene_weights(reveal: f32, mix: f32) -> (f32, f32) {
    let front = reveal * mix;
    let back = if front < 1. {
        (reveal - front) / (1. - front)
    } else {
        0.
    };
    (back, front)
}

struct AlbumGeometry {
    art: Rect,
    /// Artwork geometry without the slow breath sway. Shadows and the cover
    /// flight use this stable rect so the breath never rebuilds their shapes.
    shadow_art: Rect,
    controls_top: f32,
    split: bool,
    x: f32,
    side: f32,
    full_side: f32,
    opacity: f32,
    departing: bool,
    pulse: f32,
    panel_alpha: f32,
    panel_slide_x: f32,
    queue_mix: f32,
}

// The cover leads the controls into the split layout, leaving enough room
// beneath it before the title fades up. Run the same path in reverse on exit.
fn album_handoff(progress: f32) -> (f32, f32) {
    let travel = 1. - (1. - progress).powi(3);
    let opacity = smooth((2. * progress - 1.).abs());
    (travel, opacity)
}

fn ease_out_cubic(x: f32) -> f32 {
    let t = 1. - x.clamp(0., 1.);
    1. - t * t * t
}

/// Overlapping eased cross-dissolve between the album/lyrics view (`amount=1`)
/// and the full-stage scene bar (`amount=0`), avoiding a dead empty midpoint.
fn scene_ui_weights(amount: f32) -> (f32, f32) {
    let a = amount.clamp(0., 1.);
    let album = smooth(((a - 0.36) / 0.64).clamp(0., 1.));
    let scene = smooth(((0.64 - a) / 0.64).clamp(0., 1.));
    (album, scene)
}

/// Independent right-column reveal so hiding/showing lyrics glides cleanly
/// from the right without the transport controls' midpoint fade dip.
fn right_panel_reveal(layout_a: f32, reduced: bool) -> (f32, f32) {
    let alpha = smooth(((layout_a - 0.28) / 0.72).clamp(0., 1.));
    let slide = if reduced {
        0.0
    } else {
        (1.0 - ease_out_cubic(alpha)) * 22.0
    };
    (alpha, slide)
}

/// Cross-dissolve weights and subtle depth slide between Lyrics (`queue_mix=0`)
/// and Queue (`queue_mix=1`) inside the split right column.
fn panel_crossfade(queue_mix: f32, reduced: bool) -> (f32, f32, f32, f32) {
    let q = queue_mix.clamp(0., 1.);
    let lyrics_alpha = smooth((1.0 - q / 0.56).clamp(0., 1.));
    let queue_alpha = smooth(((q - 0.34) / 0.66).clamp(0., 1.));
    let (lyrics_dx, queue_dx) = if reduced {
        (0.0, 0.0)
    } else {
        (-14.0 * ease_out_cubic(q), 16.0 * (1.0 - ease_out_cubic(q)))
    };
    (lyrics_alpha, lyrics_dx, queue_alpha, queue_dx)
}

fn scene_cover(r: Rect, s: f32) -> Rect {
    rect(r.left() + 43. * s, r.bottom() - 106. * s, 60. * s, 60. * s)
}

fn moving_cover(small: Rect, large: Rect, amount: f32) -> Rect {
    // A shallow arc clears the title as the cover descends into the dock.
    let mut center = small.center().lerp(large.center(), amount);
    center.y -= 0.08 * large.height() * (4. * amount * (1. - amount));
    Rect::from_center_size(
        center,
        small.size() + (large.size() - small.size()) * amount,
    )
}

fn scene_bar(r: Rect, s: f32) -> Rect {
    let gap = 18. * s;
    rect(
        r.left() + gap,
        r.bottom() - 138. * s,
        r.width() - 2. * gap,
        121. * s,
    )
}

fn scene_button(r: Rect) -> Rect {
    center(r.right() - 110., r.top() + 31., 94., 38.)
}

// A very wide window should expose more of the ambient background rather
// than stretch the gap between the small cover and the lyric column.
fn album_stage(r: Rect) -> Rect {
    Rect::from_center_size(
        r.center(),
        vec2(r.width().min(1.88 * r.height()), r.height()),
    )
}

fn title_at(ui: &Ui, at: Pos2, title: &str, size: f32, width: f32) {
    let (used, cut) = recording_title(ui, at, title, size, 2, WHITE, width);
    if cut && used > 0. {
        let bounds = Align2::LEFT_CENTER.anchor_size(at, vec2(used, size * 1.2));
        ui.interact(bounds, ui.id().with("title-hint"), Sense::hover())
            .on_hover_text(title);
    }
}

fn player_scale(size: Vec2) -> f32 {
    (size.y / 790.).min(size.x / 1140.).clamp(0.66, 1.42)
}

// Align the empty state with the active lyric so loading a selected file
// doesn't move the album cover or its transport controls.
fn qq_words_prompt(ui: &mut Ui, r: Rect, loading: bool) -> bool {
    let size = (r.width() / 14.).min(r.height() / 11.5).clamp(20., 52.);
    let x = r.left() + size * 0.36;
    let y = r.top() + r.height() * 0.43;
    let width = r.right() - x;
    let source_size = (size * 0.44).clamp(14., 18.);
    let source_y = y - size * 0.75 - 12.;
    draw(ui, x + 9., source_y, 18., S::MusicNote, pale(166));
    label(
        ui,
        x + 24.,
        source_y,
        "QQ 音乐",
        source_size,
        1,
        pale(166),
        width - 24.,
    );
    label(
        ui,
        x,
        y,
        if loading {
            "正在读取歌词…"
        } else {
            "暂无同步歌词"
        },
        size * 0.9,
        2,
        pale(236),
        width,
    );
    pill(
        ui,
        rect(x, y + size * 0.72 + 10., 112., 38.),
        None,
        "选择歌词",
        false,
    )
}

pub(super) fn toast_y(r: Rect, mode: usize) -> f32 {
    if mode == 0 {
        r.top() + 34.
    } else {
        scene_bar(r, player_scale(r.size())).top() - 33.
    }
}

impl App {
    // The click restoring the controls must not also activate a transport
    // button. Only one surface is interactive while controls are hidden.
    fn stage_visibility(&mut self, ui: &mut Ui, r: Rect) -> f32 {
        if self.mode == 0
            || self.queue_open
            || self.dialog_open()
            || self.finder.is_some()
            || self.lyric_editor.is_some()
        {
            self.pure = false;
        }
        if self.pure {
            let wake = ui.interact(r.shrink(5.), ui.id().with("restore-controls"), Sense::CLICK);
            if wake.clicked() {
                self.pure = false;
                ui.ctx().request_repaint();
                return 0.;
            }
        }
        if self.reduced {
            f32::from(!self.pure)
        } else {
            ui.ctx().animate_bool_with_time_and_easing(
                ui.id().with("stage-visibility"),
                !self.pure,
                0.22,
                smooth,
            )
        }
    }

    fn water_input(&mut self, ui: &mut Ui, r: Rect, s: f32, lenses: &mut Lenses, visible: bool) {
        if self.reduced || !self.fx.supports_lenses() {
            self.rain = Default::default();
            return;
        }
        let now = ui.input(|i| i.time);
        if visible
            && !self.pure
            && !self.queue_open
            && !self.dialog_open()
            && !Popup::is_any_open(ui.ctx())
            && self.lyric_editor.is_none()
            && self.finder.is_none()
        {
            // The scene shader puts the horizon at 73.5% from the bottom.
            let lake = Rect::from_min_max(
                pos2(
                    r.left() + 6.,
                    r.top() + crate::water::WATERLINE * r.height(),
                ),
                pos2(r.right() - 6., scene_bar(r, s).top() - 4.),
            );
            let tap = ui
                .interact(lake, ui.id().with("water-tap"), Sense::CLICK)
                .on_hover_cursor(CursorIcon::PointingHand);
            if tap.clicked()
                && let Some(p) = tap.interact_pointer_pos()
            {
                self.rain.strike(r, p, now);
            }
        }
        lenses.drops = self.rain.sample(r, now);
        if lenses.drops.iter().any(|d| d[3] > 0.)
            && !self.engine.is_playing()
            && ui.input(|i| i.focused)
        {
            if self.scene_fps == 0 {
                ui.ctx().request_repaint();
            } else {
                pacing::after(
                    ui.ctx(),
                    Duration::from_secs_f64(1. / f64::from(self.scene_fps)),
                );
            }
        }
    }

    pub(super) fn immersive(&mut self, ui: &mut Ui, r: Rect, reveal: f32) {
        // Never lock the audio snapshot or advance the viewport while minimized.
        if !ui.is_rect_visible(r) || ui.input(|i| i.viewport().minimized == Some(true)) {
            return;
        }
        let analysis = self.visual_audio(ui);
        let sweep = self.capture.as_ref().and_then(Capture::scene_request);
        if let Some(mode) = sweep {
            self.mode = mode;
        }
        let diagnostic = self.capture.as_ref().is_some_and(|c| !c.window_trial());
        let gallery = !diagnostic || self.preview_picker || super::scene_picker::is_open(ui.ctx());
        self.fx.prepare(ui.ctx(), self.mode, gallery, diagnostic);
        let palette = self.fx.palette(ui.ctx(), self.palette, self.reduced);
        let scale = player_scale(r.size());
        let chrome = self.stage_visibility(ui, r);
        let mut lenses = Lenses::new(ui, r, self.glass, self.reduced);
        for x in [r.left() + 37., r.right() - 37.] {
            lenses.add(center(x, r.top() + 31., 38., 38.), 19., 0.18);
        }
        lenses.add(scene_button(r), 19., 0.18);
        let ready = self.fx.ready(self.mode);
        let layers = self.transition.tick(
            self.mode,
            ready,
            self.reduced || !self.fx.supports_lenses(),
            ui.input(|i| i.unstable_dt),
        );
        if sweep.is_some()
            && let Some(c) = self.capture.as_mut()
        {
            let all_ready =
                self.fx.supports_lenses() && (0..NAMES.len()).all(|mode| self.fx.ready(mode));
            c.scene_applied(ui.ctx().cumulative_frame_nr(), all_ready, &layers);
        }
        if layers.mode == crate::scenes::WATER || layers.previous == Some(crate::scenes::WATER) {
            self.water_input(
                ui,
                r,
                scale,
                &mut lenses,
                reveal >= 1.
                    && self.mode == layers.mode
                    && layers.previous.is_none()
                    && chrome >= 0.99,
            );
        } else {
            self.rain = Default::default();
        }
        let paint = |mode, opacity| {
            let mut lenses = lenses;
            if mode != 0 {
                lenses.add(scene_bar(r, scale), 31. * scale, 0.22);
                lenses.add(center(r.right() - 185., r.top() + 31., 38., 38.), 19., 0.18);
            }
            lenses.visibility(chrome);
            self.fx.render(
                ui.painter(),
                r,
                SceneFrame {
                    mode,
                    opacity,
                    time: self.time,
                    palette,
                    analysis: analysis.as_ref(),
                    lenses,
                },
            )
        };
        // Both legs crossfade against the desktop underneath. Entering used to
        // swap to an opaque stage on its first frame, which read as a dropped
        // frame; fading in keeps the launch page and cover motion continuous.
        let (back, front) = scene_weights(reveal, layers.opacity);
        if let Some(previous) = layers.previous {
            paint(previous, back);
            ui.ctx().request_repaint();
        } else if ready && layers.mode != self.mode {
            // A third selection arrived during the previous dissolve.
            ui.ctx().request_repaint();
        }
        paint(layers.mode, front);
        if chrome <= 0. {
            return;
        }
        let mut controls = ui.new_child(UiBuilder::new().id_salt("immersive-controls").max_rect(r));
        if self.pure || self.reveal.lifting() {
            controls.disable();
        }
        // Arrive with the cover: on entry a linear fade keeps the page from
        // sitting dark for another beat after the flight has finished. The
        // exit still accelerates away.
        let control_reveal = if self.reveal.entering() {
            reveal
        } else {
            reveal * reveal
        };
        controls.set_opacity(chrome * control_reveal);
        let ui = &mut controls;
        let mut track = self.track();
        if track.title.is_empty() {
            track.title = "尚未选择歌曲".into();
        }
        let amount = if layers.mode == 0 {
            layers.opacity
        } else if layers.previous == Some(0) {
            1. - layers.opacity
        } else {
            0.
        };
        let stage = album_stage(r);
        let geom = self.album_geometry(ui, stage, scale, analysis.as_ref());
        let opacity = ui.opacity();
        let (album_alpha, scene_alpha) = scene_ui_weights(amount);
        if album_alpha > 0.005 {
            let dy = if self.reduced {
                0.0
            } else {
                -10.0 * (1.0 - album_alpha)
            };
            let mut layer = ui.new_child(
                UiBuilder::new()
                    .id_salt("immersive-album-layer")
                    .max_rect(stage.translate(vec2(0., dy))),
            );
            if amount < 0.85 {
                layer.disable();
            }
            layer.set_opacity(opacity * album_alpha);
            self.album_page(
                &mut layer,
                stage.translate(vec2(0., dy)),
                scale,
                &track,
                &geom,
                analysis.as_ref(),
            );
        }
        if scene_alpha > 0.005 {
            let dy = if self.reduced {
                0.0
            } else {
                14.0 * (1.0 - scene_alpha)
            };
            let mut layer = ui.new_child(
                UiBuilder::new()
                    .id_salt("immersive-scene-layer")
                    .max_rect(r.translate(vec2(0., dy))),
            );
            if amount > 0.15 {
                layer.disable();
            }
            layer.set_opacity(opacity * scene_alpha);
            self.scene_player(&mut layer, r.translate(vec2(0., dy)), scale, &track);
        }
        ui.set_opacity(chrome);
        self.moving_art(ui, r, scale, &geom, amount, reveal);
        ui.set_opacity(opacity);
        self.immersive_header(ui, r, palette, analysis.as_ref(), amount < 0.5);
    }

    fn immersive_header(
        &mut self,
        ui: &mut Ui,
        r: Rect,
        palette: [[f32; 3]; 4],
        analysis: Option<&audio::Analysis>,
        can_hide: bool,
    ) {
        let y = r.top() + 31.;
        // Keep the invisible drag target above the cover's play/pause target.
        let drag_height = (50. * player_scale(r.size())).min(48.);
        let drag = ui.interact(
            rect(
                r.left() + 68.,
                r.top() + 5.,
                r.width() - if can_hide { 278. } else { 230. },
                drag_height,
            ),
            ui.make_persistent_id("immersive-drag"),
            Sense::click_and_drag(),
        );
        if !self.dialog_open() && !self.reveal.lifting() {
            window_drag::caption(drag.rect);
        }
        if drag.double_clicked() {
            if self.full {
                self.fullscreen(ui.ctx());
            } else {
                let maximized = ui.input(|i| i.viewport().maximized.unwrap_or(false));
                ui.ctx()
                    .send_viewport_cmd(ViewportCommand::Maximized(!maximized));
            }
        } else if !self.full && drag.drag_started_by(PointerButton::Primary) {
            ui.ctx().send_viewport_cmd(ViewportCommand::StartDrag);
        }
        ui.painter().rect_filled(
            center(r.center().x, r.top() + 16., 48., 4.5),
            3.,
            pale(if drag.hovered() { 154 } else { 84 }),
        );
        let glass = self.glass && self.fx.supports_lenses();
        if header_icon(
            ui,
            pos2(r.left() + 37., y),
            25.,
            S::ExpandList,
            glass,
            "收起播放器",
        ) {
            self.deep = false;
            self.queue_open = false;
        }
        let (glyph, tip) = if self.full {
            (S::ZoomOutWindow, "退出全屏")
        } else {
            (S::ZoomInFullScreen, "全屏")
        };
        if header_icon(ui, pos2(r.right() - 37., y), 22., glyph, glass, tip) {
            self.fullscreen(ui.ctx());
        }

        if can_hide
            && header_icon(
                ui,
                pos2(r.right() - 185., y),
                21.,
                S::Hide,
                glass,
                "纯净视图    H · 单击画面恢复",
            )
        {
            self.queue_open = false;
            self.pure = true;
            ui.memory_mut(|m| m.stop_text_input());
            ui.ctx().request_repaint();
        }
        let button = scene_button(r);
        let resp = hit(ui, button, "immersive-scenes");
        let open = super::scene_picker::is_open(ui.ctx());
        header_surface(ui, &resp, glass, open);
        draw(ui, button.left() + 18., y, 19., S::SoundWave, pale(233));
        label(
            ui,
            button.left() + 33.,
            y,
            NAMES[self.mode],
            14.,
            1,
            FG,
            36.,
        );
        let arrow = if open { S::CollapseList } else { S::ExpandList };
        draw(ui, button.right() - 15., y, 17., arrow, pale(207));
        self.scene_picker(ui, &resp, palette, analysis);
    }

    pub(super) fn has_lyric_panel(&self) -> bool {
        !self.lines.is_empty()
            || self.deck.active()
            || (self.art_pending && self.had_lyrics_before_switch)
            || self.karaoke.has_departing()
    }

    fn album_geometry(
        &mut self,
        ui: &Ui,
        r: Rect,
        s: f32,
        analysis: Option<&audio::Analysis>,
    ) -> AlbumGeometry {
        let dt = ui.input(|i| i.unstable_dt.clamp(0., 0.065));
        let split = (self.lyric_open && self.has_lyric_panel()) || self.queue_open;
        if split {
            self.reveal.last_queue = self.queue_open;
        }
        let x = r.left() + r.width() * 0.266;
        let side = (r.width() * 0.345)
            .min(r.height() - 404. * s)
            .clamp(1., 622.);
        let top = r.center().y - (side + 304. * s) * 0.5 + 9. * s;
        // With the lyrics hidden the controls occupy their column, freeing
        // the full height of the first column for the album art.
        let small = center(x, top + side * 0.5, side, side);
        let full_side = (r.width() * 0.389).min(r.height() * 0.72).min(760.);
        let large = center(x, r.center().y, full_side, full_side);
        let a = if self.reduced {
            f32::from(split)
        } else {
            ui.ctx().animate_bool_with_time_and_easing(
                ui.id().with("album-layout"),
                split,
                0.34,
                smooth,
            )
        };
        let (travel, opacity) = album_handoff(a);
        let artwork = Rect::from_min_max(
            large.min.lerp(small.min, travel),
            large.max.lerp(small.max, travel),
        );
        let playing = self.engine.is_playing();
        let pulse = if self.reduced {
            1.
        } else {
            ui.ctx().animate_bool_with_time_and_easing(
                ui.id().with("album-playing"),
                playing,
                0.36,
                smooth,
            )
        };
        let breath =
            self.reveal
                .advance_breath(ui, analysis, self.engine.is_playing(), self.reduced, dt);
        let pulse_scale = 0.89 + 0.11 * pulse;
        let shadow_art = Rect::from_center_size(artwork.center(), artwork.size() * pulse_scale);
        let scale_factor = pulse_scale * (1.0 + ALBUM_BREATH_GAIN * breath);
        let art = Rect::from_center_size(artwork.center(), artwork.size() * scale_factor);
        let showing_split = a >= 0.5;
        let (panel_alpha, panel_slide_x) = right_panel_reveal(a, self.reduced);
        let queue_mix = self
            .reveal
            .advance_queue(ui, self.queue_open, self.reduced, dt);
        AlbumGeometry {
            art,
            shadow_art,
            controls_top: artwork.bottom().min(small.bottom() + 12. * s),
            split: showing_split,
            x,
            side,
            full_side,
            opacity,
            departing: split != showing_split,
            pulse,
            panel_alpha,
            panel_slide_x,
            queue_mix,
        }
    }

    // Artwork is a single, independent layer. During a change of player
    // layout it travels between the two destinations instead of disappearing
    // into a cut. Text and hit targets stay in their own coordinate system.
    fn moving_art(
        &mut self,
        ui: &mut Ui,
        r: Rect,
        s: f32,
        album: &AlbumGeometry,
        amount: f32,
        reveal: f32,
    ) {
        let target = moving_cover(scene_cover(r, s), album.art, amount);
        let shadow_target = moving_cover(scene_cover(r, s), album.shadow_art, amount);
        let radius = egui::lerp(8. * s..=(album.art.width() * 0.041).clamp(9., 27.), amount);
        let (art, corner) = if let Some((source, rounding)) = self.reveal.source {
            (
                moving_cover(source, target, reveal),
                egui::lerp(rounding..=radius, reveal),
            )
        } else {
            (target, radius)
        };
        let (shadow_art, shadow_corner) = if let Some((source, rounding)) = self.reveal.source {
            (
                moving_cover(source, shadow_target, reveal),
                egui::lerp(rounding..=radius, reveal),
            )
        } else {
            (shadow_target, radius)
        };
        let dt = ui.input(|i| i.unstable_dt.clamp(0., 0.065));
        let lift = amount * reveal;
        if lift > 0. {
            // Keep a crisp contact shadow near the sleeve. Cache the two
            // blurred shadow shapes by quantized geometry so 240Hz steady
            // immersive playback does zero shadow re-tessellation.
            #[derive(Clone)]
            struct ArtShadowCache {
                key: [i32; 7],
                shapes: [Shape; 2],
            }
            let depth = shadow_art.width().min(560.) * (0.68 + 0.32 * album.pulse);
            let q = [
                (shadow_art.min.x * 2.).round() as i32,
                (shadow_art.min.y * 2.).round() as i32,
                (shadow_art.max.x * 2.).round() as i32,
                (shadow_art.max.y * 2.).round() as i32,
                (shadow_corner * 2.).round() as i32,
                (depth * 2.).round() as i32,
                (lift * 255.).round() as i32,
            ];
            let cache_id = Id::new("luma.immersive.art.shadow");
            let shapes =
                ui.data(|d| d.get_temp::<ArtShadowCache>(cache_id))
                    .filter(|c| c.key == q)
                    .map(|c| c.shapes)
                    .unwrap_or_else(|| {
                        let built = [
                            (0.046_f32, 0.139_f32, 0.014_f32, 82.0_f32),
                            (0.009, 0.031, 0.002, 44.),
                        ]
                        .map(|(offset, blur, inset, alpha)| {
                            let inset = depth * inset;
                            let shadow = Shadow {
                                offset: [0, (depth * offset).round() as i8],
                                blur: (depth * blur).round() as u8,
                                spread: 0,
                                color: Color32::from_black_alpha((alpha * lift).round() as u8),
                            };
                            Shape::from(shadow.as_shape(
                                shadow_art.shrink(inset),
                                (shadow_corner - inset).max(0.),
                            ))
                        });
                        ui.data_mut(|d| {
                            d.insert_temp(
                                cache_id,
                                ArtShadowCache {
                                    key: q,
                                    shapes: built.clone(),
                                },
                            )
                        });
                        built
                    });
            for shape in shapes {
                ui.painter().add(shape);
            }
        }
        self.reveal
            .paint_cover(ui, self.cover.as_ref(), art, corner, self.reduced, dt);
        ui.painter().rect_stroke(
            art,
            corner,
            Stroke::new(1. / ui.pixels_per_point(), pale(37)),
            StrokeKind::Inside,
        );
        if self.reveal.lifting() {
            return;
        }
        if amount == 1. && self.mode == 0 {
            let toggle_resp = hit(ui, art, "album-toggle");
            if toggle_resp.has_focus() {
                focus_ring(ui, art, corner);
            }
            if toggle_resp
                .on_hover_text(if self.engine.is_playing() {
                    "暂停"
                } else {
                    "播放"
                })
                .clicked()
            {
                self.toggle();
            }
        } else if amount == 0. && self.mode != 0 {
            let cover_resp = hit(ui, art, "scene-cover");
            if cover_resp.has_focus() {
                focus_ring(ui, art, corner);
            }
            if cover_resp.on_hover_text("返回专辑视图").clicked() {
                self.mode = 0;
                self.dirty = true;
            }
        }
    }

    fn album_page(
        &mut self,
        ui: &mut Ui,
        r: Rect,
        s: f32,
        track: &Track,
        album: &AlbumGeometry,
        analysis: Option<&audio::Analysis>,
    ) {
        let AlbumGeometry {
            split,
            x,
            side,
            controls_top,
            full_side,
            opacity,
            departing,
            panel_alpha,
            panel_slide_x,
            queue_mix,
            ..
        } = *album;
        let base_opacity = ui.opacity();
        let dt = ui.input(|i| i.unstable_dt.clamp(0., 0.065));
        let mut scrub = None;

        // Transport & metadata column follows `album_handoff` opacity so it
        // cleanly yields while the cover moves across the stage.
        if opacity > 0.002 {
            let mut page = ui.new_child(UiBuilder::new().id_salt("album-page").max_rect(r));
            if departing {
                page.disable();
            }
            page.set_opacity(base_opacity * opacity);
            let ui = &mut page;
            // Keep the transport beneath the moving cover throughout the change
            // from a large cover to the two-column lyric layout.
            let (cx, width, y, unit) = if split {
                (x, side, controls_top, s)
            } else {
                let k = s * 1.13;
                (
                    r.left() + r.width() * 0.734,
                    full_side * 0.92,
                    r.center().y - 163. * k,
                    k,
                )
            };
            let left = cx - width * 0.5;
            let end = left + width;
            let title_w = width - 92. * unit;
            let (prev_meta, meta_mix) =
                self.reveal
                    .advance_meta(ui, &track.title, &track.artist, self.reduced, dt);
            if meta_mix < 1.0
                && let Some((old_title, old_artist)) = prev_meta
            {
                let out_alpha = smooth((1.0 - meta_mix * 2.1).clamp(0., 1.));
                if out_alpha > 0.01 {
                    let dy = if self.reduced { 0.0 } else { -4.0 * meta_mix };
                    let mut prev_ui =
                        ui.new_child(UiBuilder::new().id_salt("meta-prev").max_rect(r));
                    prev_ui.disable();
                    prev_ui.set_opacity(ui.opacity() * out_alpha);
                    title_at(
                        &prev_ui,
                        pos2(left, y + 38. * unit + dy),
                        &old_title,
                        23.5 * unit,
                        title_w,
                    );
                    label(
                        &prev_ui,
                        left,
                        y + 67. * unit + dy,
                        &old_artist,
                        20.5 * unit,
                        1,
                        pale(181),
                        title_w,
                    );
                }
            }
            let in_alpha = if meta_mix < 1.0 {
                smooth(((meta_mix - 0.18) / 0.82).clamp(0., 1.))
            } else {
                1.0
            };
            let in_dy = if self.reduced || meta_mix >= 1.0 {
                0.0
            } else {
                6.0 * (1.0 - ease_out_cubic(in_alpha))
            };
            let meta_op = ui.opacity();
            ui.set_opacity(meta_op * in_alpha);
            title_at(
                ui,
                pos2(left, y + 38. * unit + in_dy),
                &track.title,
                23.5 * unit,
                title_w,
            );
            label(
                ui,
                left,
                y + 67. * unit + in_dy,
                &track.artist,
                20.5 * unit,
                1,
                pale(181),
                title_w,
            );
            ui.set_opacity(meta_op);
            self.album_actions(ui, end - 17. * unit, y + 53. * unit, unit, track.favorite);
            scrub = self.album_progress(ui, center(cx, y + 108. * unit, width, 24. * unit), unit);
            self.album_transport(ui, pos2(cx, y + 184. * unit), unit);
            self.album_volume(ui, center(cx, y + 244. * unit, width, 28. * unit), unit);
            self.album_tools(ui, pos2(cx, y + 300. * unit), unit, 82. * unit);
        }

        // Right column (Lyrics ↔ Queue) glides independently from the right
        // without the transport midpoint blackout and cross-dissolves smoothly.
        if panel_alpha <= 0.005 {
            return;
        }
        // Header buttons are fixed-size even in a compact high-DPI window.
        let inset = (57. * s).max(60.);
        let right = rect(
            r.left() + r.width() * 0.505 + panel_slide_x,
            r.top() + inset,
            r.width() * 0.417,
            r.height() - inset - 34. * s,
        );
        let (lyrics_alpha, lyrics_dx, queue_alpha, queue_dx) =
            panel_crossfade(queue_mix, self.reduced);

        if lyrics_alpha > 0.005 && self.has_lyric_panel() {
            let lrect = right.translate(vec2(lyrics_dx, 0.));
            let mut lchild = ui.new_child(
                UiBuilder::new()
                    .id_salt("immersive-lyrics-panel")
                    .max_rect(lrect),
            );
            if departing || queue_mix > 0.25 || panel_alpha < 0.7 {
                lchild.disable();
            }
            lchild.set_opacity(base_opacity * panel_alpha * lyrics_alpha);
            if self.lines.is_empty() {
                if self.karaoke.has_departing() {
                    self.karaoke
                        .show_departing(&mut lchild, lrect, self.reduced);
                } else if self.deck.active()
                    && qq_words_prompt(&mut lchild, lrect, self.deck.words_loading())
                {
                    self.choose_qq_words();
                }
            } else {
                // While dragging, let the user see which lyric they will land on.
                // The decoder keeps playing uninterrupted until the drag ends.
                let position = scrub.unwrap_or_else(|| self.position());
                let timing = karaoke::LyricTiming::new(track.lyric_delay_ms, self.device_offset());
                self.karaoke.set_timing(timing);
                let sctx = karaoke::ShowContext {
                    scrubbing: scrub.is_some(),
                    energy: analysis.map_or(0., |a| a.energy),
                    beat: analysis.map_or(0., |a| a.beat),
                };
                if let Some(seconds) = self.karaoke.show_immersive(
                    &mut lchild,
                    lrect,
                    &self.lines,
                    timing.display(position),
                    self.engine.is_playing() && scrub.is_none(),
                    self.reduced,
                    sctx,
                ) {
                    self.seek(timing.audio(seconds));
                    ui.ctx().request_repaint();
                }
            }
        }

        if queue_alpha > 0.005 {
            let qrect = right.translate(vec2(queue_dx, 0.));
            let mut qchild = ui.new_child(
                UiBuilder::new()
                    .id_salt("immersive-queue-panel")
                    .max_rect(qrect),
            );
            if departing || queue_mix < 0.75 || panel_alpha < 0.7 {
                qchild.disable();
            }
            qchild.set_opacity(base_opacity * panel_alpha * queue_alpha);
            self.queue_view(&mut qchild, qrect);
        }
    }

    fn button_face(&self, ui: &Ui, r: Rect, radius: f32, resp: &Response, base: u8) {
        let alpha = base
            + if resp.is_pointer_button_down_on() {
                41
            } else if resp.hovered() || resp.has_focus() {
                23
            } else {
                0
            };
        if self.glass && base > 0 {
            crate::glass::plane(
                ui,
                r,
                radius,
                pale(alpha),
                if self.reduced { 0. } else { 0.23 },
            );
        } else if alpha > 0 {
            ui.painter().rect_filled(r, radius, pale(alpha));
        }
        if resp.has_focus() {
            focus_ring(ui, r, radius);
        }
    }

    fn album_actions(&mut self, ui: &mut Ui, x: f32, y: f32, s: f32, favorite: bool) {
        let (heart, color, tip) = if favorite {
            (S::FavoritesFill, HEART, "取消喜欢")
        } else {
            (S::Favorites, pale(237), "喜欢")
        };
        let side = 34. * s;
        let disc = center(x, y, side, side);
        let like = disc.translate(vec2(-44. * s, 0.));
        let save = hit(ui, like.expand(3. * s), "album-like");
        self.button_face(ui, like, side * 0.5, &save, 28);
        let size = if save.is_pointer_button_down_on() {
            19.
        } else {
            21.5
        };
        draw(ui, like.center().x, y, size * s, heart, color);
        if save.on_hover_text(tip).clicked() {
            self.heart();
        }
        let more = hit(ui, disc.expand(3. * s), "album-more");
        self.button_face(ui, disc, side * 0.5, &more, 28);
        let k = if more.is_pointer_button_down_on() {
            s * 0.89
        } else {
            s
        };
        for i in -1..=1 {
            ui.painter()
                .circle_filled(pos2(x + i as f32 * 6.2 * k, y), 1.8 * k, WHITE);
        }
        if more
            .on_hover_text(if self.deck.active() {
                "播放音质与歌词"
            } else {
                "更多操作"
            })
            .clicked()
        {
            self.more();
        }
    }

    fn album_progress(&mut self, ui: &mut Ui, bar: Rect, s: f32) -> Option<f32> {
        let duration = self.duration().max(0.);
        let mut position = self.position().clamp(0., duration);
        let value = (duration > 0.).then(|| position / duration);
        let scrub = player_rail(ui, bar, "album-progress", value, s, self.reduced);
        if let Some(t) = scrub.update {
            position = duration * t;
            // Show the pending time continuously, restart the decoder only
            // on release. Clicking without dragging also commits immediately.
            if scrub.dragging {
                self.karaoke.smooth_scrub();
            } else {
                self.karaoke.smooth_seek();
                self.seek(position);
                ui.ctx().request_repaint();
            }
        }
        let y = bar.center().y + 21. * s;
        let size = (13. * s).max(11.);
        let color = pale((166. + 82. * scrub.emphasis) as u8);
        // Reserve the middle of the time row for the actual stream tier,
        // keeping the artist aligned with the title at all widths.
        let badge = if self.deck.active() {
            let tier = self.deck.badge();
            let font = (11.8 * s).max(10.5);
            let width = (tier.chars().count() as f32 + 2.8) * font;
            let b = center(bar.center().x, y, width, 18. * s);
            let mut area = b;
            area.max.y = area.max.y.max(area.min.y + 18.);
            let response = hit(ui, area, "immersive-quality").on_hover_text("切换播放音质");
            ui.painter().rect_filled(
                b,
                5. * s,
                pale(if response.hovered() || response.has_focus() {
                    53
                } else {
                    24
                }),
            );
            if response.has_focus() {
                focus_ring(ui, b, 5. * s);
            }
            draw(ui, b.left() + font, y, 1.30 * font, S::SoundWave, pale(211));
            label(
                ui,
                b.left() + 1.85 * font,
                y,
                tier,
                font,
                1,
                pale(211),
                width - 2.1 * font,
            );
            if response.clicked() {
                self.deck.options = true;
            }
            width + 12. * s
        } else {
            0.
        };
        let time_width = (bar.width() - badge) * 0.5;
        label(
            ui,
            bar.left(),
            y,
            clock_text(position),
            size,
            1,
            color,
            time_width,
        );
        txt(
            ui,
            pos2(bar.right(), y),
            Align2::RIGHT_CENTER,
            format!("−{}", clock_text(duration - position)),
            size,
            1,
            color,
            time_width,
        );
        scrub.update.map(|_| position)
    }

    fn album_volume(&mut self, ui: &mut Ui, r: Rect, s: f32) {
        let y = r.center().y;
        let gap = (31. * s).max(27.);
        let bar = r.shrink2(vec2(gap, 0.));
        let level = player_rail(ui, bar, "vol", Some(self.volume), s, self.reduced);
        if let Some(v) = level.update {
            self.set_volume(v);
        }
        let color = pale((178. + 60. * level.emphasis) as u8);
        let low = if self.volume == 0. {
            S::VolumeOff
        } else {
            S::VolumeLow
        };
        for (mute, x, size, glyph, tip) in [
            (true, r.left() + gap * 0.36, 18., low, "静音 / 恢复"),
            (
                false,
                r.right() - gap * 0.36,
                21.,
                S::VolumeHigh,
                "最大音量",
            ),
        ] {
            let target = Rect::from_center_size(pos2(x, y), Vec2::splat(gap));
            let response = hit(ui, target, tip);
            self.button_face(ui, target, gap * 0.5, &response, 0);
            draw(ui, x, y, size * s, glyph, color);
            if response.on_hover_text(tip).clicked() {
                if mute {
                    self.mute();
                } else {
                    self.set_volume(1.);
                }
            }
        }
    }

    fn album_transport(&mut self, ui: &mut Ui, c: Pos2, s: f32) {
        let playing = self.engine.is_playing();
        let resp = transport_hit(
            ui,
            c,
            66. * s,
            "album-play",
            if playing { "暂停" } else { "播放" },
        );
        let weight = if resp.is_pointer_button_down_on() {
            0.90
        } else {
            1.
        };
        let pause = if self.reduced {
            f32::from(playing)
        } else {
            ui.ctx()
                .animate_bool_with_time_and_easing(resp.id.with("pause"), playing, 0.15, smooth)
        };
        if pause < 1. {
            let k = s * weight * (1. - 0.26 * pause);
            triangle(
                ui,
                c + vec2(2. * k, 0.),
                vec2(37., 43.) * k,
                pale((255. * (1. - pause)) as u8),
            );
        }
        if pause > 0. {
            let k = s * weight * (0.74 + 0.26 * pause);
            for direction in [-1., 1.] {
                ui.painter().rect_filled(
                    center(c.x + direction * 10.1 * k, c.y, 11.6 * k, 39. * k),
                    3.4 * k,
                    pale((255. * pause) as u8),
                );
            }
        }
        if resp.clicked() {
            self.toggle();
        }
        for (prev, sign, tip) in [(true, -1., "上一首"), (false, 1., "下一首")] {
            let pos = c + vec2(sign * 99. * s, 0.);
            let resp = transport_hit(ui, pos, 58. * s, tip, tip);
            let k = s * if resp.is_pointer_button_down_on() {
                0.89
            } else {
                1.
            };
            for side in [-1., 1.] {
                triangle(
                    ui,
                    pos + vec2(side * 9.3 * k, 0.),
                    vec2(sign * 22.2, 27.) * k,
                    WHITE,
                );
            }
            if resp.clicked() {
                self.step(prev, false);
            }
        }
    }

    fn tool_hit(&self, ui: &mut Ui, c: Pos2, s: f32, active: bool, tip: &str) -> bool {
        let button = Rect::from_center_size(c, Vec2::splat((40. * s).max(32.)));
        let resp = hit(ui, button, tip);
        self.button_face(ui, button, 11. * s, &resp, if active { 47 } else { 0 });
        resp.on_hover_text(tip).clicked()
    }

    fn album_tools(&mut self, ui: &mut Ui, c: Pos2, s: f32, gap: f32) {
        let lyrics =
            self.mode == 0 && self.lyric_open && !self.queue_open && self.has_lyric_panel();
        let lyric_c = c - vec2(gap, 0.);
        let active = self.tool_hit(ui, lyric_c, s, lyrics, "歌词");
        let bubble = center(lyric_c.x, lyric_c.y - 1.3 * s, 22. * s, 17.5 * s);
        let tint = if lyrics { WHITE } else { pale(215) };
        let stroke = Stroke::new(1.8 * s, tint);
        ui.painter()
            .rect_stroke(bubble, 5. * s, stroke, StrokeKind::Middle);
        let tail = bubble.left_bottom() + vec2(6.3 * s, 0.);
        ui.painter().add(Shape::convex_polygon(
            vec![
                tail - vec2(0., 0.7 * s),
                tail + vec2(6. * s, -0.7 * s),
                tail + vec2(0., 4.7 * s),
            ],
            tint,
            Stroke::NONE,
        ));
        draw(
            ui,
            lyric_c.x,
            bubble.center().y,
            15. * s,
            S::QuotationMarks,
            tint,
        );
        if active {
            if !self.has_lyric_panel() {
                if let Some(i) = self.current {
                    self.find_lyrics(i)
                } else {
                    self.say("这首歌暂无歌词");
                }
            } else {
                self.lyric_open = !lyrics;
                self.queue_open = false;
                if self.mode != 0 {
                    self.mode = 0;
                    self.dirty = true;
                }
            }
        }
        let mode = self.cycle_mode as usize;
        let name = super::player::CYCLE_NAMES[mode];
        if self.tool_hit(ui, c, s, mode != 0, name) {
            self.advance_cycle();
        }
        cycle_icon(ui, c, s, mode, if mode == 0 { pale(215) } else { WHITE });
        let queue_c = c + vec2(gap, 0.);
        if self.tool_hit(ui, queue_c, s, self.queue_open, "播放队列") {
            self.queue_open = !self.queue_open;
        }
        draw(
            ui,
            queue_c.x,
            queue_c.y,
            29. * s,
            S::UnorderedList,
            if self.queue_open { WHITE } else { pale(215) },
        );
    }

    /// Leave the central image clear in every visualization.
    fn scene_player(&mut self, ui: &mut Ui, r: Rect, s: f32, track: &Track) {
        let bottom = r.bottom();
        let margin = 43. * s;
        let y = bottom - 76. * s;
        if !self.glass || !self.fx.supports_lenses() {
            ui.painter().rect_filled(
                scene_bar(r, s),
                31. * s,
                Color32::from_rgba_unmultiplied(17, 18, 24, 215),
            );
        }
        let art = scene_cover(r, s);
        let x = art.right() + 16. * s;
        let meta_w = r.width() * 0.292 - (x - r.left());
        title_at(
            ui,
            pos2(x, y - 13. * s),
            &track.title,
            (21. * s).max(15.),
            meta_w,
        );
        label(
            ui,
            x,
            y + 14. * s,
            &track.artist,
            (16. * s).max(12.),
            1,
            pale(175),
            meta_w,
        );
        let cx = r.center().x;
        self.album_transport(ui, pos2(cx, bottom - 98. * s), 0.87 * s);
        // Reserve the time row (including the quality button's hit area)
        // inside the glass even at the minimum window size.
        let rail_y = bottom - 53. * s;
        let _ = self.album_progress(ui, center(cx, rail_y, r.width() * 0.329, 24. * s), s);
        let end = r.right() - margin;
        let width = 262. * s;
        self.album_volume(ui, center(end - width * 0.5, rail_y, width, 29. * s), s);
        self.album_actions(ui, end - 17. * s, bottom - 100. * s, s, track.favorite);
        self.album_tools(
            ui,
            pos2(end - width + 76. * s, bottom - 100. * s),
            s,
            55. * s,
        );
        let dt = ui.input(|i| i.unstable_dt.clamp(0., 0.065));
        let sq = self
            .reveal
            .advance_scene_queue(ui, self.queue_open, self.reduced, dt);
        if sq > 0.005 {
            let sq_alpha = smooth(sq);
            let sq_dx = if self.reduced {
                0.0
            } else {
                16.0 * (1.0 - ease_out_cubic(sq))
            };
            let panel_w = (r.width() * 0.365).clamp(320., 485.);
            let inset = (65. * s).max(60.);
            let panel = rect(
                r.right() - margin - panel_w + sq_dx,
                r.top() + inset,
                panel_w,
                r.height() - inset - 151. * s,
            );
            let mut qchild = ui.new_child(
                UiBuilder::new()
                    .id_salt("scene-queue-drawer")
                    .max_rect(panel),
            );
            if sq < 0.75 {
                qchild.disable();
            }
            qchild.set_opacity(ui.opacity() * sq_alpha);
            if self.glass {
                crate::glass::plane(
                    &qchild,
                    panel,
                    19.,
                    Color32::from_rgba_unmultiplied(20, 24, 34, 224),
                    if self.reduced { 0. } else { 0.42 },
                );
            } else {
                qchild.painter().rect_filled(
                    panel,
                    19.,
                    Color32::from_rgba_unmultiplied(22, 23, 32, (235. * sq_alpha) as u8),
                );
            }
            self.queue_view(&mut qchild, panel.shrink(11.));
        }
    }
}

fn smooth(v: f32) -> f32 {
    v * v * (3. - 2. * v)
}

fn header_surface(ui: &Ui, resp: &Response, glass: bool, selected: bool) {
    let alpha = if resp.is_pointer_button_down_on() || selected {
        39
    } else if resp.hovered() || resp.has_focus() {
        22
    } else {
        0
    };
    if !glass || alpha > 0 {
        ui.painter()
            .rect_filled(resp.rect, 19., pale(alpha + if glass { 0 } else { 24 }));
    }
    if resp.has_focus() {
        focus_ring(ui, resp.rect, 19.);
    }
}

fn header_icon(ui: &mut Ui, c: Pos2, size: f32, glyph: S, glass: bool, tip: &str) -> bool {
    // Keep the entire lens interactive, including its outer edge.
    let response = hit(ui, Rect::from_center_size(c, Vec2::splat(38.)), tip);
    header_surface(ui, &response, glass, false);
    let scale = if response.is_pointer_button_down_on() {
        0.92
    } else {
        1.
    };
    draw(ui, c.x, c.y, size * scale, glyph, pale(232));
    response.on_hover_text(tip).clicked()
}

struct Rail {
    update: Option<f32>,
    dragging: bool,
    emphasis: f32,
}

// Progress and volume have the same silhouette. Only the thickness changes
// during a scrub, so neither endpoint moves under the pointer.
fn player_rail(
    ui: &mut Ui,
    area: Rect,
    key: &str,
    value: Option<f32>,
    s: f32,
    reduced: bool,
) -> Rail {
    let enabled = value.is_some();
    let resp = if enabled {
        ui.interact(area, ui.make_persistent_id(key), Sense::click_and_drag())
            .on_hover_cursor(CursorIcon::PointingHand)
    } else {
        ui.interact(area, ui.make_persistent_id(key), Sense::hover())
    };
    let dragging = enabled && resp.dragged() && !resp.drag_stopped();
    let update = value.and_then(|v| rail_input(ui, &resp, v, key == "vol"));
    let active = enabled && (resp.hovered() || dragging || resp.has_focus());
    let emphasis = if reduced {
        f32::from(active)
    } else {
        ui.ctx()
            .animate_bool_with_time_and_easing(resp.id.with("emphasis"), active, 0.16, smooth)
    };
    let h = (4.8 + 4.6 * emphasis) * s;
    let track = Rect::from_center_size(area.center(), vec2(area.width(), h));
    ui.painter()
        .rect_filled(track, h * 0.5, pale((53. + 14. * emphasis) as u8));
    let t = update.or(value).unwrap_or_default().clamp(0., 1.);
    if t > 0. {
        let fill = Rect::from_min_size(track.min, vec2(t * track.width(), h));
        let color = pale((183. + 72. * emphasis) as u8);
        if fill.width() < h {
            // Clip the left cap at song start rather than painting a tall
            // sliver outside the rounded background.
            ui.painter_at(fill).rect_filled(track, h * 0.5, color);
        } else {
            ui.painter().rect_filled(fill, h * 0.5, color);
        }
    }
    if resp.has_focus() {
        focus_ring(ui, track, h * 0.5);
    }
    Rail {
        update,
        dragging,
        emphasis,
    }
}

fn transport_hit(ui: &mut Ui, c: Pos2, side: f32, key: &str, tip: &str) -> Response {
    let resp = hit(ui, Rect::from_center_size(c, Vec2::splat(side)), key);
    if resp.hovered() || resp.has_focus() {
        ui.painter().circle_filled(
            c,
            side * 0.5,
            pale(if resp.is_pointer_button_down_on() {
                39
            } else {
                18
            }),
        );
    }
    if resp.has_focus() {
        focus_ring_circle(ui, c, side * 0.5);
    }
    resp.on_hover_text(tip)
}

// A horizontal repeat loop leaves room for the single-track indicator.
pub(super) fn cycle_icon(ui: &Ui, c: Pos2, s: f32, mode: usize, tint: Color32) {
    if mode == 3 {
        draw(ui, c.x, c.y, 29. * s, S::OrderedList, tint);
        return;
    }
    let stroke = Stroke::new(2.1 * s, tint);
    for sign in [-1., 1.] {
        let p = |x: f32, y: f32| c + vec2(x * if mode == 2 { 1. } else { sign }, y * sign) * s;
        let path = if mode == 2 {
            vec![
                p(-10.5, 6.8),
                p(-7., 6.8),
                p(-5.1, 6.),
                p(4.9, -5.9),
                p(7., -6.8),
                p(10., -6.8),
            ]
        } else {
            vec![
                p(-10.4, 3.),
                p(-10.4, -2.),
                p(-10., -4.),
                p(-8.9, -5.6),
                p(-7., -6.6),
                p(-5., -6.8),
                p(8., -6.8),
            ]
        };
        ui.painter().add(Shape::line(path, stroke));
        let x = if mode == 2 { 10. } else { 8. };
        ui.painter().add(Shape::line(
            vec![p(x - 3.25, -10.1), p(x, -6.8), p(x - 3.25, -3.5)],
            stroke,
        ));
    }
    if mode == 1 {
        txt(ui, c, Align2::CENTER_CENTER, "1", 9.8 * s, 2, tint, 10. * s);
    }
}

// Rounded transport triangles, mirrored by the sign of their width.
fn triangle(ui: &Ui, c: Pos2, size: Vec2, color: Color32) {
    let h = size * 0.5;
    let corners = [c - h, c + vec2(h.x, 0.), c + vec2(-h.x, h.y)];
    let mut points = Vec::with_capacity(21);
    for i in 0..3 {
        let v = corners[i];
        let a = v.lerp(corners[(i + 2) % 3], 0.16);
        let b = v.lerp(corners[(i + 1) % 3], 0.16);
        for step in 0..=6 {
            let t = step as f32 / 6.;
            points.push(a.lerp(v, t).lerp(v.lerp(b, t), t));
        }
    }
    if size.x < 0. {
        points.reverse();
    }
    ui.painter()
        .add(Shape::convex_polygon(points, color, Stroke::NONE));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn album_columns_stay_together_but_controls_keep_their_full_viewport() {
        for (w, h) in [
            (884., 600.),
            (1194., 834.),
            (1920., 1080.),
            (1580., 600.),
            (3440., 1440.),
        ] {
            let view = rect(13., 20., w, h);
            let stage = album_stage(view);
            assert_eq!(stage.center(), view.center());
            assert_eq!(stage.height(), h);
            assert!(stage.width() <= h * 1.88 + 0.01);
            assert!(view.contains_rect(stage));
            if w / h < 1.88 {
                assert_eq!(stage, view);
            }
        }
    }

    #[test]
    fn split_handoff_clears_the_title_and_keeps_tools_inside_the_window() {
        assert_eq!(album_handoff(0.), (0., 1.));
        assert_eq!(album_handoff(1.), (1., 1.));
        assert_eq!(album_handoff(0.5).1, 0.);
        for (w, h) in [(884., 600.), (1230., 790.), (1920., 1024.), (3440., 1440.)] {
            let s = player_scale(vec2(w, h));
            let w = album_stage(rect(0., 0., w, h)).width();
            let small = (w * 0.345).min(h - 404. * s).min(622.);
            let large = (w * 0.389).min(h * 0.72).min(760.);
            let end = h * 0.5 + small * 0.5 - 143. * s;
            let start = (h + large) * 0.5;
            for frame in 50..=100 {
                let (travel, opacity) = album_handoff(frame as f32 / 100.);
                let bottom = egui::lerp(start..=end, travel);
                let top = bottom.min(end + 12. * s);
                assert!(bottom < top + 24. * s);
                assert!(top + 300. * s + (20. * s).max(16.) < h);
                assert!((0.0..=1.).contains(&opacity));
            }
        }
    }

    #[test]
    fn rail_previews_during_drag_and_commits_the_clamped_release_once() {
        let ctx = Context::default();
        let area = rect(30., 30., 200., 26.);
        let sample = |value, events| {
            let mut rail = None;
            let _ = ctx.run(
                RawInput {
                    screen_rect: Some(rect(0., 0., 320., 120.)),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    CentralPanel::default().frame(Frame::NONE).show(ctx, |ui| {
                        rail = Some(player_rail(ui, area, "test", value, 1., true));
                    });
                },
            );
            rail.unwrap()
        };
        let press = |pos, pressed| Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        };
        let start = area.center();
        let end = area.right_center() + vec2(16., 0.);
        let value = Some(0.1);
        sample(value, vec![]);
        sample(value, vec![Event::PointerMoved(start), press(start, true)]);
        let drag = sample(value, vec![Event::PointerMoved(end)]);
        assert!(drag.dragging && drag.emphasis == 1.);
        assert_eq!(drag.update, Some(1.));
        let release = sample(value, vec![press(end, false)]);
        assert_eq!(release.update, Some(1.));
        assert!(!release.dragging);
        assert_eq!(sample(value, vec![]).update, None);
        let click = || {
            vec![
                Event::PointerMoved(start),
                press(start, true),
                press(start, false),
            ]
        };
        assert_eq!(sample(value, click()).update, Some(0.5));
        assert_eq!(sample(None, click()).update, None);
    }

    #[test]
    fn qq_empty_lyrics_fit_the_column_and_only_the_button_chooses_words() {
        let ctx = Context::default();
        crate::design::setup(&ctx);
        for (w, h) in [(884., 600.), (1920., 1080.)] {
            let screen = rect(0., 0., w, h);
            let column = rect(w * 0.505, 60., w * 0.417, h - 110.);
            let render = |events| {
                let mut chosen = false;
                let output = ctx.run(
                    RawInput {
                        screen_rect: Some(screen),
                        events,
                        ..Default::default()
                    },
                    |ctx| {
                        CentralPanel::default().frame(Frame::NONE).show(ctx, |ui| {
                            chosen |= qq_words_prompt(ui, column, false);
                        });
                    },
                );
                (chosen, output.shapes)
            };
            let (chosen, shapes) = render(vec![]);
            assert!(!chosen);
            let label_center = |name| {
                shapes
                    .iter()
                    .find_map(|shape| match &shape.shape {
                        Shape::Text(text) if text.galley.text() == name => {
                            assert!(!text.galley.elided);
                            let ink = text.visual_bounding_rect();
                            assert!(column.contains_rect(ink));
                            Some(ink.center())
                        }
                        _ => None,
                    })
                    .unwrap()
            };
            let source = label_center("QQ 音乐");
            let message = label_center("暂无同步歌词");
            let button = label_center("选择歌词");
            assert!(source.y < message.y && message.y < button.y);
            let click = |pos| {
                let press = |pressed| Event::PointerButton {
                    pos,
                    button: PointerButton::Primary,
                    pressed,
                    modifiers: Modifiers::NONE,
                };
                render(vec![Event::PointerMoved(pos), press(true), press(false)]).0
            };
            assert!(!click(message));
            assert!(click(button));
        }
    }

    #[test]
    fn reveal_easing_is_nonlinear_monotonic_and_hits_both_ends() {
        assert_eq!(standard(0.), 0.);
        assert_eq!(standard(1.), 1.);
        let mut last = 0.;
        for i in 1..=1000 {
            let x = i as f32 / 1000.;
            let y = standard(x);
            assert!(y >= last);
            assert!((0. ..=1.).contains(&y));
            last = y;
        }
        // Eased travel: slow take-off, quicker middle, soft landing.
        assert!(standard(0.25) < 0.25);
        assert!(standard(0.5) > 0.5);
        assert!(standard(0.75) > 0.9);
        // The middle of the trip covers more ground than either end.
        let first = standard(0.1) - standard(0.);
        let middle = standard(0.55) - standard(0.45);
        let end = standard(1.) - standard(0.9);
        assert!(first < middle && middle > end && end > 0.);
    }

    #[test]
    fn reveal_glides_the_clicked_cover_and_lands_without_overshoot() {
        let mut fx = Reveal::default();
        let big = rect(830., 80., 145., 145.);
        let dock = rect(25., 700., 54., 54.);
        assert_eq!(fx.advance(false, false, 1.), 0.);
        assert!(!fx.lift(false, dock, 9.));
        assert!(!fx.lifting() && fx.source.is_none());
        // The desktop offers its covers on the last frame before the click.
        fx.from_banner = true;
        assert!(!fx.lift(true, big, 12.));
        let mut last = 0.;
        let mut frames = 0;
        loop {
            let v = fx.advance(true, false, 1. / 60.);
            frames += 1;
            assert!(v >= last && v <= 1.);
            last = v;
            if !fx.lifting() {
                break;
            }
            assert_eq!(fx.source, Some((big, 12.)));
            assert_eq!(fx.lifted_banner, Some(true));
            assert!(frames < 40);
        }
        assert_eq!(last, 1.);
        // The 0.34 s entrance budget lands within 20-22 frames at 60 Hz.
        assert!((20..=22).contains(&frames), "frames = {frames}");
        assert_eq!(fx.source, Some((big, 12.)));
        assert_eq!(fx.lifted_banner, None);
        // The exit returns along the same origin and lands within 15-17 frames.
        let mut last = 1.;
        let mut frames = 0;
        loop {
            let v = fx.advance(false, false, 1. / 60.);
            frames += 1;
            assert!(v <= last && v >= 0.);
            last = v;
            if !fx.lifting() {
                break;
            }
            assert_eq!(fx.source, Some((big, 12.)));
            assert_eq!(fx.lifted_banner, Some(true));
            assert!(frames < 40);
        }
        assert_eq!(last, 0.);
        assert_eq!(fx.source, None);
        assert_eq!(fx.lifted_banner, None);
        assert!((15..=17).contains(&frames), "frames = {frames}");
    }

    #[test]
    fn reveal_reverses_mid_flight_and_resumes_from_the_current_value() {
        let mut fx = Reveal::default();
        let big = rect(830., 80., 145., 145.);
        fx.from_banner = true;
        assert_eq!(fx.advance(false, false, 1.), 0.);
        assert!(!fx.lift(true, big, 12.));
        let opened = fx.advance(true, false, 1. / 60.);
        assert!(opened > 0.);
        // A few frames into the entrance, so the reversed leg has room to play.
        let mut mid = opened;
        for _ in 0..10 {
            mid = fx.advance(true, false, 1. / 60.);
        }
        assert!(mid > opened);
        // Reversing on the same frame picks up from the value on screen.
        fx.from_banner = false;
        assert_eq!(fx.advance(false, false, 0.), mid);
        let back = fx.advance(false, false, 0.05);
        assert!(back < mid);
        assert_eq!(fx.source, Some((big, 12.)));
        assert_eq!(fx.lifted_banner, Some(true));
        // Opening again mid-exit keeps the original sleeve and speeds up.
        let reopened = fx.advance(true, false, 0.05);
        assert!(reopened > back);
        assert_eq!(fx.source, Some((big, 12.)));
        let mut last = reopened;
        let mut frames = 0;
        loop {
            let v = fx.advance(true, false, 1. / 60.);
            assert!(v >= last && v <= 1.);
            last = v;
            if !fx.lifting() {
                break;
            }
            frames += 1;
            assert!(frames < 40);
        }
        assert_eq!(last, 1.);
        assert_eq!(fx.source, Some((big, 12.)));
        assert_eq!(fx.lifted_banner, None);
    }

    #[test]
    fn reveal_swaps_pages_instantly_for_reduced_motion() {
        let mut fx = Reveal::default();
        assert_eq!(fx.advance(true, true, 0.016), 1.);
        assert!(!fx.lifting() && fx.source.is_none());
        assert_eq!(fx.advance(false, true, 0.016), 0.);
        assert!(!fx.lifting() && fx.source.is_none());
        // Turning reduced motion on mid-flight lands at once and drops the lift.
        let big = rect(1., 2., 30., 30.);
        fx.from_banner = true;
        fx.advance(false, false, 1.);
        fx.lift(true, big, 12.);
        assert!(fx.advance(true, false, 0.02) > 0.);
        assert_eq!(fx.advance(true, true, 0.), 1.);
        assert!(!fx.lifting() && fx.source.is_none());
        // A long frame after backgrounding only advances by the clamp.
        let mut fx = Reveal::default();
        fx.advance(false, false, 1.);
        fx.from_banner = true;
        fx.lift(true, big, 12.);
        assert_eq!(fx.advance(true, false, 0.), 0.);
        let stepped = fx.advance(true, false, 5.);
        let expected = standard((1. / 30.) / OPEN_SECONDS);
        assert!((stepped - expected).abs() < 1e-6);
        assert!(stepped < 1.);
    }

    #[test]
    fn reveal_starts_from_the_sleeve_offered_on_the_previous_frame() {
        let big = rect(830., 80., 145., 145.);
        let dock = rect(25., 700., 54., 54.);
        // A banner click falls back to the dock when no banner was offered.
        let mut fx = Reveal::default();
        fx.advance(false, false, 1.);
        assert!(!fx.lift(false, dock, 9.));
        fx.from_banner = true;
        assert!(fx.advance(true, false, 0.02) > 0.);
        assert_eq!(fx.source, Some((dock, 9.)));
        assert_eq!(fx.lifted_banner, Some(false));
        // A dock click ignores a freshly offered banner.
        let mut fx = Reveal::default();
        fx.advance(false, false, 1.);
        assert!(!fx.lift(true, big, 12.));
        assert!(!fx.lift(false, dock, 9.));
        fx.from_banner = false;
        assert!(fx.advance(true, false, 0.02) > 0.);
        assert_eq!(fx.source, Some((dock, 9.)));
        assert_eq!(fx.lifted_banner, Some(false));
        // Offers go stale once a frame has passed, so an unrelated entrance
        // never drags an old layout across the screen.
        let mut fx = Reveal::default();
        fx.advance(false, false, 1.);
        fx.from_banner = true;
        assert!(!fx.lift(true, big, 12.));
        fx.advance(false, false, 0.);
        assert!(fx.advance(true, false, 0.02) > 0.);
        assert_eq!(fx.source, None);
        // Same-frame offers still work for callers that keep painting the desktop.
        let mut fx = Reveal::default();
        fx.advance(false, false, 1.);
        fx.from_banner = true;
        assert!(fx.advance(true, false, 0.01) > 0.);
        assert!(fx.lift(true, big, 12.));
        assert!(!fx.lift(false, dock, 9.));
        assert_eq!(fx.source, Some((big, 12.)));
        let mut fx = Reveal::default();
        fx.advance(false, false, 1.);
        assert!(fx.advance(true, false, 0.01) > 0.);
        assert!(!fx.lift(true, big, 12.));
        assert!(fx.lift(false, dock, 9.));
        assert_eq!(fx.source, Some((dock, 9.)));
        assert_eq!(Reveal::default().advance(true, false, 0.), 1.);
    }

    #[test]
    fn scene_and_page_dissolves_preserve_total_coverage() {
        for i in 0..=100 {
            for j in 0..=100 {
                let reveal = i as f32 / 100.;
                let mix = j as f32 / 100.;
                let (behind, front) = scene_weights(reveal, mix);
                assert!((0.0..=1.).contains(&behind));
                assert!((0.0..=1.).contains(&front));
                assert!((front + behind * (1. - front) - reveal).abs() < 1e-6);
                assert!((behind * (1. - front) - reveal * (1. - mix)).abs() < 1e-6);
            }
        }
    }

    #[test]
    fn album_and_dock_share_one_square_inside_the_viewport() {
        for (w, h) in [(884., 600.), (1230., 790.), (1920., 1080.)] {
            let view = rect(10., 30., w, h);
            let s = player_scale(view.size());
            let small = scene_cover(view, s);
            let bar = scene_bar(view, s);
            assert!(bar.contains_rect(small));
            assert!(toast_y(view, 1) + 20. < bar.top());
            for side in [
                (w * 0.389).min(h * 0.72).min(760.),
                (w * 0.345).min(h - 404. * s).min(622.),
            ] {
                let large = center(view.left() + w * 0.266, view.center().y, side, side);
                for i in 0..=100 {
                    let amount = smooth(i as f32 / 100.);
                    let cover = moving_cover(small, large, amount);
                    assert!(view.contains_rect(cover));
                    assert!((cover.width() - cover.height()).abs() < 0.001);
                }
                for (a, destination) in [(0., small), (1., large)] {
                    let cover = moving_cover(small, large, a);
                    assert!(cover.min.distance(destination.min) < 0.001);
                    assert!(cover.max.distance(destination.max) < 0.001);
                }
            }
        }
    }

    #[test]
    fn scene_ui_and_right_panel_curves_hit_endpoints_and_avoid_empty_midpoint() {
        assert_eq!(scene_ui_weights(0.0), (0.0, 1.0));
        assert_eq!(scene_ui_weights(1.0), (1.0, 0.0));
        let (mid_a, mid_s) = scene_ui_weights(0.5);
        assert!(
            mid_a > 0.0 && mid_s > 0.0,
            "midpoint should cross-dissolve, not blank out"
        );

        assert_eq!(right_panel_reveal(0.0, false), (0.0, 22.0));
        assert_eq!(right_panel_reveal(1.0, false), (1.0, 0.0));
        assert_eq!(right_panel_reveal(0.5, true).1, 0.0);

        let (la0, ldx0, qa0, qdx0) = panel_crossfade(0.0, false);
        assert_eq!((la0, ldx0, qa0), (1.0, 0.0, 0.0));
        assert!((qdx0 - 16.0).abs() < 1e-5);
        let (la1, ldx1, qa1, qdx1) = panel_crossfade(1.0, false);
        assert_eq!((la1, qa1, qdx1), (0.0, 1.0, 0.0));
        assert!((ldx1 + 14.0).abs() < 1e-5);
        let (lam, _, qam, _) = panel_crossfade(0.5, false);
        assert!(lam > 0.0 && qam > 0.0);
        let (_, rldx, _, rqdx) = panel_crossfade(0.5, true);
        assert_eq!((rldx, rqdx), (0.0, 0.0));
    }

    #[test]
    fn reveal_queue_metadata_and_beat_reverse_smoothly_and_respect_reduced() {
        let ctx = Context::default();
        let mut fx = Reveal::default();
        let mut sample_queue = |open: bool, reduced: bool, dt: f32| {
            let mut val = 0.0;
            let _ = ctx.run(RawInput::default(), |ctx| {
                CentralPanel::default().frame(Frame::NONE).show(ctx, |ui| {
                    val = fx.advance_queue(ui, open, reduced, dt);
                });
            });
            val
        };
        assert_eq!(sample_queue(false, false, 0.016), 0.0);
        let mid = sample_queue(true, false, 0.03);
        let more = sample_queue(true, false, 0.03);
        assert!(mid > 0.0 && more > mid && more < 1.0);
        // Reverse mid-flight: must decrease smoothly from `more` without jumping to 1.
        let back = sample_queue(false, false, 0.03);
        assert!(back < more && back > 0.0);

        // Metadata crossfade settles and drops previous title cleanly.
        let mut sample_meta = |title: &str, artist: &str, reduced: bool, dt: f32| {
            let mut out = (None, 0.0);
            let _ = ctx.run(RawInput::default(), |ctx| {
                CentralPanel::default().frame(Frame::NONE).show(ctx, |ui| {
                    out = fx.advance_meta(ui, title, artist, reduced, dt);
                });
            });
            out
        };
        let (prev, mix) = sample_meta("Song A", "Artist A", false, 0.016);
        assert!(prev.is_none() && mix == 1.0);
        let (prev, mix) = sample_meta("Song B", "Artist B", false, 0.03);
        assert_eq!(prev, Some(("Song A".to_owned(), "Artist A".to_owned())));
        assert!(mix > 0.0 && mix < 1.0);
        for _ in 0..12 {
            sample_meta("Song B", "Artist B", false, 0.03);
        }
        let (prev, mix) = sample_meta("Song B", "Artist B", false, 0.03);
        assert!(prev.is_none() && mix == 1.0);
    }

    #[test]
    fn album_breath_is_slow_rate_limited_and_respects_reduced() {
        let ctx = Context::default();
        let mut fx = Reveal::default();
        let active = audio::Analysis {
            beat: 0.9,
            energy: 0.8,
            ..Default::default()
        };
        let mut sample =
            |analysis: Option<&audio::Analysis>, playing: bool, reduced: bool, dt: f32| {
                let mut out = 0.0;
                let _ = ctx.run(RawInput::default(), |ctx| {
                    CentralPanel::default().frame(Frame::NONE).show(ctx, |ui| {
                        out = fx.advance_breath(ui, analysis, playing, reduced, dt);
                    });
                });
                out
            };
        let dt = 1.0 / 120.0;
        let limit = ALBUM_BREATH_SLEW * dt + 0.0001;
        let mut last = 0.0;
        for _ in 0..60 {
            let now = sample(Some(&active), true, false, dt);
            assert!(now >= last, "breath must not retreat");
            assert!(now - last <= limit, "breath must stay rate-limited");
            last = now;
        }
        assert!(
            last > 0.02 && last < 0.45,
            "breath should grow slowly: {last}"
        );
        let paused = sample(None, false, false, dt);
        assert!(paused < last && last - paused <= limit);
        assert_eq!(sample(Some(&active), true, true, dt), 0.0);
    }
}
