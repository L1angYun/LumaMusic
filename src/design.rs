use egui::*;
pub use miuix::Symbol as S;
use miuix::typography::{self, FontWeight};
use std::{
    borrow::Cow,
    collections::VecDeque,
    path::PathBuf,
    sync::{Arc, Weak},
};
pub const FG: Color32 = Color32::from_rgb(245, 247, 251);
pub const DIM: Color32 = Color32::from_rgb(166, 174, 191);
pub const QUIET: Color32 = Color32::from_rgb(132, 143, 162);
pub const ACC: Color32 = Color32::from_rgb(143, 186, 255);
pub const HEART: Color32 = Color32::from_rgb(255, 100, 125);
pub const BASE: Color32 = Color32::from_rgb(21, 23, 28);
pub const PANEL: Color32 = Color32::from_rgb(29, 32, 39);
pub const WINDOW: Color32 = Color32::from_rgb(36, 40, 49);
pub const CONTROL: Color32 = Color32::from_rgb(43, 47, 56);
pub const CONTROL_HOVER: Color32 = Color32::from_rgb(55, 61, 75);
pub const CONTROL_ACTIVE: Color32 = Color32::from_rgb(61, 73, 94);
pub const DOCK_FALLBACK: Color32 = Color32::from_rgb(33, 36, 44);
pub const GLASS_TINT: Color32 = Color32::from_rgb(18, 22, 31);
pub const OPTION_SELECTED: Color32 = Color32::from_rgb(44, 64, 84);
pub const GLASS_HIGHLIGHT: Color32 = Color32::from_rgb(189, 222, 255);
pub const SERVICE_MINT: Color32 = Color32::from_rgb(76, 217, 153);
pub const CLOSE_RED: Color32 = Color32::from_rgb(213, 60, 76);
pub const WARNING: Color32 = Color32::from_rgb(255, 180, 150);
pub const ON_BRIGHT: Color32 = Color32::from_rgb(23, 26, 32);
pub const NOTICE: Color32 = Color32::from_rgb(49, 55, 67);
pub const ARTWORK_FALLBACK: Color32 = Color32::from_rgb(54, 62, 80);
pub const BRAND_BLUE: Color32 = Color32::from_rgb(156, 179, 255);
pub const BRAND_VIOLET: Color32 = Color32::from_rgb(179, 169, 254);
pub const BRAND_PINK: Color32 = Color32::from_rgb(229, 165, 211);
pub const BRAND_WARM: Color32 = Color32::from_rgb(255, 180, 157);
pub const WHITE: Color32 = Color32::WHITE;
/// Shared elevation / control radii from DESIGN.md (`rounded`).
pub const RADIUS_WIDGET: u8 = 10;
pub const RADIUS_PANEL: f32 = 18.;
pub const RADIUS_DOCK: f32 = 29.;
/// Dock geometry and glass material tokens (see DESIGN.md glass baseline).
pub const DOCK_HEIGHT: f32 = 82.;
pub const DOCK_BOTTOM_GAP: f32 = 16.;
pub const DOCK_MAX_WIDTH: f32 = 1320.;
pub const DOCK_MARGIN_RATIO: f32 = 0.028;
pub const DOCK_MARGIN_MIN: f32 = 24.;
pub const DOCK_MARGIN_MAX: f32 = 46.;
pub const DOCK_SHADOW_ALPHA: u8 = 118;
pub const DOCK_SHADOW_OFFSET_Y: f32 = 18.;
pub const DOCK_SHADOW_RADIUS: f32 = 88.;
pub const DOCK_SHADOW_DISPERSION: f32 = 1.75;
/// Native-resolution GPU Liquid Glass optical tokens for the floating dock.
/// Logical blur radius (~18pt) turns scrolling tracks into silky luminous bands
/// while the 20pt curved meniscus bends passing color cleanly around the rim.
pub const DOCK_GLASS_BLUR: f32 = 18.;
pub const DOCK_GLASS_EDGE_WIDTH: f32 = 20.;
pub const DOCK_GLASS_EDGE_POW: f32 = 3.2;
pub const DOCK_GLASS_REFRACT: f32 = 17.0;
pub const DOCK_GLASS_DISPERSION: f32 = 2.0;
pub const DOCK_GLASS_SATURATION: f32 = 1.42;
pub const DOCK_GLASS_BRIGHTNESS: f32 = 0.025;
pub const DOCK_GLASS_TINT_STRENGTH: f32 = 0.43;
pub const DOCK_GLASS_WIDE_MIX: f32 = 0.24;
pub const DOCK_GLASS_EDGE_CLARITY: f32 = 0.30;
/// Tight-crop backdrop capture density (texels per logical point) for GPU blur.
/// Mathematically lossless for >=14pt Gaussian blur while staying <0.4ms/frame.
pub const DOCK_GLASS_CAPTURE_SCALE: f32 = 0.50;
pub const DOCK_GLASS_CAPTURE_PAD: f32 = 28.;
/// Seconds the dock notes scroll motion and panel transitions hold.
pub const DOCK_GLASS_SCROLL_HOLD: f64 = 0.14;
/// Seconds the dock holds its capture after leaving the immersive page so the
/// return crossfade never competes with a backdrop refresh.
pub const DOCK_GLASS_RETURN_HOLD: f64 = 0.45;
/// Height of the recorded page band behind the dock (82pt island + 16pt bottom
/// gap + 46pt upper halo for blur, bevel refraction and ambient glow).
pub const DOCK_GLASS_FIELD: f32 = 144.;
/// Horizontal halo recorded on each side of the dock island, clamped to the
/// window bounds.
pub const DOCK_GLASS_MARGIN: f32 = 48.;
pub const DOCK_FALLBACK_EDGE_ALPHA: u8 = 22;
/// Panel glass (Settings cards, search fields, segmented tracks) over custom
/// backgrounds or dark theme.
pub const PANEL_GLASS_BLUR: f32 = 16.;
/// Queue overlay live-captured GPU Liquid Glass.
pub const QUEUE_GLASS_BLUR: f32 = 20.;
pub const QUEUE_GLASS_CAPTURE_SCALE: f32 = 0.48;
pub const QUEUE_GLASS_CAPTURE_PAD: f32 = 30.;
pub const QUEUE_PADDING: f32 = 15.;
pub const WINDOW_EDGE_ALPHA: u8 = 24;
pub const TYPE_UI: f32 = 14.;
pub const TYPE_BODY: f32 = 15.;
/// Space pages keep clear at the bottom so their last row can scroll above
/// the floating dock instead of living permanently behind the glass.
pub(crate) const DOCK_CLEARANCE: f32 = 104.;
/// Opacity of the dark scrim over a custom background image. Even pure white
/// pixels end up dark enough for `DIM` and `FG` text to stay readable, while
/// the picture still shows through at roughly one sixth of its light.
pub const BACKGROUND_SCRIM_ALPHA: u8 = 214;
/// Opacity of the sidebar gradient over a custom background image (top and
/// bottom stops). The sidebar reads as a tinted pane instead of a solid wall.
pub const BACKGROUND_SIDEBAR_TOP: f32 = 0.72;
pub const BACKGROUND_SIDEBAR_BOTTOM: f32 = 0.68;
/// Queue overlay's smoked dark crystal surface tone.
pub fn queue_surface() -> Color32 {
    Color32::from_rgba_unmultiplied(21, 25, 35, 224)
}
/// Fallback fill for headless / software dock glass.
pub fn dock_glass_fill() -> Color32 {
    Color32::from_rgba_unmultiplied(24, 28, 38, 232)
}
/// Scrim laid over custom background images to keep text contrast intact.
pub fn background_scrim() -> Color32 {
    let [r, g, b, _] = BASE.to_array();
    Color32::from_rgba_unmultiplied(r, g, b, BACKGROUND_SCRIM_ALPHA)
}
/// Same colour with a different opacity; RGB channels stay untouched.
pub fn translucent(color: Color32, opacity: f32) -> Color32 {
    let [r, g, b, _] = color.to_array();
    Color32::from_rgba_unmultiplied(r, g, b, (opacity.clamp(0., 1.) * 255.).round() as u8)
}
pub fn pale(a: u8) -> Color32 {
    Color32::from_white_alpha(a)
}
pub fn rect(x: f32, y: f32, w: f32, h: f32) -> Rect {
    Rect::from_min_size(pos2(x, y), vec2(w.max(1.), h.max(1.)))
}
pub fn center(x: f32, y: f32, w: f32, h: f32) -> Rect {
    Rect::from_center_size(pos2(x, y), vec2(w, h))
}

