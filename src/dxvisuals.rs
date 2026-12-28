//! Draw directly into egui's render pass, including the live scene thumbnails.
use std::sync::{Arc, Mutex};

use egui::{Painter, Rect, epaint::PaintCallbackInfo};
use egui_wgpu::{Callback, CallbackResources, CallbackTrait, RenderState, ScreenDescriptor, wgpu};

use crate::audio::Analysis;

// Match Params in visuals.wgsl. All fields occupy whole vec4s, including RGB.
const BANDS: usize = 4 * (3 + 4);
const WAVE: usize = BANDS + 64;
const FLOATS: usize = WAVE + 256;

pub struct DxVisuals {
    device: wgpu::Device,
    pipeline: wgpu::RenderPipeline,
    srgb: bool,
    slots: Mutex<Vec<Arc<Slot>>>,
}

struct Slot {
    buffer: wgpu::Buffer,
    group: wgpu::BindGroup,
}

impl DxVisuals {
    pub fn new(rs: &RenderState) -> Self {
        let shader = rs
            .device
            .create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some("Luma visuals"),
                source: wgpu::ShaderSource::Wgsl(include_str!("visuals.wgsl").into()),
            });
        let pipeline = rs
            .device
            .create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some("Luma visuals"),
                layout: None,
                vertex: wgpu::VertexState {
                    module: &shader,
                    entry_point: Some("vs_main"),
                    compilation_options: Default::default(),
                    buffers: &[],
                },
                primitive: wgpu::PrimitiveState::default(),
                depth_stencil: None,
                multisample: wgpu::MultisampleState::default(),
                fragment: Some(wgpu::FragmentState {
                    module: &shader,
                    entry_point: Some("fs_main"),
                    compilation_options: Default::default(),
                    targets: &[Some(wgpu::ColorTargetState {
                        format: rs.target_format,
                        blend: None,
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                }),
                multiview: None,
                cache: None,
            });
        Self {
            device: rs.device.clone(),
            pipeline,
            srgb: rs.target_format.is_srgb(),
            slots: Mutex::new(Vec::new()),
        }
    }

    // egui prepares every callback before drawing any of them. A single
    // uniform buffer would make the last preview overwrite the full viewport.
    // Reuse each allocation only after egui has dropped its callback.
    fn acquire(&self) -> Arc<Slot> {
        let mut slots = self.slots.lock().unwrap_or_else(|err| err.into_inner());
        if let Some(slot) = slots.iter().find(|s| Arc::strong_count(s) == 1) {
            return Arc::clone(slot);
        }
        let buffer = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("Luma scene uniforms"),
            size: size_of::<[f32; FLOATS]>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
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

    pub fn paint(
        &self,
        painter: &Painter,
        rect: Rect,
        mode: usize,
        time: f32,
        palette: [[f32; 3]; 4],
        a: Option<&Analysis>,
    ) {
        // Keep the full binding for pipeline compatibility but only queue the
        // prefix read by this scene. Static frames must ignore stale slot data.
        let mut data = [0.0; BANDS];
        data[2] = time;
        if let Some(a) = a {
            data[3..8].copy_from_slice(&[a.energy, a.bass, a.mid, a.high, a.beat]);
        }
        data[8] = mode as f32;
        data[9] = f32::from(self.srgb);
        data[10] = f32::from(a.is_some() && mode != 0);
        for (dst, color) in data[12..BANDS]
            .as_chunks_mut::<4>()
            .0
            .iter_mut()
            .zip(palette)
        {
            dst[..3].copy_from_slice(&color);
        }
        let Some(a) = a.filter(|_| mode != 0) else {
            return self.submit(painter, rect, data);
        };
        let mut spectrum = [0.; WAVE];
        spectrum[..BANDS].copy_from_slice(&data);
        spectrum[BANDS..].copy_from_slice(&a.bands);
        if mode != 1 {
            return self.submit(painter, rect, spectrum);
        }
        let mut waveform = [0.; FLOATS];
        waveform[..WAVE].copy_from_slice(&spectrum);
        waveform[WAVE..].copy_from_slice(&a.wave);
        self.submit(painter, rect, waveform);
    }

    fn submit<const N: usize>(&self, painter: &Painter, rect: Rect, data: [f32; N]) {
        painter.add(Callback::new_paint_callback(
            rect,
            Scene {
                pipeline: self.pipeline.clone(),
                slot: self.acquire(),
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
