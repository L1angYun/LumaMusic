use egui::*;
pub use miuix::Symbol as S;
use miuix::typography::{self, FontWeight};
use std::{borrow::Cow, path::PathBuf, sync::Arc};
pub const FG: Color32 = Color32::from_rgb(245, 247, 251);
pub const DIM: Color32 = Color32::from_rgb(166, 174, 191);
pub const QUIET: Color32 = Color32::from_rgb(132, 143, 162);
pub const ACC: Color32 = Color32::from_rgb(143, 186, 255);
pub const HEART: Color32 = Color32::from_rgb(255, 100, 125);
pub const BASE: Color32 = Color32::from_rgb(21, 23, 28);
pub const PANEL: Color32 = Color32::from_rgb(29, 32, 39);
pub const WHITE: Color32 = Color32::WHITE;
pub fn pale(a: u8) -> Color32 {
    Color32::from_white_alpha(a)
}
pub fn rect(x: f32, y: f32, w: f32, h: f32) -> Rect {
    Rect::from_min_size(pos2(x, y), vec2(w.max(1.), h.max(1.)))
}
pub fn center(x: f32, y: f32, w: f32, h: f32) -> Rect {
    Rect::from_center_size(pos2(x, y), vec2(w, h))
}

// The native renderer can consume Miuix's glyph meshes. Offscreen consumers
// of setup() retain the egui text shapes and their logical labels.
pub fn setup_native(ctx: &Context) {
    setup(ctx);
    typography::set_platform_metrics(ctx, cfg!(windows));
}

fn player_fonts(dirs: &[PathBuf]) -> FontDefinitions {
    let mut defs = FontDefinitions::default();
    let fallback = defs.families[&FontFamily::Proportional].clone();
    let mut load = |files: &[&'static str]| {
        files.iter().find_map(|&file| {
            let data = dirs.iter().find_map(|dir| {
                let bytes = std::fs::read(dir.join(file)).ok()?;
                let face = typography::font_from_bytes(bytes, 0)?;
                typography::font_has_glyph(&face, '歌').then_some(face)
            })?;
            defs.font_data.insert(file.into(), Arc::new(data));
            Some(file)
        })
    };
    let regular = load(&["MiSans-Regular.ttf", "MiSans-Regular.otf"]);
    let medium = load(&["MiSans-Medium.ttf", "MiSans-Medium.otf"]);
    let bold = load(&["MiSans-Bold.ttf", "MiSans-Bold.otf"]);
    // Regular and Medium can share a single installed face, including the
    // large fallback collection. Preserve an actual bold face when available.
    let primary = regular.or(medium);
    let normal = primary.or_else(|| load(&["msyh.ttc"]));
    let bold = bold.or_else(|| load(&["msyhbd.ttc"])).or(medium).or(normal);
    for (weight, family, face) in [
        (FontWeight::Normal, FontFamily::Proportional, normal),
        (
            FontWeight::Medium,
            FontFamily::Name("Medium".into()),
            medium.or(normal),
        ),
        (FontWeight::Bold, FontFamily::Name("Bold".into()), bold),
    ] {
        let mut stack = fallback.clone();
        if let Some(face) = face {
            stack.insert(0, face.into());
        }
        if primary.is_some() {
            defs.families.insert(weight.family(), stack.clone());
        }
        defs.families.insert(family, stack);
    }
    defs
}