// ── Type ramp ───────────────────────────────────────────────────────────────
// Pages pick a role, never a bare number. The ramp follows the app scale
// (12 / 14 / 16 / 20 / 28) plus 13 and 15 as the metadata and list-title
// companions the dense library pages rely on.
/// Page titles and hero display figures.
pub const TYPE_PAGE: f32 = 28.;
/// Section headings inside a page (catalog, feed modules, playlists).
pub const TYPE_SECTION: f32 = 20.;
/// Empty-state titles.
pub const TYPE_EMPTY_TITLE: f32 = 19.;
/// Song-row titles and primary body copy.
pub const TYPE_ROW: f32 = 15.;
/// Text-field contents (search boxes and dialog inputs).
pub const TYPE_INPUT: f32 = 16.;
/// Two-line card titles (playlists, albums).
pub const TYPE_CARD: f32 = 14.5;
/// Metadata columns, captions, durations and counts.
pub const TYPE_META: f32 = 13.;
/// Stacked bylines under a row title.
pub const TYPE_CAPTION: f32 = 12.5;
/// Sidebar group labels and badges.
pub const TYPE_NOTE: f32 = 12.;
/// Key hints and tiny badges.
pub const TYPE_TINY: f32 = 11.;

pub const WEIGHT_REGULAR: u8 = 0;
pub const WEIGHT_MEDIUM: u8 = 1;
pub const WEIGHT_BOLD: u8 = 2;

