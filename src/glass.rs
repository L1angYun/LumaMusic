//! Lightweight foreground glass. One mesh covers the face, bevel and optional
//! soft shadow.
use crate::design::GLASS_HIGHLIGHT;
use egui::{
    Color32, ColorImage, Context, Id, Mesh, Pos2, Rect, TextureHandle, TextureId, Ui, Vec2, vec2,
};
use miuix::backdrop::{BackdropEffects, LayerBackdrop};
use miuix::glass_effect::{EdgeStroke, GlassEffect, GlassMaterial, GlassShape};
use miuix::glass_style::{GlassDefaults, GlassStyle};
use std::hash::Hash;
use std::{
    collections::{HashMap, VecDeque},
    sync::{Arc, LazyLock, Mutex},
    time::Duration,
};

const BANDS: usize = 7;
const REACH: f32 = 112.;

/// Real backdrop sources recorded during the desktop pass. The canvas holds
/// only the opaque application surface (custom background plus scrim, or the
/// solid ink colour); the queue source holds the page content behind the
/// queue overlay. Both live in egui's temporary data for the current frame.
#[derive(Clone)]
struct Source {
    backdrop: Arc<LayerBackdrop>,
}

/// Cached software glass for one surface key. `at` is the egui time of the
/// last sample, used to spread expensive re-renders across frames.
#[derive(Clone)]
struct Slot {
    texture: Option<TextureHandle>,
    at: f64,
    rect: Rect,
    radius: f32,
    base: Color32,
}

fn canvas(ctx: &Context) -> Option<Source> {
    ctx.data(|data| data.get_temp::<Source>(Id::new("luma.glass.canvas")))
}

/// Publish the opaque canvas recorded in this pass as the backdrop for panel
/// glass. `textured` is true when a background picture is active.
pub(crate) fn publish_canvas(ctx: &Context, backdrop: Arc<LayerBackdrop>, textured: bool) {
    ctx.data_mut(|data| {
        data.insert_temp(Id::new("luma.glass.canvas"), Source { backdrop });
        data.insert_temp(Id::new("luma.glass.canvas.textured"), textured);
    });
}

/// Hold every real glass surface on its current capture until `until` (egui
/// time) while the page scrolls or transitions. Surfaces without a usable
/// capture fall back to the lightweight mesh for the duration.
pub(crate) fn set_hold(ctx: &Context, until: f64) {
    ctx.data_mut(|data| data.insert_temp(Id::new("luma.glass.hold"), until));
}

fn hold(ctx: &Context) -> f64 {
    ctx.data(|data| data.get_temp::<f64>(Id::new("luma.glass.hold")))
        .unwrap_or(0.)
}

fn style_for(base: Color32) -> GlassStyle {
    let mut style = GlassDefaults::style(true);
    let [r, g, b, a] = base.to_srgba_unmultiplied();
    let clear = a < 96;
    style.inner.tint = if clear {
        crate::design::GLASS_TINT
    } else {
        Color32::from_rgb(r, g, b)
    };
    style.inner.tint_strength = if clear {
        crate::design::PANEL_GLASS_TINT_STRENGTH * 0.55
    } else {
        crate::design::PANEL_GLASS_TINT_STRENGTH
    };
    style.inner.color_mix = crate::design::PANEL_GLASS_COLOR_MIX;
    style.inner.alpha = if clear {
        crate::design::PANEL_GLASS_ALPHA - 0.05
    } else {
        crate::design::PANEL_GLASS_ALPHA
    };
    style.blur.small = crate::design::PANEL_GLASS_BLUR;
    style.blend.saturation = if clear {
        crate::design::PANEL_GLASS_CLEAR_SATURATION
    } else {
        crate::design::PANEL_GLASS_SATURATION
    };
    style.blend.brightness = crate::design::PANEL_GLASS_BRIGHTNESS;
    style.edge.pow = crate::design::PANEL_GLASS_EDGE_POW;
    style.edge.width = crate::design::PANEL_GLASS_EDGE_WIDTH;
    style.edge.thickness = crate::design::PANEL_GLASS_EDGE_THICKNESS;
    style.refract.ior = crate::design::PANEL_GLASS_IOR;
    style
}

