//! A single anchored gallery. The caller supplies this frame's palette and
//! audio snapshot, so every preview follows the same clock as the main scene.
use super::*;
use crate::scenes::NAMES;

const COLS: usize = 5;
const GAP: f32 = 7.;
const LIMIT: f32 = 1.5;
const SCENE_KEYS: [Key; NAMES.len()] = {
    use Key::*;
    [Num1, Num2, Num3, Num4, Num5, Num6, Num7, Num8, Num9, Num0]
};

fn popup_id() -> Id {
    Id::new("immersive-scene-picker")
}

pub(super) fn is_open(ctx: &Context) -> bool {
    Popup::is_id_open(ctx, popup_id())
}

impl App {
    pub(super) fn scene_picker(
        &mut self,
        ui: &mut Ui,
        anchor: &egui::Response,
        palette: [[f32; 3]; 4],
        analysis: Option<&crate::audio::Analysis>,
    ) {
        if std::mem::take(&mut self.preview_picker) {
            Popup::open_id(ui.ctx(), popup_id());
        }
        // A mesh-only renderer has no distinct scene programs. Skip even the
        // readiness check for these cards and keep their normal hit targets.
        let preview = self
            .fx
            .supports_lenses()
            .then_some(|p: &Painter, r: Rect, i| {
                if self.fx.ready(i) {
                    self.fx.paint(p, r, i, self.time, palette, analysis);
                } else {
                    p.rect_filled(r, 8., Color32::from_rgb(44, 49, 62));
                    for dx in [-6., 0., 6.] {
                        p.circle_filled(
                            pos2(r.center().x + dx, r.top() + r.height() * 0.33),
                            1.5,
                            DIM,
                        );
                    }
                }
            });
        let before = self.intensity;
        let choice = gallery(
            ui,
            anchor,
            self.mode,
            &mut self.intensity,
            self.glass,
            self.reduced,
            preview,
        )
        .filter(|&mode| mode != self.mode);
        if let Some(mode) = choice {
            self.mode = mode;
            self.queue_open = false;
        }
        if choice.is_some() || before != self.intensity {
            self.dirty = true;
            ui.ctx().request_repaint();
        }
    }
}

// Keeping the slider beside both rows clears the transport even in the
// album-only view, where the player controls start halfway down the screen.
fn gallery_size(viewport: Vec2) -> Vec2 {
    let w = (viewport.x * 0.45).clamp(396., 650.);
    let h = (viewport.y * 0.205).clamp(120., 200.).min(w * 0.31);
    vec2(w.round(), h.round())
}

struct GalleryLayout {
    cells: [Rect; NAMES.len()],
    strength: Rect,
    radius: f32,
}

fn layout(panel: Rect) -> GalleryLayout {
    let pad = (panel.width() * 0.024).min(panel.height() * 0.085).round();
    let gap = (panel.width() * 0.016).min(panel.height() * 0.05).round();
    let content = panel.shrink(pad);
    let width = (panel.width() * 0.10).clamp(44., 58.);
    let strength = rect(
        content.right() - width,
        content.top(),
        width,
        content.height(),
    );
    let pitch = (strength.left() - content.left() - gap) / COLS as f32;
    let step = (content.height() + gap) * 0.5;
    let cells = std::array::from_fn(|i| {
        let x = content.left() + (i % COLS) as f32 * pitch;
        let y = content.top() + (i / COLS) as f32 * step;
        rect(x, y, pitch - gap, step - gap)
    });
    GalleryLayout {
        cells,
        strength,
        radius: gap + 1.,
    }
}

#[derive(Clone, Copy, Default)]
struct Cursor {
    scene: usize,
    slider: bool,
    visible: bool,
}

impl Cursor {
    fn key(&mut self, key: Key, intensity: &mut f32) -> Option<usize> {
        use Key::*;
        if let Some(i) = SCENE_KEYS.iter().position(|&k| k == key) {
            return Some(i);
        }
        match key {
            Tab => self.slider = !self.slider,
            ArrowLeft | ArrowDown if self.slider => *intensity = (*intensity - 0.05).max(0.),
            ArrowRight | ArrowUp if self.slider => *intensity = (*intensity + 0.05).min(LIMIT),
            Home if self.slider => *intensity = 0.,
            End if self.slider => *intensity = LIMIT,
            Enter | Space if self.slider => *intensity = 1.,
            Home => self.scene = 0,
            End => self.scene = NAMES.len() - 1,
            ArrowRight => self.scene = (self.scene + 1) % NAMES.len(),
            ArrowLeft => self.scene = (self.scene + NAMES.len() - 1) % NAMES.len(),
            ArrowDown | ArrowUp => self.scene = (self.scene + COLS) % NAMES.len(),
            Enter | Space => return Some(self.scene),
            _ => return None,
        }
        self.visible = true;
        None
    }

