//! Desktop preferences. Keep library actions visible as the settings scroll.
use super::*;

const HEADING: f32 = SPACE_32;
const GROUP_GAP: f32 = SPACE_12;
const GUTTER: f32 = SPACE_16;

fn settings_scroll(reduced: bool) -> miuix::OverscrollArea<false> {
    miuix::OverscrollArea::vertical()
        .id_salt("settings-scroll")
        .overscroll_enabled(!reduced)
        .line_wheel()
        .scroll_bar(miuix::VerticalScrollBar::new())
}

fn row_height(viewport: f32) -> f32 {
    // Leave room for the bottom bevel when the first two groups fit.
    ((viewport - 2. * HEADING - GROUP_GAP - 10.) / 8.)
        .floor()
        .clamp(58., 68.)
}

fn notes_preview(notes: &str, limit: usize) -> String {
    let mut chars = notes.trim().chars();
    let preview: String = chars.by_ref().take(limit).collect();
    if chars.next().is_some() {
        format!("{preview}…")
    } else {
        preview
    }
}

fn section<const N: usize>(
    ui: &mut Ui,
    symbol: S,
    title: &str,
    height: f32,
    glass: bool,
    reduced: bool,
) -> [Rect; N] {
    let width = (ui.available_width() - GUTTER).max(1.);
    let (_, heading) = ui.allocate_space(vec2(width, HEADING));
    let y = heading.center().y - 3.;
    draw(ui, heading.left() + 11., y, ICON_BUTTON, symbol, ACC);
    label(
        ui,
        heading.left() + 27.,
        y,
        title,
        TYPE_ROW,
        WEIGHT_MEDIUM,
        FG,
        width - 27.,
    );
    let (_, area) = ui.allocate_space(vec2(width, height * N as f32));
    if glass {
        crate::glass::surface(
            ui,
            ("settings", title),
            area,
            RADIUS_PANEL,
            PANEL.blend(ACC.gamma_multiply(0.05)).gamma_multiply(0.85),
            if reduced { 0. } else { MOTION_STANDARD },
        );
    } else {
        ui.painter().rect_filled(area, RADIUS_PANEL, PANEL);
    }
    let inset = if width < 740. { SPACE_16 } else { SPACE_24 };
    std::array::from_fn(|i| {
        let row = rect(area.left(), area.top() + height * i as f32, width, height)
            .shrink2(vec2(inset, 0.));
        if i > 0 {
            ui.painter().line_segment(
                [row.left_top(), row.right_top()],
                Stroke::new(1. / ui.pixels_per_point(), pale(23)),
            );
        }
        row
    })
}

pub(super) fn controls_width(row: Rect) -> f32 {
    // Four native segments each reserve 16 points on either side of the label.
    (row.width() * 0.62).clamp(386., 432.)
}

pub(super) fn slider_colors(ui: &Ui) -> miuix::SliderColors {
    miuix::SliderColors {
        background: pale(36),
        disabled_background: pale(24),
        ..miuix::SliderColors::of(ui)
    }
}

pub(super) fn caption(ui: &Ui, row: Rect, title: &str, description: &str, control_width: f32) {
    let width = row.width() - control_width - SPACE_16;
    let y = row.center().y;
    label(
        ui,
        row.left(),
        y - 10.,
        title,
        TYPE_ROW,
        WEIGHT_MEDIUM,
        FG,
        width,
    );
    label(
        ui,
        row.left(),
        y + 11.,
        description,
        TYPE_META,
        WEIGHT_REGULAR,
        DIM,
        width,
    );
}

