//! The same GL context and viewport as egui, with a single full-screen triangle.
use std::sync::Arc;

use eframe::glow::{self, HasContext};
use egui::{Color32, Context, Mesh, PaintCallback, Painter, Rect};

use crate::{
    audio::Analysis,
    scenes::{self, Frame},
};

type Palette = [[f32; 3]; 4];

const VERTEX: &str = r#"
out vec2 baseUV;
void main() {
    baseUV = vec2(gl_VertexID == 1 ? 2.0 : 0.0, gl_VertexID == 2 ? 2.0 : 0.0);
    gl_Position = vec4(baseUV * 2.0 - 1.0, 0.0, 1.0);
}
"#;

#[derive(Default)]
pub struct Visuals {
    pipeline: Option<Pipeline>,
    dx: Option<crate::dxvisuals::DxVisuals>,
    displayed: Option<Palette>,
    palette_frame: Option<u64>,
}

#[derive(Clone, Copy)]
struct Pipeline {
    program: glow::Program,
    vao: glow::VertexArray,
    mode: Option<glow::UniformLocation>,
    reactive: Option<glow::UniformLocation>,
    opacity: Option<glow::UniformLocation>,
    frame: Option<glow::UniformLocation>,
    levels: Option<glow::UniformLocation>,
    palette: Option<glow::UniformLocation>,
    glass: Option<glow::UniformLocation>,
    lenses: Option<glow::UniformLocation>,
    lens_count: Option<glow::UniformLocation>,
    drops: Option<glow::UniformLocation>,
    bands: Option<glow::UniformLocation>,
    wave: Option<glow::UniformLocation>,
}

impl Visuals {
    pub fn from_state(cc: &eframe::CreationContext<'_>) -> Self {
        if let Some(rs) = cc.wgpu_render_state.as_ref() {
            return Self {
                dx: Some(crate::dxvisuals::DxVisuals::new(rs)),
                ..Self::default()
            };
        }
        cc.gl
            .as_ref()
            .and_then(|gl| Self::new(gl).ok())
            .unwrap_or_default()
    }
    pub fn backend(&self) -> &'static str {
        if self.dx.is_some() {
            "Direct3D 12"
        } else if self.pipeline.is_some() {
            "OpenGL"
        } else {
            "OpenGL (mesh fallback)"
        }
    }

    pub fn supports_lenses(&self) -> bool {
        self.dx.is_some() || self.pipeline.is_some()
    }

    pub fn prepare(&self, ctx: &Context, mode: usize, all: bool, diagnostic: bool) {
        if let Some(dx) = &self.dx {
            dx.prepare(ctx, mode, all, diagnostic);
        }
    }

    pub fn pause_warm(&self, paused: bool) {
        if let Some(dx) = &self.dx {
            dx.pause_warm(paused);
        }
    }

    pub fn ready(&self, mode: usize) -> bool {
        self.dx.as_ref().is_none_or(|dx| dx.ready(mode))
    }

    pub fn new(gl: &Arc<glow::Context>) -> Result<Self, String> {
        let version = gl.version();
        if version.major < 3 || (!version.is_embedded && (version.major, version.minor) < (3, 1)) {
            return Ok(Self::default());
        }
        let header = if version.is_embedded {
            "#version 300 es\nprecision highp float;\nprecision highp int;\n"
        } else {
            "#version 140\n"
        };
        let pipeline = match Pipeline::create(gl, header) {
            Ok(pipeline) => Some(pipeline),
            Err(err) => {
                eprintln!("Luma visuals (using mesh fallback): {err}");
                None
            }
        };
        Ok(Self {
            pipeline,
            ..Self::default()
        })
    }

    // Resolve the palette once for the whole frame, including the previews.
    // Start each change at the color actually on screen, even on rapid skips.
    pub fn palette(&mut self, ctx: &Context, target: Palette, reduced: bool) -> Palette {
        let current = self.displayed.unwrap_or(target);
        let frame = ctx.cumulative_frame_nr();
        if self.palette_frame.replace(frame) == Some(frame) && !reduced {
            return current;
        }
        let next = if reduced || current == target {
            target
        } else {
            approach_palette(current, target, ctx.input(|i| i.unstable_dt))
        };
        self.displayed = Some(next);
        if next != target && ctx.input(|i| i.focused) {
            crate::pacing::after(ctx, std::time::Duration::from_millis(16));
        }
        next
    }

    pub fn paint(
        &self,
        painter: &Painter,
        rect: Rect,
        mode: usize,
        time: f32,
        palette: Palette,
        a: Option<&Analysis>,
    ) {
        self.render(
            painter,
            rect,
            Frame {
                mode,
                time,
                palette,
                analysis: a,
                opacity: 1.,
                lenses: Default::default(),
            },
        );
    }

    pub fn render(&self, painter: &Painter, rect: Rect, frame: Frame<'_>) {
        if !rect.is_positive() || !painter.is_visible() || !painter.clip_rect().intersects(rect) {
            return;
        }
        if let Some(dx) = &self.dx {
            dx.paint(painter, rect, frame);
            return;
        }
        let Some(pipeline) = self.pipeline else {
            let energy = frame.analysis.map_or(0., |a| a.energy);
            fallback(painter, rect, frame.time, frame.palette, energy);
            return;
        };
        match frame.analysis.filter(|_| scenes::has_bands(frame.mode)) {
            Some(a) if scenes::has_wave(frame.mode) => {
                pipeline.paint(painter, rect, frame, a.bands, a.wave);
            }
            Some(a) => pipeline.paint(painter, rect, frame, a.bands, []),
            None => pipeline.paint(painter, rect, frame, [], []),
        }
    }

    pub fn destroy(&mut self, gl: &glow::Context) {
        if let Some(pipeline) = self.pipeline.take() {
            // SAFETY: called from on_exit on the owning GL context.
            unsafe {
                gl.delete_vertex_array(pipeline.vao);
                gl.delete_program(pipeline.program);
            }
        }
    }
}

