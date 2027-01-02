//! Native-resolution GPU Liquid Glass renderer (wgpu DX12 + OpenGL fallback).
//!
//! Renders Miuix continuous squircle liquid glass at full physical display
//! resolution with multi-pass separable GPU Gaussian blur, wide ambient color
//! bloom, Snell's-law meniscus refraction, micro chromatic dispersion, dual
//! directional Fresnel specular rims, pointer caustics, and grounded shadows.

use std::{
    collections::HashMap,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU8, Ordering},
    },
};

use eframe::glow::{self, HasContext};
use egui::{
    Color32, ColorImage, Context, Id, PaintCallback, Painter, Pos2, Rect, epaint::PaintCallbackInfo,
};
use egui_wgpu::{Callback, CallbackResources, CallbackTrait, RenderState, ScreenDescriptor, wgpu};
use miuix::glass_effect::{GlassShadow, GlassShape};

/// Render backend registered for GPU Liquid Glass.
const BACKEND_NONE: u8 = 0;
const BACKEND_WGPU: u8 = 1;
const BACKEND_GLOW: u8 = 2;

static BACKEND: AtomicU8 = AtomicU8::new(BACKEND_NONE);

/// Uniform layout matching `GlassUniforms` in `src/glass.wgsl` (17 * vec4f = 272 bytes).
pub(crate) const UNIFORM_FLOATS: usize = 68;

/// Tight-cropped RGBA8 backdrop upload payload.
#[derive(Clone)]
pub(crate) struct BackdropUpload {
    pub(crate) key: u64,
    pub(crate) generation: u64,
    pub(crate) rect: Rect,
    pub(crate) image: Arc<ColorImage>,
    /// Logical blur radius in UI points (controls multi-pass GPU Gaussian spread).
    pub(crate) blur_pt: f32,
}

/// Complete optical parameters for one Liquid Glass surface draw call.
#[derive(Clone)]
pub(crate) struct DrawSpec {
    pub(crate) slot_key: u64,
    pub(crate) surface: Rect,
    pub(crate) radius: f32,
    pub(crate) edge_width_pt: f32,
    pub(crate) edge_pow: f32,
    pub(crate) refract_pt: f32,
    pub(crate) dispersion_pt: f32,
    pub(crate) saturation: f32,
    pub(crate) brightness: f32,
    pub(crate) tint_strength: f32,
    pub(crate) wide_mix: f32,
    pub(crate) edge_clarity: f32,
    pub(crate) tint: Color32,
    pub(crate) rim_key: f32,
    pub(crate) rim_cool: f32,
    pub(crate) inner_glow: f32,
    pub(crate) top_sheen: f32,
    pub(crate) highlight: f32,
    pub(crate) pointer: Option<Pos2>,
    pub(crate) shadow: Option<GlassShadow>,
    pub(crate) backdrop: Option<BackdropUpload>,
    pub(crate) backdrop_rect: Rect,
    pub(crate) has_backdrop: bool,
}

impl DrawSpec {
    fn shadow_bounds(&self) -> Rect {
        let Some(shadow) = self.shadow else {
            return self.surface.expand(2.0);
        };
        let scale = 1.0 / 3.0;
        let reach = (shadow.radius * scale).max(6.0);
        let ox = shadow.offset.x * scale;
        let oy = shadow.offset.y * scale;
        Rect::from_min_max(
            egui::pos2(
                self.surface.min.x.min(self.surface.min.x + ox) - reach,
                self.surface.min.y.min(self.surface.min.y + oy) - reach,
            ),
            egui::pos2(
                self.surface.max.x.max(self.surface.max.x + ox) + reach,
                self.surface.max.y.max(self.surface.max.y + oy) + reach,
            ),
        )
    }

    fn pack_uniforms(&self, draw_rect: Rect, ppp: f32, is_srgb: bool) -> [f32; UNIFORM_FLOATS] {
        let mut out = [0.0_f32; UNIFORM_FLOATS];
        let short = self.surface.width().min(self.surface.height());
        let radius = self.radius.clamp(0.0, short * 0.5);
        let profile = GlassShape::new(radius)
            .silhouette(self.surface.size(), false, ppp)
            .map(|s| s.shader_uniforms())
            .unwrap_or_else(|| {
                let w = (self.surface.width() * ppp).max(1.0);
                let h = (self.surface.height() * ppp).max(1.0);
                let r = radius * ppp;
                [
                    [w, h, 0.0, 0.0],
                    [r, r, r, r],
                    [0.0; 4],
                    [0.0; 4],
                    [0.0; 4],
                    [0.0; 4],
                ]
            });
        for (i, row) in profile.iter().enumerate() {
            out[i * 4..i * 4 + 4].copy_from_slice(row);
        }
        // Shadow params (indices 24..32)
        if let Some(shadow) = self.shadow
            && let Some([params, color]) = shadow.shader_uniforms(ppp, 1.0)
        {
            out[24..28].copy_from_slice(&params);
            out[28..32].copy_from_slice(&color);
        }
        // draw_rect (32..36), surface_rect (36..40), backdrop_rect (40..44)
        out[32..36].copy_from_slice(&[
            draw_rect.min.x,
            draw_rect.min.y,
            draw_rect.width(),
            draw_rect.height(),
        ]);
        out[36..40].copy_from_slice(&[
            self.surface.min.x,
            self.surface.min.y,
            self.surface.width(),
            self.surface.height(),
        ]);
        out[40..44].copy_from_slice(&[
            self.backdrop_rect.min.x,
            self.backdrop_rect.min.y,
            self.backdrop_rect.width().max(1.0),
            self.backdrop_rect.height().max(1.0),
        ]);
        // optics (44..48)
        out[44..48].copy_from_slice(&[
            self.edge_width_pt,
            self.edge_pow,
            self.refract_pt,
            self.dispersion_pt,
        ]);
        // grade (48..52)
        out[48..52].copy_from_slice(&[
            self.saturation,
            self.brightness,
            self.tint_strength,
            self.wide_mix,
        ]);
        // tint (52..56) — unmultiplied sRGB [0..1]
        let [tr, tg, tb, ta] = self.tint.to_srgba_unmultiplied();
        out[52..56].copy_from_slice(&[
            f32::from(tr) / 255.0,
            f32::from(tg) / 255.0,
            f32::from(tb) / 255.0,
            f32::from(ta) / 255.0,
        ]);
        // rim (56..60)
        out[56..60].copy_from_slice(&[
            self.rim_key,
            self.rim_cool,
            self.inner_glow,
            self.top_sheen,
        ]);
        // pointer (60..64)
        if let Some(p) = self.pointer {
            out[60..64].copy_from_slice(&[p.x, p.y, self.highlight, 1.0]);
        } else {
            out[60..64].copy_from_slice(&[0.0, 0.0, self.highlight, 0.0]);
        }
        // flags (64..68)
        out[64..68].copy_from_slice(&[
            ppp,
            f32::from(is_srgb),
            f32::from(self.has_backdrop),
            self.edge_clarity,
        ]);
        out
    }
}