fn cached(slot: Option<&Slot>, rect: Rect, radius: f32, base: Color32) -> Option<TextureId> {
    slot.filter(|slot| slot.rect == rect && slot.radius == radius && slot.base == base)
        .and_then(|slot| slot.texture.as_ref().map(TextureHandle::id))
}

fn paint_cached(ui: &Ui, r: Rect, radius: f32, base: Color32, texture: TextureId) {
    GlassEffect::new()
        .shape(GlassShape::new(radius))
        .style(style_for(base))
        .stroke(EdgeStroke::middle(true))
        .backdrop_texture(texture)
        .fill(base)
        .paint(ui, r);
}

/// Sample the recorded backdrop behind `r` into a real glass surface. Returns
/// false when the caller should paint the lightweight mesh instead: nothing
/// recorded in this pass, or the surface is still waiting for its turn.
fn glass_over(
    ui: &Ui,
    source: &LayerBackdrop,
    key: impl Hash,
    r: Rect,
    radius: f32,
    base: Color32,
    density: f32,
    interval: f64,
) -> bool {
    let ctx = ui.ctx();
    let painter = ui.painter();
    if !r.is_finite()
        || !r.is_positive()
        || !painter.is_visible()
        || !ui.is_rect_visible(r.expand(14.))
    {
        return false;
    }
    let short = r.width().min(r.height());
    let radius = radius.max(0.).min(short * 0.5);
    let id = Id::new(("luma.glass.surface", key));
    let now = ctx.input(|i| i.time);
    let hold_until = hold(ctx);
    let slot = ctx.data(|data| data.get_temp::<Slot>(Id::new(("luma.glass.slot", id))));
    let frame = ctx.cumulative_frame_nr();
    let cached = cached(slot.as_ref(), r, radius, base);
    if let Some(texture) = cached {
        let next = slot.as_ref().map_or(now, |slot| slot.at + interval);
        if now < hold_until.max(next) {
            let wait = hold_until.max(next) - now;
            ctx.request_repaint_after(Duration::from_secs_f64(wait.max(0.001)));
            paint_cached(ui, r, radius, base, texture);
            return true;
        }
    } else if now < hold_until {
        // Moving content: keep the lightweight mesh until the page settles.
        ctx.request_repaint_after(Duration::from_secs_f64((hold_until - now).max(0.001)));
        return false;
    }
    // Only one fresh software capture per frame keeps single-frame hitches
    // short when a whole page of panels appears at once.
    if ctx.data(|data| data.get_temp::<u64>(Id::new("luma.glass.gate"))) == Some(frame) {
        ctx.request_repaint();
        if let Some(texture) = cached {
            paint_cached(ui, r, radius, base, texture);
            return true;
        }
        return false;
    }
    // A source without a visible recording in this pass will fail sampling;
    // check first so the effect never paints its flat fallback over the mesh.
    if source
        .sample(ui, r, &BackdropEffects::new(), |_| Some(()))
        .is_none()
    {
        return false;
    }
    ctx.data_mut(|data| data.insert_temp(Id::new("luma.glass.gate"), frame));
    let mut handle = slot
        .as_ref()
        .filter(|slot| slot.rect == r && slot.radius == radius && slot.base == base)
        .and_then(|slot| slot.texture.clone());
    let images = backdrop_images();
    let style = style_for(base);
    let mut rendered = None;
    GlassEffect::new()
        .shape(GlassShape::new(radius))
        .style(style)
        .stroke(EdgeStroke::middle(true))
        .fill(base)
        .styled_material_with(None::<GlassMaterial>, |ui, request| {
            let id = request.texture_with_at_density(
                ui,
                source,
                &mut handle,
                |id| images.get(&id).map(|image| image.as_ref()),
                density,
            );
            rendered = id;
            id
        })
        .paint(ui, r);
    if rendered.is_some() {
        ctx.data_mut(|data| {
            data.insert_temp(
                Id::new(("luma.glass.slot", id)),
                Slot {
                    texture: handle,
                    at: now,
                    rect: r,
                    radius,
                    base,
                },
            );
        });
        return true;
    }
    false
}