fn toggle(ui: &mut Ui, row: Rect, title: &str, description: &str, value: &mut bool) -> bool {
    // Register the larger target first. The native track and draggable thumb
    // retain pointer priority and provide the only keyboard stop for this row.
    // The scrollbar reserves a 24-point touch strip at the right edge.
    let bounds = row.expand2(vec2(8., -3.));
    let body = ui
        .interact(
            bounds,
            ui.make_persistent_id(("settings-toggle", title)),
            Sense::click() - Sense::focusable_noninteractive(),
        )
        .on_hover_cursor(CursorIcon::PointingHand);
    let highlight = ui.painter().add(Shape::Noop);
    let mut end = ui.new_child(
        UiBuilder::new()
            .id_salt(("settings-switch", title))
            .max_rect(row)
            .layout(Layout::right_to_left(Align::Center)),
    );
    let colors = miuix::SwitchColors {
        unchecked_track: pale(51),
        ..miuix::SwitchColors::of(ui)
    };
    let response = end.add(
        miuix::Switch::new(value)
            .reverse_direction(false)
            .colors(colors),
    );
    if body.clicked() && !response.changed() {
        *value = !*value;
        ui.ctx().request_repaint();
    }
    if body.hovered() || response.hovered() || response.has_focus() {
        let down = body.is_pointer_button_down_on() || response.is_pointer_button_down_on();
        ui.painter().set(
            highlight,
            Shape::rect_filled(bounds, RADIUS_CARD, pale(if down { 22 } else { 11 })),
        );
    }
    caption(ui, row, title, description, 50.);
    response.widget_info(|| {
        WidgetInfo::selected(WidgetType::Checkbox, response.enabled(), *value, title)
    });
    response.changed() || body.clicked()
}

fn intensity(ui: &mut Ui, row: Rect, value: &mut f32, reduced: bool) -> bool {
    let width = controls_width(row) - 58.;
    let description = if reduced {
        "动态已暂停，恢复后生效"
    } else {
        "调节画面律动，不影响音量"
    };
    caption(ui, row, "音频响应强度", description, width + 58.);
    let track = center(row.right() - 58. - width / 2., row.center().y, width, 26.);
    let response = ui.place(
        track,
        miuix::Slider::new(value, 0.0..=1.5)
            .width(width)
            .colors(slider_colors(ui))
            .thickness(20.)
            .key_points(&[1.])
            .show_key_points(true)
            .steps(149),
    );
    response.widget_info(|| {
        WidgetInfo::slider(
            response.enabled(),
            f64::from(*value) * 100.,
            "音频响应强度（%）",
        )
    });
    txt(
        ui,
        row.right_center(),
        Align2::RIGHT_CENTER,
        format!("{:.0}%", *value * 100.),
        TYPE_UI,
        WEIGHT_MEDIUM,
        if reduced { DIM } else { ACC },
        54.,
    );
    response
        .on_hover_text("可调范围 0%–150%，选中后用左右键微调")
        .changed()
}

fn scene_rate(ui: &mut Ui, row: Rect, fps: &mut u16, reduced: bool, glass: bool) -> bool {
    const RATES: [u16; 4] = [30, 60, 120, 0];
    let mut selected = RATES.into_iter().position(|rate| rate == *fps).unwrap_or(3);
    let description = if reduced {
        "动态已暂停，恢复后生效"
    } else {
        "沉浸播放动画的目标帧率"
    };
    let width = controls_width(row);
    caption(ui, row, "沉浸帧率", description, width);
    let track = center(row.right() - width / 2., row.center().y, width, 38.);
    if glass {
        crate::glass::segmented_track(ui, "settings-scene-rate", track, reduced);
    } else {
        ui.painter().rect(
            track,
            track.height() * 0.5,
            BASE.blend(pale(14)),
            Stroke::new(1_f32, pale(18)),
            StrokeKind::Inside,
        );
    }
    let mut selector = ui.new_child(
        UiBuilder::new()
            .id_salt("settings-scene-rate")
            .max_rect(track)
            .layout(Layout::left_to_right(Align::Center)),
    );
    let response = selector.add(
        miuix::GlassTabRow::new(&mut selected, &["30", "60", "120", "跟随屏幕"])
            .segmented(true)
            .width(width)
            .height(track.height())
            .tab_gap(0.)
            .track_color(Color32::TRANSPARENT)
            .indicator_color(ACC.gamma_multiply(0.24))
            .stroke(false)
            .surface_alpha(0.)
            .dynamic_color(true)
            .shadow(false),
    );
    if response.changed() {
        *fps = RATES[selected];
    }
    response.changed()
}

