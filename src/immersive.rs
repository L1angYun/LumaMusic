//! Landscape now playing. Lyrics, artwork, and controls share the album backdrop.
use super::*;

const SCENES: [&str; 4] = ["流光", "弦潮", "星环", "远山"];

fn player_scale(size: Vec2) -> f32 {
    (size.y / 790.).min(size.x / 1140.).clamp(0.66, 1.42)
}

impl App {
    pub(super) fn immersive(&mut self, ui: &mut Ui, r: Rect) {
        // The player clock still ticks while minimized. Don't lock the audio
        // snapshot, queue a fullscreen pass or advance lyric animations then.
        if !ui.is_rect_visible(r) || ui.input(|i| i.viewport().minimized == Some(true)) {
            return;
        }
        let analysis = (!self.reduced && self.engine.is_playing()).then(|| self.engine.analysis());
        let palette = self.fx.palette(ui.ctx(), self.palette, self.reduced);
        self.fx.paint(
            ui.painter(),
            r,
            self.mode,
            self.time,
            palette,
            analysis.as_ref(),
        );
        let scale = player_scale(r.size());
        let mut track = self.track();
        if track.title.is_empty() {
            track.title = "尚未选择歌曲".into();
        }
        if self.mode == 0 {
            self.album_page(ui, r, scale, &track);
        } else {
            self.scene_player(ui, r, scale, &track);
        }
        self.immersive_header(ui, r, palette, analysis.as_ref());
    }

    fn immersive_header(
        &mut self,
        ui: &mut Ui,
        r: Rect,
        palette: [[f32; 3]; 4],
        analysis: Option<&audio::Analysis>,
    ) {
        let y = r.top() + 31.;
        // Keep the invisible drag target above the cover's play/pause target.
        let drag_height = (50. * player_scale(r.size())).min(48.);
        let drag = ui.interact(
            rect(r.left() + 68., r.top() + 5., r.width() - 250., drag_height),
            ui.make_persistent_id("immersive-drag"),
            Sense::click_and_drag(),
        );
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
            34.,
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
        if icon(ui, r.right() - 37., y, 31., glyph, pale(232), tip) {
            self.fullscreen(ui.ctx());
        }

        let button = center(r.right() - 110., y, 92., 33.);
        let resp = hit(ui, button, "immersive-scenes");
        let highlighted = resp.hovered() || resp.has_focus();
        ui.painter()
            .rect_filled(button, 17., pale(if highlighted { 39 } else { 20 }));
        draw(ui, button.left() + 18., y, 19., S::SoundWave, pale(233));
        label(
            ui,
            button.left() + 33.,
            y,
            SCENES[self.mode],
            14.,
            1,
            FG,
            36.,
        );
        draw(ui, button.right() - 15., y, 18., S::ExpandList, pale(197));
        // Small live previews use the exact program, palette and audio snapshot
        // of the main viewport. They cost nothing while the picker is closed.
        Popup::menu(&resp)
            .align(RectAlign::BOTTOM_END)
            .gap(8.)
            .width(187.)
            .frame(
                Frame::NONE
                    .fill(Color32::from_rgba_unmultiplied(32, 33, 40, 249))
                    .stroke(Stroke::new(1_f32, pale(32)))
                    .inner_margin(6)
                    .corner_radius(15)
                    .shadow(Shadow {
                        offset: [0, 8],
                        blur: 28,
                        spread: 0,
                        color: Color32::from_black_alpha(79),
                    }),
            )
            .show(|ui| {
                ui.spacing_mut().item_spacing.y = 2.;
                for (i, name) in SCENES.iter().enumerate() {
                    let (row, item) = ui.allocate_exact_size(vec2(187., 49.), Sense::click());
                    let item = item.on_hover_cursor(CursorIcon::PointingHand);
                    if item.hovered() || item.has_focus() || self.mode == i {
                        ui.painter().rect_filled(
                            row,
                            10.,
                            pale(if item.hovered() { 29 } else { 16 }),
                        );
                    }
                    let mid = row.center().y;
                    let preview = center(row.left() + 38., mid, 56., 32.);
                    self.fx
                        .paint(ui.painter(), preview, i, self.time, palette, analysis);
                    label(ui, row.left() + 80., mid, *name, 15., 1, FG, 65.);
                    if i == self.mode {
                        let c = pos2(row.right() - 21., mid);
                        ui.painter().add(Shape::line(
                            vec![c + vec2(-6., 0.), c + vec2(-2., 4.), c + vec2(6., -5.)],
                            Stroke::new(2_f32, WHITE),
                        ));
                    }
                    if item.clicked() {
                        self.mode = i;
                        self.dirty = true;
                        self.queue_open = false;
                        ui.close();
                    }
                }
            });
    }

    fn album_page(&mut self, ui: &mut Ui, r: Rect, s: f32, track: &Track) {
        let show_words = self.lyric_open && !self.lines.is_empty() && !self.queue_open;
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
        let corner = (art.width() * 0.037).clamp(9., 26.);
        let shadow = Shadow {
            offset: [0, (7. * s + pulse * 6.) as i8],
            blur: (24. * s + pulse * 26.) as u8,
            spread: 0,
            color: Color32::from_black_alpha(93),
        };
        ui.painter().add(shadow.as_shape(art, corner));
        self.artwork(ui, art, corner);
        ui.painter().rect_stroke(
            art,
            corner,
            Stroke::new(1_f32, pale(24)),
            StrokeKind::Inside,
        );
        if hit(ui, art, "album-toggle")
            .on_hover_text(if playing { "暂停" } else { "播放" })
            .clicked()
        {
            self.toggle();
        }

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
        label(
            ui,
            left,
            y + 68. * unit,
            &track.artist,
            20.5 * unit,
            1,
            pale(170),
            title_w,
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
            // While dragging, let the user see which lyric they will land on.
            // The decoder keeps playing uninterrupted until the drag ends.
            let position = scrub.unwrap_or_else(|| self.position());
            if let Some(seconds) = self.karaoke.show(
                ui,
                right,
                &self.lines,
                crate::lyric_clock::display(position, track.lyric_delay_ms),
                self.engine.is_playing() && scrub.is_none(),
                self.reduced,
            ) {
                self.seek(crate::lyric_clock::audio(seconds, track.lyric_delay_ms));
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
        if more.on_hover_text("更多操作").clicked() {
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
            self.mode == 0 && self.lyric_open && !self.queue_open && !self.lines.is_empty();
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
            if self.lines.is_empty() {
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

    /// Leave the central image clear in the three visualizer scenes.
    fn scene_player(&mut self, ui: &mut Ui, r: Rect, s: f32, track: &Track) {
        let bottom = r.bottom();
        let margin = 43. * s;
        let y = bottom - 76. * s;
        gradient(
            ui,
            rect(r.left(), bottom - 195. * s, r.width(), 195. * s),
            Color32::TRANSPARENT,
            Color32::from_black_alpha(125),
            true,
        );
        let art = rect(r.left() + margin, y - 30. * s, 60. * s, 60. * s);
        self.artwork(ui, art, 8. * s);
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
        if hit(ui, art, "scene-cover")
            .on_hover_text("返回专辑视图")
            .clicked()
        {
            self.mode = 0;
            self.dirty = true;
        }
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
                r.height() - inset - 138. * s,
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
