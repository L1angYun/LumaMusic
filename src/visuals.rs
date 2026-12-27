//! The same GL context and viewport as egui, with a single full-screen triangle.
use std::sync::Arc;

use eframe::glow::{self, HasContext};
use egui::{Color32, Mesh, PaintCallback, Painter, Rect};

use crate::audio::Analysis;

const VERTEX: &str = r#"
out vec2 uv;
void main() {
    uv = vec2(gl_VertexID == 1 ? 2.0 : 0.0, gl_VertexID == 2 ? 2.0 : 0.0);
    gl_Position = vec4(uv * 2.0 - 1.0, 0.0, 1.0);
}
"#;

#[derive(Default)]
pub struct Visuals {
    pipeline: Option<Pipeline>,
    dx: Option<crate::dxvisuals::DxVisuals>,
}

#[derive(Clone, Copy)]
struct Pipeline {
    program: glow::Program,
    vao: glow::VertexArray,
    mode: Option<glow::UniformLocation>,
    frame: Option<glow::UniformLocation>,
    levels: Option<glow::UniformLocation>,
    palette: Option<glow::UniformLocation>,
    bands: Option<glow::UniformLocation>,
    wave: Option<glow::UniformLocation>,
}

impl Visuals {
    pub fn from_state(cc: &eframe::CreationContext<'_>) -> Self {
        if let Some(rs) = cc.wgpu_render_state.as_ref() {
            return Self {
                pipeline: None,
                dx: Some(crate::dxvisuals::DxVisuals::new(rs)),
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
        } else {
            "OpenGL"
        }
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
        Ok(Self { pipeline, dx: None })
    }

    pub fn paint(
        &self,
        painter: &Painter,
        rect: Rect,
        mode: usize,
        time: f32,
        palette: [[f32; 3]; 4],
        a: &Analysis,
    ) {
        if let Some(dx) = &self.dx {
            dx.paint(painter, rect, mode, time, palette, a);
            return;
        }
        if !rect.is_positive() || !painter.is_visible() {
            return;
        }
        let Some(pipeline) = self.pipeline else {
            fallback(painter, rect, time, palette, a.energy);
            return;
        };
        let levels = [a.bass, a.mid, a.high, a.beat];
        let (energy, bands, wave) = (a.energy, a.bands, a.wave);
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
                    gl.uniform_4_f32(
                        pipeline.frame.as_ref(),
                        vp.width_px as f32,
                        vp.height_px as f32,
                        time,
                        energy,
                    );
                    gl.uniform_4_f32_slice(pipeline.levels.as_ref(), &levels);
                    gl.uniform_3_f32_slice(pipeline.palette.as_ref(), palette.as_flattened());
                    if mode != 0 {
                        gl.uniform_4_f32_slice(pipeline.bands.as_ref(), &bands);
                    }
                    if mode == 1 {
                        gl.uniform_4_f32_slice(pipeline.wave.as_ref(), &wave);
                    }
                    gl.draw_arrays(glow::TRIANGLES, 0, 3);
                }
            })),
        });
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
    fn create(gl: &glow::Context, header: &str) -> Result<Self, String> {
        // SAFETY: called with eframe's GL context current. Deleting a shader
        // attached to a program defers freeing it until the program releases it.
        unsafe {
            let program = gl.create_program()?;
            let init = || {
                for (kind, source) in [
                    (glow::VERTEX_SHADER, VERTEX),
                    (glow::FRAGMENT_SHADER, include_str!("visuals.glsl")),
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
                    frame: uniform("frame"),
                    levels: uniform("levels"),
                    palette: uniform("palette[0]"),
                    bands: uniform("bands[0]"),
                    wave: uniform("wave[0]"),
                })
            };
            init().inspect_err(|_| gl.delete_program(program))
        }
    }
}

// Older drivers can still use egui's own shader. Interpolate a small animated
// mesh in display space to keep the album palette and text contrast intact.
fn fallback(painter: &Painter, rect: Rect, time: f32, palette: [[f32; 3]; 4], energy: f32) {
    let mut mesh = Mesh::default();
    const N: u32 = 16;
    for row in 0..=N {
        let y = row as f32 / N as f32;
        for col in 0..=N {
            let x = col as f32 / N as f32;
            let u = 0.5 + 0.49 * (x * 4.0 + y * 2.0 + time * 0.18).sin();
            let v = 0.5 + 0.49 * (y * 5.0 - x * 2.0 + time * 0.13).cos();
            let channel = |i: usize| {
                let a = egui::lerp(palette[0][i]..=palette[1][i], u);
                let b = egui::lerp(palette[2][i]..=palette[3][i], u);
                let level = (0.52 + 0.08 * energy) * (1.0 - 0.66 * y * y);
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