impl App {
    pub(super) fn settings(&mut self, ui: &mut Ui, r: Rect) {
        page_title(ui, r.left(), r.top(), "设置", r.width() - 300.);
        if pill(
            ui,
            rect(r.right() - 292., r.top() + 1., 136., CONTROL_HEIGHT),
            Some(S::Link),
            "找回文件",
            false,
        ) {
            self.find_moved();
        }
        if pill(
            ui,
            rect(r.right() - 148., r.top() + 1., 148., CONTROL_HEIGHT),
            Some(S::Import),
            "批量匹配歌词",
            false,
        ) {
            self.scan_lyrics();
        }

        // Keep the scroll bar in the page margin so the header actions, cards
        // and footer share the same right edge regardless of scroll position.
        let body = Rect::from_min_max(r.left_top() + vec2(0., 48.), r.max + vec2(GUTTER, 0.));
        let mut panel = ui.new_child(
            UiBuilder::new()
                .id_salt("settings-body")
                .max_rect(body)
                .layout(Layout::top_down(Align::Min)),
        );
        panel.set_clip_rect(ui.clip_rect().intersect(body));
        panel.spacing_mut().item_spacing.y = 0.;
        if self.reduced {
            panel.style_mut().animation_time = 0.;
        }
        let height = row_height(body.height());
        settings_scroll(self.reduced).show(&mut panel, |ui| {
            let [device, offset] = section::<2>(
                ui,
                S::VolumeHigh,
                "音频输出",
                height,
                self.glass,
                self.reduced,
            );
            self.output_rows(ui, device, offset);

            ui.add_space(GROUP_GAP);
            let [glass, response, rate, motion, refresh, backdrop] =
                section::<6>(ui, S::Theme, "外观与动态", height, self.glass, self.reduced);
            self.dirty |= toggle(
                ui,
                glass,
                "液态玻璃",
                "为面板和控件添加半透明效果与边缘高光",
                &mut self.glass,
            );
            self.dirty |= intensity(ui, response, &mut self.intensity, self.reduced);
            self.dirty |= scene_rate(ui, rate, &mut self.scene_fps, self.reduced, self.glass);
            self.dirty |= toggle(
                ui,
                motion,
                "减少动态效果",
                "暂停背景和唱片动画，关闭歌词弹性滚动",
                &mut self.reduced,
            );
            let mut steady = self.steady || self.steady_override;
            let note = if self.reduced {
                "关闭「减少动态效果」后生效"
            } else {
                "曲库等前台页面跟随屏幕刷新，减少闪烁"
            };
            if toggle(ui, refresh, "稳定刷新", note, &mut steady) {
                self.steady_override = false;
                self.steady = steady;
                self.dirty = true;
            }
            self.dirty |= self.background_row(ui, backdrop);

            ui.add_space(GROUP_GAP);
            let [history, clear] =
                section::<2>(ui, S::Clock, "本机记录", height, self.glass, self.reduced);
            if toggle(
                ui,
                history,
                "记录播放历史",
                "本地和个人服务器的播放记录仅用于本机统计",
                &mut self.remember,
            ) {
                self.history_index = None;
                self.dirty = true;
            }
            caption(
                ui,
                clear,
                "清除播放历史",
                "清除播放记录，保留曲库与歌单",
                94.,
            );
            if pill(
                ui,
                center(
                    clear.right() - 47.,
                    clear.center().y,
                    94.,
                    CONTROL_HEIGHT_SMALL,
                ),
                None,
                "清除记录",
                false,
            ) {
                self.clear_history = true;
            }

            ui.add_space(GROUP_GAP);
            if self.online_update.is_enabled() {
                self.updates_section(ui, height);
            }

            ui.add_space(SPACE_16);
            ui.set_max_width((ui.available_width() - GUTTER).max(1.));
            ui.label(
                RichText::new(concat!(
                    "空格 播放或暂停    ·    左右键 快进或快退    ·    ",
                    "M 静音    ·    F11 全屏    ·    Esc 返回"
                ))
                .font(font(TYPE_META, WEIGHT_REGULAR))
                .color(DIM),
            );
            ui.add_space(7.);
            ui.add(
                Label::new(
                    RichText::new(format!("数据目录    {}", library::data_dir().display()))
                        .font(font(TYPE_META, WEIGHT_REGULAR))
                        .color(DIM),
                )
                .wrap()
                .selectable(true),
            );
            ui.add_space(15.);
            let (_, about) = ui.allocate_space(vec2(ui.available_width(), 34.));
            if pill(
                ui,
                rect(about.left(), about.top(), 184., 34.),
                Some(S::Link),
                concat!("Luma Music  ", env!("CARGO_PKG_VERSION")),
                false,
            ) {
                ui.ctx()
                    .open_url(OpenUrl::new_tab("https://github.com/L1angYun/LumaMusic"));
            }
            label(
                ui,
                about.left() + 204.,
                about.center().y,
                format!("图形后端    {}", self.fx.backend()),
                TYPE_META,
                WEIGHT_REGULAR,
                DIM,
                about.width() - 210.,
            );
            ui.add_space(6.);
            let font_credit = ui.add(
                Label::new(
                    RichText::new("字体    MiSans（© Xiaomi）")
                        .font(font(TYPE_META, WEIGHT_REGULAR))
                        .color(DIM),
                )
                .sense(Sense::click()),
            );
            if font_credit.clicked() {
                ui.ctx()
                    .open_url(OpenUrl::new_tab("https://hyperos.mi.com/font/"));
            }
            ui.add_space(16.);
        });
    }