pub fn setup(ctx: &Context) {
    // Install the palette into the theme egui will keep after Windows delivers
    // the system theme on the first frame. Our custom surfaces are always dark.
    ctx.set_theme(Theme::Dark);
    miuix::Palette::DARK.accent(ACC).apply(ctx);
    // Windows supports both system and per-user fonts, including installations
    // on volumes other than the default system drive.
    let font_dirs: Vec<_> = [
        ("WINDIR", "Fonts"),
        ("LOCALAPPDATA", "Microsoft/Windows/Fonts"),
    ]
    .into_iter()
    .filter_map(|(var, sub)| {
        std::env::var_os(var).map(|path| std::path::PathBuf::from(path).join(sub))
    })
    .collect();
    ctx.set_fonts(player_fonts(&font_dirs));
    ctx.style_mut(|s| {
        s.visuals.hyperlink_color = ACC;
        s.visuals.widgets.inactive.weak_bg_fill = Color32::from_rgb(43, 47, 56);
        s.visuals.widgets.inactive.bg_fill = Color32::from_rgb(43, 47, 56);
        s.visuals.widgets.hovered.weak_bg_fill = Color32::from_rgb(55, 61, 75);
        s.visuals.widgets.active.weak_bg_fill = Color32::from_rgb(61, 73, 94);
        s.visuals.widgets.noninteractive.fg_stroke.color = FG;
        s.visuals.widgets.inactive.fg_stroke.color = FG;
        s.visuals.widgets.hovered.fg_stroke.color = FG;
        s.visuals.widgets.active.fg_stroke.color = FG;
        for widget in [
            &mut s.visuals.widgets.active,
            &mut s.visuals.widgets.inactive,
            &mut s.visuals.widgets.hovered,
            &mut s.visuals.widgets.open,
        ] {
            widget.corner_radius = 10.into();
        }
        s.visuals.window_fill = Color32::from_rgb(36, 40, 49);
        s.visuals.window_stroke = Stroke::new(1_f32, pale(24));
        s.text_styles
            .insert(TextStyle::Body, FontId::proportional(15.));
        s.text_styles
            .insert(TextStyle::Button, FontId::proportional(14.));
        s.spacing.interact_size = vec2(36., 30.);
        s.interaction.selectable_labels = false;
    });
}
pub fn font(size: f32, w: u8) -> FontId {
    FontId::new(
        size,
        match w {
            2 => FontFamily::Name("Bold".into()),
            1 => FontFamily::Name("Medium".into()),
            _ => FontFamily::Proportional,
        },
    )
}

/// Keep measurement, ellipsis placement and painting on the same shaped text.
pub(crate) struct LabelLayout {
    galley: Arc<Galley>,
    platform_offset: Option<Vec2>,
}

impl LabelLayout {
    pub(crate) fn width(&self) -> f32 {
        self.galley.size().x.min(self.galley.job.wrap.max_width)
    }

    pub(crate) fn elided(&self) -> bool {
        self.galley.elided
    }

    pub(crate) fn single_line(
        ui: &Ui,
        s: &str,
        size: f32,
        w: u8,
        color: Color32,
        max: f32,
    ) -> Self {
        let text = if s.contains(['\n', '\r']) {
            Cow::Owned(s.replace(['\n', '\r'], " "))
        } else {
            Cow::Borrowed(s)
        };
        Self::layout(
            ui,
            text,
            size,
            w,
            color,
            text::TextWrapping::truncate_at_width(max),
        )
    }

    fn layout(
        ui: &Ui,
        text: Cow<'_, str>,
        size: f32,
        w: u8,
        color: Color32,
        wrap: text::TextWrapping,
    ) -> Self {
        let style = typography::uses_platform_metrics(ui).then(|| {
            let style = typography::TextStyle::new(size);
            match w {
                2 => style.bold(),
                1 => style.medium(),
                _ => style,
            }
        });
        let mut job = if let Some(style) = style {
            style.layout_job(ui, &text, color, wrap.max_width)
        } else {
            text::LayoutJob::simple_singleline(text.into_owned(), font(size, w), color)
        };
        job.break_on_newline = wrap.max_rows > 1;
        job.wrap = wrap;
        let galley = ui.painter().layout_job(job);
        let platform_offset = style.map(|style| style.galley_offset(ui, &galley));
        Self {
            galley,
            platform_offset,
        }
    }

    pub(crate) fn paint(self, ui: &Ui, at: Pos2, align: Align2, color: Color32) {
        let origin = align.anchor_size(at, self.galley.size()).min;
        let max = self.galley.job.wrap.max_width;
        // egui keeps an ellipsis even when the slot is narrower than one
        // glyph. Only split the draw batch for runs near the horizontal limit.
        let clipped;
        let painter = if self.elided() || self.galley.size().x + 1. / ui.pixels_per_point() >= max {
            let bounds = align.anchor_size(at, vec2(max, 0.));
            let mut clip = ui.clip_rect();
            clip.min.x = clip.min.x.max(bounds.left());
            clip.max.x = clip.max.x.min(bounds.right());
            if !clip.is_positive() {
                return;
            }
            clipped = ui.painter_at(clip);
            &clipped
        } else {
            ui.painter()
        };
        self.paint_at(painter, origin, color);
    }

