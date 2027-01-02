//! Draw directly into egui's render pass, including the live scene thumbnails.
use std::sync::{
    Arc, Mutex, Once, OnceLock,
    atomic::{AtomicBool, AtomicUsize, Ordering},
};

use egui::{Painter, Rect, epaint::PaintCallbackInfo};
use egui_wgpu::{Callback, CallbackResources, CallbackTrait, RenderState, ScreenDescriptor, wgpu};

use crate::scenes::{self, Frame};

// Match Params in visuals.wgsl. All fields occupy whole vec4s, including RGB.
const GLASS: usize = 4 * (3 + 4);
const DROPS: usize = GLASS + 4 + 8 * scenes::MAX_PANES;
const BANDS: usize = DROPS + 4 * 3;
const WAVE: usize = BANDS + 64;
const FLOATS: usize = WAVE + 256;

pub struct DxVisuals {
    programs: Arc<Programs>,
    first: Once,
    gallery: Once,
}

struct Programs {
    device: wgpu::Device,
    shader: wgpu::ShaderModule,
    format: wgpu::TextureFormat,
    variants: [OnceLock<Program>; scenes::HERO + 1],
    requested: AtomicUsize,
    async_warm: AtomicBool,
    paused: AtomicBool,
}

struct Program {
    pipeline: wgpu::RenderPipeline,
    slots: Mutex<Vec<Arc<Slot>>>,
}

struct Slot {
    buffer: wgpu::Buffer,
    group: wgpu::BindGroup,
}

impl Programs {
    fn ready(&self, mode: usize) -> bool {
        self.variants[mode].get().is_some()
    }

    // D3DCompile can spend seconds optimizing a single 11-way branch.
    // Specialize the shader per mode and share it between preview and player.
    fn get(&self, mode: usize) -> &Program {
        self.variants[mode].get_or_init(|| {
            let shader = &self.shader;
            let pipeline = self
                .device
                .create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                    label: Some("Luma scene"),
                    layout: None,
                    vertex: wgpu::VertexState {
                        module: shader,
                        entry_point: Some("vs_main"),
                        compilation_options: Default::default(),
                        buffers: &[],
                    },
                    primitive: wgpu::PrimitiveState::default(),
                    depth_stencil: None,
                    multisample: wgpu::MultisampleState::default(),
                    fragment: Some(wgpu::FragmentState {
                        module: shader,
                        entry_point: Some("fs_main"),
                        compilation_options: wgpu::PipelineCompilationOptions {
                            constants: &[("scene_mode", mode as f64)],
                            ..Default::default()
                        },
                        targets: &[Some(wgpu::ColorTargetState {
                            format: self.format,
                            blend: Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING),
                            write_mask: wgpu::ColorWrites::ALL,
                        })],
                    }),
                    multiview: None,
                    cache: None,
                });
            Program {
                pipeline,
                slots: Mutex::new(Vec::new()),
            }
        })
    }
}

impl Program {
    // egui prepares every callback before drawing any of them. A single
    // uniform buffer would make the last preview overwrite the full viewport.
    // Reuse each allocation only after egui has dropped its callback.
    fn acquire(&self, device: &wgpu::Device) -> Arc<Slot> {
        let mut slots = self.slots.lock().unwrap_or_else(|err| err.into_inner());
        if let Some(slot) = slots.iter().find(|s| Arc::strong_count(s) == 1) {
            return Arc::clone(slot);
        }
        let buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("Luma scene uniforms"),
            size: size_of::<[f32; FLOATS]>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("Luma scene"),
            layout: &self.pipeline.get_bind_group_layout(0),
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: buffer.as_entire_binding(),
            }],
        });
        let slot = Arc::new(Slot { buffer, group });
        slots.push(Arc::clone(&slot));
        slot
    }
}