// ── Spacing ramp ────────────────────────────────────────────────────────────
// Only these steps exist: 2 / 4 / 8 / 12 / 16 / 24 / 32 / 48.
pub const SPACE_2: f32 = 2.;
pub const SPACE_4: f32 = 4.;
pub const SPACE_8: f32 = 8.;
pub const SPACE_12: f32 = 12.;
pub const SPACE_16: f32 = 16.;
pub const SPACE_24: f32 = 24.;
pub const SPACE_32: f32 = 32.;

// ── Radii ───────────────────────────────────────────────────────────────────
/// Artwork placeholders and small inset badges.
pub const RADIUS_SMALL: f32 = 6.;
/// Column headers and small hover targets.
pub const RADIUS_BADGE: f32 = 7.;
/// Every list row highlight and focus ring.
pub const RADIUS_ROW: f32 = 10.;
/// Playlist cards and album tiles.
pub const RADIUS_CARD: f32 = 12.;
/// Search inputs and rectangular fields.
pub const RADIUS_INPUT: f32 = 18.;
/// Capsule search fields (QQ search, dock timeline pills).
pub const RADIUS_CAPSULE: f32 = 23.;

// ── Controls ────────────────────────────────────────────────────────────────
/// Page-header and toolbar capsules.
pub const CONTROL_HEIGHT: f32 = 36.;
/// Section-level and panel capsules.
pub const CONTROL_HEIGHT_COMPACT: f32 = 34.;
/// Small filters, group chips and inline buttons.
pub const CONTROL_HEIGHT_SMALL: f32 = 32.;
/// Text fields in toolbars.
pub const INPUT_HEIGHT: f32 = 42.;
pub const INPUT_HEIGHT_COMPACT: f32 = 40.;
/// Glyph sizes used inside capsules, icon buttons and rows.
pub const ICON_PILL: f32 = 17.;
pub const ICON_BUTTON: f32 = 18.;
pub const ICON_SMALL: f32 = 16.;
pub const ICON_MEDIUM: f32 = 20.;
pub const ICON_EMPTY: f32 = 28.;

// ── Page rhythm ─────────────────────────────────────────────────────────────
/// Vertical centre of the page title below the top-bar origin.
pub const PAGE_TITLE_Y: f32 = 20.;
/// Height of the row occupied by a section heading and its trailing capsule.
pub const SECTION_HEADING_HEIGHT: f32 = 40.;

// ── Motion ──────────────────────────────────────────────────────────────────
/// Hover/press transitions.
pub const MOTION_FAST: f32 = 0.12;
/// Hover slides and small reveals.
pub const MOTION_STANDARD: f32 = 0.24;
/// Cover entry into the immersive page.
pub const MOTION_ENTER: f32 = 0.34;
/// Cover return from the immersive page.
pub const MOTION_EXIT: f32 = 0.26;
/// Immersive lyric focus attack / release damping time constants (seconds).
pub const MOTION_LYRIC_FOCUS_IN: f32 = 0.085;
pub const MOTION_LYRIC_FOCUS_OUT: f32 = 0.145;
/// Smooth luminance and sweep-edge transition when toggling play ↔ pause.
pub const MOTION_LYRIC_PLAY: f32 = 0.20;
/// Camera rack-focus transition between synced depth-of-field and manual browse.
pub const MOTION_LYRIC_BROWSE: f32 = 0.22;
/// Discontinuous lyric handoff (long seek, track switch, late-arriving lyrics).
pub const MOTION_LYRIC_SWAP: f32 = 0.24;
/// Album cover crossfade duration on track switch in the immersive view.
pub const MOTION_COVER_FADE: f32 = 0.26;
/// Right-column crossfade between lyrics and queue in split immersive view.
pub const MOTION_PANEL_SWAP: f32 = 0.24;
/// Desktop lyrics cadence: the overlay repaints at 30 Hz even when the main
/// window runs at the display refresh rate.
pub const OVERLAY_FRAME_MS: u64 = 33;

/// Which trailing controls a song row reserves space for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RowTrailing {
    /// Favorite heart followed by the overflow menu (local library pages).
    LikeAndMenu,
    /// Only the overflow menu (QQ feeds, rankings and public lists).
    MenuOnly,
}

/// Shared column geometry for every song row. Local library rows, QQ feed
/// rows, search results, rankings and public-list rows all derive from these
/// metrics so the number, cover, title, metadata and duration columns never
/// drift between pages, and height changes never move them.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RowMetrics {
    pub compact: bool,
    pub height: f32,
    pub number_x: f32,
    pub cover_x: f32,
    pub cover_size: f32,
    pub title_x: f32,
    pub metadata_columns: Option<(f32, f32)>,
    pub duration_x: f32,
    pub heart_x: Option<f32>,
    pub menu_x: f32,
}