    fn paint_at(self, painter: &Painter, origin: Pos2, color: Color32) {
        if let Some(offset) = self.platform_offset {
            typography::paint_galley(painter, origin + offset, self.galley, color);
        } else {
            painter.galley(origin, self.galley, color);
        }
    }
}

/// A short qualifier often distinguishes recordings that share the same
/// title and cover. Keep it intact, with an ellipsis on the title itself.
fn split_recording(title: &str) -> Option<(&str, &str)> {
    let title = title.trim_end();
    let open = match title.chars().next_back()? {
        ')' => '(',
        '）' => '（',
        ']' => '[',
        '】' => '【',
        _ => return None,
    };
    let (head, tail) = title.split_at(title.rfind(open)?);
    let head = head.trim_end();
    (!head.is_empty() && (3..=28).contains(&tail.chars().take(29).count())).then_some((head, tail))
}

/// Returns the painted width and whether a full-title tooltip is useful.
pub(crate) fn recording_title(
    ui: &Ui,
    at: Pos2,
    text: &str,
    size: f32,
    weight: u8,
    color: Color32,
    width: f32,
) -> (f32, bool) {
    if width < 3. || text.is_empty() {
        return (0., !text.is_empty());
    }
    let make = |s: &str, w| LabelLayout::single_line(ui, s, size, weight, color, w);
    let full = make(text, width);
    let elided = full.elided();
    if elided && let Some((head, tail)) = split_recording(text) {
        let gap = size * 0.24;
        let suffix = make(tail, (width - gap - size * 3.).max(0.));
        let budget = width - suffix.width() - gap;
        if !suffix.elided() && budget >= size * 3. {
            let prefix = make(head, budget);
            let dx = prefix.width() + gap;
            let used = dx + suffix.width();
            prefix.paint(ui, at, Align2::LEFT_CENTER, color);
            suffix.paint(ui, at + vec2(dx, 0.), Align2::LEFT_CENTER, color);
            return (used, true);
        }
    }
    let used = full.width();
    full.paint(ui, at, Align2::LEFT_CENTER, color);
    (used, elided)
}

pub fn two_line_title(ui: &Ui, r: Rect, s: &str, color: Color32) {
    if !r.is_positive() || !ui.is_rect_visible(r) || s.is_empty() {
        return;
    }
    // Strip only the text/emoji presentation selectors in the displayed
    // title. Keep joiners, combining marks and ideographic variants intact.
    const PRESENTATION: [char; 2] = ['\u{fe0e}', '\u{fe0f}'];
    let text = if s.contains(PRESENTATION) {
        Cow::Owned(s.replace(PRESENTATION, ""))
    } else {
        Cow::Borrowed(s)
    };
    if text.is_empty() {
        return;
    }
    let wrap = text::TextWrapping {
        max_width: r.width(),
        max_rows: 2,
        ..Default::default()
    };
    LabelLayout::layout(ui, text, 14.5, 1, color, wrap).paint_at(&ui.painter_at(r), r.min, color);
}