/// Initialize the GPU Liquid Glass backend for the main application window.
pub(crate) fn init(cc: &eframe::CreationContext<'_>) {
    if let Some(rs) = cc.wgpu_render_state.as_ref() {
        let gpu = WgpuGlass::new(&rs.device, &rs.queue, rs.target_format);
        rs.renderer.write().callback_resources.insert(gpu);
        BACKEND.store(BACKEND_WGPU, Ordering::Release);
        mark_ctx_ready(&cc.egui_ctx, BACKEND_WGPU);
        return;
    }
    if let Some(gl) = cc.gl.as_ref() {
        if let Ok(glow_glass) = GlowGlass::new(gl) {
            cc.egui_ctx.data_mut(|d| {
                d.insert_temp(Id::new("luma.glass.glow"), Arc::new(Mutex::new(glow_glass)));
            });
            BACKEND.store(BACKEND_GLOW, Ordering::Release);
            mark_ctx_ready(&cc.egui_ctx, BACKEND_GLOW);
            return;
        }
    }
    BACKEND.store(BACKEND_NONE, Ordering::Release);
}

/// Register the wgpu Liquid Glass resources inside an auxiliary offscreen
/// renderer (such as the Win32 layered desktop-lyrics window).
#[cfg(windows)]
pub(crate) fn init_offscreen(
    ctx: &Context,
    renderer: &mut egui_wgpu::Renderer,
    state: &RenderState,
    format: wgpu::TextureFormat,
) {
    let gpu = WgpuGlass::new(&state.device, &state.queue, format);
    renderer.callback_resources.insert(gpu);
    mark_ctx_ready(ctx, BACKEND_WGPU);
}

fn mark_ctx_ready(ctx: &Context, backend: u8) {
    ctx.data_mut(|d| d.insert_temp(Id::new("luma.glass.backend"), backend));
}

fn ctx_backend(ctx: &Context) -> u8 {
    ctx.data(|d| d.get_temp::<u8>(Id::new("luma.glass.backend")))
        .unwrap_or(BACKEND_NONE)
}

pub(crate) fn available(ctx: &Context) -> bool {
    ctx_backend(ctx) != BACKEND_NONE
}

/// Clean up OpenGL resources on shutdown.
pub(crate) fn destroy_gl(ctx: &Context, gl: &glow::Context) {
    if let Some(state) =
        ctx.data_mut(|d| d.get_temp::<Arc<Mutex<GlowGlass>>>(Id::new("luma.glass.glow")))
    {
        if let Ok(mut guard) = state.lock() {
            guard.destroy(gl);
        }
    }
}

/// Submit a GPU Liquid Glass paint callback if a GPU backend is active for
/// this `egui::Context`. Returns `true` when painted on GPU.
pub(crate) fn paint(ctx: &Context, painter: &Painter, spec: DrawSpec) -> bool {
    let backend = ctx_backend(ctx);
    if backend == BACKEND_NONE {
        return false;
    }
    let screen = ctx.screen_rect();
    let draw_rect = spec.shadow_bounds().intersect(screen);
    if !draw_rect.is_positive() || !painter.clip_rect().intersects(draw_rect) {
        return true;
    }
    match backend {
        BACKEND_WGPU => {
            painter.add(Callback::new_paint_callback(
                draw_rect,
                WgpuCallback {
                    draw_rect,
                    spec,
                    instance_id: Mutex::new(None),
                },
            ));
            true
        }
        BACKEND_GLOW => {
            let Some(gl_state) =
                ctx.data(|d| d.get_temp::<Arc<Mutex<GlowGlass>>>(Id::new("luma.glass.glow")))
            else {
                return false;
            };
            let draw_rect_copy = draw_rect;
            painter.add(PaintCallback {
                rect: draw_rect,
                callback: Arc::new(egui_glow::CallbackFn::new(move |info, renderer| {
                    let vp = info.viewport_in_pixels();
                    if vp.width_px <= 0 || vp.height_px <= 0 {
                        return;
                    }
                    if let Ok(mut guard) = gl_state.lock() {
                        guard.paint(renderer.gl(), draw_rect_copy, info.pixels_per_point, &spec);
                    }
                })),
            });
            true
        }
        _ => false,
    }
}

// ── WGPU (Direct3D 12) implementation ───────────────────────────────────────

const BLUR_WGSL: &str = r#"
struct BlurParams {
    dir_step: vec4f, // dx_uv, dy_uv, 0, 0
}

@group(0) @binding(0) var<uniform> params: BlurParams;
@group(0) @binding(1) var input_tex: texture_2d<f32>;
@group(0) @binding(2) var linear_sampler: sampler;

struct VertexOut {
    @builtin(position) position: vec4f,
    @location(0) uv: vec2f,
}

@vertex
fn vs_main(@builtin(vertex_index) id: u32) -> VertexOut {
    let uv = vec2f(select(0.0, 2.0, id == 1u), select(0.0, 2.0, id == 2u));
    return VertexOut(vec4f(uv.x * 2.0 - 1.0, 1.0 - uv.y * 2.0, 0.0, 1.0), uv);
}