    fn keyboard(&mut self, ui: &Ui, intensity: &mut f32) -> Option<usize> {
        ui.input(|input| {
            input.events.iter().find_map(|e| {
                let Event::Key {
                    key,
                    pressed: true,
                    modifiers,
                    repeat,
                    ..
                } = e
                else {
                    return None;
                };
                if modifiers.command
                    || modifiers.alt
                    || (*repeat
                        && !matches!(
                            key,
                            Key::ArrowLeft | Key::ArrowRight | Key::ArrowUp | Key::ArrowDown
                        ))
                {
                    return None;
                }
                self.key(*key, intensity)
            })
        })
    }
}

fn gallery(
    ui: &mut Ui,
    anchor: &Response,
    selected: usize,
    intensity: &mut f32,
    glass: bool,
    reduced: bool,
    mut preview: Option<impl FnMut(&Painter, Rect, usize)>,
) -> Option<usize> {
    let opening = !is_open(ui.ctx());
    if opening && !anchor.clicked() {
        return None;
    }
    let id = popup_id().with("gallery-cursor");
    // Escape takes priority even if a selection arrived in the same frame.
    if ui.input(|i| i.key_pressed(Key::Escape)) {
        Popup::close_id(ui.ctx(), popup_id());
        ui.memory_mut(|m| m.surrender_focus(id));
        return None;
    }
    let size = gallery_size(ui.ctx().screen_rect().size());
    let popup = Popup::from_toggle_button_response(anchor)
        .id(popup_id())
        .align(RectAlign::BOTTOM_END)
        .align_alternatives(&[])
        .gap(GAP)
        .close_behavior(PopupCloseBehavior::CloseOnClickOutside)
        .frame(Frame::NONE.corner_radius(18).shadow(Shadow {
            offset: [0, 9],
            blur: 26,
            spread: 0,
            color: Color32::from_black_alpha(59),
        }))
        .width(size.x);
    let choice = popup
        .show(|ui| {
            let (_, panel) = ui.allocate_space(size);
            let grid = layout(panel);
            let focus = ui.interact(panel, id, Sense::focusable_noninteractive());
            let initial = Cursor {
                scene: selected,
                ..Default::default()
            };
            let mut cursor = if opening {
                initial
            } else {
                ui.data(|d| d.get_temp::<Cursor>(id)).unwrap_or(initial)
            };
            // One focus target prevents arrow navigation selecting transport
            // buttons behind the gallery. A Tab press swaps grid and slider.
            if !ui.memory(|m| m.has_focus(id)) {
                focus.request_focus();
                // egui applies the focus lock only after a frame with focus.
                ui.ctx().request_repaint();
            }
            ui.memory_mut(|m| {
                m.set_focus_lock_filter(
                    id,
                    EventFilter {
                        tab: true,
                        horizontal_arrows: true,
                        vertical_arrows: true,
                        escape: false,
                    },
                )
            });
            let mut choice = if opening {
                None
            } else {
                cursor.keyboard(ui, intensity)
            };
            // Custom GPU callbacks do not inherit egui's opacity. Keep the
            // labels and their backing visible together, and reveal the actual
            // previews with the popup's existing fade, without another clock.
            let veil = if reduced {
                0
            } else {
                (255. * (1. - ui.opacity())) as u8
            };
            ui.set_opacity(1.);
            let radius = grid.radius * 2. + 3.;
            if glass {
                let base = Color32::from_rgba_unmultiplied(24, 27, 37, 235);
                crate::glass::surface(ui, panel, radius, base, if reduced { 0. } else { 0.58 });
            } else {
                ui.painter().rect(
                    panel,
                    radius,
                    Color32::from_rgb(27, 30, 40),
                    Stroke::new(1_f32, pale(40)),
                    StrokeKind::Inside,
                );
            }
            for (i, (&name, &cell)) in NAMES.iter().zip(&grid.cells).enumerate() {
                let response = ui
                    .interact(cell, id.with(i), Sense::CLICK)
                    .on_hover_cursor(CursorIcon::PointingHand);
                response.widget_info(|| {
                    WidgetInfo::selected(WidgetType::SelectableLabel, true, i == selected, name)
                });
                if response.clicked() {
                    choice = Some(i);
                }
                if ui.is_rect_visible(cell) {
                    if let Some(paint) = &mut preview {
                        paint(ui.painter(), cell, i);
                        if veil > 0 {
                            ui.painter().rect_filled(
                                cell,
                                0.,
                                Color32::from_rgba_unmultiplied(27, 30, 40, veil),
                            );
                        }
                    }
                    let focused = cursor.visible && !cursor.slider && cursor.scene == i;
                    scene_label(
                        ui,
                        &response,
                        name,
                        grid.radius,
                        i == selected,
                        focused,
                        preview.is_none().then_some(SCENE_KEYS[i]),
                    );
                    // Intensity controls the music response, not pointer input.
                    if preview.is_some() && !reduced && name == "涟漪" {
                        response.on_hover_text("点击水面，泛起涟漪");
                    }
                }
            }
            intensity_slider(ui, grid.strength, intensity, &mut cursor);
            ui.data_mut(|d| d.insert_temp(id, cursor));
            if choice.is_some() {
                ui.close();
            }
            choice
        })
        .and_then(|output| output.inner);
    // Outside clicks close after the contents run. Toggling the anchor skips
    // the contents entirely. Both must release focus before the next shortcut.
    if !is_open(ui.ctx()) {
        ui.memory_mut(|m| m.surrender_focus(id));
    }
    choice
}

