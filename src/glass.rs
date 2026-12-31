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
    sync::{Arc, LazyLock, Mutex, OnceLock},
    time::Duration,
};

const BANDS: usize = 7;
const REACH: f32 = 112.;
/// Retry delay after a dock motion capture could not be sampled or rendered.
const RETRY_INTERVAL: f64 = 0.05;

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

#[derive(Clone, PartialEq)]
struct DockSnapshot {
    rect: Rect,
    source_rect: Rect,
    screen_rect: Rect,
    density_bits: u32,
    shapes: Arc<[egui::epaint::ClippedShape]>,
}

/// Adaptive dock-glass state stored in egui's temporary context data.
///
/// While content behind the dock is changing (scrolling, scrollbar drag,
/// smooth-scroll momentum, animations or window resize), the dock renders
/// every frame at [`crate::design::DOCK_GLASS_MOTION_DENSITY`]. Once the
/// recorded shapes stay unchanged for both [`crate::design::DOCK_GLASS_INTERVAL`]
/// (and any active scroll window) and [`crate::design::DOCK_GLASS_SETTLE_FRAMES`]
/// consecutive frames, it captures one full-quality frame and filters the
/// optics on a worker thread, so the refine never stalls a frame.
#[derive(Clone, Default)]
struct DockState {
    full_quality: bool,
    motion_until: f64,
    last_change_at: f64,
    stable_frames: u8,
    prefer_full: bool,
    /// Earliest time a retry of the motion capture may run while the recorded
    /// content stays unchanged and no texture exists yet.
    retry_at: f64,
    generation: u64,
    pending: Option<u64>,
    snapshot: Option<DockSnapshot>,
}

fn dock_state_id() -> Id {
    Id::new("luma.dock.glass.state")
}

fn dock_result_id(generation: u64) -> Id {
    Id::new(("luma.dock.glass.result", generation))
}

/// Mark scroll motion active for the dock until `until` (egui time).
/// Unlike panel glass, the dock never freezes on an old frame during scroll;
/// it renders at motion density whenever recorded shapes change.
pub(crate) fn note_dock_scroll(ctx: &Context, until: f64) {
    ctx.data_mut(|data| {
        let state = data.get_temp_mut_or_default::<DockState>(dock_state_id());
        state.motion_until = state.motion_until.max(until);
        state.prefer_full = false;
    });
}

/// Ask the dock to refine to full quality as soon as its content is stable
/// (used when returning from the immersive page). The refine runs on a worker
/// thread, so it never blocks the frame that asks for it.
pub(crate) fn request_dock_full_refresh(ctx: &Context) {
    ctx.data_mut(|data| {
        let state = data.get_temp_mut_or_default::<DockState>(dock_state_id());
        state.prefer_full = true;
        state.motion_until = 0.;
    });
}

/// Relative scale factor passed to `texture_with_at_density` during motion so
/// effective texels-per-logical-point stays bounded across 1x–2x+ DPI displays.
pub(crate) fn dock_motion_density(pixels_per_point: f32) -> f32 {
    let ppp = if pixels_per_point.is_finite() && pixels_per_point > 0. {
        pixels_per_point.max(1.)
    } else {
        1.
    };
    (crate::design::DOCK_GLASS_MOTION_DENSITY / ppp).clamp(0.05, crate::design::DOCK_GLASS_DENSITY)
}