    /// Software update controls live in settings; checks and downloads run off
    /// the UI thread and only a verified setup is ever handed to the installer.
    fn updates_section(&mut self, ui: &mut Ui, height: f32) {
        let [auto_row, action_row] = section::<2>(
            ui,
            S::AppUpdate,
            "软件更新",
            height,
            self.glass,
            self.reduced,
        );
        let mut auto = self.online_update.auto_check();
        if toggle(
            ui,
            auto_row,
            "启动时自动检查",
            "只查询 GitHub Releases，不会自动下载或安装",
            &mut auto,
        ) {
            self.online_update.set_auto_check(auto);
            self.dirty = true;
        }
        let offered = self.online_update.available().cloned();
        caption(
            ui,
            action_row,
            "更新状态",
            &self.online_update.summary(),
            216.,
        );
        let y = action_row.center().y;
        if let Some(offered) = &offered
            && pill(
                ui,
                center(action_row.right() - 170., y, 92., 32.),
                Some(S::Link),
                "查看发布",
                false,
            )
        {
            ui.ctx()
                .open_url(OpenUrl::new_tab(offered.release_url.as_str()));
        }
        let action = self.online_update.action_label();
        if self.online_update.can_action() {
            let icon = match action {
                "取消" => S::Close,
                "安装并重启" => S::Ok,
                "下载更新" | "重试下载" => S::Download,
                _ => S::AppUpdate,
            };
            if pill(
                ui,
                center(action_row.right() - 58., y, 116., 32.),
                Some(icon),
                action,
                true,
            ) {
                match action {
                    "取消" => self.online_update.cancel_download(),
                    "下载更新" | "重试下载" => self.online_update.start_download(ui.ctx()),
                    "安装并重启" => {
                        if let Err(error) = self.online_update.install(ui.ctx()) {
                            self.say(error);
                        }
                    }
                    _ => self.online_update.start_check(ui.ctx(), true),
                }
            }
        }
        if let Some(offered) = offered {
            let notes = notes_preview(&offered.notes, 420);
            if !notes.is_empty() {
                ui.add_space(8.);
                ui.add(
                    Label::new(
                        RichText::new(notes)
                            .font(font(TYPE_META, WEIGHT_REGULAR))
                            .color(DIM),
                    )
                    .wrap(),
                );
                ui.add_space(4.);
            }
        }
    }