impl DxVisuals {
    pub fn new(rs: &RenderState) -> Self {
        let shader = rs
            .device
            .create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some("Luma visuals"),
                source: wgpu::ShaderSource::Wgsl(scenes::wgsl().into()),
            });
        Self {
            programs: Arc::new(Programs {
                device: rs.device.clone(),
                format: rs.target_format,
                shader,
                variants: std::array::from_fn(|_| OnceLock::new()),
                requested: AtomicUsize::new(0),
                async_warm: AtomicBool::new(false),
                paused: AtomicBool::new(false),
            }),
            first: Once::new(),
            gallery: Once::new(),
        }
    }

    pub fn ready(&self, mode: usize) -> bool {
        self.programs.ready(mode)
    }

    /// Background specialization can hold GPU/driver locks while D3DCompile
    /// runs. Hold queued gallery work during the cover transition so it never
    /// competes with presenting the handoff frames.
    pub fn pause_warm(&self, paused: bool) {
        self.programs.paused.store(paused, Ordering::Relaxed);
    }

    // Prepare only the saved choice while the library is visible. Once the
    // listener opens the player, finish previews on one worker. A Weak handle
    // lets shutdown discard outstanding jobs without keeping the GPU alive.
    pub fn prepare(&self, ctx: &egui::Context, mode: usize, all: bool, diagnostic: bool) {
        if diagnostic {
            self.programs.get(mode);
            if all {
                for i in 0..scenes::HERO {
                    self.programs.get(i);
                }
            }
            return;
        }
        self.programs.requested.store(mode, Ordering::Relaxed);
        self.programs.async_warm.store(true, Ordering::Relaxed);
        let once = if all { &self.gallery } else { &self.first };
        once.call_once(|| {
            let weak = Arc::downgrade(&self.programs);
            let repaint = ctx.clone();
            let worker = std::thread::Builder::new()
                .name("luma-scenes".into())
                .spawn(move || {
                    // Warm the desktop hero first when starting on the library
                    // so frame 1 never blocks the UI thread on DXC compile.
                    let initial: Vec<usize> = if all {
                        std::iter::once(mode).chain(0..scenes::HERO).collect()
                    } else if mode == scenes::HERO {
                        vec![scenes::HERO]
                    } else {
                        vec![scenes::HERO, mode]
                    };
                    for i in initial {
                        loop {
                            let Some(bank) = weak.upgrade() else { return };
                            if bank.paused.load(Ordering::Relaxed) {
                                drop(bank);
                                std::thread::sleep(std::time::Duration::from_millis(20));
                                continue;
                            }
                            let requested = bank.requested.load(Ordering::Relaxed);
                            // Honor a click on a loading thumbnail before the next job.
                            for key in [requested, i] {
                                if !bank.ready(key) {
                                    bank.get(key);
                                    repaint.request_repaint();
                                }
                            }
                            break;
                        }
                    }
                });
            if worker.is_err() {
                self.programs.async_warm.store(false, Ordering::Relaxed);
                // Still usable on systems where a new thread cannot be created.
                self.programs.get(mode);
                if all {
                    for i in 0..scenes::HERO {
                        self.programs.get(i);
                    }
                }
            }
        });
    }

    pub fn paint(&self, painter: &Painter, rect: Rect, frame: Frame<'_>) {
        // Never stall the interactive UI thread waiting for D3D12 shader
        // specialization; show an instant palette fallback until the worker
        // finishes and triggers a repaint.
        if self.programs.async_warm.load(Ordering::Relaxed) && !self.programs.ready(frame.mode) {
            let energy = frame.analysis.map_or(0., |a| a.energy);
            if frame.mode == scenes::HERO {
                crate::visuals::hero_fallback(painter, rect, frame.palette);
            } else {
                crate::visuals::fallback(painter, rect, frame.time, frame.palette, energy);
            }
            return;
        }
        let Frame {
            mode,
            time,
            palette,
            analysis: a,
            opacity,
            lenses,
        } = frame;
        // Keep the full binding for pipeline compatibility but only queue the
        // prefix read by this scene. Static frames must ignore stale slot data.
        let mut data = [0.0; BANDS];
        data[2] = time;
        if let Some(a) = a {
            data[3..8].copy_from_slice(&[a.energy, a.bass, a.mid, a.high, a.beat]);
        }
        data[8] = opacity;
        data[9] = f32::from(self.programs.format.is_srgb());
        data[10] = f32::from(a.is_some() && scenes::has_bands(mode));
        data[11] = lenses.count as f32;
        data[GLASS..GLASS + 4].copy_from_slice(&lenses.screen);
        data[GLASS + 4..DROPS].copy_from_slice(lenses.panes.as_flattened());
        // Drops are independent of the pane count. Overwrite all three on
        // every draw, including silent previews reusing a player slot.
        data[DROPS..BANDS].copy_from_slice(lenses.drops.as_flattened());
        for (dst, color) in data[12..GLASS]
            .as_chunks_mut::<4>()
            .0
            .iter_mut()
            .zip(palette)
        {
            dst[..3].copy_from_slice(&color);
        }
        let Some(a) = a.filter(|_| scenes::has_bands(mode)) else {
            return self.submit(painter, rect, mode, data);
        };
        let mut spectrum = [0.; WAVE];
        spectrum[..BANDS].copy_from_slice(&data);
        spectrum[BANDS..].copy_from_slice(&a.bands);
        if !scenes::has_wave(mode) {
            return self.submit(painter, rect, mode, spectrum);
        }
        let mut waveform = [0.; FLOATS];
        waveform[..WAVE].copy_from_slice(&spectrum);
        waveform[WAVE..].copy_from_slice(&a.wave);
        self.submit(painter, rect, mode, waveform);
    }

    fn submit<const N: usize>(&self, painter: &Painter, rect: Rect, mode: usize, data: [f32; N]) {
        let program = self.programs.get(mode);
        painter.add(Callback::new_paint_callback(
            rect,
            Scene {
                pipeline: program.pipeline.clone(),
                slot: program.acquire(&self.programs.device),
                rect,
                data,
            },
        ));
    }
}