@fragment
fn fs_blur(input: VertexOut) -> @location(0) vec4f {
    // 9-tap Gaussian via 5 bilinear-weighted samples (sigma ~ 2.0 texels per pass).
    let d = params.dir_step.xy;
    let o1 = d * 1.3846154;
    let o2 = d * 3.2307692;
    var sum = textureSampleLevel(input_tex, linear_sampler, input.uv, 0.0) * 0.22702703;
    sum += textureSampleLevel(input_tex, linear_sampler, clamp(input.uv + o1, vec2f(0.001), vec2f(0.999)), 0.0) * 0.31621622;
    sum += textureSampleLevel(input_tex, linear_sampler, clamp(input.uv - o1, vec2f(0.001), vec2f(0.999)), 0.0) * 0.31621622;
    sum += textureSampleLevel(input_tex, linear_sampler, clamp(input.uv + o2, vec2f(0.001), vec2f(0.999)), 0.0) * 0.07027027;
    sum += textureSampleLevel(input_tex, linear_sampler, clamp(input.uv - o2, vec2f(0.001), vec2f(0.999)), 0.0) * 0.07027027;
    return sum;
}
"#;

pub(crate) fn compose_wgsl() -> String {
    format!("{}\n{}", miuix::MATERIAL_WGSL, include_str!("glass.wgsl"))
}

struct BlurPass {
    buffer: wgpu::Buffer,
    group: wgpu::BindGroup,
}

struct BackdropSlot {
    width: u32,
    height: u32,
    wide_w: u32,
    wide_h: u32,
    uploaded_gen: u64,
    src_tex: wgpu::Texture,
    src_view: wgpu::TextureView,
    temp_view: wgpu::TextureView,
    blur_view: wgpu::TextureView,
    wide_temp_view: wgpu::TextureView,
    wide_view: wgpu::TextureView,
    // Three Nyquist-safe cascaded separable Gaussian stages (H1->V1, H2->V2,
    // H3->V3) guarantee zero sampling-grid aliasing, plus half-res wide bloom.
    h1: BlurPass,
    v1: BlurPass,
    h2: BlurPass,
    v2: BlurPass,
    h3: BlurPass,
    v3: BlurPass,
    wh: BlurPass,
    wv: BlurPass,
}

struct DrawSlot {
    buffer: wgpu::Buffer,
    group: wgpu::BindGroup,
    bound_slot_key: u64,
    bound_dims: (u32, u32),
}

struct WgpuGlass {
    target_format: wgpu::TextureFormat,
    sampler: wgpu::Sampler,
    blur_layout: wgpu::BindGroupLayout,
    blur_pipeline: wgpu::RenderPipeline,
    compose_layout: wgpu::BindGroupLayout,
    compose_pipeline: wgpu::RenderPipeline,
    dummy_view: wgpu::TextureView,
    slots: HashMap<u64, BackdropSlot>,
    draws: Vec<DrawSlot>,
    frame_draw_cursor: usize,
    last_frame_prepare: u64,
    prepare_epoch: u64,
}

