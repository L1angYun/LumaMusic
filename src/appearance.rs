//! Desktop preferences. Keep library actions visible as the settings scroll.
use super::*;

fn section<const N: usize>(
    ui: &mut Ui,
    title: &str,
    height: f32,
    glass: bool,
    reduced: bool,
) -> [Rect; N] {
    let width = (ui.available_width() - 12.).max(1.);
    let (_, heading) = ui.allocate_space(vec2(width, 30.));
    label(
        ui,
        heading.left() + 2.,
        heading.top() + 11.,
        title,
        14.,
        1,
        DIM,
        width,
    );
    let (_, area) = ui.allocate_space(vec2(width, height * N as f32));
    if glass {
        crate::glass::surface(
            ui,
            area,
            17.,
            Color32::from_rgba_unmultiplied(38, 44, 56, 176),
            if reduced { 0. } else { 0.3 },
        );
    } else {
        ui.painter().rect_filled(area, 15., PANEL);
    }
    std::array::from_fn(|i| {
        let row =
            rect(area.left(), area.top() + height * i as f32, width, height).shrink2(vec2(20., 0.));
        if i > 0 {
            ui.painter().line_segment(
                [row.left_top(), row.right_top()],
                Stroke::new(1_f32, pale(16)),
            );
        }
        row
    })
}

pub(super) fn caption(ui: &Ui, row: Rect, title: &str, description: &str, control_width: f32) {
    let width = row.width() - control_width - 16.;
    let y = row.center().y;
    label(ui, row.left(), y - 11., title, 16., 1, FG, width);
    label(ui, row.left(), y + 12., description, 13., 0, DIM, width);
}

fn toggle(ui: &mut Ui, row: Rect, title: &str, description: &str, value: &mut bool) -> bool {
    caption(ui, row, title, description, 50.);
    let response = ui.place(
        center(row.right() - 25., row.center().y, 50., 32.),
        miuix::Switch::new(value),
    );
    response.widget_info(|| {
        WidgetInfo::selected(WidgetType::Checkbox, response.enabled(), *value, title)
    });
    response.changed()
}

fn intensity(ui: &mut Ui, row: Rect, value: &mut f32, reduced: bool) -> bool {
    let width = (row.width() * 0.3).clamp(154., 270.);
    let description = if reduced {
        "已暂停，关闭「减少动态效果」后按此强度恢复"
    } else {
        "调整沉浸播放画面随音乐变化的幅度，不影响音量"
    };
    caption(ui, row, "音频响应强度", description, width + 58.);
    let track = center(row.right() - 58. - width / 2., row.center().y, width, 26.);
    let response = ui.place(
        track,
        miuix::Slider::new(value, 0.0..=1.5)
            .width(width)
            .thickness(22.)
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
        14.,
        1,
        if reduced { DIM } else { ACC },
        54.,
    );
    response
        .on_hover_text("可调范围 0%–150%，选中后用左右键微调")
        .changed()
}