impl RowMetrics {
    const NUMBER_X: f32 = 19.;
    const COVER_X: f32 = 38.;
    const TITLE_GAP: f32 = 49.;
    const ROW_RIGHT_INSET: f32 = 16.;
    const MENU_GUTTER: f32 = 24.;
    const MENU_EDGE: f32 = 18.;
    const DURATION_GAP: f32 = 36.;
    const HEART_STEP: f32 = 37.;
    const MENU_ONLY_GAP: f32 = 44.;
    const METADATA_MIN: f32 = 570.;
    /// Width reserved for the right-aligned duration column.
    pub const DURATION_WIDTH: f32 = 56.;

    pub fn new(area: Rect, compact: bool, trailing: RowTrailing) -> Self {
        let number_x = area.left() + Self::NUMBER_X;
        let cover_size = if compact { 36. } else { 38. };
        let cover_x = area.left() + Self::COVER_X + cover_size * 0.5;
        let title_x = area.left() + Self::COVER_X + Self::TITLE_GAP;
        let menu_x = area.right() - Self::MENU_GUTTER - Self::MENU_EDGE;
        let heart_x = (trailing == RowTrailing::LikeAndMenu).then_some(menu_x - Self::HEART_STEP);
        let duration_x = match heart_x {
            Some(heart_x) => heart_x - Self::DURATION_GAP,
            None => menu_x - Self::MENU_ONLY_GAP,
        };
        let text = duration_x - Self::DURATION_WIDTH - title_x;
        let metadata_columns =
            (text >= Self::METADATA_MIN).then_some((title_x + text * 0.46, title_x + text * 0.69));
        Self {
            compact,
            height: if compact { 50. } else { 54. },
            number_x,
            cover_x,
            cover_size,
            title_x,
            metadata_columns,
            duration_x,
            heart_x,
            menu_x,
        }
    }

    /// Highlight rectangle for the row occupying `slot` inside `area`.
    pub fn row(&self, area: Rect, slot: Rect) -> Rect {
        Rect::from_min_size(
            pos2(area.left(), slot.top() + SPACE_2),
            vec2(
                area.width() - Self::ROW_RIGHT_INSET,
                slot.height() - 2. * SPACE_2,
            ),
        )
    }

    pub fn title_width(&self) -> f32 {
        let end = self
            .metadata_columns
            .map_or(self.duration_x - Self::DURATION_WIDTH, |(artist, _)| {
                artist - 16.
            });
        end - self.title_x
    }

    pub fn cover(&self, y: f32) -> Rect {
        center(self.cover_x, y, self.cover_size, self.cover_size)
    }
}

/// Active, hover and pressed highlight shared by song rows. `None` means the
/// row is idle and nothing should be painted behind it.
pub fn row_highlight(active: bool, pressed: bool, hot: bool) -> Option<Color32> {
    match (active, pressed, hot) {
        (true, true, _) => Some(ACC.gamma_multiply(0.18)),
        (true, false, true) => Some(ACC.gamma_multiply(0.14)),
        (true, false, false) => Some(ACC.gamma_multiply(0.095)),
        (false, true, _) => Some(pale(24)),
        (_, _, true) => Some(pale(13)),
        _ => None,
    }
}

// The native renderer can consume Miuix's glyph meshes. Offscreen consumers
// of setup() retain the egui text shapes and their logical labels.
pub fn setup_native(ctx: &Context) {
    setup(ctx);
    typography::set_platform_metrics(ctx, cfg!(windows));
}

const EMBEDDED_FONTS: &[(&str, &[u8])] = &[
    (
        "MiSans-Regular.ttf",
        include_bytes!("../resources/fonts/MiSans-Regular.ttf"),
    ),
    (
        "MiSans-Medium.ttf",
        include_bytes!("../resources/fonts/MiSans-Medium.ttf"),
    ),
    (
        "MiSans-Bold.ttf",
        include_bytes!("../resources/fonts/MiSans-Bold.ttf"),
    ),
];

fn embedded_face(file: &str) -> Option<egui::FontData> {
    let (_, bytes) = EMBEDDED_FONTS.iter().find(|(name, _)| *name == file)?;
    let face = typography::font_from_bytes(bytes.to_vec(), 0)?;
    typography::font_has_glyph(&face, '歌').then_some(face)
}