impl WgpuGlass {
    fn new(device: &wgpu::Device, queue: &wgpu::Queue, target_format: wgpu::TextureFormat) -> Self {
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("luma-glass-linear"),
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            address_mode_w: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            mipmap_filter: wgpu::FilterMode::Nearest,
            ..Default::default()
        });

        let blur_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("luma-glass-blur-layout"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });

        let blur_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("luma-glass-blur-shader"),
            source: wgpu::ShaderSource::Wgsl(BLUR_WGSL.into()),
        });
        let blur_pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("luma-glass-blur-pl"),
            bind_group_layouts: &[&blur_layout],
            push_constant_ranges: &[],
        });
        let blur_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("luma-glass-blur"),
            layout: Some(&blur_pipeline_layout),
            vertex: wgpu::VertexState {
                module: &blur_shader,
                entry_point: Some("vs_main"),
                compilation_options: Default::default(),
                buffers: &[],
            },
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            fragment: Some(wgpu::FragmentState {
                module: &blur_shader,
                entry_point: Some("fs_blur"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format: wgpu::TextureFormat::Rgba8Unorm,
                    blend: None,
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            multiview: None,
            cache: None,
        });

        let tex_entry = |binding| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Texture {
                sample_type: wgpu::TextureSampleType::Float { filterable: true },
                view_dimension: wgpu::TextureViewDimension::D2,
                multisampled: false,
            },
            count: None,
        };
        let compose_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("luma-glass-compose-layout"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                tex_entry(1),
                tex_entry(2),
                tex_entry(3),
                wgpu::BindGroupLayoutEntry {
                    binding: 4,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });

        let compose_source = compose_wgsl();
        let compose_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("luma-glass-compose-shader"),
            source: wgpu::ShaderSource::Wgsl(compose_source.into()),
        });
        let compose_pipeline_layout =
            device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("luma-glass-compose-pl"),
                bind_group_layouts: &[&compose_layout],
                push_constant_ranges: &[],
            });
        let compose_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("luma-glass-compose"),
            layout: Some(&compose_pipeline_layout),
            vertex: wgpu::VertexState {
                module: &compose_shader,
                entry_point: Some("vs_main"),
                compilation_options: Default::default(),
                buffers: &[],
            },
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            fragment: Some(wgpu::FragmentState {
                module: &compose_shader,
                entry_point: Some("fs_glass"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format: target_format,
                    blend: Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            multiview: None,
            cache: None,
        });

        let dummy_tex = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("luma-glass-dummy"),
            size: wgpu::Extent3d {
                width: 1,
                height: 1,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &dummy_tex,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            &[21, 23, 28, 255],
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(4),
                rows_per_image: Some(1),
            },
            wgpu::Extent3d {
                width: 1,
                height: 1,
                depth_or_array_layers: 1,
            },
        );
        let dummy_view = dummy_tex.create_view(&wgpu::TextureViewDescriptor::default());

        Self {
            target_format,
            sampler,
            blur_layout,
            blur_pipeline,
            compose_layout,
            compose_pipeline,
            dummy_view,
            slots: HashMap::new(),
            draws: Vec::new(),
            frame_draw_cursor: 0,
            last_frame_prepare: 0,
            prepare_epoch: 0,
        }
    }

    fn make_blur_pass(&self, device: &wgpu::Device, input: &wgpu::TextureView) -> BlurPass {
        let buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("luma-glass-blur-u"),
            size: 16,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("luma-glass-blur-bg"),
            layout: &self.blur_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: buffer.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(input),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::Sampler(&self.sampler),
                },
            ],
        });
        BlurPass { buffer, group }
    }

    fn create_slot(&self, device: &wgpu::Device, width: u32, height: u32) -> BackdropSlot {
        let make_tex = |label, w, h, copy_dst| {
            let mut usage =
                wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::RENDER_ATTACHMENT;
            if copy_dst {
                usage |= wgpu::TextureUsages::COPY_DST;
            }
            device.create_texture(&wgpu::TextureDescriptor {
                label: Some(label),
                size: wgpu::Extent3d {
                    width: w,
                    height: h,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Rgba8Unorm,
                usage,
                view_formats: &[],
            })
        };
        let wide_w = (width / 2).max(1);
        let wide_h = (height / 2).max(1);
        let src_tex = make_tex("luma-glass-src", width, height, true);
        let temp_tex = make_tex("luma-glass-temp", width, height, false);
        let blur_tex = make_tex("luma-glass-blur", width, height, false);
        let wide_temp_tex = make_tex("luma-glass-wtemp", wide_w, wide_h, false);
        let wide_tex = make_tex("luma-glass-wide", wide_w, wide_h, false);
        let src_view = src_tex.create_view(&wgpu::TextureViewDescriptor::default());
        let temp_view = temp_tex.create_view(&wgpu::TextureViewDescriptor::default());
        let blur_view = blur_tex.create_view(&wgpu::TextureViewDescriptor::default());
        let wide_temp_view = wide_temp_tex.create_view(&wgpu::TextureViewDescriptor::default());
        let wide_view = wide_tex.create_view(&wgpu::TextureViewDescriptor::default());

        let h1 = self.make_blur_pass(device, &src_view);
        let v1 = self.make_blur_pass(device, &temp_view);
        let h2 = self.make_blur_pass(device, &blur_view);
        let v2 = self.make_blur_pass(device, &temp_view);
        let h3 = self.make_blur_pass(device, &blur_view);
        let v3 = self.make_blur_pass(device, &temp_view);
        let wh = self.make_blur_pass(device, &blur_view);
        let wv = self.make_blur_pass(device, &wide_temp_view);

        BackdropSlot {
            width,
            height,
            wide_w,
            wide_h,
            uploaded_gen: 0,
            src_tex,
            src_view,
            temp_view,
            blur_view,
            wide_temp_view,
            wide_view,
            h1,
            v1,
            h2,
            v2,
            h3,
            v3,
            wh,
            wv,
        }
    }

    fn upload_and_blur(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        upload: &BackdropUpload,
    ) {
        let width = upload.image.width().max(1) as u32;
        let height = upload.image.height().max(1) as u32;
        let need_create = self
            .slots
            .get(&upload.key)
            .is_none_or(|s| s.width != width || s.height != height);
        if need_create {
            let slot = self.create_slot(device, width, height);
            self.slots.insert(upload.key, slot);
        }
        let Some(slot) = self.slots.get_mut(&upload.key) else {
            return;
        };
        if slot.uploaded_gen == upload.generation && upload.generation != 0 {
            return;
        }
        slot.uploaded_gen = upload.generation;

        // Upload tight-crop RGBA8 pixels directly to GPU.
        let bytes = upload.image.as_raw();
        queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &slot.src_tex,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            bytes,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(width * 4),
                rows_per_image: Some(height),
            },
            wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
        );

        // Compute texel step from logical blur radius & capture scale so visual
        // blur softness stays identical across window sizes and DPI levels.
        let scale_x = width as f32 / upload.rect.width().max(1.0);
        let scale_y = height as f32 / upload.rect.height().max(1.0);
        let texel_blur_x = (upload.blur_pt * scale_x).clamp(1.2, 18.0);
        let texel_blur_y = (upload.blur_pt * scale_y).clamp(1.2, 18.0);
        let inv_w = 1.0 / width as f32;
        let inv_h = 1.0 / height as f32;
        let inv_ww = 1.0 / slot.wide_w as f32;
        let inv_wh = 1.0 / slot.wide_h as f32;

        // Three Nyquist-safe cascaded Gaussian passes: each pass's tap stride
        // stays strictly below the previous pass's sigma so thin bright text
        // strokes melt into silky, zero-grid frosted light.
        let step1_x = (texel_blur_x * 0.11).clamp(0.55, 1.15) * inv_w;
        let step1_y = (texel_blur_y * 0.11).clamp(0.55, 1.15) * inv_h;
        let step2_x = (texel_blur_x * 0.21).clamp(1.00, 2.05) * inv_w;
        let step2_y = (texel_blur_y * 0.21).clamp(1.00, 2.05) * inv_h;
        let step3_x = (texel_blur_x * 0.34).clamp(1.50, 3.25) * inv_w;
        let step3_y = (texel_blur_y * 0.34).clamp(1.50, 3.25) * inv_h;
        let wide_x = (texel_blur_x * 0.24).clamp(1.10, 2.60) * inv_ww;
        let wide_y = (texel_blur_y * 0.24).clamp(1.10, 2.60) * inv_wh;

        let run_pass = |queue: &wgpu::Queue,
                        encoder: &mut wgpu::CommandEncoder,
                        pass_res: &BlurPass,
                        target: &wgpu::TextureView,
                        dx: f32,
                        dy: f32| {
            let data = [dx, dy, 0.0_f32, 0.0_f32];
            queue.write_buffer(
                &pass_res.buffer,
                0,
                data.map(f32::to_ne_bytes).as_flattened(),
            );
            let mut rp = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("luma-glass-blur-pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: target,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
            });
            rp.set_pipeline(&self.blur_pipeline);
            rp.set_bind_group(0, &pass_res.group, &[]);
            rp.draw(0..3, 0..1);
        };

        run_pass(queue, encoder, &slot.h1, &slot.temp_view, step1_x, 0.0);
        run_pass(queue, encoder, &slot.v1, &slot.blur_view, 0.0, step1_y);
        run_pass(queue, encoder, &slot.h2, &slot.temp_view, step2_x, 0.0);
        run_pass(queue, encoder, &slot.v2, &slot.blur_view, 0.0, step2_y);
        run_pass(queue, encoder, &slot.h3, &slot.temp_view, step3_x, 0.0);
        run_pass(queue, encoder, &slot.v3, &slot.blur_view, 0.0, step3_y);
        run_pass(queue, encoder, &slot.wh, &slot.wide_temp_view, wide_x, 0.0);
        run_pass(queue, encoder, &slot.wv, &slot.wide_view, 0.0, wide_y);
    }

    fn prepare_draw(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        draw_rect: Rect,
        ppp: f32,
        spec: &DrawSpec,
    ) -> usize {
        if let Some(upload) = &spec.backdrop {
            self.upload_and_blur(device, queue, encoder, upload);
        }

        // Advance draw cursor; reset cleanly once per render pass by detecting
        // when the previous frame's paint calls have finished.
        let idx = self.frame_draw_cursor;
        self.frame_draw_cursor += 1;

        let (slot_key, dims) = if spec.has_backdrop {
            if let Some(s) = self.slots.get(&spec.slot_key) {
                (spec.slot_key, (s.width, s.height))
            } else {
                (0, (1, 1))
            }
        } else {
            (0, (1, 1))
        };

        let effective_has_backdrop = spec.has_backdrop && self.slots.contains_key(&spec.slot_key);
        let mut uniforms = spec.pack_uniforms(draw_rect, ppp, self.target_format.is_srgb());
        uniforms[66] = f32::from(effective_has_backdrop);

        let make_group = |buffer: &wgpu::Buffer| {
            let (src_v, blur_v, wide_v) = if effective_has_backdrop {
                let s = &self.slots[&slot_key];
                (&s.src_view, &s.blur_view, &s.wide_view)
            } else {
                (&self.dummy_view, &self.dummy_view, &self.dummy_view)
            };
            device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("luma-glass-compose-bg"),
                layout: &self.compose_layout,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: buffer.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: wgpu::BindingResource::TextureView(src_v),
                    },
                    wgpu::BindGroupEntry {
                        binding: 2,
                        resource: wgpu::BindingResource::TextureView(blur_v),
                    },
                    wgpu::BindGroupEntry {
                        binding: 3,
                        resource: wgpu::BindingResource::TextureView(wide_v),
                    },
                    wgpu::BindGroupEntry {
                        binding: 4,
                        resource: wgpu::BindingResource::Sampler(&self.sampler),
                    },
                ],
            })
        };

        if idx >= self.draws.len() {
            let buffer = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("luma-glass-u"),
                size: (UNIFORM_FLOATS * size_of::<f32>()) as u64,
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            let group = make_group(&buffer);
            self.draws.push(DrawSlot {
                buffer,
                group,
                bound_slot_key: slot_key,
                bound_dims: dims,
            });
        } else if self.draws[idx].bound_slot_key != slot_key || self.draws[idx].bound_dims != dims {
            let group = make_group(&self.draws[idx].buffer);
            self.draws[idx].group = group;
            self.draws[idx].bound_slot_key = slot_key;
            self.draws[idx].bound_dims = dims;
        }

        queue.write_buffer(
            &self.draws[idx].buffer,
            0,
            uniforms.map(f32::to_ne_bytes).as_flattened(),
        );
        idx
    }
}

