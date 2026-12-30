//! Landscape now playing. Lyrics, artwork, and controls share the album backdrop.
use super::*;

use crate::scenes::{Frame as SceneFrame, Lenses, NAMES};

/// Links the cover actually clicked on the desktop to the full player.
/// Geometry is read from layout on every pass so resizing stays continuous.
#[derive(Default)]
pub(super) struct Reveal {
    progress: Option<f32>,
    pub from_banner: bool,
    source: Option<(Rect, f32)>,
    pub lifted_banner: Option<bool>,
}

impl Reveal {
    pub fn advance(&mut self, open: bool, instant: bool, dt: f32) -> f32 {
        self.source = None;
        self.lifted_banner = None;
        let goal = f32::from(open);
        let phase = self.progress.get_or_insert(goal);
        // Clamp a late update after a window has been in the background.
        let step = dt.clamp(0., 1. / 30.) / 0.38;
        if instant {
            *phase = goal;
        } else if open {
            *phase = (*phase + step).min(1.);
        } else {
            *phase = (*phase - step).max(0.);
        }
        smooth(*phase)
    }

    pub fn lifting(&self) -> bool {
        self.progress.is_some_and(|p| p > 0. && p < 1.)
    }

    pub fn lift(&mut self, banner: bool, r: Rect, radius: f32) -> bool {
        // The banner is laid out first. Fall back to the dock if it no longer
        // exists (search, another page, or the last local track was removed).
        if self.lifting() && self.source.is_none() && (!banner || self.from_banner) {
            self.source = Some((r, radius));
            self.lifted_banner = Some(banner);
            return true;
        }
        false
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
    artwork: Rect,
    split: bool,
    show_words: bool,
    x: f32,
    side: f32,
    full_side: f32,
    a: f32,
    pulse: f32,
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
    center(r.right() - 110., r.top() + 31., 92., 35.)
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
        lenses.add(scene_button(r), 18., 0.18);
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
        controls.set_opacity(chrome * reveal * reveal);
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
        let geom = self.album_geometry(ui, r, scale);
        let opacity = ui.opacity();
        ui.multiply_opacity((2. * amount - 1.).abs());
        if amount >= 0.5 {
            self.album_page(ui, r, scale, &track, &geom);
        } else {
            self.scene_player(ui, r, scale, &track);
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
        if icon(
            ui,
            r.left() + 37.,
            y,
            24.,
            S::ExpandList,
            pale(222),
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
        if icon(ui, r.right() - 37., y, 23., glyph, pale(232), tip) {
            self.fullscreen(ui.ctx());
        }

        if can_hide
            && icon(
                ui,
                r.right() - 185.,
                y,
                21.,
                S::Hide,
                pale(232),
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
        let highlighted = resp.hovered() || resp.has_focus();
        ui.painter().rect_filled(
            button,
            18.,
            pale(
                match (self.glass && self.fx.supports_lenses(), highlighted) {
                    (true, false) => 0,
                    (true, true) => 22,
                    (false, false) => 24,
                    (false, true) => 47,
                },
            ),
        );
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
        draw(ui, button.right() - 15., y, 18., S::ExpandList, pale(197));
        self.scene_picker(ui, &resp, palette, analysis);
    }

    fn has_lyric_panel(&self) -> bool {
        !self.lines.is_empty() || self.deck.active()
    }

    fn album_geometry(&self, ui: &Ui, r: Rect, s: f32) -> AlbumGeometry {
        let show_words = self.lyric_open && self.has_lyric_panel() && !self.queue_open;
        let split = show_words || self.queue_open;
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
        let artwork =
            Rect::from_min_max(large.min.lerp(small.min, a), large.max.lerp(small.max, a));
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
        let art =
            Rect::from_center_size(artwork.center(), artwork.size() * (0.913 + 0.087 * pulse));
        AlbumGeometry {
            art,
            artwork,
            split,
            show_words,
            x,
            side,
            full_side,
            a,
            pulse,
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
        let radius = egui::lerp(8. * s..=(album.art.width() * 0.037).clamp(9., 26.), amount);
        let (art, corner) = if let Some((source, rounding)) = self.reveal.source {
            (
                moving_cover(source, target, reveal),
                egui::lerp(rounding..=radius, reveal),
            )
        } else {
            (target, radius)
        };
        if amount > 0. {
            let shadow = Shadow {
                offset: [0, ((7. * s + album.pulse * 6.) * amount) as i8],
                blur: ((24. * s + album.pulse * 26.) * amount) as u8,
                spread: 0,
                color: Color32::from_black_alpha((93. * amount) as u8),
            };
            ui.painter().add(shadow.as_shape(art, corner));
        }
        self.artwork(ui, art, corner);
        ui.painter().rect_stroke(
            art,
            corner,
            Stroke::new(1_f32, pale(24)),
            StrokeKind::Inside,
        );
        if self.reveal.lifting() {
            return;
        }
        if amount == 1. && self.mode == 0 {
            if hit(ui, art, "album-toggle")
                .on_hover_text(if self.engine.is_playing() {
                    "暂停"
                } else {
                    "播放"
                })
                .clicked()
            {
                self.toggle();
            }
        } else if amount == 0.
            && self.mode != 0
            && hit(ui, art, "scene-cover")
                .on_hover_text("返回专辑视图")
                .clicked()
        {
            self.mode = 0;
            self.dirty = true;
        }
    }

    fn album_page(&mut self, ui: &mut Ui, r: Rect, s: f32, track: &Track, album: &AlbumGeometry) {
        let AlbumGeometry {
            show_words,
            split,
            x,
            side,
            artwork,
            full_side,
            a,
            ..
        } = *album;
        // Header buttons are fixed-size even in a compact high-DPI window.
        let inset = (57. * s).max(60.);
        let right = rect(
            r.left() + r.width() * 0.505,
            r.top() + inset,
            r.width() * 0.417,
            r.height() - inset - 34. * s,
        );
        // Keep the transport beneath the moving cover throughout the change
        // from a large cover to the two-column lyric layout.
        let (cx, width, y, unit) = if split {
            (x, side, artwork.bottom(), s)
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
        let title_w = width - 94. * unit;
        let opacity = ui.opacity();
        ui.multiply_opacity(if split { a } else { 1. - a });
        label(
            ui,
            left,
            y + 39. * unit,
            &track.title,
            24. * unit,
            2,
            WHITE,
            title_w,
        );
        let badge = if self.deck.active() {
            let b = center(left + 31. * unit, y + 68. * unit, 62. * unit, 23. * unit);
            let response = hit(ui, b, "immersive-quality").on_hover_text("切换播放音质");
            ui.painter()
                .rect_filled(b, 6. * unit, pale(if response.hovered() { 56 } else { 33 }));
            txt(
                ui,
                b.center(),
                Align2::CENTER_CENTER,
                self.deck.badge(),
                13. * unit,
                2,
                pale(224),
                b.width() - 3.,
            );
            if response.clicked() {
                self.deck.options = true;
            }
            71. * unit
        } else {
            0.
        };
        label(
            ui,
            left + badge,
            y + 68. * unit,
            &track.artist,
            20.5 * unit,
            1,
            pale(170),
            (title_w - badge).max(0.),
        );
        self.album_actions(ui, end - 17. * unit, y + 54. * unit, unit, track.favorite);
        let scrub = self.album_progress(ui, center(cx, y + 108. * unit, width, 24. * unit), unit);
        self.album_transport(ui, pos2(cx, y + 184. * unit), unit);
        self.volume(ui, center(cx, y + 244. * unit, width, 27. * unit), true);
        self.album_tools(ui, pos2(cx, y + 300. * unit), unit, 82. * unit);
        ui.set_opacity(opacity);
        if split && self.queue_open {
            self.queue_view(ui, right);
        } else if show_words {
            if self.lines.is_empty() && self.deck.active() {
                if qq_words_prompt(ui, right, self.deck.words_loading()) {
                    self.choose_qq_words();
                }
                return;
            }
            // While dragging, let the user see which lyric they will land on.
            // The decoder keeps playing uninterrupted until the drag ends.
            let position = scrub.unwrap_or_else(|| self.position());
            let timing = karaoke::LyricTiming::new(track.lyric_delay_ms, self.device_offset());
            self.karaoke.set_timing(timing);
            if let Some(seconds) = self.karaoke.show(
                ui,
                right,
                &self.lines,
                timing.display(position),
                self.engine.is_playing() && scrub.is_none(),
                self.reduced,
            ) {
                self.seek(timing.audio(seconds));
                ui.ctx().request_repaint();
            }
        }
    }

    fn album_actions(&mut self, ui: &mut Ui, x: f32, y: f32, s: f32, favorite: bool) {
        let (heart, color, tip) = if favorite {
            (S::FavoritesFill, HEART, "取消喜欢")
        } else {
            (S::Favorites, pale(237), "喜欢")
        };
        if icon(ui, x - 47. * s, y, 26. * s, heart, color, tip) {
            self.heart();
        }
        let disc = center(x, y, 34. * s, 34. * s);
        let more = hit(ui, disc.expand(3.), "album-more");
        ui.painter().circle_filled(
            disc.center(),
            disc.width() * 0.5,
            pale(if more.hovered() { 56 } else { 28 }),
        );
        for i in -1..=1 {
            ui.painter()
                .circle_filled(pos2(x + i as f32 * 6.2 * s, y), 1.8 * s, WHITE);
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
        let value = position / duration.max(0.001);
        let key = "album-progress";
        let scrub =
            slider(ui, bar, key, value, pale(185), 4.6 * s, false).filter(|_| duration > 0.);
        if let Some(t) = scrub {
            position = duration * t;
            self.karaoke.follow_position();
            // Show the pending time continuously, restart the decoder only
            // on release. Clicking without dragging also commits immediately.
            if !ui.ctx().is_being_dragged(ui.make_persistent_id(key)) {
                self.seek(position);
                ui.ctx().request_repaint();
            }
        }
        let y = bar.center().y + 19. * s;
        let size = (13. * s).max(11.);
        label(
            ui,
            bar.left(),
            y,
            clock_text(position),
            size,
            1,
            pale(159),
            bar.width() * 0.47,
        );
        txt(
            ui,
            pos2(bar.right(), y),
            Align2::RIGHT_CENTER,
            format!("−{}", clock_text(duration - position)),
            size,
            1,
            pale(159),
            bar.width() * 0.47,
        );
        scrub.map(|_| position)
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
            0.9
        } else {
            1.
        };
        if playing {
            for direction in [-1., 1.] {
                ui.painter().rect_filled(
                    center(
                        c.x + direction * 10.4 * s * weight,
                        c.y,
                        12.2 * s * weight,
                        40. * s * weight,
                    ),
                    3.2 * s,
                    WHITE,
                );
            }
        } else {
            triangle(ui, c + vec2(2. * s, 0.), vec2(37., 43.) * (s * weight));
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
                );
            }
            if resp.clicked() {
                self.step(prev, false);
            }
        }
    }

    fn album_tools(&mut self, ui: &mut Ui, c: Pos2, s: f32, gap: f32) {
        let lyrics =
            self.mode == 0 && self.lyric_open && !self.queue_open && self.has_lyric_panel();
        let lyric_c = c - vec2(gap, 0.);
        let active = tool_hit(ui, lyric_c, s, lyrics, "歌词");
        let bubble = center(lyric_c.x, lyric_c.y - 1.3 * s, 23. * s, 18.5 * s);
        let stroke = Stroke::new(1.7 * s, pale(227));
        ui.painter()
            .rect_stroke(bubble, 5. * s, stroke, StrokeKind::Middle);
        let tail = bubble.left_bottom() + vec2(6.3 * s, 0.);
        ui.painter().add(Shape::convex_polygon(
            vec![
                tail - vec2(0., 0.7 * s),
                tail + vec2(6. * s, -0.7 * s),
                tail + vec2(0., 4.7 * s),
            ],
            pale(227),
            Stroke::NONE,
        ));
        draw(
            ui,
            lyric_c.x,
            bubble.center().y,
            15. * s,
            S::QuotationMarks,
            pale(235),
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
        self.cycle(ui, c.x, c.y);
        let queue_c = c + vec2(gap, 0.);
        if tool_hit(ui, queue_c, s, self.queue_open, "播放队列") {
            self.queue_open = !self.queue_open;
        }
        draw(
            ui,
            queue_c.x,
            queue_c.y,
            31. * s,
            S::UnorderedList,
            pale(237),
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
        label(
            ui,
            x,
            y - 13. * s,
            &track.title,
            (21. * s).max(15.),
            2,
            WHITE,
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
        let _ = self.album_progress(
            ui,
            center(cx, bottom - 49. * s, r.width() * 0.329, 24. * s),
            s,
        );
        let end = r.right() - margin;
        let width = 262. * s;
        self.volume(
            ui,
            center(end - width * 0.5, bottom - 50. * s, width, 29. * s),
            true,
        );
        self.album_actions(ui, end - 17. * s, bottom - 100. * s, s, track.favorite);
        self.album_tools(
            ui,
            pos2(end - width + 76. * s, bottom - 100. * s),
            s,
            55. * s,
        );
        if self.queue_open {
            let panel_w = (r.width() * 0.365).clamp(320., 485.);
            let inset = (65. * s).max(60.);
            let panel = rect(
                r.right() - margin - panel_w,
                r.top() + inset,
                panel_w,
                r.height() - inset - 151. * s,
            );
            ui.painter()
                .rect_filled(panel, 19., Color32::from_rgba_unmultiplied(22, 23, 32, 235));
            self.queue_view(ui, panel.shrink(11.));
        }
    }
}

fn smooth(v: f32) -> f32 {
    v * v * (3. - 2. * v)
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
    resp.on_hover_text(tip)
}

fn tool_hit(ui: &mut Ui, c: Pos2, s: f32, active: bool, tip: &str) -> bool {
    let button = Rect::from_center_size(c, Vec2::splat((38. * s).max(32.)));
    let resp = hit(ui, button, tip);
    if active || resp.hovered() || resp.has_focus() {
        ui.painter()
            .rect_filled(button, 9. * s, pale(if active { 43 } else { 21 }));
    }
    resp.on_hover_text(tip).clicked()
}

// Rounded transport triangles, mirrored by the sign of their width.
fn triangle(ui: &Ui, c: Pos2, size: Vec2) {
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
        .add(Shape::convex_polygon(points, WHITE, Stroke::NONE));
}

#[cfg(test)]
mod tests {
    use super::*;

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
    fn reveal_reverses_and_lifts_only_the_clicked_sleeve() {
        let mut fx = Reveal::default();
        let big = rect(830., 80., 145., 145.);
        let dock = rect(25., 700., 54., 54.);
        assert_eq!(fx.advance(false, false, 1.), 0.);
        assert!(!fx.lift(false, dock, 9.));
        fx.from_banner = true;
        let t = fx.advance(true, false, 0.02);
        assert!(t > 0. && t < 0.05);
        assert!(fx.lift(true, big, 12.));
        assert!(!fx.lift(false, dock, 9.));
        assert_eq!(fx.source, Some((big, 12.)));
        assert!(fx.advance(true, false, 0.02) > t);
        assert!(fx.lift(false, dock, 9.));
        assert_eq!(fx.source, Some((dock, 9.)));
        assert!((fx.advance(false, false, 0.02) - t).abs() < 1e-5);
        assert_eq!(fx.advance(false, false, 0.02), 0.);
        assert_eq!(fx.advance(true, true, 0.), 1.);
        assert!(!fx.lifting() && fx.source.is_none());
        assert_eq!(Reveal::default().advance(true, false, 0.), 1.);
        fx.from_banner = false;
        fx.advance(false, false, 0.01);
        assert!(!fx.lift(true, big, 12.));
        assert!(fx.lift(false, dock, 9.));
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
}
