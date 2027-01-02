//! Unified Liquid Glass material system.
//!
//! On Direct3D 12 (wgpu) and OpenGL (glow), every glass surface renders at full
//! native display resolution via [`crate::glass_gpu`]:
//! - Exact Miuix continuous squircle SDF (`miuix::MATERIAL_WGSL`)
//! - Fast tight-crop backdrop capture with solid-rect fast paths and dirty reuse
//! - Multi-pass GPU Gaussian blur + wide ambient color bloom
//! - Snell's-law meniscus refraction, micro chromatic dispersion, dual-rim
//!   Fresnel specular lighting, interactive pointer caustics, and soft shadows
//! - Zero UI-thread stalls, zero background worker spawning, zero idle repaints
//!
//! When running headless (unit tests) or without a GPU shader backend, surfaces
//! fall back cleanly to lightweight geometry while preserving identical layout
//! and missing-texture recovery guarantees.

use crate::design::{BASE, GLASS_HIGHLIGHT, GLASS_TINT};
use crate::glass_gpu::{self, BackdropUpload, DrawSpec};
use egui::{
    Color32, ColorImage, Context, Id, Mesh, Pos2, Rect, Shape, TextureHandle, TextureId, Ui, Vec2,
    epaint::{ClippedShape, Primitive, Vertex, WHITE_UV},
    pos2, vec2,
};
use miuix::backdrop::{BackdropEffects, LayerBackdrop};
use miuix::glass_effect::{GlassShadow, GlassShape};
use std::{
    collections::{HashMap, VecDeque},
    hash::{DefaultHasher, Hash, Hasher},
    sync::{
        Arc, LazyLock, Mutex, OnceLock,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};

const BANDS: usize = 7;
const REACH: f32 = 138.;
const RETRY_INTERVAL: f64 = 0.05;

const DOCK_SLOT_KEY: u64 = 0x4C55_4D41_0001;
const QUEUE_SLOT_KEY: u64 = 0x4C55_4D41_0002;
const CANVAS_SLOT_KEY: u64 = 0x4C55_4D41_0003;

static NEXT_GEN: AtomicU64 = AtomicU64::new(1);

fn next_generation() -> u64 {
    NEXT_GEN.fetch_add(1, Ordering::Relaxed)
}

fn slot_id(key: impl Hash) -> u64 {
    let mut hasher = DefaultHasher::new();
    key.hash(&mut hasher);
    hasher.finish().max(16)
}

/// Published custom-background canvas source for panels and search fields.
#[derive(Clone)]
struct CanvasSource {
    backdrop: Arc<LayerBackdrop>,
    textured: bool,
    screen_rect: Rect,
    bg_id: u64,
}

#[derive(Clone)]
struct CachedCanvas {
    bg_id: u64,
    screen_rect: Rect,
}

/// Publish the opaque canvas recorded in this pass as the backdrop for panel
/// glass. `textured` is true when a background picture is active; `bg_id`
/// uniquely identifies the loaded background image so GPU caches invalidate
/// immediately on wallpaper change without polling or idle repaints.
pub(crate) fn publish_canvas(
    ctx: &Context,
    backdrop: Arc<LayerBackdrop>,
    textured: bool,
    screen_rect: Rect,
    bg_id: u64,
) {
    ctx.data_mut(|data| {
        data.insert_temp(
            Id::new("luma.glass.canvas"),
            CanvasSource {
                backdrop,
                textured,
                screen_rect,
                bg_id,
            },
        );
    });
}

fn canvas(ctx: &Context) -> Option<CanvasSource> {
    ctx.data(|data| data.get_temp::<CanvasSource>(Id::new("luma.glass.canvas")))
}

/// Hold glass updates until `until` (egui time) during immersive return crossfades.
pub(crate) fn set_hold(ctx: &Context, until: f64) {
    ctx.data_mut(|data| data.insert_temp(Id::new("luma.glass.hold"), until));
}

fn hold(ctx: &Context) -> f64 {
    ctx.data(|data| data.get_temp::<f64>(Id::new("luma.glass.hold")))
        .unwrap_or(0.)
}

// ── Live tight-crop backdrop state ──────────────────────────────────────────

#[derive(Clone, PartialEq)]
struct CaptureSnapshot {
    capture_rect: Rect,
    source_rect: Rect,
    shapes: Arc<[ClippedShape]>,
}

#[derive(Clone, Default)]
struct LiveSlotState {
    generation: u64,
    last_rect: Option<Rect>,
    last_image: Option<Arc<ColorImage>>,
    snapshot: Option<CaptureSnapshot>,
    retry_at: f64,
    /// Set when returning from immersive view; keeps previous capture during
    /// the short crossfade hold so return frames stay rock-steady.
    return_hold: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CaptureOutcome {
    /// Unchanged shapes: GPU slot already holds the blurred texture.
    Reused,
    /// Fresh tight-crop image rasterized and ready for GPU upload.
    Updated,
    /// A texture was not yet registered in `backdrop_images`; kept previous capture.
    MissingTexture,
    /// No visible recording in this pass.
    Empty,
}

struct LiveCaptureResult {
    #[cfg_attr(not(test), allow(dead_code))]
    outcome: CaptureOutcome,
    upload: Option<BackdropUpload>,
    backdrop_rect: Rect,
    has_backdrop: bool,
    #[cfg_attr(not(test), allow(dead_code))]
    generation: u64,
}

fn dock_state_id() -> Id {
    Id::new("luma.dock.glass.live")
}

/// Mark scroll motion active. The GPU Liquid Glass engine tracks every scroll
/// frame at crisp resolution without dropping to low-res software soup.
pub(crate) fn note_dock_scroll(ctx: &Context, _until: f64) {
    ctx.data_mut(|data| {
        let state = data.get_temp_mut_or_default::<LiveSlotState>(dock_state_id());
        state.return_hold = false;
    });
}

/// Request a clean refresh after returning from the immersive page.
pub(crate) fn request_dock_full_refresh(ctx: &Context) {
    ctx.data_mut(|data| {
        let state = data.get_temp_mut_or_default::<LiveSlotState>(dock_state_id());
        state.return_hold = true;
    });
}

/// Capture or reuse a tight-cropped backdrop region from a `LayerBackdrop`.
fn capture_live_slot(
    ui: &Ui,
    state_id: Id,
    slot_key: u64,
    source: &LayerBackdrop,
    surface_rect: Rect,
    pad_pt: f32,
    capture_scale: f32,
    blur_pt: f32,
    respect_return_hold: bool,
) -> LiveCaptureResult {
    let ctx = ui.ctx();
    let now = ctx.input(|i| i.time);
    let mut state = ctx
        .data(|d| d.get_temp::<LiveSlotState>(state_id))
        .unwrap_or_default();

    // During return crossfade from immersive, keep the existing dock GPU texture
    // frozen until the brief hold finishes so transitions never hitch.
    let hold_until = hold(ctx);
    if respect_return_hold && state.return_hold && state.last_rect.is_some() && now < hold_until {
        ctx.request_repaint_after(Duration::from_secs_f64((hold_until - now).max(0.001)));
        return LiveCaptureResult {
            outcome: CaptureOutcome::Reused,
            upload: None,
            backdrop_rect: state.last_rect.unwrap_or(surface_rect),
            has_backdrop: true,
            generation: state.generation,
        };
    }

    let wanted = surface_rect.expand(pad_pt);
    let sampled = source.sample(ui, surface_rect, &BackdropEffects::new(), |sample| {
        let capture_rect = wanted
            .intersect(sample.source_rect)
            .intersect(sample.screen_rect);
        if !capture_rect.is_positive() {
            return None;
        }
        let unchanged = state.snapshot.as_ref().is_some_and(|prev| {
            prev.capture_rect == capture_rect
                && prev.source_rect == sample.source_rect
                && prev.shapes.as_ref() == sample.shapes
        });
        if unchanged && state.last_rect.is_some() && state.retry_at == 0.0 {
            return Some((capture_rect, true, None, None));
        }
        // Only retry missing-texture captures after the brief backoff window.
        if unchanged && state.retry_at > 0.0 && now < state.retry_at {
            return Some((capture_rect, true, None, None));
        }
        let raster = rasterize_shapes(ctx, sample.shapes, capture_rect, capture_scale, BASE);
        let next_snap = CaptureSnapshot {
            capture_rect,
            source_rect: sample.source_rect,
            shapes: Arc::from(sample.shapes),
        };
        Some((capture_rect, false, Some(next_snap), raster))
    });

    let Some((capture_rect, reused, next_snap, raster)) = sampled else {
        return LiveCaptureResult {
            outcome: CaptureOutcome::Empty,
            upload: None,
            backdrop_rect: state.last_rect.unwrap_or(surface_rect),
            has_backdrop: state.last_rect.is_some(),
            generation: state.generation,
        };
    };

    if reused {
        if state.retry_at > 0.0 && now < state.retry_at {
            ctx.request_repaint_after(Duration::from_secs_f64((state.retry_at - now).max(0.004)));
        }
        return LiveCaptureResult {
            outcome: CaptureOutcome::Reused,
            upload: None,
            backdrop_rect: state.last_rect.unwrap_or(capture_rect),
            has_backdrop: state.last_rect.is_some(),
            generation: state.generation,
        };
    }

    if let Some(snap) = next_snap {
        state.snapshot = Some(snap);
    }

    match raster {
        Some(image) => {
            let generation = next_generation();
            let image = Arc::new(image);
            state.generation = generation;
            state.last_rect = Some(capture_rect);
            state.last_image = Some(Arc::clone(&image));
            state.retry_at = 0.0;
            state.return_hold = false;
            ctx.data_mut(|d| d.insert_temp(state_id, state));
            LiveCaptureResult {
                outcome: CaptureOutcome::Updated,
                upload: Some(BackdropUpload {
                    key: slot_key,
                    generation,
                    rect: capture_rect,
                    image,
                    blur_pt,
                }),
                backdrop_rect: capture_rect,
                has_backdrop: true,
                generation,
            }
        }
        None => {
            // Preserve the last good backdrop (0.9.2 missing-texture recovery)
            // and retry briefly until the cover texture finishes registering.
            state.retry_at = now + RETRY_INTERVAL;
            let has_prev = state.last_rect.is_some();
            let prev_rect = state.last_rect.unwrap_or(capture_rect);
            let prev_gen = state.generation;
            ctx.data_mut(|d| d.insert_temp(state_id, state));
            ctx.request_repaint_after(Duration::from_secs_f64(RETRY_INTERVAL));
            LiveCaptureResult {
                outcome: CaptureOutcome::MissingTexture,
                upload: None,
                backdrop_rect: prev_rect,
                has_backdrop: has_prev,
                generation: prev_gen,
            }
        }
    }
}

/// Capture or reuse the shared custom-background canvas once per wallpaper/resize.
/// Zero CPU capture, zero GPU uploads, and zero idle repaints on steady frames.
fn prepare_canvas_backdrop(
    ui: &Ui,
    source: &CanvasSource,
) -> Option<(Option<BackdropUpload>, Rect)> {
    let ctx = ui.ctx();
    let cache_id = Id::new("luma.glass.canvas.cache");
    if let Some(cached) = ctx.data(|d| d.get_temp::<CachedCanvas>(cache_id)) {
        if cached.bg_id == source.bg_id && cached.screen_rect == source.screen_rect {
            return Some((None, cached.screen_rect));
        }
    }
    let rect = source.screen_rect;
    if !rect.is_positive() {
        return None;
    }
    let max_side = rect.width().max(rect.height()).max(1.0);
    let scale = (512.0 / max_side).clamp(0.20, 0.50);
    let image = source
        .backdrop
        .sample(ui, rect, &BackdropEffects::new(), |sample| {
            rasterize_shapes(ctx, sample.shapes, rect, scale, BASE)
        })?;
    let generation = next_generation();
    let upload = BackdropUpload {
        key: CANVAS_SLOT_KEY,
        generation,
        rect,
        image: Arc::new(image),
        blur_pt: crate::design::PANEL_GLASS_BLUR,
    };
    ctx.data_mut(|d| {
        d.insert_temp(
            cache_id,
            CachedCanvas {
                bg_id: source.bg_id,
                screen_rect: rect,
            },
        );
    });
    Some((Some(upload), rect))
}

// ── Fast tight-crop software shape rasterizer ───────────────────────────────

fn shape_has_missing_texture(
    shape: &Shape,
    images: &OnceLock<HashMap<TextureId, Arc<ColorImage>>>,
) -> bool {
    match shape {
        Shape::Mesh(mesh) => {
            mesh.texture_id != TextureId::default()
                && !images
                    .get_or_init(backdrop_images)
                    .contains_key(&mesh.texture_id)
        }
        Shape::Vec(shapes) => shapes
            .iter()
            .any(|child| shape_has_missing_texture(child, images)),
        _ => false,
    }
}

/// Rasterize only shapes intersecting `capture_rect` into a compact `ColorImage`.
/// Returns `None` if a referenced non-atlas texture is not yet registered so the
/// caller preserves the previous frame's refraction instead of going flat.
fn rasterize_shapes(
    ctx: &Context,
    shapes: &[ClippedShape],
    capture_rect: Rect,
    capture_scale: f32,
    clear_color: Color32,
) -> Option<ColorImage> {
    if !capture_rect.is_finite() || !capture_rect.is_positive() {
        return None;
    }
    let max_dim = 768.0_f32;
    let clamped_scale = capture_scale
        .min(max_dim / capture_rect.width().max(1.0))
        .min(max_dim / capture_rect.height().max(1.0))
        .clamp(0.15, 1.0);
    let width = (capture_rect.width() * clamped_scale).round().max(2.0) as usize;
    let height = (capture_rect.height() * clamped_scale).round().max(2.0) as usize;

    let images = OnceLock::new();
    let mut visible: Vec<ClippedShape> = Vec::with_capacity(shapes.len().min(64));
    for cs in shapes {
        if !cs.clip_rect.intersects(capture_rect) {
            continue;
        }
        if !cs.shape.visual_bounding_rect().intersects(capture_rect) {
            continue;
        }
        if shape_has_missing_texture(&cs.shape, &images) {
            return None;
        }
        visible.push(cs.clone());
    }

    let mut target = ColorImage::filled([width, height], clear_color);
    if visible.is_empty() {
        return Some(target);
    }

    let primitives = ctx.tessellate(visible, clamped_scale.max(0.5));
    let scale_x = width as f32 / capture_rect.width();
    let scale_y = height as f32 / capture_rect.height();
    let ox = capture_rect.min.x;
    let oy = capture_rect.min.y;
    let atlas_handle = ctx.fonts(|f| f.texture_atlas());
    let atlas_guard = atlas_handle.lock();
    let atlas_img = atlas_guard.image();

    for cp in primitives {
        let clip_x0 = ((cp.clip_rect.min.x - ox) * scale_x).floor().max(0.0) as usize;
        let clip_y0 = ((cp.clip_rect.min.y - oy) * scale_y).floor().max(0.0) as usize;
        let clip_x1 = ((cp.clip_rect.max.x - ox) * scale_x)
            .ceil()
            .clamp(0.0, width as f32) as usize;
        let clip_y1 = ((cp.clip_rect.max.y - oy) * scale_y)
            .ceil()
            .clamp(0.0, height as f32) as usize;
        if clip_x0 >= clip_x1 || clip_y0 >= clip_y1 {
            continue;
        }
        let mesh = match cp.primitive {
            Primitive::Mesh(mesh) => mesh,
            Primitive::Callback(_) => continue,
        };
        if !mesh.is_valid() || mesh.indices.is_empty() {
            continue;
        }

        let is_default_tex = mesh.texture_id == TextureId::default();
        let untextured = is_default_tex
            && mesh
                .vertices
                .iter()
                .all(|v| (v.uv.x - WHITE_UV.x).abs() < 1e-4 && (v.uv.y - WHITE_UV.y).abs() < 1e-4);

        if untextured {
            // Fast path A: axis-aligned solid rectangle (covers >70% of UI shapes).
            if let Some((rx0, ry0, rx1, ry1, color)) = try_solid_axis_rect(&mesh) {
                let x0 = ((rx0 - ox) * scale_x).round().max(clip_x0 as f32) as usize;
                let y0 = ((ry0 - oy) * scale_y).round().max(clip_y0 as f32) as usize;
                let x1 = ((rx1 - ox) * scale_x).round().min(clip_x1 as f32) as usize;
                let y1 = ((ry1 - oy) * scale_y).round().min(clip_y1 as f32) as usize;
                if x0 < x1 && y0 < y1 && color != Color32::TRANSPARENT {
                    fill_solid_rect(&mut target, x0, y0, x1, y1, color);
                }
                continue;
            }
            rasterize_untextured_mesh(
                &mut target,
                &mesh,
                (ox, oy, scale_x, scale_y),
                (clip_x0, clip_y0, clip_x1, clip_y1),
            );
        } else if is_default_tex {
            rasterize_textured_mesh(
                &mut target,
                &mesh,
                atlas_img,
                (ox, oy, scale_x, scale_y),
                (clip_x0, clip_y0, clip_x1, clip_y1),
            );
        } else {
            let Some(img) = images.get_or_init(backdrop_images).get(&mesh.texture_id) else {
                return None;
            };
            rasterize_textured_mesh(
                &mut target,
                &mesh,
                img,
                (ox, oy, scale_x, scale_y),
                (clip_x0, clip_y0, clip_x1, clip_y1),
            );
        }
    }

    Some(target)
}

#[inline]
fn blend_premul(dst: Color32, src: Color32) -> Color32 {
    if src.a() == 255 {
        return src;
    }
    if src == Color32::TRANSPARENT {
        return dst;
    }
    let inv = 255 - u32::from(src.a());
    let r = (u32::from(src.r()) + ((u32::from(dst.r()) * inv + 127) >> 8)).min(255) as u8;
    let g = (u32::from(src.g()) + ((u32::from(dst.g()) * inv + 127) >> 8)).min(255) as u8;
    let b = (u32::from(src.b()) + ((u32::from(dst.b()) * inv + 127) >> 8)).min(255) as u8;
    let a = (u32::from(src.a()) + ((u32::from(dst.a()) * inv + 127) >> 8)).min(255) as u8;
    Color32::from_rgba_premultiplied(r, g, b, a)
}

fn try_solid_axis_rect(mesh: &Mesh) -> Option<(f32, f32, f32, f32, Color32)> {
    if mesh.vertices.len() != 4 || mesh.indices.len() != 6 {
        return None;
    }
    let c = mesh.vertices[0].color;
    if mesh.vertices[1..].iter().any(|v| v.color != c) {
        return None;
    }
    let mut min_x = f32::INFINITY;
    let mut max_x = f32::NEG_INFINITY;
    let mut min_y = f32::INFINITY;
    let mut max_y = f32::NEG_INFINITY;
    for v in &mesh.vertices {
        min_x = min_x.min(v.pos.x);
        max_x = max_x.max(v.pos.x);
        min_y = min_y.min(v.pos.y);
        max_y = max_y.max(v.pos.y);
    }
    for v in &mesh.vertices {
        let on_x = (v.pos.x - min_x).abs() < 0.01 || (v.pos.x - max_x).abs() < 0.01;
        let on_y = (v.pos.y - min_y).abs() < 0.01 || (v.pos.y - max_y).abs() < 0.01;
        if !on_x || !on_y {
            return None;
        }
    }
    Some((min_x, min_y, max_x, max_y, c))
}

fn fill_solid_rect(
    target: &mut ColorImage,
    x0: usize,
    y0: usize,
    x1: usize,
    y1: usize,
    color: Color32,
) {
    let w = target.width();
    if color.a() == 255 {
        for y in y0..y1 {
            let row = &mut target.pixels[y * w + x0..y * w + x1];
            row.fill(color);
        }
    } else {
        for y in y0..y1 {
            let row = &mut target.pixels[y * w + x0..y * w + x1];
            for px in row {
                *px = blend_premul(*px, color);
            }
        }
    }
}

fn rasterize_untextured_mesh(
    target: &mut ColorImage,
    mesh: &Mesh,
    map: (f32, f32, f32, f32),
    clip: (usize, usize, usize, usize),
) {
    let (ox, oy, sx, sy) = map;
    let (cx0, cy0, cx1, cy1) = clip;
    let w = target.width();

    for tri in mesh.indices.as_chunks::<3>().0 {
        let mut v = [
            mesh.vertices[tri[0] as usize],
            mesh.vertices[tri[1] as usize],
            mesh.vertices[tri[2] as usize],
        ];
        if v[0].color == Color32::TRANSPARENT
            && v[1].color == Color32::TRANSPARENT
            && v[2].color == Color32::TRANSPARENT
        {
            continue;
        }
        for vert in &mut v {
            vert.pos.x = (vert.pos.x - ox) * sx;
            vert.pos.y = (vert.pos.y - oy) * sy;
        }
        let mut area = edge_fn(v[0].pos, v[1].pos, v[2].pos);
        if area.abs() < 1e-4 {
            continue;
        }
        if area < 0.0 {
            v.swap(1, 2);
            area = -area;
        }
        let min_x = v[0]
            .pos
            .x
            .min(v[1].pos.x)
            .min(v[2].pos.x)
            .floor()
            .max(cx0 as f32) as usize;
        let max_x = v[0]
            .pos
            .x
            .max(v[1].pos.x)
            .max(v[2].pos.x)
            .ceil()
            .min(cx1 as f32) as usize;
        let min_y = v[0]
            .pos
            .y
            .min(v[1].pos.y)
            .min(v[2].pos.y)
            .floor()
            .max(cy0 as f32) as usize;
        let max_y = v[0]
            .pos
            .y
            .max(v[1].pos.y)
            .max(v[2].pos.y)
            .ceil()
            .min(cy1 as f32) as usize;
        if min_x >= max_x || min_y >= max_y {
            continue;
        }

        let inv_area = 1.0 / area;
        let flat = v[0].color == v[1].color && v[1].color == v[2].color;
        let dx0 = v[1].pos.y - v[2].pos.y;
        let dy0 = v[2].pos.x - v[1].pos.x;
        let dx1 = v[2].pos.y - v[0].pos.y;
        let dy1 = v[0].pos.x - v[2].pos.x;
        let dx2 = v[0].pos.y - v[1].pos.y;
        let dy2 = v[1].pos.x - v[0].pos.x;

        let p0 = pos2(min_x as f32 + 0.5, min_y as f32 + 0.5);
        let mut row_w0 = edge_fn(v[1].pos, v[2].pos, p0);
        let mut row_w1 = edge_fn(v[2].pos, v[0].pos, p0);
        let mut row_w2 = edge_fn(v[0].pos, v[1].pos, p0);

        if flat {
            let color = v[0].color;
            for y in min_y..max_y {
                let mut w0 = row_w0;
                let mut w1 = row_w1;
                let mut w2 = row_w2;
                let row = &mut target.pixels[y * w..y * w + w];
                for x in min_x..max_x {
                    if w0 >= 0.0 && w1 >= 0.0 && w2 >= 0.0 {
                        row[x] = blend_premul(row[x], color);
                    }
                    w0 += dx0;
                    w1 += dx1;
                    w2 += dx2;
                }
                row_w0 += dy0;
                row_w1 += dy1;
                row_w2 += dy2;
            }
        } else {
            let c0 = [
                f32::from(v[0].color.r()),
                f32::from(v[0].color.g()),
                f32::from(v[0].color.b()),
                f32::from(v[0].color.a()),
            ];
            let c1 = [
                f32::from(v[1].color.r()),
                f32::from(v[1].color.g()),
                f32::from(v[1].color.b()),
                f32::from(v[1].color.a()),
            ];
            let c2 = [
                f32::from(v[2].color.r()),
                f32::from(v[2].color.g()),
                f32::from(v[2].color.b()),
                f32::from(v[2].color.a()),
            ];
            for y in min_y..max_y {
                let mut w0 = row_w0;
                let mut w1 = row_w1;
                let mut w2 = row_w2;
                let row = &mut target.pixels[y * w..y * w + w];
                for x in min_x..max_x {
                    if w0 >= 0.0 && w1 >= 0.0 && w2 >= 0.0 {
                        let b0 = w0 * inv_area;
                        let b1 = w1 * inv_area;
                        let b2 = 1.0 - b0 - b1;
                        let src = Color32::from_rgba_premultiplied(
                            (c0[0] * b0 + c1[0] * b1 + c2[0] * b2).clamp(0.0, 255.0) as u8,
                            (c0[1] * b0 + c1[1] * b1 + c2[1] * b2).clamp(0.0, 255.0) as u8,
                            (c0[2] * b0 + c1[2] * b1 + c2[2] * b2).clamp(0.0, 255.0) as u8,
                            (c0[3] * b0 + c1[3] * b1 + c2[3] * b2).clamp(0.0, 255.0) as u8,
                        );
                        row[x] = blend_premul(row[x], src);
                    }
                    w0 += dx0;
                    w1 += dx1;
                    w2 += dx2;
                }
                row_w0 += dy0;
                row_w1 += dy1;
                row_w2 += dy2;
            }
        }
    }
}

fn rasterize_textured_mesh(
    target: &mut ColorImage,
    mesh: &Mesh,
    image: &ColorImage,
    map: (f32, f32, f32, f32),
    clip: (usize, usize, usize, usize),
) {
    let img_w = image.width();
    let img_h = image.height();
    if img_w == 0 || img_h == 0 {
        return;
    }
    let (ox, oy, sx, sy) = map;
    let (cx0, cy0, cx1, cy1) = clip;
    let w = target.width();
    let max_u = (img_w - 1) as f32;
    let max_v = (img_h - 1) as f32;

    for tri in mesh.indices.as_chunks::<3>().0 {
        let mut v: [Vertex; 3] = [
            mesh.vertices[tri[0] as usize],
            mesh.vertices[tri[1] as usize],
            mesh.vertices[tri[2] as usize],
        ];
        for vert in &mut v {
            vert.pos.x = (vert.pos.x - ox) * sx;
            vert.pos.y = (vert.pos.y - oy) * sy;
        }
        let mut area = edge_fn(v[0].pos, v[1].pos, v[2].pos);
        if area.abs() < 1e-4 {
            continue;
        }
        if area < 0.0 {
            v.swap(1, 2);
            area = -area;
        }
        let min_x = v[0]
            .pos
            .x
            .min(v[1].pos.x)
            .min(v[2].pos.x)
            .floor()
            .max(cx0 as f32) as usize;
        let max_x = v[0]
            .pos
            .x
            .max(v[1].pos.x)
            .max(v[2].pos.x)
            .ceil()
            .min(cx1 as f32) as usize;
        let min_y = v[0]
            .pos
            .y
            .min(v[1].pos.y)
            .min(v[2].pos.y)
            .floor()
            .max(cy0 as f32) as usize;
        let max_y = v[0]
            .pos
            .y
            .max(v[1].pos.y)
            .max(v[2].pos.y)
            .ceil()
            .min(cy1 as f32) as usize;
        if min_x >= max_x || min_y >= max_y {
            continue;
        }

        let inv_area = 1.0 / area;
        let dx0 = v[1].pos.y - v[2].pos.y;
        let dy0 = v[2].pos.x - v[1].pos.x;
        let dx1 = v[2].pos.y - v[0].pos.y;
        let dy1 = v[0].pos.x - v[2].pos.x;
        let dx2 = v[0].pos.y - v[1].pos.y;
        let dy2 = v[1].pos.x - v[0].pos.x;

        let p0 = pos2(min_x as f32 + 0.5, min_y as f32 + 0.5);
        let mut row_w0 = edge_fn(v[1].pos, v[2].pos, p0);
        let mut row_w1 = edge_fn(v[2].pos, v[0].pos, p0);
        let mut row_w2 = edge_fn(v[0].pos, v[1].pos, p0);
        let flat = v[0].color == v[1].color && v[1].color == v[2].color;
        let flat_c = v[0].color;

        for y in min_y..max_y {
            let mut w0 = row_w0;
            let mut w1 = row_w1;
            let mut w2 = row_w2;
            let row = &mut target.pixels[y * w..y * w + w];
            for x in min_x..max_x {
                if w0 >= 0.0 && w1 >= 0.0 && w2 >= 0.0 {
                    let b0 = w0 * inv_area;
                    let b1 = w1 * inv_area;
                    let b2 = 1.0 - b0 - b1;
                    let u = (v[0].uv.x * b0 + v[1].uv.x * b1 + v[2].uv.x * b2).clamp(0.0, 1.0);
                    let tv = (v[0].uv.y * b0 + v[1].uv.y * b1 + v[2].uv.y * b2).clamp(0.0, 1.0);
                    let tx = (u * max_u).round() as usize;
                    let ty = (tv * max_v).round() as usize;
                    let texel = image.pixels[ty * img_w + tx];
                    if texel != Color32::TRANSPARENT {
                        let tint = if flat {
                            flat_c
                        } else {
                            Color32::from_rgba_premultiplied(
                                (f32::from(v[0].color.r()) * b0
                                    + f32::from(v[1].color.r()) * b1
                                    + f32::from(v[2].color.r()) * b2)
                                    .clamp(0.0, 255.0) as u8,
                                (f32::from(v[0].color.g()) * b0
                                    + f32::from(v[1].color.g()) * b1
                                    + f32::from(v[2].color.g()) * b2)
                                    .clamp(0.0, 255.0) as u8,
                                (f32::from(v[0].color.b()) * b0
                                    + f32::from(v[1].color.b()) * b1
                                    + f32::from(v[2].color.b()) * b2)
                                    .clamp(0.0, 255.0) as u8,
                                (f32::from(v[0].color.a()) * b0
                                    + f32::from(v[1].color.a()) * b1
                                    + f32::from(v[2].color.a()) * b2)
                                    .clamp(0.0, 255.0) as u8,
                            )
                        };
                        let src = Color32::from_rgba_premultiplied(
                            ((u32::from(texel.r()) * u32::from(tint.r()) + 127) / 255) as u8,
                            ((u32::from(texel.g()) * u32::from(tint.g()) + 127) / 255) as u8,
                            ((u32::from(texel.b()) * u32::from(tint.b()) + 127) / 255) as u8,
                            ((u32::from(texel.a()) * u32::from(tint.a()) + 127) / 255) as u8,
                        );
                        row[x] = blend_premul(row[x], src);
                    }
                }
                w0 += dx0;
                w1 += dx1;
                w2 += dx2;
            }
            row_w0 += dy0;
            row_w1 += dy1;
            row_w2 += dy2;
        }
    }
}

#[inline]
fn edge_fn(a: Pos2, b: Pos2, p: Pos2) -> f32 {
    (b.x - a.x) * (p.y - a.y) - (b.y - a.y) * (p.x - a.x)
}

// ── CPU cover texture registry for backdrop sampling ────────────────────────

const BACKDROP_IMAGES: usize = 64;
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

// ── Public Liquid Glass Surface APIs ────────────────────────────────────────

fn near_pointer(ui: &Ui, r: Rect, highlight: f32) -> Option<Pos2> {
    if highlight > 0.001 && ui.rect_contains_pointer(r.expand(REACH)) {
        ui.ctx().pointer_hover_pos()
    } else {
        None
    }
}

/// Paint the floating Dock with native-resolution GPU Liquid Glass.
///
/// Captures the tight-cropped scrolling band behind the dock, runs multi-pass
/// GPU Gaussian blur + wide ambient bloom, refracts the curved meniscus edge
/// with subtle chromatic dispersion, and draws crisp dual-rim Fresnel highlights
/// and a grounded elevation shadow.
pub(crate) fn dock(
    ui: &Ui,
    island: Rect,
    source: &LayerBackdrop,
    reduced: bool,
    fallback_tex: &mut Option<TextureHandle>,
) {
    let mut capture = capture_live_slot(
        ui,
        dock_state_id(),
        DOCK_SLOT_KEY,
        source,
        island,
        crate::design::DOCK_GLASS_CAPTURE_PAD,
        crate::design::DOCK_GLASS_CAPTURE_SCALE,
        crate::design::DOCK_GLASS_BLUR,
        true,
    );

    if glass_gpu::available(ui.ctx()) {
        let highlight = if reduced { 0.0 } else { 0.42 };
        let spec = DrawSpec {
            slot_key: DOCK_SLOT_KEY,
            surface: island,
            radius: crate::design::RADIUS_DOCK,
            edge_width_pt: crate::design::DOCK_GLASS_EDGE_WIDTH,
            edge_pow: crate::design::DOCK_GLASS_EDGE_POW,
            refract_pt: crate::design::DOCK_GLASS_REFRACT,
            dispersion_pt: crate::design::DOCK_GLASS_DISPERSION,
            saturation: crate::design::DOCK_GLASS_SATURATION,
            brightness: crate::design::DOCK_GLASS_BRIGHTNESS,
            tint_strength: crate::design::DOCK_GLASS_TINT_STRENGTH,
            wide_mix: crate::design::DOCK_GLASS_WIDE_MIX,
            edge_clarity: crate::design::DOCK_GLASS_EDGE_CLARITY,
            tint: GLASS_TINT,
            rim_key: 0.48,
            rim_cool: 0.22,
            inner_glow: 0.16,
            top_sheen: 0.044,
            highlight,
            pointer: near_pointer(ui, island, highlight),
            shadow: Some(GlassShadow {
                color: Color32::from_black_alpha(crate::design::DOCK_SHADOW_ALPHA),
                offset: vec2(0.0, crate::design::DOCK_SHADOW_OFFSET_Y),
                radius: crate::design::DOCK_SHADOW_RADIUS,
                dispersion: crate::design::DOCK_SHADOW_DISPERSION,
            }),
            backdrop: capture.upload.take(),
            backdrop_rect: capture.backdrop_rect,
            has_backdrop: capture.has_backdrop,
        };
        if glass_gpu::paint(ui.ctx(), ui.painter(), spec) {
            return;
        }
    }

    // Headless / software fallback: upload tight-crop preview if updated and
    // draw Miuix squircle body so headless tests remain deterministic.
    if let Some(upload) = capture.upload {
        let image = Arc::try_unwrap(upload.image).unwrap_or_else(|shared| (*shared).clone());
        *fallback_tex = Some(ui.ctx().load_texture(
            "luma.glass.dock.fallback",
            image,
            egui::TextureOptions::LINEAR,
        ));
    }
    surface_with_shadow(
        ui,
        island,
        crate::design::RADIUS_DOCK,
        crate::design::dock_glass_fill(),
        if reduced { 0.0 } else { 0.42 },
        true,
    );
}

/// Queue overlay: live GPU Liquid Glass refracting the actual page content
/// behind the drawer (works with BOTH default dark theme and custom wallpapers).
pub(crate) fn overlay_live(
    ui: &Ui,
    r: Rect,
    radius: f32,
    source: Option<&LayerBackdrop>,
    highlight: f32,
) {
    let painter = ui.painter();
    if !r.is_finite()
        || !r.is_positive()
        || !painter.is_visible()
        || !ui.is_rect_visible(r.expand(24.0))
    {
        return;
    }
    if glass_gpu::available(ui.ctx()) {
        let (upload, backdrop_rect, has_backdrop, slot_key) = if let Some(src) = source {
            let cap = capture_live_slot(
                ui,
                Id::new("luma.queue.glass.live"),
                QUEUE_SLOT_KEY,
                src,
                r,
                crate::design::QUEUE_GLASS_CAPTURE_PAD,
                crate::design::QUEUE_GLASS_CAPTURE_SCALE,
                crate::design::QUEUE_GLASS_BLUR,
                false,
            );
            (
                cap.upload,
                cap.backdrop_rect,
                cap.has_backdrop,
                QUEUE_SLOT_KEY,
            )
        } else if let Some(cv) = canvas(ui.ctx()).filter(|c| c.textured) {
            if let Some((up, brect)) = prepare_canvas_backdrop(ui, &cv) {
                (up, brect, true, CANVAS_SLOT_KEY)
            } else {
                (None, r, false, 0)
            }
        } else {
            (None, r, false, 0)
        };
        let strength = if highlight.is_finite() {
            highlight.clamp(0.0, 1.0)
        } else {
            0.0
        };
        let spec = DrawSpec {
            slot_key,
            surface: r,
            radius,
            edge_width_pt: 18.0,
            edge_pow: 3.3,
            refract_pt: 12.0,
            dispersion_pt: 1.2,
            saturation: 1.26,
            brightness: 0.01,
            tint_strength: 0.62,
            wide_mix: 0.22,
            edge_clarity: 0.18,
            tint: crate::design::queue_surface(),
            rim_key: 0.38,
            rim_cool: 0.16,
            inner_glow: 0.12,
            top_sheen: 0.032,
            highlight: strength,
            pointer: near_pointer(ui, r, strength),
            shadow: Some(GlassShadow {
                color: Color32::from_black_alpha(126),
                offset: vec2(0.0, 16.0),
                radius: 82.0,
                dispersion: 1.7,
            }),
            backdrop: upload,
            backdrop_rect,
            has_backdrop,
        };
        if glass_gpu::paint(ui.ctx(), painter, spec) {
            return;
        }
    }
    surface_with_shadow(
        ui,
        r,
        radius,
        crate::design::queue_surface(),
        highlight,
        true,
    );
}

/// Queue overlay compatibility entry point (falls back to canvas/crystal glass).
#[allow(dead_code)]
pub fn overlay(ui: &Ui, _key: impl Hash, r: Rect, radius: f32, _base: Color32, highlight: f32) {
    overlay_live(ui, r, radius, None, highlight);
}

/// Paint a stationary glass panel (Settings group cards, search bars).
///
/// With a custom background picture, samples the cached GPU-blurred canvas at
/// 0ms CPU cost. Without one, paints matching native-resolution GPU smoked
/// crystal squircle glass.
pub fn surface(ui: &Ui, key: impl Hash, r: Rect, radius: f32, base: Color32, highlight: f32) {
    let painter = ui.painter();
    if !r.is_finite()
        || !r.is_positive()
        || !painter.is_visible()
        || !ui.is_rect_visible(r.expand(18.0))
    {
        return;
    }
    if glass_gpu::available(ui.ctx()) {
        let [br, bg, bb, ba] = base.to_srgba_unmultiplied();
        let clear = ba < 96;
        let (upload, backdrop_rect, has_backdrop, slot_key) =
            if let Some(cv) = canvas(ui.ctx()).filter(|c| c.textured) {
                if let Some((up, brect)) = prepare_canvas_backdrop(ui, &cv) {
                    (up, brect, true, CANVAS_SLOT_KEY)
                } else {
                    (None, r, false, slot_id(key))
                }
            } else {
                (None, r, false, slot_id(key))
            };
        let strength = if highlight.is_finite() {
            highlight.clamp(0.0, 1.0)
        } else {
            0.0
        };
        let tint = if clear {
            if has_backdrop {
                GLASS_TINT
            } else {
                Color32::from_rgba_unmultiplied(32, 37, 48, 214)
            }
        } else {
            Color32::from_rgba_unmultiplied(br, bg, bb, ba.max(216))
        };
        let spec = DrawSpec {
            slot_key,
            surface: r,
            radius,
            edge_width_pt: if clear { 12.0 } else { 15.0 },
            edge_pow: 3.4,
            refract_pt: if clear { 9.0 } else { 11.0 },
            dispersion_pt: if clear { 0.85 } else { 0.95 },
            saturation: if clear { 1.32 } else { 1.24 },
            brightness: if clear { 0.02 } else { 0.0 },
            tint_strength: if clear { 0.56 } else { 0.68 },
            wide_mix: 0.20,
            edge_clarity: if clear { 0.16 } else { 0.12 },
            tint,
            rim_key: if clear { 0.30 } else { 0.25 },
            rim_cool: if clear { 0.13 } else { 0.10 },
            inner_glow: if clear { 0.09 } else { 0.06 },
            top_sheen: if clear { 0.030 } else { 0.022 },
            highlight: strength,
            pointer: near_pointer(ui, r, strength),
            shadow: Some(GlassShadow {
                color: Color32::from_black_alpha(if clear { 52 } else { 64 }),
                offset: vec2(0.0, if clear { 7.0 } else { 10.0 }),
                radius: if clear { 30.0 } else { 42.0 },
                dispersion: 1.65,
            }),
            backdrop: upload,
            backdrop_rect,
            has_backdrop,
        };
        if glass_gpu::paint(ui.ctx(), painter, spec) {
            return;
        }
    }
    surface_with_shadow(ui, r, radius, base, highlight, true);
}

/// Sleek Miuix segmented-tab glass track backing (Settings frame rate, QQ tabs).
pub fn segmented_track(ui: &Ui, key: impl Hash, r: Rect, reduced: bool) {
    let radius = r.height() * 0.5;
    let base = Color32::from_rgba_unmultiplied(30, 35, 46, 228);
    surface(
        ui,
        ("seg", key),
        r,
        radius,
        base,
        if reduced { 0.0 } else { 0.22 },
    );
}

/// Refined glass capsule for small control surfaces (primary actions, badges).
pub fn capsule(ui: &Ui, r: Rect, color: Color32) {
    let painter = ui.painter();
    if !r.is_finite() || !r.is_positive() || !painter.is_visible() {
        return;
    }
    let radius = r.height() * 0.5;
    if glass_gpu::available(ui.ctx()) {
        let spec = DrawSpec {
            slot_key: 0,
            surface: r,
            radius,
            edge_width_pt: 10.0,
            edge_pow: 3.4,
            refract_pt: 0.0,
            dispersion_pt: 0.0,
            saturation: 1.0,
            brightness: 0.0,
            tint_strength: 1.0,
            wide_mix: 0.0,
            edge_clarity: 0.0,
            tint: color,
            rim_key: 0.28,
            rim_cool: 0.11,
            inner_glow: 0.07,
            top_sheen: 0.032,
            highlight: 0.24,
            pointer: near_pointer(ui, r, 0.24),
            shadow: Some(GlassShadow {
                color: Color32::from_black_alpha(42),
                offset: vec2(0.0, 5.0),
                radius: 20.0,
                dispersion: 1.6,
            }),
            backdrop: None,
            backdrop_rect: r,
            has_backdrop: false,
        };
        if glass_gpu::paint(ui.ctx(), painter, spec) {
            return;
        }
    }
    let path = GlassShape::CAPSULE.contour(r, false);
    if path.len() >= 3 {
        painter.add(Shape::convex_polygon(
            path,
            color,
            egui::Stroke::new(1.0_f32, Color32::from_white_alpha(28)),
        ));
    } else {
        painter.rect_filled(r, radius, color);
    }
}

/// Crystal glass surface without backdrop capture: active nav pill, scene
/// picker popover, and immersive controls.
pub fn plane(ui: &Ui, r: Rect, radius: f32, base: Color32, highlight: f32) {
    paint_crystal(ui, r, radius, base, highlight, true);
}

/// Floating glass in its own transparent window (desktop lyrics). Omits outer
/// shadow so the layered window's rounded corners stay clean over the desktop.
pub fn floating(ui: &Ui, r: Rect, radius: f32, base: Color32, highlight: f32) {
    paint_crystal(ui, r, radius, base, highlight, false);
}

fn paint_crystal(ui: &Ui, r: Rect, radius: f32, base: Color32, highlight: f32, shadow: bool) {
    let painter = ui.painter();
    let op = ui.opacity().clamp(0.0, 1.0);
    if op <= 0.01
        || !r.is_finite()
        || !r.is_positive()
        || !painter.is_visible()
        || !ui.is_rect_visible(r.expand(18.0))
    {
        return;
    }
    if glass_gpu::available(ui.ctx()) {
        let strength = if highlight.is_finite() {
            highlight.clamp(0.0, 1.0) * op
        } else {
            0.0
        };
        let short = r.width().min(r.height());
        let [br, bg, bb, ba] = base.to_srgba_unmultiplied();
        let tint = Color32::from_rgba_unmultiplied(br, bg, bb, (f32::from(ba) * op).round() as u8);
        let shadow_alpha = ((if short > 96.0 { 92.0 } else { 44.0 }) * op).round() as u8;
        let spec = DrawSpec {
            slot_key: 0,
            surface: r,
            radius: radius.max(0.0).min(short * 0.5),
            edge_width_pt: (short * 0.28).clamp(8.0, 16.0),
            edge_pow: 3.3,
            refract_pt: 0.0,
            dispersion_pt: 0.0,
            saturation: 1.0,
            brightness: 0.0,
            tint_strength: 1.0,
            wide_mix: 0.0,
            edge_clarity: 0.0,
            tint,
            rim_key: (if shadow { 0.30 } else { 0.38 }) * op,
            rim_cool: (if shadow { 0.13 } else { 0.17 }) * op,
            inner_glow: (if shadow { 0.08 } else { 0.12 }) * op,
            top_sheen: (if shadow { 0.028 } else { 0.038 }) * op,
            highlight: strength,
            pointer: near_pointer(ui, r, strength),
            shadow: shadow.then(|| GlassShadow {
                color: Color32::from_black_alpha(shadow_alpha),
                offset: vec2(0.0, if short > 96.0 { 12.0 } else { 5.0 }),
                radius: if short > 96.0 { 54.0 } else { 22.0 },
                dispersion: 1.65,
            }),
            backdrop: None,
            backdrop_rect: r,
            has_backdrop: false,
        };
        if glass_gpu::paint(ui.ctx(), painter, spec) {
            return;
        }
    }
    surface_with_shadow(ui, r, radius, base, highlight, shadow);
}

// ── Software fallback mesh (used only in headless / no-GPU environments) ────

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
    let pointer = near_pointer(ui, r, strength);
    painter.add(mesh(r, radius, base, strength, px, pointer, shadow));
}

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

        mesh.colored_vertex(
            inset(feather),
            reflect(
                base,
                key * (42. + 64. * strength) + 48. * glint,
                cool * (14. + 28. * strength) + 8. * glint,
            ),
        );
        mesh.colored_vertex(
            inset(feather + depth * 0.22),
            reflect(
                base,
                key * (8. + 10. * strength) + 10. * glint,
                cool * (4. + 6. * strength) + 4. * glint,
            ),
        );
        mesh.colored_vertex(
            inset(feather + depth * 0.54),
            reflect(
                base,
                key * (3. + 4. * strength) + 4. * glint,
                cool * (3. + 4. * strength) + 2. * glint,
            ),
        );
        mesh.colored_vertex(inset(feather + depth), base);
    };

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
    fn tight_crop_dock_capture_tracks_scroll_reuses_when_idle_and_recovers_missing_textures() {
        let ctx = Context::default();
        let screen = Rect::from_min_size(Pos2::ZERO, vec2(400., 240.));
        let island = Rect::from_min_size(pos2(24., 142.), vec2(352., 82.));
        let field = Rect::from_min_max(pos2(0., 96.), screen.right_bottom());
        let missing = TextureId::User(0xDEAD_BEEF);

        let step = |time: f64,
                    scroll_y: f32,
                    broken: bool|
         -> (CaptureOutcome, u64, bool, Option<[usize; 2]>) {
            let mut result = None;
            let input = egui::RawInput {
                screen_rect: Some(screen),
                time: Some(time),
                ..Default::default()
            };
            let _ = ctx.run(input, |ctx| {
                egui::CentralPanel::default()
                    .frame(egui::Frame::NONE)
                    .show(ctx, |ui| {
                        let source = LayerBackdrop::new(Id::new("test-live-dock"));
                        source.record(ui, field, |ui| {
                            ui.painter().rect_filled(screen, 0., BASE);
                            ui.painter().rect_filled(
                                Rect::from_min_size(pos2(40., 120. + scroll_y), vec2(220., 40.)),
                                6.,
                                Color32::from_rgb(90, 140, 210),
                            );
                            if broken {
                                let mut m = egui::Mesh::default();
                                m.colored_vertex(island.center(), Color32::WHITE);
                                m.colored_vertex(island.center() + vec2(8., 0.), Color32::WHITE);
                                m.colored_vertex(island.center() + vec2(0., 8.), Color32::WHITE);
                                m.indices = vec![0, 1, 2];
                                m.texture_id = missing;
                                ui.painter().add(Shape::mesh(m));
                            }
                        });
                        let res = capture_live_slot(
                            ui,
                            dock_state_id(),
                            DOCK_SLOT_KEY,
                            &source,
                            island,
                            crate::design::DOCK_GLASS_CAPTURE_PAD,
                            crate::design::DOCK_GLASS_CAPTURE_SCALE,
                            crate::design::DOCK_GLASS_BLUR,
                            true,
                        );
                        result = Some((
                            res.outcome,
                            res.generation,
                            res.has_backdrop,
                            res.upload.map(|u| u.image.size),
                        ));
                    });
            });
            result.unwrap()
        };

        // 1. First frame captures tight crop (much smaller than screen)
        let (out0, gen0, has0, sz0) = step(1.000, 0.0, false);
        assert_eq!(out0, CaptureOutcome::Updated);
        assert!(has0);
        let [w, h] = sz0.unwrap();
        assert!(w <= 220 && h <= 80, "tight crop expected, got {w}x{h}");

        // 2. Idle frame reuses GPU texture with zero rasterization
        let (out1, gen1, has1, sz1) = step(1.016, 0.0, false);
        assert_eq!(out1, CaptureOutcome::Reused);
        assert_eq!(gen1, gen0);
        assert!(has1 && sz1.is_none());

        // 3. Scroll updates synchronously at full capture quality
        let (out2, gen2, _, sz2) = step(1.032, 8.0, false);
        assert_eq!(out2, CaptureOutcome::Updated);
        assert_ne!(gen2, gen0);
        assert_eq!(sz2, sz0);

        // 4. Missing texture keeps previous backdrop instead of flattening
        let (out3, gen3, has3, _) = step(1.048, 8.0, true);
        assert_eq!(out3, CaptureOutcome::MissingTexture);
        assert_eq!(gen3, gen2);
        assert!(has3);

        // 5. Before retry interval elapses, avoids spinning CPU
        let (out4, _, _, _) = step(1.060, 8.0, true);
        assert_eq!(out4, CaptureOutcome::Reused);

        // 6. Once missing image arrives and backoff elapses, recovers cleanly
        remember_image(
            missing,
            ColorImage::filled([2, 2], Color32::from_rgb(200, 120, 80)),
        );
        let (out5, gen5, has5, _) = step(1.120, 8.0, true);
        assert_eq!(out5, CaptureOutcome::Updated);
        assert_ne!(gen5, gen2);
        assert!(has5);
    }
}