struct WgpuCallback {
    draw_rect: Rect,
    spec: DrawSpec,
    instance_id: Mutex<Option<usize>>,
}

impl CallbackTrait for WgpuCallback {
    fn prepare(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        screen: &ScreenDescriptor,
        encoder: &mut wgpu::CommandEncoder,
        resources: &mut CallbackResources,
    ) -> Vec<wgpu::CommandBuffer> {
        let Some(gpu) = resources.get_mut::<WgpuGlass>() else {
            return Vec::new();
        };
        // Reset the per-frame draw slot cursor on the first prepare after paint.
        if gpu.prepare_epoch != gpu.last_frame_prepare {
            gpu.frame_draw_cursor = 0;
            gpu.last_frame_prepare = gpu.prepare_epoch;
        }
        let idx = gpu.prepare_draw(
            device,
            queue,
            encoder,
            self.draw_rect,
            screen.pixels_per_point,
            &self.spec,
        );
        if let Ok(mut guard) = self.instance_id.lock() {
            *guard = Some(idx);
        }
        Vec::new()
    }

    fn finish_prepare(
        &self,
        _device: &wgpu::Device,
        _queue: &wgpu::Queue,
        _encoder: &mut wgpu::CommandEncoder,
        resources: &mut CallbackResources,
    ) -> Vec<wgpu::CommandBuffer> {
        if let Some(gpu) = resources.get_mut::<WgpuGlass>() {
            gpu.prepare_epoch = gpu.last_frame_prepare.wrapping_add(1);
        }
        Vec::new()
    }

    fn paint(
        &self,
        _info: PaintCallbackInfo,
        pass: &mut wgpu::RenderPass<'static>,
        resources: &CallbackResources,
    ) {
        let Some(gpu) = resources.get::<WgpuGlass>() else {
            return;
        };
        let Some(idx) = self.instance_id.lock().ok().and_then(|g| *g) else {
            return;
        };
        let Some(draw) = gpu.draws.get(idx) else {
            return;
        };
        pass.set_pipeline(&gpu.compose_pipeline);
        pass.set_bind_group(0, &draw.group, &[]);
        pass.draw(0..3, 0..1);
    }
}

// ── OpenGL (egui_glow) implementation ───────────────────────────────────────

const GL_VERTEX: &str = r#"
out vec2 vUv;
void main() {
    vUv = vec2(gl_VertexID == 1 ? 2.0 : 0.0, gl_VertexID == 2 ? 2.0 : 0.0);
    gl_Position = vec4(vUv.x * 2.0 - 1.0, 1.0 - vUv.y * 2.0, 0.0, 1.0);
}
"#;

const GL_BLUR_VERTEX: &str = r#"
out vec2 vUv;
void main() {
    vUv = vec2(gl_VertexID == 1 ? 2.0 : 0.0, gl_VertexID == 2 ? 2.0 : 0.0);
    gl_Position = vec4(vUv.x * 2.0 - 1.0, vUv.y * 2.0 - 1.0, 0.0, 1.0);
}
"#;