    /// Settings row for the custom full-window background. Returns `true`
    /// when the picture changed so the caller can persist preferences.
    fn background_row(&mut self, ui: &mut Ui, row: Rect) -> bool {
        let has = self.background.is_some();
        let description = match &self.background {
            Some(background) => format!("已设置：{}", background.name()),
            None => "选一张本地图片铺满应用；不选则使用纯色".to_owned(),
        };
        let controls = 112. + if has { 8. + 72. } else { 0. };
        caption(ui, row, "背景图片", &description, controls);
        let y = row.center().y;
        let choose = center(row.right() - 56., y, 112., 32.);
        let mut changed = false;
        if pill(ui, choose, Some(S::Wallpaper), "选择图片", false)
            && let Some(path) = rfd::FileDialog::new()
                .add_filter("图片", &["png", "jpg", "jpeg", "webp", "bmp", "gif"])
                .pick_file()
        {
            match super::background::Background::load(ui.ctx(), &path) {
                Ok(background) => {
                    self.background = Some(background);
                    changed = true;
                }
                Err(err) => self.say(err),
            }
        }
        if has {
            let clear = center(choose.left() - 8. - 36., y, 72., 32.);
            if pill(ui, clear, None, "清除", false) {
                self.background = None;
                changed = true;
            }
        }
        changed
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn first_view_keeps_whole_rows_and_space_for_compact_captions() {
        for (viewport, rows) in [(366., 5.), (556., 7.)] {
            let height = row_height(viewport);
            assert!(height >= 58.);
            assert!(2. * HEADING + GROUP_GAP + rows * height <= viewport);
        }
        let row = rect(0., 0., 590., 58.);
        let controls = controls_width(row);
        assert!((controls - 6.) / 4. >= 4. * 15. + 32.);
        assert!(row.width() - controls - 16. >= 14. * 13.);
    }

    #[test]
    fn scrolling_preferences_keep_label_clicks_and_thumb_drags_separate() {
        let ctx = Context::default();
        crate::design::setup(&ctx);
        ctx.style_mut(|style| style.animation_time = 0.);
        let mut value = false;
        let mut frame = |events| {
            let mut bounds = Rect::NOTHING;
            let mut changed = false;
            let output = ctx.run(
                RawInput {
                    screen_rect: Some(rect(0., 0., 660., 180.)),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    CentralPanel::default().frame(Frame::NONE).show(ctx, |ui| {
                        let out = settings_scroll(true).show(ui, |ui| {
                            let [row] = section::<1>(ui, S::Theme, "外观与动态", 58., false, true);
                            bounds = row;
                            changed = toggle(ui, row, "液态玻璃", "半透明效果", &mut value);
                            ui.add_space(360.);
                        });
                        assert_eq!(out.scroll.state.offset.y, 0.);
                        assert_eq!(out.overscroll_offset, 0.);
                    });
                },
            );
            let thumb = output
                .shapes
                .iter()
                .find_map(|shape| match &shape.shape {
                    Shape::Circle(c) if bounds.contains(c.center) => Some(c.center),
                    _ => None,
                })
                .expect("visible switch thumb");
            (bounds, value, changed, thumb)
        };
        let button = |pos, pressed| Event::PointerButton {
            pos,
            pressed,
            button: PointerButton::Primary,
            modifiers: Modifiers::NONE,
        };
        let click = |pos| {
            vec![
                Event::PointerMoved(pos),
                button(pos, true),
                button(pos, false),
            ]
        };
        let (row, _, _, off) = frame(vec![]);
        let (bounds, value, changed, _) = frame(click(row.left_center() + vec2(20., 0.)));
        assert_eq!((bounds, value, changed), (row, true, true));
        let on = off + vec2(21., 0.);
        assert_eq!(frame(vec![]), (row, true, false, on));
        assert_eq!(
            frame(click(row.right_center() - vec2(24., 0.))),
            (row, false, true, off)
        );

        // Miuix registers the thumb before processing a track click. Give egui
        // the requested repaint to hit-test the next press at its new position.
        assert_eq!(frame(vec![]), (row, false, false, off));
        for (start, end, before) in [(off, on, false), (on, off, true)] {
            assert_eq!(
                frame(vec![Event::PointerMoved(start), button(start, true)]),
                (row, before, false, start)
            );
            assert_eq!(
                frame(vec![Event::PointerMoved(end)]),
                (row, before, false, end)
            );
            assert_eq!(frame(vec![button(end, false)]), (row, !before, true, end));
            assert_eq!(frame(vec![]), (row, !before, false, end));
        }
    }
}