fn player_fonts(dirs: &[PathBuf]) -> FontDefinitions {
    let mut defs = FontDefinitions::default();
    let fallback = defs.families[&FontFamily::Proportional].clone();
    let mut load = |files: &[&'static str]| {
        files.iter().find_map(|&file| {
            let data = embedded_face(file).or_else(|| {
                dirs.iter().find_map(|dir| {
                    let bytes = std::fs::read(dir.join(file)).ok()?;
                    let face = typography::font_from_bytes(bytes, 0)?;
                    typography::font_has_glyph(&face, '歌').then_some(face)
                })
            })?;
            defs.font_data.insert(file.into(), Arc::new(data));
            Some(file)
        })
    };
    let regular = load(&["MiSans-Regular.ttf", "MiSans-Regular.otf"]);
    let medium = load(&["MiSans-Medium.ttf", "MiSans-Medium.otf"]);
    let bold = load(&["MiSans-Bold.ttf", "MiSans-Bold.otf"]);
    // MiSans ships with the executable so installed fonts are only a last
    // resort. Regular and Medium can share one face; keep bold when present.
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
        s.visuals.widgets.inactive.weak_bg_fill = CONTROL;
        s.visuals.widgets.inactive.bg_fill = CONTROL;
        s.visuals.widgets.hovered.weak_bg_fill = CONTROL_HOVER;
        s.visuals.widgets.active.weak_bg_fill = CONTROL_ACTIVE;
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
            widget.corner_radius = RADIUS_WIDGET.into();
        }
        s.visuals.window_fill = WINDOW;
        s.visuals.window_stroke = Stroke::new(1_f32, pale(WINDOW_EDGE_ALPHA));
        s.text_styles
            .insert(TextStyle::Body, FontId::proportional(TYPE_BODY));
        s.text_styles
            .insert(TextStyle::Button, FontId::proportional(TYPE_UI));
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

/// Layout the dock clock alphabet once so its per-second updates reuse
/// existing text atlas glyphs instead of invalidating backdrop caches.
pub(crate) fn warm_clock_glyphs(ctx: &Context) {
    let first = ctx.data_mut(|data| {
        let warmed = data.get_temp_mut_or_default::<bool>(egui::Id::new("luma-clock-glyphs"));
        let first = !*warmed;
        *warmed = true;
        first
    });
    if first {
        ctx.fonts(|fonts| {
            for weight in [0, 1] {
                let _ = fonts.layout_no_wrap(
                    "0123456789:".to_owned(),
                    font(TYPE_CAPTION, weight),
                    Color32::WHITE,
                );
            }
        });
    }
}

/// Keep measurement, ellipsis placement and painting on the same shaped text.
#[derive(Clone)]
pub(crate) struct LabelLayout {
    galley: Arc<Galley>,
    platform_offset: Option<Vec2>,
}

// egui caches a galley only after we've built a LayoutJob. For desktop
// type this still means resolving the face, shaping runs and computing the
// baseline on every frame. Keep a few screens of short labels without
// retaining placement or hit boxes. UVs belong to the original font atlas.
#[derive(Clone, Default)]
struct LabelCache {
    atlas: Weak<epaint::mutex::Mutex<epaint::TextureAtlas>>,
    lines: IdMap<LabelLayout>,
    order: VecDeque<Id>,
}

impl LabelCache {
    const CAPACITY: usize = 384;