/// CPU copies of the cover textures layered behind our glass. egui's GPU
/// textures are not readable by the software backdrop rasterizer, so the
/// renderer needs the original pixels to sample non-atlas images.
const BACKDROP_IMAGES: usize = 48;
static IMAGES: LazyLock<Mutex<VecDeque<(TextureId, Arc<ColorImage>)>>> =
    LazyLock::new(|| Mutex::new(VecDeque::new()));

pub(crate) fn remember_image(id: TextureId, image: ColorImage) {
    let mut images = IMAGES.lock().unwrap_or_else(|err| err.into_inner());
    images.retain(|(known, _)| *known != id);
    images.push_back((id, Arc::new(image)));
    while images.len() > BACKDROP_IMAGES {
        images.pop_front();
    }
}

pub(crate) fn backdrop_images() -> HashMap<TextureId, Arc<ColorImage>> {
    let mut images: HashMap<TextureId, Arc<ColorImage>> = miuix::generated_texture_images();
    images.extend(
        IMAGES
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .iter()
            .cloned(),
    );
    images
}

/// Use the upstream Miuix capsule contour and two-sided edge lighting for
/// small control surfaces. No desktop capture or extra input layer is needed.
pub fn capsule(ui: &Ui, r: Rect, color: Color32) {
    let mut edge = miuix::EdgeStroke::middle(true);
    edge.color = Color32::from_white_alpha(78);
    miuix::GlassEffect::new()
        .shape(miuix::GlassShape::CAPSULE)
        .fill(color)
        .stroke(edge)
        .paint(ui, r);
}

/// Paint a stationary surface without allocating an interaction or requesting frames.
/// The caller supplies the face color and opacity. Emphasis changes only the lighting.
///
/// With a custom background picture the face samples the opaque canvas and
/// refracts it; otherwise (or while the capture is not ready) it uses the
/// lightweight mesh, which reads the same over the flat ink surface.
pub fn surface(ui: &Ui, key: impl Hash, r: Rect, radius: f32, base: Color32, highlight: f32) {
    let textured = ui
        .ctx()
        .data(|data| data.get_temp::<bool>(Id::new("luma.glass.canvas.textured")))
        .unwrap_or(false);
    if textured
        && let Some(source) = canvas(ui.ctx())
        && glass_over(
            ui,
            &source.backdrop,
            key,
            r,
            radius,
            base,
            crate::design::PANEL_GLASS_DENSITY,
            crate::design::PANEL_GLASS_INTERVAL,
        )
    {
        return;
    }
    surface_with_shadow(ui, r, radius, base, highlight, true);
}

/// Queue overlay: real refraction over the background canvas when a
/// background picture is active. Sampling the page itself is avoided because
/// the animated vinyl and GPU-painted hero behind the queue would invalidate
/// the capture cache every frame. Falls back to the lightweight mesh when no
/// recording is available.
pub fn overlay(ui: &Ui, key: impl Hash, r: Rect, radius: f32, base: Color32, highlight: f32) {
    let textured = ui
        .ctx()
        .data(|data| data.get_temp::<bool>(Id::new("luma.glass.canvas.textured")))
        .unwrap_or(false);
    if textured
        && let Some(source) = canvas(ui.ctx())
        && glass_over(
            ui,
            &source.backdrop,
            key,
            r,
            radius,
            base,
            crate::design::QUEUE_GLASS_DENSITY,
            crate::design::QUEUE_GLASS_INTERVAL,
        )
    {
        return;
    }
    surface_with_shadow(ui, r, radius, base, highlight, true);
}