#[allow(clippy::too_many_arguments)]
pub fn txt(
    ui: &Ui,
    at: Pos2,
    align: Align2,
    s: impl AsRef<str>,
    size: f32,
    w: u8,
    color: Color32,
    max: f32,
) {
    let s = s.as_ref();
    if max < 3. || s.is_empty() || !ui.is_visible() {
        return;
    }
    LabelLayout::single_line(ui, s, size, w, color, max).paint(ui, at, align, color);
}
#[allow(clippy::too_many_arguments)]
pub fn label(
    ui: &Ui,
    x: f32,
    y: f32,
    s: impl AsRef<str>,
    size: f32,
    w: u8,
    color: Color32,
    max: f32,
) {
    txt(ui, pos2(x, y), Align2::LEFT_CENTER, s, size, w, color, max)
}
pub fn draw(ui: &Ui, x: f32, y: f32, sz: f32, ico: S, tint: Color32) {
    ico.paint_weighted(ui.painter(), center(x, y, sz, sz), tint, 410.)
}
pub fn hit(ui: &mut Ui, r: Rect, id: impl std::hash::Hash) -> Response {
    ui.interact(r, ui.make_persistent_id(id), Sense::click())
        .on_hover_cursor(CursorIcon::PointingHand)
}
pub fn icon(ui: &mut Ui, x: f32, y: f32, sz: f32, ico: S, tint: Color32, tip: &str) -> bool {
    let side = (sz + 12.).max(28.);
    let r = center(x, y, side, side);
    let resp = hit(ui, r, (tip, x.round() as i32, y.round() as i32));
    let hover = resp.hovered() || resp.has_focus();
    if hover {
        ui.painter().rect_filled(r, side / 2., pale(22));
    }
    if resp.has_focus() {
        ui.painter()
            .rect_stroke(r, side / 2., Stroke::new(1.5_f32, ACC), StrokeKind::Inside);
    }
    draw(
        ui,
        x,
        y,
        if resp.is_pointer_button_down_on() {
            sz * 0.91
        } else {
            sz
        },
        ico,
        if hover && tint == DIM { FG } else { tint },
    );
    resp.on_hover_text(tip).clicked()
}
pub fn pill(ui: &mut Ui, r: Rect, ico: Option<S>, s: &str, bright: bool) -> bool {
    pill_response(ui, r, ico, s, bright).clicked()
}
pub fn pill_response(ui: &mut Ui, r: Rect, ico: Option<S>, s: &str, bright: bool) -> Response {
    let resp = hit(ui, r, ("pill", s, r.left() as i32));
    let tint = if bright {
        Color32::from_rgb(23, 26, 32)
    } else {
        FG
    };
    let bg = match (bright, resp.hovered() || resp.has_focus()) {
        (true, true) => WHITE,
        (true, false) => FG,
        (false, true) => pale(43),
        _ => pale(23),
    };
    let surface = if resp.is_pointer_button_down_on() {
        r.shrink(1.)
    } else {
        r
    };
    ui.painter().rect_filled(surface, surface.height() / 2., bg);
    if resp.has_focus() {
        ui.painter().rect_stroke(
            r.expand(2.),
            r.height() / 2. + 2.,
            Stroke::new(1.5_f32, ACC),
            StrokeKind::Outside,
        );
    }
    let mut c = r.center();
    let max = r.width() - if ico.is_some() { 33. } else { 8. };
    if max >= 3. && ui.is_visible() {
        let line = LabelLayout::single_line(ui, s, 14., 1, tint, max);
        if let Some(i) = ico {
            let offset = line.width() * 0.5;
            draw(ui, c.x - offset - 4., c.y, 17., i, tint);
            c.x += 11.;
        }
        line.paint(ui, c, Align2::CENTER_CENTER, tint);
    } else if let Some(i) = ico {
        draw(ui, c.x, c.y, 17., i, tint);
    }
    resp
}
pub fn image_rect(ui: &Ui, r: Rect, texture: &TextureHandle, radius: f32, focus: f32) {
    let aspect = r.width() / r.height() / texture.aspect_ratio();
    let half = vec2(aspect.min(1.), aspect.recip().min(1.)) * 0.5;
    let uv = Rect::from_center_size(pos2(0.5, focus.clamp(half.y, 1. - half.y)), half * 2.);
    Image::new(texture)
        .uv(uv)
        .corner_radius(radius)
        .paint_at(ui, r);
}
pub fn gradient(ui: &Ui, r: Rect, left: Color32, right: Color32, vertical: bool) {
    let mut mesh = Mesh::default();
    for (p, c) in [
        (r.left_top(), left),
        (r.right_top(), if vertical { left } else { right }),
        (r.right_bottom(), right),
        (r.left_bottom(), if vertical { right } else { left }),
    ] {
        mesh.colored_vertex(p, c);
    }
    mesh.add_triangle(0, 1, 2);
    mesh.add_triangle(0, 2, 3);
    ui.painter().add(mesh);
}
pub fn clock_text(t: f32) -> String {
    let s = t.max(0.) as u32;
    format!("{}:{:02}", s / 60, s % 60)
}
pub fn texture(ctx: &Context, img: &image::RgbaImage) -> TextureHandle {
    ctx.load_texture(
        "cover",
        ColorImage::from_rgba_unmultiplied(
            [img.width() as usize, img.height() as usize],
            img.as_raw(),
        ),
        TextureOptions::LINEAR,
    )
}
pub fn brand(ui: &Ui, c: Pos2) {
    for (i, height) in [10., 19., 27., 17., 9.].into_iter().enumerate() {
        let x = c.x + (i as f32 - 2.) * 5.4;
        let col = [
            ACC,
            Color32::from_rgb(156, 179, 255),
            Color32::from_rgb(179, 169, 254),
            Color32::from_rgb(229, 165, 211),
            Color32::from_rgb(255, 180, 157),
        ][i];
        ui.painter()
            .rect_filled(center(x, c.y, 3.8, height), 2., col);
    }
}
/// One source of truth for both the dock and immersive rails. Pointer
/// movement previews a target. A keyboard adjustment commits immediately.
pub(crate) fn rail_input(ui: &Ui, resp: &Response, value: f32, volume: bool) -> Option<f32> {
    let label = if volume { "音量" } else { "播放进度" };
    resp.widget_info(|| WidgetInfo::slider(resp.enabled(), f64::from(value * 100.), label));
    if !resp.enabled() {
        return None;
    }
    if (resp.dragged() || resp.drag_stopped() || resp.clicked())
        && let Some(p) = resp.interact_pointer_pos()
    {
        return Some(((p.x - resp.rect.left()) / resp.rect.width().max(1.)).clamp(0., 1.));
    }
    if !resp.has_focus() {
        return None;
    }
    ui.memory_mut(|m| {
        m.set_focus_lock_filter(
            resp.id,
            EventFilter {
                horizontal_arrows: true,
                vertical_arrows: true,
                ..Default::default()
            },
        )
    });
    ui.input_mut(|i| {
        let mut key = |k| i.consume_key(Modifiers::NONE, k);
        let step = if volume { 0.05 } else { 0.01 };
        let next = if key(Key::ArrowLeft) || key(Key::ArrowDown) {
            value - step
        } else if key(Key::ArrowRight) || key(Key::ArrowUp) {
            value + step
        } else if key(Key::Home) {
            0.
        } else if key(Key::End) {
            1.
        } else {
            return None;
        };
        Some(next.clamp(0., 1.))
    })
}