    fn insert(&mut self, key: Id, line: LabelLayout) {
        if self.lines.insert(key, line).is_none() {
            self.order.push_back(key);
            if self.order.len() > Self::CAPACITY
                && let Some(old) = self.order.pop_front()
            {
                self.lines.remove(&old);
            }
        }
    }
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
        let wrap = text::TextWrapping::truncate_at_width(max);
        let platform = typography::uses_platform_metrics(ui);
        // Untrusted file tags can be arbitrarily long. Don't retain them.
        if text.len() > 256 {
            return Self::layout(ui, text, size, w, color, wrap, platform);
        }
        let key = Id::new((&text, size.to_bits(), w, color, max.to_bits(), platform));
        // Desktop lyrics may be on a different monitor from the player.
        let cache_id = Id::new(("single-line-labels", ui.ctx().viewport_id()));
        let atlas = ui.fonts(|fonts| fonts.texture_atlas());
        let cached = ui.data_mut(|data| {
            let cache = data.get_temp_mut_or_default::<LabelCache>(cache_id);
            // A weak reference prevents address reuse after a DPI change,
            // font replacement or egui rebuilding a full atlas.
            if !std::ptr::eq(cache.atlas.as_ptr(), Arc::as_ptr(&atlas)) {
                cache.atlas = Arc::downgrade(&atlas);
                cache.lines.clear();
                cache.order.clear();
            }
            cache.lines.get(&key).cloned()
        });
        if let Some(line) = cached {
            return line;
        }
        let line = Self::layout(ui, text, size, w, color, wrap, platform);
        ui.data_mut(|data| {
            data.get_temp_mut_or_default::<LabelCache>(cache_id)
                .insert(key, line.clone());
        });
        line
    }

    fn layout(
        ui: &Ui,
        text: Cow<'_, str>,
        size: f32,
        w: u8,
        color: Color32,
        wrap: text::TextWrapping,
        platform: bool,
    ) -> Self {
        let style = platform.then(|| {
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
    LabelLayout::layout(
        ui,
        text,
        TYPE_CARD,
        WEIGHT_MEDIUM,
        color,
        wrap,
        typography::uses_platform_metrics(ui),
    )
    .paint_at(&ui.painter_at(r), r.min, color);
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
/// Page title on the shared header baseline (`top + PAGE_TITLE_Y`). Returns
/// the painted width so trailing actions can reserve space.
pub fn page_title(ui: &Ui, x: f32, y: f32, title: &str, max_width: f32) -> f32 {
    if max_width < 3. || title.is_empty() {
        return 0.;
    }
    let line = LabelLayout::single_line(ui, title, TYPE_PAGE, WEIGHT_BOLD, FG, max_width);
    let width = line.width();
    line.paint(ui, pos2(x, y + PAGE_TITLE_Y), Align2::LEFT_CENTER, FG);
    width
}
/// Section heading: a 20pt bold title with an optional 13pt note on the same
/// line. `at` is the left-centre of the title; `max_width` bounds both.
pub fn section_heading(ui: &Ui, at: Pos2, title: &str, note: &str, max_width: f32) -> f32 {
    if max_width < 3. || title.is_empty() {
        return 0.;
    }
    let line = LabelLayout::single_line(ui, title, TYPE_SECTION, WEIGHT_BOLD, FG, max_width);
    let width = line.width();
    line.paint(ui, at, Align2::LEFT_CENTER, FG);
    if !note.is_empty() {
        let offset = width + 10.;
        if max_width - offset >= 3. {
            txt(
                ui,
                pos2(at.x + offset, at.y + 1.),
                Align2::LEFT_CENTER,
                note,
                TYPE_META,
                WEIGHT_REGULAR,
                DIM,
                max_width - offset,
            );
        }
    }
    width
}
/// Shared empty/error composition: accent glyph, 19pt title and 14pt hint.
/// `highlight` is the glyph disc opacity (0.09 idle, 0.19 active drop target).
/// Returns the y coordinate for centred action capsules.
pub fn state_message(
    ui: &mut Ui,
    r: Rect,
    glyph: Option<S>,
    title: &str,
    hint: &str,
    highlight: f32,
) -> f32 {
    let x = r.center().x;
    let y = r.center().y + if r.height() >= 210. { 0. } else { -25. };
    if let Some(icon) = glyph
        && r.height() >= 210.
    {
        let c = pos2(x, y - 66.);
        ui.painter()
            .circle_filled(c, ICON_EMPTY, ACC.gamma_multiply(highlight));
        draw(ui, x, c.y, ICON_EMPTY, icon, ACC);
    }
    if !title.is_empty() {
        txt(
            ui,
            pos2(x, y - 10.),
            Align2::CENTER_CENTER,
            title,
            TYPE_EMPTY_TITLE,
            WEIGHT_BOLD,
            FG,
            r.width(),
        );
    }
    if !hint.is_empty() {
        txt(
            ui,
            pos2(x, y + 18.),
            Align2::CENTER_CENTER,
            hint,
            TYPE_UI,
            WEIGHT_REGULAR,
            DIM,
            r.width(),
        );
    }
    y + 64.
}
/// Shared loading message: accent spinner above a 15pt dim line.
pub fn loading_state(ui: &mut Ui, r: Rect, message: &str) {
    let c = r.center();
    Spinner::new()
        .size(22.)
        .color(ACC)
        .paint_at(ui, center(c.x, c.y - 20., 24., 24.));
    txt(
        ui,
        c + vec2(0., 17.),
        Align2::CENTER_CENTER,
        message,
        TYPE_ROW,
        WEIGHT_MEDIUM,
        DIM,
        r.width() - 24.,
    );
}
pub fn draw(ui: &Ui, x: f32, y: f32, sz: f32, ico: S, tint: Color32) {
    ico.paint_weighted(ui.painter(), center(x, y, sz, sz), tint, 410.)
}
pub fn hit(ui: &mut Ui, r: Rect, id: impl std::hash::Hash) -> Response {
    ui.interact(r, ui.make_persistent_id(id), Sense::click())
        .on_hover_cursor(CursorIcon::PointingHand)
}
/// Keyboard focus baseline (DESIGN.md): a 2px accent ring set 2px outside the
/// control, backed by a 1px dark ring so it stays legible on accent fills.
pub const FOCUS_RING_WIDTH: f32 = 2.;
pub const FOCUS_RING_OFFSET: f32 = 2.;
pub const FOCUS_RING_BACKING: f32 = 1.;
fn focus_backing() -> Color32 {
    BASE.gamma_multiply(0.9)
}
pub fn focus_ring(ui: &Ui, bounds: Rect, radius: f32) {
    let ring = bounds.expand(FOCUS_RING_OFFSET);
    let radius = radius + FOCUS_RING_OFFSET;
    ui.painter().rect_stroke(
        ring.expand(FOCUS_RING_WIDTH),
        radius + FOCUS_RING_WIDTH,
        Stroke::new(FOCUS_RING_BACKING, focus_backing()),
        StrokeKind::Outside,
    );
    ui.painter().rect_stroke(
        ring,
        radius,
        Stroke::new(FOCUS_RING_WIDTH, ACC),
        StrokeKind::Outside,
    );
}
pub fn focus_ring_circle(ui: &Ui, center: Pos2, radius: f32) {
    ui.painter().circle_stroke(
        center,
        radius + FOCUS_RING_OFFSET + FOCUS_RING_WIDTH + FOCUS_RING_BACKING * 0.5,
        Stroke::new(FOCUS_RING_BACKING, focus_backing()),
    );
    ui.painter().circle_stroke(
        center,
        radius + FOCUS_RING_OFFSET + FOCUS_RING_WIDTH * 0.5,
        Stroke::new(FOCUS_RING_WIDTH, ACC),
    );
}
pub fn icon(ui: &mut Ui, x: f32, y: f32, sz: f32, ico: S, tint: Color32, tip: &str) -> bool {
    let side = (sz + 12.).max(28.);
    let r = center(x, y, side, side);
    let resp = hit(ui, r, (tip, x.round() as i32, y.round() as i32));
    let hover = resp.hovered() || resp.has_focus();
    if hover {
        // A circular hover target is drawn with the circle primitive. Using
        // a rounded rectangle with radius == half its height left a one-pixel
        // seam through the centre where its two halves meet; it showed up as
        // a horizontal bar whenever this icon sat on an active background.
        ui.painter().circle_filled(r.center(), side / 2., pale(22));
    }
    if resp.has_focus() {
        focus_ring_circle(ui, r.center(), side / 2.);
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
    let tint = if bright { ON_BRIGHT } else { FG };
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
        focus_ring(ui, r, r.height() / 2.);
    }
    let mut c = r.center();
    let max = r.width() - if ico.is_some() { 33. } else { 8. };
    if max >= 3. && ui.is_visible() {
        let line = LabelLayout::single_line(ui, s, TYPE_UI, WEIGHT_MEDIUM, tint, max);
        if let Some(i) = ico {
            let offset = line.width() * 0.5;
            draw(ui, c.x - offset - 4., c.y, ICON_PILL, i, tint);
            c.x += 11.;
        }
        line.paint(ui, c, Align2::CENTER_CENTER, tint);
    } else if let Some(i) = ico {
        draw(ui, c.x, c.y, ICON_PILL, i, tint);
    }
    resp
}
/// Tokenized Miuix-aligned menu row shared across popups and action dialogs.
/// Renders a crisp 32pt rounded hit area with optional leading glyph,
/// selected checkmark or danger tint, smooth hover/press feedback, and focus ring.
pub fn menu_item(
    ui: &mut Ui,
    width: f32,
    ico: Option<S>,
    label_text: &str,
    selected: bool,
    danger: bool,
) -> Response {
    let (r, resp) = ui.allocate_exact_size(vec2(width.max(120.), 32.), Sense::click());
    let resp = resp.on_hover_cursor(CursorIcon::PointingHand);
    let hot = resp.hovered() || resp.has_focus();
    let pressed = resp.is_pointer_button_down_on();
    if selected || hot || pressed {
        let fill = if danger {
            CLOSE_RED.gamma_multiply(if pressed { 0.28 } else { 0.16 })
        } else if selected {
            ACC.gamma_multiply(if pressed {
                0.24
            } else if hot {
                0.19
            } else {
                0.14
            })
        } else {
            pale(if pressed { 26 } else { 16 })
        };
        ui.painter().rect_filled(r, RADIUS_ROW, fill);
    }
    if resp.has_focus() {
        focus_ring(ui, r, RADIUS_ROW);
    }
    let tint = if danger {
        if hot { WHITE } else { HEART }
    } else if selected {
        ACC
    } else if hot {
        FG
    } else {
        FG.gamma_multiply(0.90)
    };
    let y = r.center().y;
    let text_x = if let Some(icon_sym) = ico {
        draw(ui, r.left() + 18., y, ICON_SMALL, icon_sym, tint);
        r.left() + 34.
    } else {
        r.left() + 12.
    };
    let right_reserve = if selected { 30. } else { 10. };
    let line = LabelLayout::single_line(
        ui,
        label_text,
        TYPE_UI,
        u8::from(selected),
        tint,
        (r.right() - right_reserve - text_x).max(8.),
    );
    let elided = line.elided();
    line.paint(ui, pos2(text_x, y), Align2::LEFT_CENTER, tint);
    if selected {
        draw(ui, r.right() - 16., y, 16., S::Ok, ACC);
    }
    resp.widget_info(|| {
        WidgetInfo::selected(WidgetType::Button, resp.enabled(), selected, label_text)
    });
    if elided {
        resp.clone().on_hover_text(label_text)
    } else {
        resp
    }
}
pub fn image_rect(ui: &Ui, r: Rect, texture: &TextureHandle, radius: f32, focus: f32) {
    image_rect_alpha(ui, r, texture, radius, focus, 1.);
}
pub fn image_rect_alpha(
    ui: &Ui,
    r: Rect,
    texture: &TextureHandle,
    radius: f32,
    focus: f32,
    alpha: f32,
) {
    let alpha = alpha.clamp(0., 1.);
    if alpha <= 0.001 {
        return;
    }
    let aspect = r.width() / r.height() / texture.aspect_ratio();
    let half = vec2(aspect.min(1.), aspect.recip().min(1.)) * 0.5;
    let uv = Rect::from_center_size(pos2(0.5, focus.clamp(half.y, 1. - half.y)), half * 2.);
    Image::new(texture)
        .uv(uv)
        .corner_radius(radius)
        .tint(Color32::from_white_alpha((alpha * 255.).round() as u8))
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
pub fn texture_image(
    ctx: &Context,
    name: &str,
    image: ColorImage,
    options: TextureOptions,
) -> TextureHandle {
    let handle = ctx.load_texture(name, image.clone(), options);
    crate::glass::remember_image(handle.id(), image);
    handle
}
pub fn texture(ctx: &Context, img: &image::RgbaImage) -> TextureHandle {
    texture_image(
        ctx,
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
        let col = [ACC, BRAND_BLUE, BRAND_VIOLET, BRAND_PINK, BRAND_WARM][i];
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
    ui.painter().rect_filled(bar, 6., pale(58));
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
    if resp.has_focus() {
        focus_ring(ui, bar, 6.);
    }
    update.filter(|_| !commit || !resp.dragged() || resp.drag_stopped())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn labels_reuse_layout_when_scrolled_back_and_follow_style_and_font_changes() {
        let ctx = Context::default();
        setup_native(&ctx);
        let frame = |scale, color, width, title: &str| {
            let mut input = RawInput::default();
            input
                .viewports
                .get_mut(&ViewportId::ROOT)
                .unwrap()
                .native_pixels_per_point = Some(scale);
            let mut line = None;
            let _ = ctx.run(input, |ctx| {
                CentralPanel::default().show(ctx, |ui| {
                    line = Some(
                        LabelLayout::single_line(ui, title, TYPE_ROW, WEIGHT_MEDIUM, color, width)
                            .galley,
                    );
                });
            });
            line.unwrap()
        };
        let song = "A track that scrolls off screen";
        let first = frame(1., FG, 320., song);
        for _ in 0..3 {
            frame(1., FG, 320., "Another song");
        }
        let back = frame(1., FG, 320., song);
        assert!(Arc::ptr_eq(&first, &back));
        assert!(!back.elided);
        assert!(frame(1., FG, 40., song).elided);
        assert_eq!(frame(1., ACC, 320., song).job.sections[0].format.color, ACC);
        let scaled = frame(1.5, FG, 320., song);
        assert_eq!(scaled.pixels_per_point, 1.5);
        assert!(!Arc::ptr_eq(&scaled, &back));
        let mut fonts = player_fonts(&[]);
        fonts
            .families
            .insert(FontFamily::Name("test-stack".into()), vec![]);
        ctx.set_fonts(fonts);
        let replaced = frame(1.5, FG, 320., song);
        assert!(!Arc::ptr_eq(&scaled, &replaced));
        assert_eq!(replaced.text(), song);
    }

    #[test]
    fn scrolling_a_large_library_drops_old_and_oversized_labels() {
        let ctx = Context::default();
        ctx.set_fonts(player_fonts(&[]));
        let mut old = Weak::new();
        let mut oversized = Weak::new();
        let mut recent = Weak::new();
        let _ = ctx.run(RawInput::default(), |ctx| {
            CentralPanel::default().show(ctx, |ui| {
                let line = |text: &str| {
                    let layout =
                        LabelLayout::single_line(ui, text, TYPE_ROW, WEIGHT_MEDIUM, FG, 80.);
                    Arc::downgrade(&layout.galley)
                };
                old = line("first");
                for index in 0..LabelCache::CAPACITY {
                    recent = line(&format!("Song {index}"));
                }
                oversized = line(&"many words ".repeat(100));
            });
        });
        // Let egui release its own one-frame layout cache.
        for _ in 0..3 {
            let _ = ctx.run(RawInput::default(), |_| {});
        }
        assert!(old.upgrade().is_none());
        assert!(oversized.upgrade().is_none());
        assert!(recent.upgrade().is_some());
    }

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
    fn embedded_misans_is_ready_without_system_fonts() {
        let defs = player_fonts(&[]);
        let first = |family: FontFamily| {
            defs.families[&family]
                .first()
                .map(|name| name.as_str())
                .unwrap_or_default()
        };
        assert_eq!(first(FontFamily::Proportional), "MiSans-Regular.ttf");
        assert_eq!(
            first(FontFamily::Name("Medium".into())),
            "MiSans-Medium.ttf"
        );
        assert_eq!(first(FontFamily::Name("Bold".into())), "MiSans-Bold.ttf");
        for name in ["MiSans-Regular.ttf", "MiSans-Medium.ttf", "MiSans-Bold.ttf"] {
            assert!(defs.font_data.contains_key(name), "missing embedded {name}");
        }
    }

    #[test]
    fn native_renderer_falls_back_for_every_weight_without_misans() {
        let ctx = Context::default();
        setup_native(&ctx);
        let mut plain = FontDefinitions::default();
        let fallback = plain.families[&FontFamily::Proportional].clone();
        plain
            .families
            .insert(FontFamily::Name("Medium".into()), fallback.clone());
        plain
            .families
            .insert(FontFamily::Name("Bold".into()), fallback);
        ctx.set_fonts(plain);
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
