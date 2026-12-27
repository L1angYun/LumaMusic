use egui::*;
pub use miuix::Symbol as S;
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
pub fn setup(ctx: &Context) {
    // Install the palette into the theme egui will keep after Windows delivers
    // the system theme on the first frame. Our custom surfaces are always dark.
    ctx.set_theme(Theme::Dark);
    miuix::Palette::DARK.accent(ACC).apply(ctx);
    let mut d = FontDefinitions::default();
    let fallback = d.families[&FontFamily::Proportional].clone();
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
    for (name, files) in [
        (
            "Regular",
            ["MiSans-Regular.ttf", "MiSans-Regular.otf", "msyh.ttc"],
        ),
        ("Bold", ["MiSans-Bold.ttf", "MiSans-Bold.otf", "msyhbd.ttc"]),
        (
            "Medium",
            ["MiSans-Medium.ttf", "MiSans-Medium.otf", "msyh.ttc"],
        ),
    ] {
        let mut fonts = fallback.clone();
        if let Some(data) = files.iter().find_map(|file| {
            font_dirs
                .iter()
                .find_map(|dir| std::fs::read(dir.join(file)).ok())
        }) {
            d.font_data
                .insert(name.into(), std::sync::Arc::new(FontData::from_owned(data)));
            fonts.insert(0, name.into());
        }
        d.families.insert(
            if name == "Regular" {
                FontFamily::Proportional
            } else {
                FontFamily::Name(name.into())
            },
            fonts,
        );
    }
    ctx.set_fonts(d);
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
    if max < 3. {
        return;
    }
    let mut job = egui::text::LayoutJob::simple_singleline(
        s.as_ref().replace(['\n', '\r'], " "),
        font(size, w),
        color,
    );
    job.wrap = egui::text::TextWrapping::truncate_at_width(max);
    let gal = ui.painter().layout_job(job);
    ui.painter()
        .galley(align.anchor_size(at, gal.size()).min, gal, color);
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
    ui.painter().rect_filled(r, r.height() / 2., bg);
    let mut c = r.center();
    if let Some(i) = ico {
        let offset = ui
            .painter()
            .layout_no_wrap(s.into(), font(14., 1), tint)
            .size()
            .x
            / 2.;
        draw(ui, c.x - offset - 4., c.y, 17., i, tint);
        c.x += 11.;
    }
    txt(
        ui,
        c,
        Align2::CENTER_CENTER,
        s,
        14.,
        1,
        tint,
        r.width() - 8.,
    );
    resp.clicked()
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
    let h = ui
        .ctx()
        .animate_bool(resp.id.with("on"), resp.hovered() || resp.dragged());
    let active = resp.dragged() || resp.clicked() || resp.drag_stopped();
    let t = if active {
        resp.interact_pointer_pos()
            .map(|p| (p.x - r.left()) / r.width())
            .unwrap_or(value)
    } else {
        value
    }
    .clamp(0., 1.);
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
    (active && (!commit || !resp.dragged())).then_some(t)
}