struct Scene<const N: usize> {
    pipeline: wgpu::RenderPipeline,
    slot: Arc<Slot>,
    rect: Rect,
    data: [f32; N],
}

impl<const N: usize> CallbackTrait for Scene<N> {
    fn prepare(
        &self,
        _device: &wgpu::Device,
        queue: &wgpu::Queue,
        screen: &ScreenDescriptor,
        _encoder: &mut wgpu::CommandEncoder,
        _resources: &mut CallbackResources,
    ) -> Vec<wgpu::CommandBuffer> {
        let viewport = PaintCallbackInfo {
            viewport: self.rect,
            clip_rect: self.rect,
            pixels_per_point: screen.pixels_per_point,
            screen_size_px: screen.size_in_pixels,
        }
        .viewport_in_pixels();
        let mut data = self.data;
        data[0] = viewport.width_px.max(1) as f32;
        data[1] = viewport.height_px.max(1) as f32;
        queue.write_buffer(
            &self.slot.buffer,
            0,
            data.map(f32::to_ne_bytes).as_flattened(),
        );
        Vec::new()
    }

    fn paint(
        &self,
        _info: PaintCallbackInfo,
        pass: &mut wgpu::RenderPass<'static>,
        _resources: &CallbackResources,
    ) {
        // egui-wgpu sets the scissor and viewport and restores its own pipeline.
        pass.set_pipeline(&self.pipeline);
        pass.set_bind_group(0, &self.slot.group, &[]);
        pass.draw(0..3, 0..1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn shader_offsets_match_each_uniform_upload_including_silent_water() {
        use egui_wgpu::wgpu::naga;
        let module = naga::front::wgsl::parse_str(&scenes::wgsl()).unwrap();
        let params = module
            .types
            .iter()
            .map(|(_, t)| t)
            .find(|t| t.name.as_deref() == Some("Params"))
            .unwrap();
        let naga::TypeInner::Struct { members, span } = &params.inner else {
            panic!("Expected the scene uniform struct")
        };
        assert_eq!(*span as usize, FLOATS * size_of::<f32>());
        let offsets: Vec<_> = members
            .iter()
            .map(|m| (m.name.as_deref().unwrap(), m.offset as usize))
            .collect();
        assert_eq!(
            offsets,
            vec![
                ("frame", 0),
                ("levels", 16),
                ("options", 32),
                ("palette", 48),
                ("glass", GLASS * 4),
                ("lenses", (GLASS + 4) * 4),
                ("drops", DROPS * 4),
                ("bands", BANDS * 4),
                ("wave", WAVE * 4)
            ]
        );
    }
}