const GL_BLUR_FRAGMENT: &str = r#"
in vec2 vUv;
out vec4 fragColor;
uniform vec2 uDirStep;
uniform sampler2D uInput;
void main() {
    vec2 o1 = uDirStep * 1.3846154;
    vec2 o2 = uDirStep * 3.2307692;
    vec4 sum = texture(uInput, vUv) * 0.22702703;
    sum += texture(uInput, clamp(vUv + o1, vec2(0.001), vec2(0.999))) * 0.31621622;
    sum += texture(uInput, clamp(vUv - o1, vec2(0.001), vec2(0.999))) * 0.31621622;
    sum += texture(uInput, clamp(vUv + o2, vec2(0.001), vec2(0.999))) * 0.07027027;
    sum += texture(uInput, clamp(vUv - o2, vec2(0.001), vec2(0.999))) * 0.07027027;
    fragColor = sum;
}
"#;

struct GlSlot {
    src_tex: glow::Texture,
    temp_tex: glow::Texture,
    blur_tex: glow::Texture,
    wide_temp_tex: glow::Texture,
    wide_tex: glow::Texture,
    width: i32,
    height: i32,
    uploaded_gen: u64,
}

struct GlowGlass {
    program: glow::Program,
    blur_program: glow::Program,
    fbo: glow::Framebuffer,
    vao: glow::VertexArray,
    dummy_tex: glow::Texture,
    u_profile: Option<glow::UniformLocation>,
    u_shadow_params: Option<glow::UniformLocation>,
    u_shadow_color: Option<glow::UniformLocation>,
    u_draw_rect: Option<glow::UniformLocation>,
    u_surface_rect: Option<glow::UniformLocation>,
    u_backdrop_rect: Option<glow::UniformLocation>,
    u_optics: Option<glow::UniformLocation>,
    u_grade: Option<glow::UniformLocation>,
    u_tint: Option<glow::UniformLocation>,
    u_rim: Option<glow::UniformLocation>,
    u_pointer: Option<glow::UniformLocation>,
    u_flags: Option<glow::UniformLocation>,
    u_src_tex: Option<glow::UniformLocation>,
    u_blur_tex: Option<glow::UniformLocation>,
    u_wide_tex: Option<glow::UniformLocation>,
    u_blur_step: Option<glow::UniformLocation>,
    u_blur_input: Option<glow::UniformLocation>,
    slots: HashMap<u64, GlSlot>,
}

impl GlowGlass {
    fn link_program(
        gl: &glow::Context,
        header: &str,
        vs: &str,
        fs: &str,
    ) -> Result<glow::Program, String> {
        unsafe {
            let program = gl.create_program()?;
            let init = || -> Result<glow::Program, String> {
                for (kind, src) in [(glow::VERTEX_SHADER, vs), (glow::FRAGMENT_SHADER, fs)] {
                    let shader = gl.create_shader(kind)?;
                    gl.shader_source(shader, &format!("{header}{src}"));
                    gl.compile_shader(shader);
                    if !gl.get_shader_compile_status(shader) {
                        let log = gl.get_shader_info_log(shader);
                        gl.delete_shader(shader);
                        return Err(log);
                    }
                    gl.attach_shader(program, shader);
                    gl.delete_shader(shader);
                }
                gl.link_program(program);
                if !gl.get_program_link_status(program) {
                    return Err(gl.get_program_info_log(program));
                }
                Ok(program)
            };
            init().inspect_err(|_| gl.delete_program(program))
        }
    }

    fn alloc_tex(
        gl: &glow::Context,
        w: i32,
        h: i32,
        data: Option<&[u8]>,
    ) -> Result<glow::Texture, String> {
        unsafe {
            let tex = gl.create_texture()?;
            gl.bind_texture(glow::TEXTURE_2D, Some(tex));
            gl.tex_parameter_i32(
                glow::TEXTURE_2D,
                glow::TEXTURE_MIN_FILTER,
                glow::LINEAR as i32,
            );
            gl.tex_parameter_i32(
                glow::TEXTURE_2D,
                glow::TEXTURE_MAG_FILTER,
                glow::LINEAR as i32,
            );
            gl.tex_parameter_i32(
                glow::TEXTURE_2D,
                glow::TEXTURE_WRAP_S,
                glow::CLAMP_TO_EDGE as i32,
            );
            gl.tex_parameter_i32(
                glow::TEXTURE_2D,
                glow::TEXTURE_WRAP_T,
                glow::CLAMP_TO_EDGE as i32,
            );
            gl.pixel_store_i32(glow::UNPACK_ALIGNMENT, 4);
            gl.tex_image_2d(
                glow::TEXTURE_2D,
                0,
                glow::RGBA8 as i32,
                w,
                h,
                0,
                glow::RGBA,
                glow::UNSIGNED_BYTE,
                glow::PixelUnpackData::Slice(data),
            );
            Ok(tex)
        }
    }

    fn new(gl: &glow::Context) -> Result<Self, String> {
        let version = gl.version();
        if version.major < 3 || (!version.is_embedded && (version.major, version.minor) < (3, 1)) {
            return Err("OpenGL 3.1+ required".into());
        }
        let header = if version.is_embedded {
            "#version 300 es\nprecision highp float;\nprecision highp int;\n"
        } else {
            "#version 140\n"
        };
        let program = Self::link_program(gl, header, GL_VERTEX, include_str!("glass.glsl"))?;
        let blur_program = match Self::link_program(gl, header, GL_BLUR_VERTEX, GL_BLUR_FRAGMENT) {
            Ok(p) => p,
            Err(e) => {
                unsafe { gl.delete_program(program) };
                return Err(e);
            }
        };
        unsafe {
            let fbo = gl.create_framebuffer()?;
            let vao = gl.create_vertex_array()?;
            let dummy_tex = Self::alloc_tex(gl, 1, 1, Some(&[21, 23, 28, 255]))?;
            let u = |name| gl.get_uniform_location(program, name);
            let ub = |name| gl.get_uniform_location(blur_program, name);
            Ok(Self {
                program,
                blur_program,
                fbo,
                vao,
                dummy_tex,
                u_profile: u("uProfile[0]"),
                u_shadow_params: u("uShadowParams"),
                u_shadow_color: u("uShadowColor"),
                u_draw_rect: u("uDrawRect"),
                u_surface_rect: u("uSurfaceRect"),
                u_backdrop_rect: u("uBackdropRect"),
                u_optics: u("uOptics"),
                u_grade: u("uGrade"),
                u_tint: u("uTint"),
                u_rim: u("uRim"),
                u_pointer: u("uPointer"),
                u_flags: u("uFlags"),
                u_src_tex: u("uSrcTex"),
                u_blur_tex: u("uBlurTex"),
                u_wide_tex: u("uWideTex"),
                u_blur_step: ub("uDirStep"),
                u_blur_input: ub("uInput"),
                slots: HashMap::new(),
            })
        }
    }