fn scene_label(
    ui: &Ui,
    response: &Response,
    name: &str,
    radius: f32,
    selected: bool,
    focused: bool,
    shortcut: Option<Key>,
) {
    let r = response.rect;
    let p = ui.painter();
    let pressed = response.is_pointer_button_down_on();
    let over = response.hovered();
    if let Some(key) = shortcut {
        p.rect_filled(
            r,
            radius,
            if selected {
                Color32::from_rgb(54, 76, 110)
            } else {
                pale(18)
            },
        );
        label(
            ui,
            r.left() + 9.,
            r.top() + 11.,
            key.name(),
            11.,
            1,
            if selected { WHITE } else { DIM },
            14.,
        );
    }
    if pressed || over {
        p.rect_filled(
            r,
            radius,
            if pressed {
                Color32::from_black_alpha(54)
            } else {
                pale(22)
            },
        );
    }
    if shortcut.is_none() {
        let h = (r.height() * 0.62).clamp(28., 38.);
        gradient(
            ui,
            rect(r.left(), r.bottom() - h, r.width(), h),
            Color32::TRANSPARENT,
            Color32::from_black_alpha(185),
            true,
        );
        // Backend callbacks fill rectangular viewports. Clip the *outside* stroke
        // to that viewport to mask just the four corners without another GPU pass.
        p.with_clip_rect(r).rect_stroke(
            r,
            radius,
            Stroke::new(radius * 0.5_f32 + 1_f32, Color32::from_rgb(27, 30, 40)),
            StrokeKind::Outside,
        );
    }
    let border = if focused {
        Stroke::new(2.3_f32, ACC)
    } else if selected {
        Stroke::new(1.8_f32, WHITE)
    } else if over {
        Stroke::new(1.4_f32, pale(175))
    } else {
        Stroke::new(1_f32, pale(32))
    };
    p.rect_stroke(r, radius, border, StrokeKind::Inside);
    let size = if r.width() < 70. { 13. } else { 14. };
    let y = if shortcut.is_some() {
        r.center().y + 5.
    } else {
        r.bottom() - size
    };
    txt(
        ui,
        pos2(r.center().x, y),
        Align2::CENTER_CENTER,
        name,
        size,
        1,
        WHITE,
        r.width() - 8.,
    );
    if selected {
        let c = r.right_top() + vec2(-12., 12.);
        p.circle_filled(c, 7., WHITE);
        p.add(Shape::line(
            vec![c + vec2(-3.5, 0.), c + vec2(-0.9, 2.4), c + vec2(3.5, -2.6)],
            Stroke::new(1.7_f32, BASE),
        ));
    }
}