pub fn slider(
    ui: &mut Ui,
    r: Rect,
    id: &'static str,
    value: f32,
    color: Color32,
    base: f32,
    commit: bool,
) -> Option<f32> {
    let resp = ui
        .interact(r, ui.make_persistent_id(id), Sense::click_and_drag())
        .on_hover_cursor(CursorIcon::PointingHand);
    let hot = resp.hovered() || resp.dragged() || resp.has_focus();
    let h = if ui.style().animation_time <= 0. {
        f32::from(hot)
    } else {
        ui.ctx()
            .animate_bool_with_time(resp.id.with("on"), hot, 0.14)
    };
    let update = rail_input(ui, &resp, value, id == "vol");
    let t = update.unwrap_or(value).clamp(0., 1.);
    let bar = center(r.center().x, r.center().y, r.width(), base + 3. * h);
    ui.painter().rect_filled(bar, 6., pale(51));
    let end = r.left() + r.width() * t;
    if t > 0. {
        ui.painter().rect_filled(
            Rect::from_min_max(bar.min, pos2(end, bar.bottom())),
            6.,
            color,
        );
    }
    if h > 0.05 {
        ui.painter()
            .circle_filled(pos2(end, bar.center().y), 5. * h, WHITE);
    }
    update.filter(|_| !commit || !resp.dragged() || resp.drag_stopped())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_short_recording_qualifier_survives_truncation() {
        assert_eq!(
            split_recording("Bridge (Live) "),
            Some(("Bridge", "(Live)"))
        );
        assert_eq!(
            split_recording("桥（和声伴奏）"),
            Some(("桥", "（和声伴奏）"))
        );
        assert_eq!(split_recording("桥【现场】"), Some(("桥", "【现场】")));
        for bare in ["[Intro]", "A name", "No [ending", "Empty ()"] {
            assert_eq!(split_recording(bare), None);
        }
        let ctx = Context::default();
        setup(&ctx);
        let mut results = vec![];
        let output = ctx.run(RawInput::default(), |ctx| {
            CentralPanel::default().frame(Frame::NONE).show(ctx, |ui| {
                for (i, (text, width)) in [
                    ("A walk across the entire city (Live)", 160.),
                    ("A walk across the entire city [Edit]", 160.),
                    ("A walk across the entire city [Edit]", 38.),
                    ("City (Live)", 190.),
                ]
                .into_iter()
                .enumerate()
                {
                    let (painted, cut) = recording_title(
                        ui,
                        pos2(5., 24. + 32. * i as f32),
                        text,
                        15.,
                        1,
                        FG,
                        width,
                    );
                    assert!(painted <= width + 0.01);
                    results.push(cut);
                }
            });
        });
        let drawn = output
            .shapes
            .iter()
            .filter_map(|s| match &s.shape {
                Shape::Text(t) => Some((t.galley.text(), t.galley.elided)),
                _ => None,
            })
            .collect::<Vec<_>>();
        assert_eq!(results, [true, true, true, false]);
        assert_eq!(drawn.len(), 6);
        assert_eq!(drawn[1], ("(Live)", false));
        assert_eq!(drawn[3], ("[Edit]", false));
        assert!(drawn[0].1 && drawn[2].1 && drawn[4].1);
        assert_eq!(drawn[5], ("City (Live)", false));
    }

    #[test]
    fn rail_keys_apply_to_only_the_focused_enabled_control() {
        let ctx = Context::default();
        let run = |volume: bool, enabled: bool, focus: bool, key: Option<Key>| {
            let mut result = None;
            let events = key
                .into_iter()
                .map(|key| Event::Key {
                    key,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: Modifiers::NONE,
                })
                .collect();
            let _ = ctx.run(
                RawInput {
                    events,
                    ..Default::default()
                },
                |ctx| {
                    CentralPanel::default().show(ctx, |ui| {
                        if !enabled {
                            ui.disable();
                        }
                        let r = ui.interact(
                            rect(10., 10., 200., 26.),
                            Id::new("test-rail"),
                            Sense::click_and_drag(),
                        );
                        if focus {
                            r.request_focus()
                        } else {
                            r.surrender_focus()
                        }
                        result = rail_input(ui, &r, 0.5, volume);
                    });
                },
            );
            result
        };
        assert_eq!(run(false, true, true, None), None);
        for (volume, key, value) in [
            (true, Key::ArrowRight, 0.55),
            (false, Key::ArrowDown, 0.49),
            (false, Key::End, 1.),
            (true, Key::Home, 0.),
        ] {
            assert_eq!(run(volume, true, true, Some(key)), Some(value));
        }
        assert_eq!(run(true, true, false, Some(Key::ArrowUp)), None);
        assert_eq!(run(false, false, true, Some(Key::End)), None);
    }

    fn check_two_line_title(init: fn(&Context)) {
        let ctx = Context::default();
        init(&ctx);
        let r = rect(16., 12., 87., 47.);
        let long = "海边的夜晚与清晨，听一首很长很长的歌 Cafe\u{301} 👩\u{200d}🎤 漢\u{e0100}";
        for (source, expected, rows, elided) in [
            ("日\u{fe0e}落\u{fe0f}", "日落", 1, false),
            ("北风\n山海", "北风\n山海", 2, false),
            (long, long, 2, true),
        ] {
            let mut medium = font(14.5, 1);
            let (output, labels) = typography::MeshLabels::capture(|| {
                ctx.run(RawInput::default(), |ctx| {
                    CentralPanel::default().frame(Frame::NONE).show(ctx, |ui| {
                        if typography::uses_platform_metrics(ui) {
                            medium.family = FontWeight::Medium.family();
                        }
                        two_line_title(ui, r, source, ACC);
                        two_line_title(ui, r, "\u{fe0e}\u{fe0f}", FG);
                        label(ui, 16., 90., "A\u{fe0f}B", 14.5, 1, FG, 100.);
                    });
                })
            });
            let mut lines = output.shapes.iter().filter_map(|shape| {
                let galley = match &shape.shape {
                    Shape::Mesh(mesh) => labels.get(mesh)?,
                    Shape::Text(text) => text.galley.as_ref(),
                    _ => return None,
                };
                Some((shape, galley))
            });
            let (shape, title) = lines.next().unwrap();
            assert_eq!(shape.clip_rect, r);
            assert!(shape.shape.visual_bounding_rect().intersects(r));
            assert_eq!(title.text(), expected);
            assert_eq!(title.job.halign, Align::LEFT);
            assert_eq!(title.job.sections[0].format.font_id, medium);
            assert_eq!(title.job.sections[0].format.color, ACC);
            assert_eq!(title.rows.len(), rows);
            assert_eq!(title.elided, elided);
            if title.elided {
                assert_eq!(title.rows[1].glyphs.last().unwrap().chr, '…');
            }
            assert_eq!(lines.next().unwrap().1.text(), "A\u{fe0f}B");
            assert!(lines.next().is_none());
        }
    }

    #[test]
    fn egui_two_line_titles_clip_and_only_strip_presentation_selectors() {
        check_two_line_title(setup);
    }

    #[test]
    fn native_two_line_titles_clip_and_only_strip_presentation_selectors() {
        check_two_line_title(setup_native);
    }

    #[test]
    fn native_labels_keep_their_clips_across_dpi_changes() {
        let ctx = Context::default();
        setup_native(&ctx);
        let slots = [
            (Align2::LEFT_CENTER, 24., 0),
            (Align2::CENTER_CENTER, 148., 1),
            (Align2::RIGHT_CENTER, 272., 2),
        ];
        let title = "远山之上的星光\nLuma Music";
        for scale in [1., 1.25, 1.75, 1.] {
            let mut input = RawInput {
                screen_rect: Some(rect(0., 0., 300., 70.)),
                ..Default::default()
            };
            input
                .viewports
                .get_mut(&ViewportId::ROOT)
                .unwrap()
                .native_pixels_per_point = Some(scale);
            let mut native = false;
            let (output, labels) = typography::MeshLabels::capture(|| {
                ctx.run(input, |ctx| {
                    CentralPanel::default().frame(Frame::NONE).show(ctx, |ui| {
                        native = cfg!(windows)
                            && ui.fonts(|fonts| {
                                fonts.lock().fonts.definitions().families[&FontFamily::Proportional]
                                    .first()
                                    .is_some_and(|name| name.starts_with("MiSans-"))
                            });
                        assert_eq!(typography::uses_platform_metrics(ui), native);
                        for (align, x, weight) in slots {
                            txt(ui, pos2(x, 35.), align, title, 16., weight, FG, 56.);
                        }
                    });
                })
            });
            let mut count = 0;
            for shape in &output.shapes {
                let line = match &shape.shape {
                    Shape::Mesh(mesh) => labels.get(mesh),
                    Shape::Text(text) => Some(text.galley.as_ref()),
                    _ => None,
                };
                let Some(line) = line else { continue };
                assert_eq!(line.text(), "远山之上的星光 Luma Music");
                assert_eq!(line.pixels_per_point, scale);
                assert!(line.elided && line.rows.len() == 1);
                assert_eq!(line.rows[0].glyphs.last().unwrap().chr, '…');
                let (align, x, weight) = slots[count];
                let family = if native {
                    [FontWeight::Normal, FontWeight::Medium, FontWeight::Bold][count].family()
                } else {
                    font(16., weight).family
                };
                assert_eq!(line.job.sections[0].format.font_id.family, family);
                let bounds = align.anchor_size(pos2(x, 35.), vec2(56., 0.));
                assert_eq!(shape.clip_rect.x_range(), bounds.x_range());
                count += 1;
            }
            assert_eq!(count, slots.len());
        }
    }

    #[test]
    fn native_renderer_falls_back_for_every_weight_without_system_fonts() {
        let ctx = Context::default();
        setup_native(&ctx);
        ctx.set_fonts(player_fonts(&[]));
        let output = ctx.run(RawInput::default(), |ctx| {
            CentralPanel::default().frame(Frame::NONE).show(ctx, |ui| {
                assert!(!typography::uses_platform_metrics(ui));
                for weight in 0..=2 {
                    label(
                        ui,
                        10.,
                        20. + f32::from(weight) * 25.,
                        "Luma",
                        14.,
                        weight,
                        FG,
                        90.,
                    );
                }
            });
        });
        let lines = output.shapes.iter().filter(|s| {
            matches!(&s.shape,
                Shape::Text(text) if text.galley.text() == "Luma" && !text.galley.elided
            )
        });
        assert_eq!(lines.count(), 3);
    }
}