fn scene_rate(ui: &mut Ui, row: Rect, fps: &mut u16, reduced: bool, glass: bool) -> bool {
    const RATES: [u16; 4] = [30, 60, 120, 0];
    let mut selected = RATES.into_iter().position(|rate| rate == *fps).unwrap_or(1);
    let description = if reduced {
        "减少动态时保留所选帧率"
    } else {
        "沉浸播放动画的目标帧率"
    };
    // Each segment reserves 16 points on both sides of its label.
    let width = (row.width() * 0.5).clamp(378., 410.);
    caption(ui, row, "沉浸帧率", description, width);
    let track = center(row.right() - width / 2., row.center().y, width, 38.);
    let mut selector = ui.new_child(
        UiBuilder::new()
            .id_salt("settings-scene-rate")
            .max_rect(track)
            .layout(Layout::left_to_right(Align::Center)),
    );
    if reduced {
        selector.style_mut().animation_time = 0.;
    }
    let response = selector.add(
        miuix::GlassTabRow::new(&mut selected, &["30", "60", "120", "跟随屏幕"])
            .segmented(true)
            .width(width)
            .height(track.height())
            .tab_gap(0.)
            .track_color(Color32::from_rgb(22, 26, 33))
            .stroke(glass)
            .surface_alpha(f32::from(glass))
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
        label(
            ui,
            r.left(),
            r.top() + 20.,
            "设置",
            28.,
            2,
            FG,
            r.width() - 300.,
        );
        if pill(
            ui,
            rect(r.right() - 292., r.top() + 1., 136., 36.),
            Some(S::Link),
            "找回文件",
            false,
        ) {
            self.find_moved();
        }
        if pill(
            ui,
            rect(r.right() - 148., r.top() + 1., 148., 36.),
            Some(S::Import),
            "批量匹配歌词",
            false,
        ) {
            self.scan_lyrics();
        }

        let body = Rect::from_min_max(r.left_top() + vec2(0., 48.), r.max);
        let mut panel = ui.new_child(
            UiBuilder::new()
                .id_salt("settings-body")
                .max_rect(body)
                .layout(Layout::top_down(Align::Min)),
        );
        panel.set_clip_rect(ui.clip_rect().intersect(body));
        panel.spacing_mut().item_spacing.y = 0.;
        let height = (r.height() * 0.12).clamp(60., 72.);
        ScrollArea::vertical()
            .id_salt("settings-scroll")
            .auto_shrink([false; 2])
            .max_height(body.height())
            .show(&mut panel, |ui| {
                let [device, offset] =
                    section::<2>(ui, "音频输出", height.max(66.), self.glass, self.reduced);
                self.output_rows(ui, device, offset);

                ui.add_space(16.);
                let [glass, response, rate, motion, refresh] =
                    section::<5>(ui, "外观与动态", height, self.glass, self.reduced);
                self.dirty |= toggle(
                    ui,
                    glass,
                    "液态玻璃",
                    "为面板与控件添加半透明质感和边缘高光",
                    &mut self.glass,
                );
                self.dirty |= intensity(ui, response, &mut self.intensity, self.reduced);
                self.dirty |= scene_rate(ui, rate, &mut self.scene_fps, self.reduced, self.glass);
                self.dirty |= toggle(
                    ui,
                    motion,
                    "减少动态效果",
                    "暂停背景流动和音频响应，关闭歌词弹性动画",
                    &mut self.reduced,
                );
                let mut steady = self.steady || self.steady_override;
                let note = if self.reduced {
                    "关闭「减少动态效果」后，曲库等前台页面按此设置刷新"
                } else {
                    "曲库等前台页面跟随屏幕刷新，减少亮度闪烁"
                };
                if toggle(ui, refresh, "稳定刷新", note, &mut steady) {
                    self.steady_override = false;
                    self.steady = steady;
                    self.dirty = true;
                }

                ui.add_space(16.);
                let [history, clear] =
                    section::<2>(ui, "本机记录", height, self.glass, self.reduced);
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
                    center(clear.right() - 47., clear.center().y, 94., 32.),
                    None,
                    "清除记录",
                    false,
                ) {
                    self.clear_history = true;
                }

                ui.add_space(22.);
                ui.label(
                    RichText::new(concat!(
                        "空格 播放或暂停    ·    左右键 快进或快退    ·    ",
                        "M 静音    ·    F11 全屏    ·    Esc 返回"
                    ))
                    .font(font(13., 0))
                    .color(DIM),
                );
                ui.add_space(7.);
                ui.add(
                    Label::new(
                        RichText::new(format!("数据目录    {}", library::data_dir().display()))
                            .font(font(13., 0))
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
                    13.,
                    0,
                    DIM,
                    about.width() - 210.,
                );
                ui.add_space(16.);
            });
    }
}