/// Lightweight mesh only: surfaces over flat or moving areas, and floating
/// windows where no backdrop recording exists.
pub fn plane(ui: &Ui, r: Rect, radius: f32, base: Color32, highlight: f32) {
    surface_with_shadow(ui, r, radius, base, highlight, true);
}

/// A floating surface in its own transparent window. The window's outside is
/// already composited by the desktop, so an opaque black shadow would read as
/// a rectangular border around the rounded face.
pub fn floating(ui: &Ui, r: Rect, radius: f32, base: Color32, highlight: f32) {
    surface_with_shadow(ui, r, radius, base, highlight, false);
}

fn surface_with_shadow(ui: &Ui, r: Rect, radius: f32, base: Color32, highlight: f32, shadow: bool) {
    let painter = ui.painter();
    if !r.is_finite()
        || !r.is_positive()
        || !painter.is_visible()
        || !ui.is_rect_visible(r.expand(14.))
    {
        return;
    }
    let px = painter.pixels_per_point().clamp(0.5, 8.).recip();
    let short = r.width().min(r.height());
    let radius = radius.max(0.).min(short * 0.5);
    if short <= 2. * px {
        painter.rect_filled(r, radius, base);
        return;
    }
    let strength = if highlight.is_finite() {
        highlight.clamp(0., 1.)
    } else {
        0.
    };
    let pointer = if strength > 0. && ui.rect_contains_pointer(r.expand(REACH)) {
        ui.ctx().pointer_hover_pos()
    } else {
        None
    };
    painter.add(mesh(r, radius, base, strength, px, pointer, shadow));
}

// Combine two light sources in premultiplied sRGBA before compositing onto the face.
fn reflect(base: Color32, pearl: f32, blue: f32) -> Color32 {
    let a = (pearl + blue).round() as u8;
    base.blend(Color32::from_rgba_premultiplied(
        (pearl * 0.97 + blue * 0.55).round() as u8,
        (pearl * 0.99 + blue * 0.76).round() as u8,
        a,
        a,
    ))
}