    fn upload_and_blur(&mut self, gl: &glow::Context, upload: &BackdropUpload) {
        let w = upload.image.width().max(1) as i32;
        let h = upload.image.height().max(1) as i32;
        let ww = (w / 2).max(1);
        let wh = (h / 2).max(1);
        let bytes = upload.image.as_raw();

        unsafe {
            let need_alloc = self
                .slots
                .get(&upload.key)
                .is_none_or(|s| s.width != w || s.height != h);
            if need_alloc {
                if let Some(old) = self.slots.remove(&upload.key) {
                    gl.delete_texture(old.src_tex);
                    gl.delete_texture(old.temp_tex);
                    gl.delete_texture(old.blur_tex);
                    gl.delete_texture(old.wide_temp_tex);
                    gl.delete_texture(old.wide_tex);
                }
                let Ok(src_tex) = Self::alloc_tex(gl, w, h, Some(bytes)) else {
                    return;
                };
                let Ok(temp_tex) = Self::alloc_tex(gl, w, h, None) else {
                    return;
                };
                let Ok(blur_tex) = Self::alloc_tex(gl, w, h, None) else {
                    return;
                };
                let Ok(wide_temp_tex) = Self::alloc_tex(gl, ww, wh, None) else {
                    return;
                };
                let Ok(wide_tex) = Self::alloc_tex(gl, ww, wh, None) else {
                    return;
                };
                self.slots.insert(
                    upload.key,
                    GlSlot {
                        src_tex,
                        temp_tex,
                        blur_tex,
                        wide_temp_tex,
                        wide_tex,
                        width: w,
                        height: h,
                        uploaded_gen: 0,
                    },
                );
            } else {
                let slot = self.slots.get_mut(&upload.key).unwrap();
                if slot.uploaded_gen == upload.generation && upload.generation != 0 {
                    return;
                }
                gl.bind_texture(glow::TEXTURE_2D, Some(slot.src_tex));
                gl.pixel_store_i32(glow::UNPACK_ALIGNMENT, 4);
                gl.tex_sub_image_2d(
                    glow::TEXTURE_2D,
                    0,
                    0,
                    0,
                    w,
                    h,
                    glow::RGBA,
                    glow::UNSIGNED_BYTE,
                    glow::PixelUnpackData::Slice(Some(bytes)),
                );
            }

            let slot = self.slots.get_mut(&upload.key).unwrap();
            slot.uploaded_gen = upload.generation;
            let (src_t, tmp_t, blur_t, wtmp_t, wide_t) = (
                slot.src_tex,
                slot.temp_tex,
                slot.blur_tex,
                slot.wide_temp_tex,
                slot.wide_tex,
            );

            let mut prev_vp = [0_i32; 4];
            let mut prev_scissor_box = [0_i32; 4];
            gl.get_parameter_i32_slice(glow::VIEWPORT, &mut prev_vp);
            gl.get_parameter_i32_slice(glow::SCISSOR_BOX, &mut prev_scissor_box);
            let prev_scissor = gl.is_enabled(glow::SCISSOR_TEST);
            let prev_blend = gl.is_enabled(glow::BLEND);

            let scale_x = w as f32 / upload.rect.width().max(1.0);
            let scale_y = h as f32 / upload.rect.height().max(1.0);
            let texel_blur_x = (upload.blur_pt * scale_x).clamp(1.2, 18.0);
            let texel_blur_y = (upload.blur_pt * scale_y).clamp(1.2, 18.0);
            let inv_w = 1.0 / w as f32;
            let inv_h = 1.0 / h as f32;
            let inv_ww = 1.0 / ww as f32;
            let inv_wh = 1.0 / wh as f32;
            let step1_x = (texel_blur_x * 0.11).clamp(0.55, 1.15) * inv_w;
            let step1_y = (texel_blur_y * 0.11).clamp(0.55, 1.15) * inv_h;
            let step2_x = (texel_blur_x * 0.21).clamp(1.00, 2.05) * inv_w;
            let step2_y = (texel_blur_y * 0.21).clamp(1.00, 2.05) * inv_h;
            let step3_x = (texel_blur_x * 0.34).clamp(1.50, 3.25) * inv_w;
            let step3_y = (texel_blur_y * 0.34).clamp(1.50, 3.25) * inv_h;
            let wide_x = (texel_blur_x * 0.24).clamp(1.10, 2.60) * inv_ww;
            let wide_y = (texel_blur_y * 0.24).clamp(1.10, 2.60) * inv_wh;

            gl.bind_framebuffer(glow::FRAMEBUFFER, Some(self.fbo));
            gl.disable(glow::SCISSOR_TEST);
            gl.disable(glow::BLEND);
            gl.use_program(Some(self.blur_program));
            gl.bind_vertex_array(Some(self.vao));
            gl.active_texture(glow::TEXTURE0);
            gl.uniform_1_i32(self.u_blur_input.as_ref(), 0);

            let run = |input: glow::Texture,
                       target: glow::Texture,
                       tw: i32,
                       th: i32,
                       dx: f32,
                       dy: f32| {
                gl.framebuffer_texture_2d(
                    glow::FRAMEBUFFER,
                    glow::COLOR_ATTACHMENT0,
                    glow::TEXTURE_2D,
                    Some(target),
                    0,
                );
                gl.viewport(0, 0, tw, th);
                gl.bind_texture(glow::TEXTURE_2D, Some(input));
                gl.uniform_2_f32(self.u_blur_step.as_ref(), dx, dy);
                gl.draw_arrays(glow::TRIANGLES, 0, 3);
            };

            run(src_t, tmp_t, w, h, step1_x, 0.0);
            run(tmp_t, blur_t, w, h, 0.0, step1_y);
            run(blur_t, tmp_t, w, h, step2_x, 0.0);
            run(tmp_t, blur_t, w, h, 0.0, step2_y);
            run(blur_t, tmp_t, w, h, step3_x, 0.0);
            run(tmp_t, blur_t, w, h, 0.0, step3_y);
            run(blur_t, wtmp_t, ww, wh, wide_x, 0.0);
            run(wtmp_t, wide_t, ww, wh, 0.0, wide_y);

            gl.bind_framebuffer(glow::FRAMEBUFFER, None);
            gl.viewport(prev_vp[0], prev_vp[1], prev_vp[2], prev_vp[3]);
            gl.scissor(
                prev_scissor_box[0],
                prev_scissor_box[1],
                prev_scissor_box[2],
                prev_scissor_box[3],
            );
            if prev_scissor {
                gl.enable(glow::SCISSOR_TEST);
            }
            if prev_blend {
                gl.enable(glow::BLEND);
            }
        }
    }