impl Pipeline {
    // egui_glow already boxes the callback. Capture just the arrays this
    // scene reads in that allocation, with zero-length arrays for the rest.
    fn paint<const BANDS: usize, const WAVE: usize>(
        self,
        painter: &Painter,
        rect: Rect,
        frame: Frame<'_>,
        bands: [f32; BANDS],
        wave: [f32; WAVE],
    ) {
        let pipeline = self;
        let Frame {
            mode,
            time,
            palette,
            analysis: a,
            opacity,
            lenses,
        } = frame;
        let energy = a.map_or(0., |a| a.energy);
        let levels = a.map_or([0.; 4], |a| [a.bass, a.mid, a.high, a.beat]);
        painter.add(PaintCallback {
            rect,
            callback: Arc::new(egui_glow::CallbackFn::new(move |info, renderer| {
                let vp = info.viewport_in_pixels();
                if vp.width_px <= 0 || vp.height_px <= 0 {
                    return;
                }
                let gl = renderer.gl();
                // SAFETY: egui_glow calls this with the original context current,
                // and restores its program, VAO, viewport and scissor afterwards.
                unsafe {
                    gl.use_program(Some(pipeline.program));
                    gl.bind_vertex_array(Some(pipeline.vao));
                    gl.uniform_1_i32(pipeline.mode.as_ref(), mode as i32);
                    gl.uniform_1_f32(pipeline.opacity.as_ref(), opacity);
                    gl.uniform_1_i32(pipeline.reactive.as_ref(), i32::from(BANDS > 0));
                    gl.uniform_4_f32(
                        pipeline.frame.as_ref(),
                        vp.width_px as f32,
                        vp.height_px as f32,
                        time,
                        energy,
                    );
                    gl.uniform_4_f32_slice(pipeline.levels.as_ref(), &levels);
                    gl.uniform_3_f32_slice(pipeline.palette.as_ref(), palette.as_flattened());
                    gl.uniform_4_f32_slice(pipeline.glass.as_ref(), &lenses.screen);
                    gl.uniform_1_i32(pipeline.lens_count.as_ref(), lenses.count as i32);
                    if lenses.count > 0 {
                        gl.uniform_4_f32_slice(
                            pipeline.lenses.as_ref(),
                            lenses.panes[..lenses.count * 2].as_flattened(),
                        );
                    }
                    // The same GL program serves the player and all previews.
                    gl.uniform_4_f32_slice(pipeline.drops.as_ref(), lenses.drops.as_flattened());
                    if BANDS > 0 {
                        gl.uniform_4_f32_slice(pipeline.bands.as_ref(), bands.as_slice());
                    }
                    if WAVE > 0 {
                        gl.uniform_4_f32_slice(pipeline.wave.as_ref(), wave.as_slice());
                    }
                    gl.draw_arrays(glow::TRIANGLES, 0, 3);
                }
            })),
        });
    }

    fn create(gl: &glow::Context, header: &str) -> Result<Self, String> {
        // SAFETY: called with eframe's GL context current. Deleting a shader
        // attached to a program defers freeing it until the program releases it.
        unsafe {
            let program = gl.create_program()?;
            let init = || {
                let fragment = scenes::glsl();
                for (kind, source) in [
                    (glow::VERTEX_SHADER, VERTEX),
                    (glow::FRAGMENT_SHADER, fragment.as_str()),
                ] {
                    let shader = gl.create_shader(kind)?;
                    gl.shader_source(shader, &format!("{header}{source}"));
                    gl.compile_shader(shader);
                    if !gl.get_shader_compile_status(shader) {
                        let error = gl.get_shader_info_log(shader);
                        gl.delete_shader(shader);
                        return Err(error);
                    }
                    gl.attach_shader(program, shader);
                    gl.delete_shader(shader);
                }
                gl.link_program(program);
                if !gl.get_program_link_status(program) {
                    return Err(gl.get_program_info_log(program));
                }
                let uniform = |name| gl.get_uniform_location(program, name);
                Ok(Self {
                    program,
                    vao: gl.create_vertex_array()?,
                    mode: uniform("mode"),
                    reactive: uniform("reactive"),
                    opacity: uniform("layerOpacity"),
                    frame: uniform("frame"),
                    levels: uniform("levels"),
                    palette: uniform("palette[0]"),
                    glass: uniform("glass"),
                    lenses: uniform("lenses[0]"),
                    lens_count: uniform("lensCount"),
                    drops: uniform("drops[0]"),
                    bands: uniform("bands[0]"),
                    wave: uniform("wave[0]"),
                })
            };
            init().inspect_err(|_| gl.delete_program(program))
        }
    }
}