fn intensity_at(rail: Rect, y: f32) -> f32 {
    let t = ((rail.bottom() - y) / rail.height()).clamp(0., 1.);
    let value = (t * LIMIT * 100.).round() / 100.;
    if (value - 1.).abs() < 0.02 { 1. } else { value }
}

fn intensity_slider(ui: &mut Ui, r: Rect, value: &mut f32, cursor: &mut Cursor) {
    let target = r.shrink2(vec2(0., 15.));
    let mut response = ui
        .interact(
            target,
            popup_id().with("strength"),
            Sense::CLICK | Sense::DRAG,
        )
        .on_hover_cursor(CursorIcon::ResizeVertical);
    let x = r.center().x;
    let rail = center(x, r.center().y, 5., r.height() - 50.);
    let before = *value;
    if response.double_clicked() {
        *value = 1.;
    } else if (response.is_pointer_button_down_on()
        || response.clicked()
        || response.drag_stopped())
        && let Some(point) = response.interact_pointer_pos()
    {
        *value = intensity_at(rail, point.y);
    }
    if response.is_pointer_button_down_on() || response.clicked() {
        cursor.slider = true;
        cursor.visible = false;
    }
    if *value != before {
        response.mark_changed();
    }
    response.widget_info(|| WidgetInfo::slider(true, f64::from(*value), "场景强度"));
    let focused = cursor.visible && cursor.slider;
    let active = response.hovered() || response.dragged() || focused;
    let p = ui.painter();
    if focused {
        p.rect_stroke(
            r.expand(2.),
            9.,
            Stroke::new(1.5_f32, ACC),
            StrokeKind::Inside,
        );
    }
    txt(
        ui,
        pos2(x, r.top() + 8.),
        Align2::CENTER_CENTER,
        "强度",
        13.,
        1,
        FG,
        r.width(),
    );
    p.rect_filled(rail, 3., pale(55));
    let y = rail.bottom() - rail.height() * *value / LIMIT;
    if y < rail.bottom() {
        p.rect_filled(Rect::from_min_max(pos2(rail.left(), y), rail.max), 3., ACC);
    }
    let normal = rail.bottom() - rail.height() / LIMIT;
    p.hline(x + 6.0..=x + 10.0, normal, Stroke::new(1_f32, pale(140)));
    let knob = pos2(x, y);
    if active {
        p.circle_filled(knob, 10., pale(24));
    }
    p.circle_filled(knob, if active { 7. } else { 6. }, WHITE);
    txt(
        ui,
        pos2(x, r.bottom() - 8.),
        Align2::CENTER_CENTER,
        format!("{:.0}%", *value * 100.),
        12.,
        1,
        if active { WHITE } else { pale(212) },
        r.width(),
    );
    response.on_hover_text("上下拖动调整强度，双击恢复 100%");
}

#[cfg(test)]
mod tests {
    use super::*;

    fn anchor(view: Vec2) -> Rect {
        center(view.x - 110., 31., 92., 35.)
    }

    #[test]
    fn gallery_fits_above_album_controls_and_gives_every_scene_a_touch_target() {
        for size in [
            vec2(884., 600.),
            vec2(1024., 600.),
            vec2(1140., 790.),
            vec2(1920., 600.),
            vec2(1920., 1080.),
            vec2(3440., 1440.),
        ] {
            let size_px = gallery_size(size);
            let popup =
                Rect::from_min_size(anchor(size).right_bottom() + vec2(-size_px.x, GAP), size_px);
            let s = (size.y / 790.).min(size.x / 1140.).clamp(0.66, 1.42);
            let k = s * 1.13;
            let cover = (size.x * 0.389).min(size.y * 0.72).min(760.);
            assert!(popup.left() > size.x * 0.266 + cover / 2.);
            let action_radius = (13. * k + 6.).max(14.).max(17. * k + 3.);
            let first_action = size.y / 2. - 109. * k - action_radius;
            assert!(popup.bottom() + 6. < first_action);
            assert!(popup.bottom() < size.y - 138. * s);
            let grid = layout(popup);
            assert_eq!(grid.cells.len(), 10);
            assert!(popup.contains_rect(grid.strength));
            assert!(grid.strength.shrink2(vec2(0., 15.)).size().min_elem() >= 44.);
            for (i, cell) in grid.cells.iter().enumerate() {
                assert!(popup.contains_rect(*cell) && cell.size().min_elem() >= 44.);
                assert!(!cell.intersects(grid.strength));
                assert!(!grid.cells[..i].iter().any(|r| r.intersects(*cell)));
            }
        }
    }