    fn paint(&mut self, gl: &glow::Context, draw_rect: Rect, ppp: f32, spec: &DrawSpec) {
        if let Some(upload) = &spec.backdrop {
            self.upload_and_blur(gl, upload);
        }
        let mut uniforms = spec.pack_uniforms(draw_rect, ppp, false);
        let (src_t, blur_t, wide_t) = if spec.has_backdrop {
            if let Some(slot) = self.slots.get(&spec.slot_key) {
                (slot.src_tex, slot.blur_tex, slot.wide_tex)
            } else {
                uniforms[66] = 0.0;
                (self.dummy_tex, self.dummy_tex, self.dummy_tex)
            }
        } else {
            (self.dummy_tex, self.dummy_tex, self.dummy_tex)
        };
        unsafe {
            gl.use_program(Some(self.program));
            gl.bind_vertex_array(Some(self.vao));
            gl.active_texture(glow::TEXTURE0);
            gl.bind_texture(glow::TEXTURE_2D, Some(src_t));
            gl.uniform_1_i32(self.u_src_tex.as_ref(), 0);
            gl.active_texture(glow::TEXTURE1);
            gl.bind_texture(glow::TEXTURE_2D, Some(blur_t));
            gl.uniform_1_i32(self.u_blur_tex.as_ref(), 1);
            gl.active_texture(glow::TEXTURE2);
            gl.bind_texture(glow::TEXTURE_2D, Some(wide_t));
            gl.uniform_1_i32(self.u_wide_tex.as_ref(), 2);
            gl.active_texture(glow::TEXTURE0);

            gl.uniform_4_f32_slice(self.u_profile.as_ref(), &uniforms[0..24]);
            gl.uniform_4_f32_slice(self.u_shadow_params.as_ref(), &uniforms[24..28]);
            gl.uniform_4_f32_slice(self.u_shadow_color.as_ref(), &uniforms[28..32]);
            gl.uniform_4_f32_slice(self.u_draw_rect.as_ref(), &uniforms[32..36]);
            gl.uniform_4_f32_slice(self.u_surface_rect.as_ref(), &uniforms[36..40]);
            gl.uniform_4_f32_slice(self.u_backdrop_rect.as_ref(), &uniforms[40..44]);
            gl.uniform_4_f32_slice(self.u_optics.as_ref(), &uniforms[44..48]);
            gl.uniform_4_f32_slice(self.u_grade.as_ref(), &uniforms[48..52]);
            gl.uniform_4_f32_slice(self.u_tint.as_ref(), &uniforms[52..56]);
            gl.uniform_4_f32_slice(self.u_rim.as_ref(), &uniforms[56..60]);
            gl.uniform_4_f32_slice(self.u_pointer.as_ref(), &uniforms[60..64]);
            gl.uniform_4_f32_slice(self.u_flags.as_ref(), &uniforms[64..68]);
            gl.enable(glow::BLEND);
            gl.blend_func_separate(
                glow::ONE,
                glow::ONE_MINUS_SRC_ALPHA,
                glow::ONE,
                glow::ONE_MINUS_SRC_ALPHA,
            );
            gl.draw_arrays(glow::TRIANGLES, 0, 3);
        }
    }

    fn destroy(&mut self, gl: &glow::Context) {
        unsafe {
            for (_, slot) in self.slots.drain() {
                gl.delete_texture(slot.src_tex);
                gl.delete_texture(slot.temp_tex);
                gl.delete_texture(slot.blur_tex);
                gl.delete_texture(slot.wide_temp_tex);
                gl.delete_texture(slot.wide_tex);
            }
            gl.delete_texture(self.dummy_tex);
            gl.delete_framebuffer(self.fbo);
            gl.delete_vertex_array(self.vao);
            gl.delete_program(self.blur_program);
            gl.delete_program(self.program);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn glass_wgsl_shaders_parse_and_uniform_layout_matches_rust() {
        use egui_wgpu::wgpu::naga;
        let blur = naga::front::wgsl::parse_str(BLUR_WGSL).expect("blur WGSL should parse");
        assert!(!blur.entry_points.is_empty());

        let compose_src = compose_wgsl();
        let module = naga::front::wgsl::parse_str(&compose_src).expect("compose WGSL should parse");
        let params = module
            .types
            .iter()
            .map(|(_, t)| t)
            .find(|t| t.name.as_deref() == Some("GlassUniforms"))
            .expect("GlassUniforms struct missing");
        let naga::TypeInner::Struct { members, span } = &params.inner else {
            panic!("Expected GlassUniforms struct");
        };
        assert_eq!(*span as usize, UNIFORM_FLOATS * size_of::<f32>());
        let offsets: Vec<_> = members
            .iter()
            .map(|m| (m.name.as_deref().unwrap(), m.offset as usize))
            .collect();
        assert_eq!(
            offsets,
            vec![
                ("profile", 0),
                ("shadow_params", 96),
                ("shadow_color", 112),
                ("draw_rect", 128),
                ("surface_rect", 144),
                ("backdrop_rect", 160),
                ("optics", 176),
                ("grade", 192),
                ("tint", 208),
                ("rim", 224),
                ("pointer", 240),
                ("flags", 256),
            ]
        );
    }
}