// Limit the largest per-channel change so that even a delayed frame after
// restoring the window cannot jump straight to a bright album background.
fn approach_palette(mut current: Palette, target: Palette, dt: f32) -> Palette {
    let distance = current
        .as_flattened()
        .iter()
        .zip(target.as_flattened())
        .map(|(a, b)| (a - b).abs())
        .fold(0., f32::max);
    // The flow shader boosts hues near black. Cap even a full black-to-white
    // transition at roughly three input RGB codes per presented frame.
    let step = (0.75 * dt).clamp(0., 0.0125);
    if distance <= step {
        return target;
    }
    for (channel, goal) in current
        .as_flattened_mut()
        .iter_mut()
        .zip(target.as_flattened())
    {
        *channel += (goal - *channel) * (step / distance);
    }
    current
}

// Older drivers and cold first-frame warmups use a fast palette mesh to keep
// album mood and text contrast intact without blocking on shader compilation.
pub(crate) fn fallback(
    painter: &Painter,
    rect: Rect,
    time: f32,
    palette: [[f32; 3]; 4],
    energy: f32,
) {
    let mut mesh = Mesh::default();
    const N: u32 = 16;
    for row in 0..=N {
        let y = row as f32 / N as f32;
        for col in 0..=N {
            let x = col as f32 / N as f32;
            let u = 0.5 + 0.49 * (x * 4.0 + y * 2.0 + time * 0.18 + energy * 0.03).sin();
            let v = 0.5 + 0.49 * (y * 5.0 - x * 2.0 + time * 0.13).cos();
            let channel = |i: usize| {
                let a = egui::lerp(palette[0][i]..=palette[1][i], u);
                let b = egui::lerp(palette[2][i]..=palette[3][i], u);
                let level = 0.55 * (1.0 - 0.66 * y * y);
                (9.0 + egui::lerp(a..=b, v) * 255.0 * level) as u8
            };
            let color = Color32::from_rgb(channel(0), channel(1), channel(2));
            mesh.colored_vertex(rect.lerp_inside(egui::vec2(x, y)), color);
            if row > 0 && col > 0 {
                let i = row * (N + 1) + col;
                mesh.add_triangle(i - N - 2, i - N - 1, i);
                mesh.add_triangle(i - N - 2, i, i - 1);
            }
        }
    }
    painter.add(mesh);
}

/// Instant rounded hero banner painted while the D3D12 hero shader pipeline
/// warms on a background thread (eliminates the cold first-frame spike).
pub(crate) fn hero_fallback(painter: &Painter, rect: Rect, palette: [[f32; 3]; 4]) {
    let c = |p: [f32; 3], lift: f32| {
        Color32::from_rgb(
            (18. + p[0] * 255. * lift).clamp(0., 255.) as u8,
            (21. + p[1] * 255. * lift).clamp(0., 255.) as u8,
            (28. + p[2] * 255. * lift).clamp(0., 255.) as u8,
        )
    };
    painter.rect(
        rect,
        19.,
        c(palette[0], 0.38),
        egui::Stroke::new(1_f32, Color32::from_white_alpha(20)),
        egui::StrokeKind::Inside,
    );
}

#[cfg(test)]
mod tests {
    use super::approach_palette;

    #[test]
    fn palette_limits_delayed_frames_and_retargets_without_resetting() {
        let dark = [[0.; 3]; 4];
        let bright = [[1., 0.5, 0.]; 4];
        let first = approach_palette(dark, bright, 5.);
        assert_eq!(first, [[0.0125, 0.00625, 0.]; 4]);
        let reverse = approach_palette(first, dark, 0.01);
        assert!(reverse[0][0] > 0. && reverse[0][0] < first[0][0]);
        assert_eq!(approach_palette(reverse, dark, 0.02), dark);
        assert_eq!(approach_palette(bright, bright, 0.), bright);
    }

    #[test]
    fn palette_reaches_the_exact_target_without_perpetual_repaints() {
        let target = [[0.16, 0.73, 0.66]; 4];
        for hz in [30, 60, 144] {
            let mut current = [[0.99, 0.14, 0.07]; 4];
            for _ in 0..3 * hz {
                current = approach_palette(current, target, 1. / hz as f32);
            }
            assert_eq!(current, target);
        }
    }
}