    #[test]
    fn arrows_follow_the_two_rows_and_slider_keys_never_select_a_scene() {
        let mut cursor = Cursor::default();
        let mut intensity = 1.;
        for key in [Key::ArrowLeft, Key::ArrowUp] {
            assert_eq!(cursor.key(key, &mut intensity), None);
        }
        assert_eq!(cursor.key(Key::Enter, &mut intensity), Some(4));
        for key in [Key::Tab, Key::End, Key::ArrowUp] {
            assert_eq!(cursor.key(key, &mut intensity), None);
        }
        assert_eq!(intensity, LIMIT);
        assert_eq!(cursor.key(Key::Home, &mut intensity), None);
        assert_eq!(cursor.key(Key::ArrowDown, &mut intensity), None);
        assert_eq!(intensity, 0.);
        assert_eq!(cursor.key(Key::Enter, &mut intensity), None);
        assert_eq!(intensity, 1.);
        assert_eq!(cursor.key(Key::Num0, &mut intensity), Some(9));
    }

    fn frame(ctx: &Context, intensity: &mut f32, events: Vec<Event>) -> (Option<usize>, Vec<Rect>) {
        let size = vec2(884., 600.);
        let mut cells = Vec::new();
        let mut chosen = None;
        let _ = ctx.run(
            RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, size)),
                events,
                ..Default::default()
            },
            |ctx| {
                cells.clear();
                CentralPanel::default().frame(Frame::NONE).show(ctx, |ui| {
                    let button = hit(ui, anchor(size), "test-scene-button");
                    let choice = gallery(
                        ui,
                        &button,
                        0,
                        intensity,
                        true,
                        false,
                        Some(|_: &Painter, r: Rect, i: usize| {
                            assert_eq!(i, cells.len());
                            cells.push(r);
                        }),
                    );
                    chosen = chosen.or(choice);
                });
            },
        );
        (chosen, cells)
    }

    fn press(pos: Pos2, pressed: bool) -> Event {
        Event::PointerButton {
            pos,
            pressed,
            button: PointerButton::Primary,
            modifiers: Modifiers::NONE,
        }
    }

    fn click(pos: Pos2) -> Vec<Event> {
        vec![
            Event::PointerMoved(pos),
            press(pos, true),
            press(pos, false),
        ]
    }

    fn keys(sequence: &[Key]) -> Vec<Event> {
        sequence
            .iter()
            .flat_map(|&key| {
                [true, false].map(move |pressed| Event::Key {
                    key,
                    physical_key: None,
                    pressed,
                    repeat: false,
                    modifiers: Modifiers::NONE,
                })
            })
            .collect()
    }

    #[test]
    fn mesh_fallback_has_all_labels_and_accepts_the_displayed_digit_shortcuts() {
        let ctx = Context::default();
        crate::design::setup(&ctx);
        let mut level = 0.;
        let size = vec2(884., 600.);
        let mut render = |events| {
            let mut chosen = None;
            let out = ctx.run(
                RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, size)),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    CentralPanel::default().frame(Frame::NONE).show(ctx, |ui| {
                        let button = hit(ui, anchor(size), "test-scene-button");
                        let choice = gallery(
                            ui,
                            &button,
                            0,
                            &mut level,
                            false,
                            false,
                            None::<fn(&Painter, Rect, usize)>,
                        );
                        chosen = chosen.or(choice);
                    });
                },
            );
            (chosen, out.shapes)
        };
        Popup::open_id(&ctx, popup_id());
        let _ = render(vec![]);
        let (_, shapes) = render(vec![]);
        let labels: Vec<_> = shapes
            .iter()
            .filter_map(|s| match &s.shape {
                Shape::Text(t) => Some(t.galley.text()),
                _ => None,
            })
            .collect();
        for (i, name) in NAMES.iter().enumerate() {
            assert!(labels.contains(name));
            assert!(labels.contains(&SCENE_KEYS[i].name()));
        }
        assert_eq!(render(keys(&[Key::Num9])).0, Some(8));
        assert!(!is_open(&ctx) && !ctx.wants_keyboard_input());
    }

    #[test]
    fn every_dismissal_releases_focus_before_the_next_player_shortcut() {
        let ctx = Context::default();
        crate::design::setup(&ctx);
        let mut level = 1.;
        let button = anchor(vec2(884., 600.)).center();
        for events in [
            click(pos2(80., 400.)),
            click(button),
            keys(&[Key::Escape]),
            keys(&[Key::Space]),
        ] {
            Popup::open_id(&ctx, popup_id());
            let _ = frame(&ctx, &mut level, vec![]);
            let _ = frame(&ctx, &mut level, vec![]);
            assert!(ctx.memory(|m| m.has_focus(popup_id().with("gallery-cursor"))));
            let _ = frame(&ctx, &mut level, events);
            assert!(!is_open(&ctx));
            assert!(!ctx.wants_keyboard_input());
        }
    }

    #[test]
    fn held_tab_does_not_switch_back_and_escape_beats_same_frame_selection() {
        let ctx = Context::default();
        crate::design::setup(&ctx);
        let mut level = 1.;
        Popup::open_id(&ctx, popup_id());
        let _ = frame(&ctx, &mut level, vec![]);
        let _ = frame(&ctx, &mut level, vec![]);
        // Let egui infer repeat from a second press without a key-up.
        let held: Vec<_> = keys(&[Key::Tab, Key::ArrowUp])
            .into_iter()
            .filter(|e| matches!(e, Event::Key { pressed: true, .. }))
            .collect();
        let _ = frame(&ctx, &mut level, held.clone());
        let _ = frame(&ctx, &mut level, held);
        assert!((level - 1.1).abs() < 0.001);
        let cancel = keys(&[Key::Home, Key::Num3, Key::Escape]);
        assert!(frame(&ctx, &mut level, cancel).0.is_none());
        assert!((level - 1.1).abs() < 0.001);
        assert!(!is_open(&ctx) && !ctx.wants_keyboard_input());
    }

    #[test]
    fn keyboard_adjusts_slider_then_selects_from_grid_and_escape_cancels() {
        let ctx = Context::default();
        crate::design::setup(&ctx);
        let mut level = 1.;
        Popup::open_id(&ctx, popup_id());
        let _ = frame(&ctx, &mut level, vec![]);
        let _ = frame(&ctx, &mut level, vec![]);
        let adjust = keys(&[Key::Tab, Key::ArrowUp]);
        assert!(frame(&ctx, &mut level, adjust).0.is_none());
        assert!(is_open(&ctx) && (level - 1.05).abs() < 0.001);
        let choose = keys(&[Key::Tab, Key::ArrowDown, Key::Enter]);
        assert_eq!(frame(&ctx, &mut level, choose).0, Some(5));
        assert!(!is_open(&ctx));
        Popup::open_id(&ctx, popup_id());
        assert!(frame(&ctx, &mut level, keys(&[Key::Escape])).0.is_none());
        assert!(!is_open(&ctx));
    }

    #[test]
    fn preview_callbacks_only_run_while_open_and_slider_drag_does_not_dismiss() {
        let ctx = Context::default();
        crate::design::setup(&ctx);
        let mut level = 1.;
        let view = vec2(884., 600.);
        assert!(frame(&ctx, &mut level, vec![]).1.is_empty());
        let _ = frame(&ctx, &mut level, click(anchor(view).center()));
        assert!(is_open(&ctx));
        let _ = frame(&ctx, &mut level, vec![]);
        let (_, cells) = frame(&ctx, &mut level, vec![]);
        assert_eq!(cells.len(), NAMES.len());
        let popup = Rect::from_min_size(
            anchor(view).right_bottom() + vec2(-gallery_size(view).x, GAP),
            gallery_size(view),
        );
        let bar = layout(popup).strength;
        let a = bar.center();
        let b = pos2(a.x, bar.top() + 19.);
        for events in [
            vec![Event::PointerMoved(a), press(a, true)],
            vec![Event::PointerMoved(b)],
            vec![press(b, false)],
        ] {
            assert!(frame(&ctx, &mut level, events).0.is_none());
            assert!(is_open(&ctx));
        }
        assert_eq!(level, LIMIT);
        let choice = frame(&ctx, &mut level, click(cells[9].center())).0;
        assert_eq!(choice, Some(9));
        assert!(!is_open(&ctx));
        assert!(frame(&ctx, &mut level, vec![]).1.is_empty());
    }
}