/// Render or reuse the dock's software liquid-glass backdrop.
///
/// Content changes keep up with a motion-density capture on the UI thread.
/// Once the recorded shapes settle, a full-density capture is filtered on a
/// worker thread and uploaded when it arrives; until then the motion texture
/// stays on screen, so refining never costs a stalled frame.
pub(crate) fn render_dock_backdrop(
    ui: &Ui,
    request: miuix::glass_effect::StyledGlassMaterialRequest,
    source: &LayerBackdrop,
    glass: &mut Option<TextureHandle>,
    glass_at: &mut f64,
) -> Option<TextureId> {
    let ctx = ui.ctx();
    let now = ctx.input(|i| i.time);
    let hold_until = hold(ctx);
    let state_id = dock_state_id();
    let mut state = ctx
        .data(|data| data.get_temp::<DockState>(state_id))
        .unwrap_or_default();

    if now < state.last_change_at {
        state.last_change_at = now;
    }
    if now + 10. < state.motion_until {
        state.motion_until = 0.;
    }

    // Returning from the immersive view: the desktop reappears underneath the
    // crossfade. Keep the dock capture frozen for the return hold so the first
    // desktop frames never pay for a glass render mid-transition; refine once
    // the hold ends.
    if state.prefer_full && glass.is_some() && now < hold_until {
        ctx.request_repaint_after(Duration::from_secs_f64((hold_until - now).max(0.001)));
        ctx.data_mut(|data| data.insert_temp(state_id, state));
        return glass.as_ref().map(TextureHandle::id);
    }

    let sampled = source.sample(
        ui,
        request.request.rect,
        &BackdropEffects::new(),
        |sample| {
            let density_bits = sample.pixels_per_point.to_bits();
            let unchanged = state.snapshot.as_ref().is_some_and(|prev| {
                prev.rect == sample.rect
                    && prev.source_rect == sample.source_rect
                    && prev.screen_rect == sample.screen_rect
                    && prev.density_bits == density_bits
                    && prev.shapes.as_ref() == sample.shapes
            });
            let next = (!unchanged).then(|| DockSnapshot {
                rect: sample.rect,
                source_rect: sample.source_rect,
                screen_rect: sample.screen_rect,
                density_bits,
                shapes: Arc::from(sample.shapes),
            });
            Some((unchanged, next))
        },
    );
    let Some((unchanged, next_snapshot)) = sampled else {
        // No visible recording in this pass. Keep the last good refracting
        // capture instead of dropping to the flat fallback.
        ctx.data_mut(|data| data.insert_temp(state_id, state));
        return glass.as_ref().map(TextureHandle::id);
    };

    let has_texture = glass.is_some();

    // Take a refinement that finished on its worker thread, but only while the
    // recorded content still matches the frame the capture was taken from.
    if let Some(generation) = state.pending {
        let result_id = dock_result_id(generation);
        let finished = ctx.data_mut(|data| {
            data.get_temp_mut_or_default::<Option<Arc<ColorImage>>>(result_id)
                .take()
        });
        if let Some(image) = finished {
            state.pending = None;
            if unchanged {
                let image = Arc::try_unwrap(image).unwrap_or_else(|shared| (*shared).clone());
                let handle =
                    ctx.load_texture("miuix.glass.dock", image, egui::TextureOptions::LINEAR);
                *glass = Some(handle);
                *glass_at = now;
                state.full_quality = true;
                state.prefer_full = false;
            }
        }
    }

    if !unchanged {
        state.last_change_at = now;
        state.stable_frames = 0;
        state.full_quality = false;
        state.pending = None;
        // The return-refine request only applies while the backdrop is still;
        // once the page changes again it refines after the next settle instead
        // of stacking a capture on the very next frame.
        state.prefer_full = false;
    } else if has_texture {
        state.stable_frames = state.stable_frames.saturating_add(1);
    }

    // Stationary at full quality: reuse the uploaded capture untouched.
    if state.full_quality && unchanged && glass.is_some() {
        ctx.data_mut(|data| data.insert_temp(state_id, state));
        return glass.as_ref().map(TextureHandle::id);
    }

    let scrolling = now < state.motion_until;
    let settle_at = state
        .motion_until
        .max(state.last_change_at + crate::design::DOCK_GLASS_INTERVAL);

    // New or changed content keeps up with a cheap motion-density capture.
    // After a failure the recorded snapshot moves on so unchanged frames take
    // the settle/refine path instead of re-rendering at full speed every time;
    // without a texture a retry is only attempted once the short delay ends.
    let motion_due = !unchanged || (!has_texture && now >= state.retry_at);
    if motion_due {
        let density = dock_motion_density(ui.pixels_per_point());
        let prev_id = glass.as_ref().map(TextureHandle::id);
        let images = OnceLock::new();
        let id = request.texture_with_at_density(
            ui,
            source,
            glass,
            |id| {
                images
                    .get_or_init(backdrop_images)
                    .get(&id)
                    .map(|image| image.as_ref())
            },
            density,
        );
        state.full_quality = false;
        if let Some(snapshot) = next_snapshot {
            state.snapshot = Some(snapshot);
        }
        match id {
            Some(id) => {
                if Some(id) != prev_id {
                    *glass_at = now;
                }
                state.retry_at = 0.;
            }
            None => {
                // The old texture stays in `glass` and is returned below, so
                // the dock keeps its last refraction instead of going flat.
                // Retry briefly; the updated snapshot lets unchanged frames
                // settle and recover through the background refine.
                state.retry_at = now + RETRY_INTERVAL;
                ctx.request_repaint_after(Duration::from_secs_f64(RETRY_INTERVAL));
            }
        }
    }

    // Once the page settles, capture full quality here and let a worker finish
    // the optics; the motion texture stays on screen until it lands.
    let settled =
        now >= settle_at && state.stable_frames >= crate::design::DOCK_GLASS_SETTLE_FRAMES;
    let want_refine = unchanged
        && !state.full_quality
        && !scrolling
        && now >= hold_until
        && (state.prefer_full || settled)
        && state.pending.is_none();
    if want_refine {
        let generation = state.generation.wrapping_add(1);
        let images = OnceLock::new();
        let pending = request.pending_at_density(
            ui,
            source,
            |id| {
                images
                    .get_or_init(backdrop_images)
                    .get(&id)
                    .map(|image| image.as_ref())
            },
            crate::design::DOCK_GLASS_DENSITY,
        );
        if let Some(pending) = pending {
            state.generation = generation;
            state.pending = Some(generation);
            let ctx = ctx.clone();
            std::thread::spawn(move || {
                let image = pending.render();
                ctx.data_mut(|data| {
                    data.insert_temp(dock_result_id(generation), Some(Arc::new(image)))
                });
                ctx.request_repaint();
            });
        }
    }

    if !state.full_quality && state.pending.is_none() && now < settle_at {
        ctx.request_repaint_after(Duration::from_secs_f64((settle_at - now).max(0.001)));
    } else if !state.full_quality && state.pending.is_none() && now < hold_until {
        // The return transition is still settling; refine once it ends so the
        // capture never competes with the crossfade frames.
        ctx.request_repaint_after(Duration::from_secs_f64((hold_until - now).max(0.001)));
    } else if want_refine && state.pending.is_none() {
        // The capture declined this frame (no visible recording yet); retry
        // shortly instead of spinning.
        ctx.request_repaint_after(Duration::from_secs_f64(RETRY_INTERVAL));
    } else if !state.full_quality
        && state.pending.is_none()
        && glass.is_some()
        && state.stable_frames < crate::design::DOCK_GLASS_SETTLE_FRAMES
    {
        // Settling needs a short run of identical frames; ask for the next
        // one so an idle page can still refine (and recover from a failed
        // motion capture) without waiting for unrelated input.
        ctx.request_repaint();
    }
    if state.full_quality {
        state.prefer_full = false;
    }
    ctx.data_mut(|data| data.insert_temp(state_id, state));
    glass.as_ref().map(TextureHandle::id)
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
    let images = OnceLock::new();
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
                |id| {
                    images
                        .get_or_init(backdrop_images)
                        .get(&id)
                        .map(|image| image.as_ref())
                },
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

    #[test]
    fn dock_motion_density_scales_inversely_with_hidpi_without_dropping_blur() {
        let effective = crate::design::DOCK_GLASS_MOTION_DENSITY;
        for ppp in [1.0_f32, 1.25, 1.5, 2.0] {
            let expected_eff = effective;
            let scale = dock_motion_density(ppp);
            assert!(scale <= crate::design::DOCK_GLASS_DENSITY);
            assert!((scale * ppp - expected_eff).abs() < 0.001, "ppp={ppp}");
            // Blur sigma = (DOCK_GLASS_BLUR / 3.0) * (scale * ppp) * 0.45 must stay > 0.5.
            let sigma = (crate::design::DOCK_GLASS_BLUR / 3.0) * (scale * ppp) * 0.45;
            assert!(sigma > 0.5, "blur disabled at ppp={ppp}: sigma={sigma}");
        }
        assert_eq!(
            dock_motion_density(f32::NAN),
            crate::design::DOCK_GLASS_MOTION_DENSITY
        );
        assert_eq!(
            dock_motion_density(0.0),
            crate::design::DOCK_GLASS_MOTION_DENSITY
        );
    }

    #[test]
    fn dock_backdrop_updates_every_motion_frame_and_refines_when_settled() {
        let ctx = Context::default();
        let screen = Rect::from_min_size(Pos2::ZERO, vec2(400., 240.));
        let island = Rect::from_min_size(pos2(24., 142.), vec2(352., 82.));
        let field = Rect::from_min_max(pos2(0., 96.), screen.right_bottom());
        let mut glass: Option<TextureHandle> = None;
        let mut glass_at = 0.0_f64;

        let mut step = |time: f64, scroll_y: f32, scrolling: bool, return_refresh: bool| {
            if scrolling {
                note_dock_scroll(&ctx, time + crate::design::DOCK_GLASS_SCROLL_HOLD);
            }
            if return_refresh {
                request_dock_full_refresh(&ctx);
            }
            let mut rendered_id = None;
            let mut input = egui::RawInput {
                screen_rect: Some(screen),
                time: Some(time),
                ..Default::default()
            };
            input
                .viewports
                .entry(egui::ViewportId::ROOT)
                .or_default()
                .native_pixels_per_point = Some(1.5);
            let _ = ctx.run(input, |ctx| {
                egui::CentralPanel::default()
                    .frame(egui::Frame::NONE)
                    .show(ctx, |ui| {
                        let source = LayerBackdrop::new(Id::new("test-dock"));
                        source.record(ui, field, |ui| {
                            ui.painter().rect_filled(screen, 0., crate::design::BASE);
                            ui.painter().rect_filled(
                                Rect::from_min_size(pos2(40., 120. + scroll_y), vec2(220., 40.)),
                                6.,
                                Color32::from_rgb(90, 140, 210),
                            );
                        });
                        GlassEffect::new()
                            .shape(GlassShape::new(crate::design::RADIUS_DOCK))
                            .style(GlassDefaults::style(true))
                            .fill(crate::design::dock_glass_fill())
                            .styled_material_with(None::<GlassMaterial>, |ui, request| {
                                let id = render_dock_backdrop(
                                    ui,
                                    request,
                                    &source,
                                    &mut glass,
                                    &mut glass_at,
                                );
                                rendered_id = id;
                                id
                            })
                            .paint(ui, island);
                    });
            });
            let size = glass.as_ref().map(|h| h.size());
            (rendered_id, size)
        };

        let full_size = [
            (screen.width() * 1.5 * crate::design::DOCK_GLASS_DENSITY).round() as usize,
            (screen.height() * 1.5 * crate::design::DOCK_GLASS_DENSITY).round() as usize,
        ];
        let motion_size = [
            (screen.width() * 1.5 * dock_motion_density(1.5)).round() as usize,
            (screen.height() * 1.5 * dock_motion_density(1.5)).round() as usize,
        ];

        // 1. First frame renders a cheap motion-density capture.
        let (id0, sz0) = step(1.000, 0., false, false);
        assert!(id0.is_some());
        assert_eq!(sz0, Some(motion_size));

        // 2. A stationary frame before the settle delay reuses that capture.
        let (id1, sz1) = step(1.008, 0., false, false);
        assert_eq!(id1, id0);
        assert_eq!(sz1, Some(motion_size));

        // 3. Real scroll updates EVERY frame at motion density (never frozen on id0).
        let (id2, sz2) = step(1.016, 6., true, false);
        assert_ne!(id2, id0);
        assert_eq!(sz2, Some(motion_size));
        let (id3, sz3) = step(1.024, 12., true, false);
        assert_ne!(id3, id2);
        assert_eq!(sz3, Some(motion_size));

        // 4. Intermediate unchanged frame during scroll reuses the motion capture.
        let (id4, sz4) = step(1.028, 12., false, false);
        assert_eq!(id4, id3);
        assert_eq!(sz4, Some(motion_size));

        // 5. Once the page settles, the full-quality refine runs on a worker
        // thread. The capture frame keeps the motion texture on screen, and the
        // refined capture lands on a later frame.
        let settle_t = 1.024 + crate::design::DOCK_GLASS_SCROLL_HOLD + 0.02;
        let (id5, sz5) = step(settle_t, 12., false, false);
        assert_eq!(id5, id3);
        assert_eq!(sz5, Some(motion_size));
        let mut refined = None;
        let mut time = settle_t + 0.016;
        for _ in 0..200 {
            let (id, size) = step(time, 12., false, false);
            if size == Some(full_size) {
                refined = Some(id);
                break;
            }
            time += 0.016;
            std::thread::sleep(Duration::from_millis(2));
        }
        let id5 = refined.expect("the worker refine should land within a few frames");
        assert!(id5.is_some());

        // 6. Stationary frame after refine reuses the full-quality capture.
        let (id6, sz6) = step(time + 0.016, 12., false, false);
        assert_eq!(id6, id5);
        assert_eq!(sz6, Some(full_size));

        // 7. Non-scroll content change (e.g. scrollbar drag) switches to motion density on frame 1.
        let (id7, sz7) = step(time + 0.032, 24., false, false);
        assert_ne!(id7, id6);
        assert_eq!(sz7, Some(motion_size));

        // 8. Return from immersive asks for a full refine straight away: the
        // first changed frame stays at motion density, the refine lands async.
        let (id8, sz8) = step(time + 0.048, 36., false, true);
        assert_ne!(id8, id7);
        assert_eq!(sz8, Some(motion_size));
        let mut full_id = None;
        let mut time = time + 0.064;
        for _ in 0..200 {
            let (id, size) = step(time, 36., false, false);
            if size == Some(full_size) {
                full_id = Some(id);
                break;
            }
            time += 0.016;
            std::thread::sleep(Duration::from_millis(2));
        }
        assert!(full_id.is_some());

        // 9. Returning from the immersive view freezes the current dock
        // capture through the return hold; the refine starts after it ends.
        let (changed_id, changed_size) = step(time + 0.032, 48., false, false);
        assert_eq!(changed_size, Some(motion_size));
        let hold_start = time + 0.048;
        request_dock_full_refresh(&ctx);
        set_hold(&ctx, hold_start + crate::design::DOCK_GLASS_RETURN_HOLD);
        let (frozen_id, frozen_size) = step(hold_start, 48., false, false);
        assert_eq!(frozen_id, changed_id);
        assert_eq!(frozen_size, Some(motion_size));
        let released = hold_start + crate::design::DOCK_GLASS_RETURN_HOLD + 0.016;
        let (released_id, released_size) = step(released, 48., false, false);
        assert_eq!(released_id, changed_id);
        assert_eq!(released_size, Some(motion_size));
        let mut refined = None;
        let mut time = released + 0.016;
        for _ in 0..200 {
            let (id, size) = step(time, 48., false, false);
            if size == Some(full_size) {
                refined = Some(id);
                break;
            }
            time += 0.016;
            std::thread::sleep(Duration::from_millis(2));
        }
        assert!(refined.is_some());
    }

    #[test]
    fn failed_dock_capture_keeps_last_texture_and_recovers_when_image_arrives() {
        let ctx = Context::default();
        let screen = Rect::from_min_size(Pos2::ZERO, vec2(400., 240.));
        let island = Rect::from_min_size(pos2(24., 142.), vec2(352., 82.));
        let field = Rect::from_min_max(pos2(0., 96.), screen.right_bottom());
        // A user texture with no CPU image: the software sampler cannot resolve
        // it, so every capture containing this mesh fails.
        let missing = TextureId::User(0xDEAD_BEEF);
        let mut glass: Option<TextureHandle> = None;
        let mut glass_at = 0.0_f64;

        let mut step = |time: f64, broken: bool| {
            let mut rendered_id = None;
            let mut input = egui::RawInput {
                screen_rect: Some(screen),
                time: Some(time),
                ..Default::default()
            };
            input
                .viewports
                .entry(egui::ViewportId::ROOT)
                .or_default()
                .native_pixels_per_point = Some(1.5);
            let _ = ctx.run(input, |ctx| {
                egui::CentralPanel::default()
                    .frame(egui::Frame::NONE)
                    .show(ctx, |ui| {
                        let source = LayerBackdrop::new(Id::new("test-dock-failure"));
                        source.record(ui, field, |ui| {
                            ui.painter().rect_filled(screen, 0., crate::design::BASE);
                            ui.painter().rect_filled(
                                Rect::from_min_size(pos2(40., 120.), vec2(220., 40.)),
                                6.,
                                Color32::from_rgb(90, 140, 210),
                            );
                            if broken {
                                let mut mesh = egui::Mesh::default();
                                mesh.colored_vertex(island.center(), Color32::WHITE);
                                mesh.colored_vertex(island.center() + vec2(8., 0.), Color32::WHITE);
                                mesh.colored_vertex(island.center() + vec2(0., 8.), Color32::WHITE);
                                mesh.indices = vec![0, 1, 2];
                                mesh.texture_id = missing;
                                ui.painter().add(egui::Shape::mesh(mesh));
                            }
                        });
                        GlassEffect::new()
                            .shape(GlassShape::new(crate::design::RADIUS_DOCK))
                            .style(GlassDefaults::style(true))
                            .fill(crate::design::dock_glass_fill())
                            .styled_material_with(None::<GlassMaterial>, |ui, request| {
                                let id = render_dock_backdrop(
                                    ui,
                                    request,
                                    &source,
                                    &mut glass,
                                    &mut glass_at,
                                );
                                rendered_id = id;
                                id
                            })
                            .paint(ui, island);
                    });
            });
            let size = glass.as_ref().map(|h| h.size());
            (rendered_id, size)
        };

        let full_size = [
            (screen.width() * 1.5 * crate::design::DOCK_GLASS_DENSITY).round() as usize,
            (screen.height() * 1.5 * crate::design::DOCK_GLASS_DENSITY).round() as usize,
        ];
        let motion_size = [
            (screen.width() * 1.5 * dock_motion_density(1.5)).round() as usize,
            (screen.height() * 1.5 * dock_motion_density(1.5)).round() as usize,
        ];

        // 1. A clean first frame produces the motion-density capture.
        let (id0, sz0) = step(1.000, false);
        assert!(id0.is_some());
        assert_eq!(sz0, Some(motion_size));

        // 2. A changed frame whose capture fails keeps the previous texture on
        // screen instead of returning None (which would flatten the dock), and
        // records the attempted snapshot.
        let (id1, sz1) = step(1.016, true);
        assert_eq!(id1, id0);
        assert_eq!(sz1, Some(motion_size));
        let state = ctx
            .data(|data| data.get_temp::<DockState>(dock_state_id()))
            .expect("state should be written back after a failed capture");
        assert!(!state.full_quality);
        let stable_after_failure = state.stable_frames;

        // 3. The identical frame takes the unchanged path: it does not retry
        // the motion capture at full speed, and progress is counted.
        let (id2, sz2) = step(1.032, true);
        assert_eq!(id2, id0);
        assert_eq!(sz2, Some(motion_size));
        let state = ctx
            .data(|data| data.get_temp::<DockState>(dock_state_id()))
            .unwrap();
        assert_eq!(state.stable_frames, stable_after_failure + 1);

        // 4. Supplying the missing CPU image lets the settle/refine path
        // recover full quality without any content change.
        remember_image(
            missing,
            ColorImage::filled([2, 2], Color32::from_rgb(200, 120, 80)),
        );
        let mut refined = None;
        let mut time = 1.048;
        for _ in 0..200 {
            let (id, size) = step(time, true);
            if size == Some(full_size) {
                refined = Some(id);
                break;
            }
            time += 0.016;
            std::thread::sleep(Duration::from_millis(2));
        }
        let refined = refined.expect("the background refine should recover full quality");
        assert!(refined.is_some());
        assert_ne!(refined, id0);
    }
}