fn mesh(
    r: Rect,
    radius: f32,
    base: Color32,
    strength: f32,
    px: f32,
    pointer: Option<Pos2>,
    shadow: bool,
) -> Mesh {
    let size = r.size();
    let short = size.x.min(size.y);
    let half = size * 0.5 - Vec2::splat(radius);
    let center = r.center();
    let feather = px * 0.5;
    let depth = (short * 0.42 - feather).min(7.);
    let spread = (short * 0.27).clamp(3. * px, 10.);
    let lift = vec2(0., spread * 0.32);

    // Arc resolution follows physical radius. Sample straight edges too so that
    // a reflection on a long title bar stays close to the pointer.
    let arc = (1.4 * (radius / px).sqrt()).ceil().clamp(3., 18.) as usize;
    let steps = |length: f32| (length / 48.).ceil().min(32.) as usize;
    let runs = [steps(2. * half.x), steps(2. * half.y)];
    let count = arc * 4 + 2 * (runs[0] + runs[1]);
    let mut mesh = Mesh::default();
    mesh.reserve_vertices(1 + count * BANDS + 13);
    mesh.reserve_triangles(count * (2 * BANDS - 1) + 12);
    mesh.colored_vertex(center, base);

    let mut sample = |side: Vec2, normal: Vec2| {
        let origin = center + vec2(half.x * side.x, half.y * side.y);
        let p = origin + normal * radius;
        // Past the corner center, shrink the rectangle instead of inverting its arcs.
        let inset = |d: f32| origin + normal * (radius - d).max(0.) - side * (d - radius).max(0.);
        let u = ((p.x - r.left()) / size.x).clamp(0., 1.);
        let v = ((p.y - r.top()) / size.y).clamp(0., 1.);
        let facing = normal.dot(vec2(-0.55, -0.835));
        let key = facing.max(0.).powi(2) * (0.13 + 0.87 * (1. - u) * (1. - v));
        let cool = (-facing).max(0.).powi(2) * (0.16 + 0.84 * u * v);
        let glint = pointer.map_or(0., |cursor| {
            let weight = (1. - cursor.distance_sq(p) / (REACH * REACH)).max(0.);
            strength * weight * weight * weight
        });

        // The shadow is outside the glass. Its tail falls further below the card.
        // Transparent stand-in vertices keep the strip topology unchanged, but
        // let a floating window leave its rounded corners clear.
        if shadow {
            let shadow = (24. + 12. * normal.y) * (0.8 + 0.4 * strength);
            mesh.colored_vertex(p + normal * spread + lift, Color32::TRANSPARENT);
            mesh.colored_vertex(
                p + (normal * spread + lift) * 0.37,
                Color32::from_black_alpha((shadow * 0.34) as u8),
            );
            mesh.colored_vertex(
                p + normal * feather,
                Color32::from_black_alpha(shadow as u8),
            );
        } else {
            let edge = p + normal * feather;
            for _ in 0..3 {
                mesh.colored_vertex(edge, Color32::TRANSPARENT);
            }
        }

        // The silhouette spans one physical pixel. The narrow key light fades
        // completely at grazing angles, leaving a separate cool return below.
        mesh.colored_vertex(
            inset(feather),
            reflect(
                base,
                key * (46. + 77. * strength) + 53. * glint,
                cool * (16. + 34. * strength) + 9. * glint,
            ),
        );
        mesh.colored_vertex(
            inset(feather + depth * 0.16),
            base.blend(Color32::from_black_alpha(
                (4. + 10. * cool + 5. * key) as u8,
            )),
        );
        mesh.colored_vertex(
            inset(feather + depth * 0.46),
            reflect(
                base,
                key * (4. + 6. * strength) + 6. * glint,
                cool * (6. + 9. * strength) + 4. * glint,
            ),
        );
        mesh.colored_vertex(
            inset(feather + depth),
            reflect(base, 3. * key + 2. * glint, 3. * cool + glint),
        );
    };

    // Walk clockwise. Each quarter arc and straight run omits its last point,
    // sharing that vertex with its neighbor, including on fully rounded pills.
    let corners = [vec2(-1., -1.), vec2(1., -1.), vec2(1., 1.), vec2(-1., 1.)];
    let normals = [-Vec2::X, -Vec2::Y, Vec2::X, Vec2::Y];
    let (sin, cos) = (std::f32::consts::FRAC_PI_2 / arc as f32).sin_cos();
    for i in 0..4 {
        let next = (i + 1) % 4;
        let mut n = normals[i];
        for _ in 0..arc {
            sample(corners[i], n);
            n = vec2(cos * n.x - sin * n.y, sin * n.x + cos * n.y);
        }
        let run = runs[i % 2];
        for j in 0..run {
            let side = corners[i] + (corners[next] - corners[i]) * (j as f32 / run as f32);
            sample(side, normals[next]);
        }
    }
    for i in 0..count {
        let a = (1 + i * BANDS) as u32;
        let b = (1 + ((i + 1) % count) * BANDS) as u32;
        for j in 0..BANDS as u32 - 1 {
            mesh.add_triangle(a + j, b + j, a + j + 1);
            mesh.add_triangle(a + j + 1, b + j, b + j + 1);
        }
        mesh.add_triangle(0, a + BANDS as u32 - 1, b + BANDS as u32 - 1);
    }
    if let Some(cursor) = pointer {
        // Fit the dim interior reflection inside the rounded boundary. Near the
        // bevel it recedes smoothly as the edge glint becomes dominant.
        let d = (cursor - center).abs() - half;
        let clearance = radius - d.max(Vec2::ZERO).length() - d.x.max(d.y).min(0.);
        let width = (clearance - 1.).min(76.);
        if width > 2. {
            let alpha = (strength * (width / 32.).min(1.) * 6.).round() as u8;
            let start = mesh.vertices.len() as u32;
            mesh.colored_vertex(cursor, GLASS_HIGHLIGHT.gamma_multiply_u8(alpha));
            for i in 0..12 {
                let (s, c) = (i as f32 * std::f32::consts::TAU / 12.).sin_cos();
                mesh.colored_vertex(cursor + vec2(c, s * 0.7) * width, Color32::TRANSPARENT);
                mesh.add_triangle(start, start + 1 + i, start + 1 + (i + 1) % 12);
            }
        }
    }
    mesh
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::pos2;

    #[test]
    fn rounded_surfaces_keep_winding_and_a_small_vertex_budget_at_hidpi() {
        for (size, radius) in [
            (vec2(350., 44.), 22.),
            (vec2(366., 470.), 26.),
            (vec2(1200., 64.), 32.),
            (vec2(64., 64.), 32.),
            (vec2(82., 32.), 0.),
            (vec2(40., 8.), 2.),
        ] {
            let r = Rect::from_min_size(pos2(12.25, 7.5), size);
            for px in [1., 0.8, 0.5] {
                let m = mesh(r, radius, Color32::BLACK, 0.75, px, Some(r.center()), true);
                assert!(m.is_valid() && m.vertices.len() < 720);
                assert!(m.vertices.iter().all(|v| r.expand(14.).contains(v.pos)));
                for tri in m.indices.as_chunks::<3>().0 {
                    let a = m.vertices[tri[0] as usize].pos;
                    let b = m.vertices[tri[1] as usize].pos - a;
                    let c = m.vertices[tri[2] as usize].pos - a;
                    assert!(b.x * c.y - b.y * c.x >= -0.01, "{size:?}, {radius}, {px}");
                }
            }
        }
    }

    #[test]
    fn face_retains_its_tint_and_pointer_light_does_not_wrap_the_perimeter() {
        let r = Rect::from_min_size(Pos2::ZERO, vec2(580., 240.));
        let base = Color32::from_rgba_unmultiplied(23, 28, 36, 210);
        let cursor = pos2(162., 1.);
        let resting = mesh(r, 22., base, 1., 0.5, None, true);
        let lit = mesh(r, 22., base, 1., 0.5, Some(cursor), true);
        assert_eq!(resting.vertices[0].color, base);
        assert_eq!(resting.indices, lit.indices);
        let mut changed = false;
        for (a, b) in resting.vertices.iter().zip(&lit.vertices) {
            assert_eq!(a.pos, b.pos);
            if a.color != b.color {
                assert!(a.pos.distance(cursor) <= REACH + 8.);
                changed = true;
            }
        }
        assert!(changed);
        let mut key = 0_u8;
        let mut bounce = 0_u8;
        let mut minimum = u8::MAX;
        for ray in resting.vertices[1..].as_chunks::<BANDS>().0 {
            let rim = &ray[3];
            if rim.pos.x < r.center().x && rim.pos.y < r.center().y {
                key = key.max(rim.color.b());
            }
            if rim.pos.x > r.center().x && rim.pos.y > r.center().y {
                bounce = bounce.max(rim.color.b());
            }
            minimum = minimum.min(rim.color.b());
        }
        assert!(key > bounce && bounce > minimum && minimum <= base.b() + 1);
    }

    #[test]
    fn floating_surfaces_leave_their_outer_shadow_transparent() {
        let r = Rect::from_min_size(Pos2::ZERO, vec2(632., 124.));
        let base = Color32::from_rgba_unmultiplied(24, 28, 37, 237);
        let floating = mesh(r, 25., base, 0.48, 0.5, None, false);
        let shadowed = mesh(r, 25., base, 0.48, 0.5, None, true);
        assert!(floating.is_valid());
        assert!(
            floating
                .vertices
                .iter()
                .filter(|v| !r.contains(v.pos))
                .all(|v| v.color == Color32::TRANSPARENT)
        );
        assert!(
            shadowed
                .vertices
                .iter()
                .any(|v| v.color.a() > 0 && v.color.b() == 0)
        );
    }
}
