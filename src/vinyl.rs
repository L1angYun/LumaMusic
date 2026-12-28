//! The light falling on the grooves stays fixed while the printed marks turn.

use egui::{Color32, Mesh, Pos2, Rect, Shape, Ui, Vec2, emath::Rot2, vec2};
use std::{f32::consts::TAU, sync::Arc};

const MAX_SPOKES: usize = 88;
const MAX_GROOVES: usize = 26;

#[derive(Clone, Copy, PartialEq)]
struct Disc {
    center: Pos2,
    radius: f32,
    scale: f32,
    paper: [u8; 3],
}

#[derive(Clone, Copy, Default)]
struct Spoke {
    axis: Vec2,
    reflection: f32,
    side: f32,
}

impl Spoke {
    fn new(angle: f32) -> Self {
        let axis = Vec2::angled(angle);
        // A large softbox above the sleeve and a dimmer return from the right.
        // The tangent of a groove reverses across the spindle, hence abs().
        let key = axis.dot(vec2(0.643, -0.766)).abs();
        let fill = axis.dot(vec2(0.819, 0.574)).abs();
        let strip = axis.dot(vec2(0.951, -0.309)).abs();
        let side = 0.5 + 0.5 * axis.dot(vec2(0.342, -0.94));
        let reflection = 16. * key.powi(8)
            + 34. * key.powi(42)
            + 16. * fill.powi(12)
            + 9. * fill.powi(70)
            + 10. * strip.powi(48);
        Self {
            axis,
            reflection: reflection * (0.78 + 0.22 * side),
            side,
        }
    }
}

fn lacquer(value: f32) -> Color32 {
    Color32::from_rgb(
        (value * 0.96) as u8,
        (value + 1.) as u8,
        (value * 1.055 + 3.) as u8,
    )
}

fn label_color(palette: [[f32; 3]; 4]) -> [u8; 3] {
    let chroma = |c: &[f32; 3]| c[0].max(c[1]).max(c[2]) - c[0].min(c[1]).min(c[2]);
    let mut ink = palette[0];
    for c in &palette[1..3] {
        if chroma(c) > chroma(&ink) {
            ink = *c;
        }
    }
    std::array::from_fn(|i| {
        let channel = 0.75 * ink[i] + 0.25 * palette[0][i];
        (54. + 164. * channel.clamp(0., 1.)) as u8
    })
}

impl Disc {
    fn surface(self) -> Mesh {
        let pixels = self.radius * self.scale;
        let aa = pixels.recip().min(0.016);
        let count = ((pixels.sqrt() * 5.5).ceil() as usize)
            .clamp(64, MAX_SPOKES)
            .next_multiple_of(8);
        // Keep each groove resolvable at 1×. Denser screens get more grooves,
        // but the complete stationary mesh always fits in 6,500 vertices.
        let grooves = ((pixels * 0.193).round() as usize).clamp(10, MAX_GROOVES);
        let mut spokes = [Spoke::default(); MAX_SPOKES];
        for (i, s) in spokes[..count].iter_mut().enumerate() {
            *s = Spoke::new(TAU * i as f32 / count as f32);
        }
        let mut mesh = Mesh::default();
        let capacity = (2 * grooves + 21) * count;
        mesh.reserve_vertices(capacity + 1);
        mesh.reserve_triangles(capacity * 2);
        mesh.colored_vertex(self.center, lacquer(3.));

        // Adjacent bands share a ring of vertices. The final spoke wraps to
        // the first one, so there's no seam or duplicate radial line.
        let mut ring = |r: f32, color: &dyn Fn(Spoke) -> Color32| {
            let start = mesh.vertices.len() as u32;
            let n = count as u32;
            for (i, &s) in spokes[..count].iter().enumerate() {
                mesh.colored_vertex(self.center + s.axis * (self.radius * r), color(s));
                let a = start + i as u32;
                let b = start + (i as u32 + 1) % n;
                if start == 1 {
                    mesh.add_triangle(0, a, b);
                } else {
                    mesh.add_triangle(a - n, a, b);
                    mesh.add_triangle(a - n, b, b - n);
                }
            }
        };

        // Spindle recess, printed paper and the shallow pressing ring.
        let paper = |s: Spoke, k: f32| {
            let [r, g, b] = self
                .paper
                .map(|c| (c as f32 * k * (0.88 + 0.16 * s.side)) as u8);
            Color32::from_rgb(r, g, b)
        };
        ring(0.024, &|_| lacquer(4.));
        ring(0.036, &|s| lacquer(29. + 100. * (1. - s.side)));
        ring(0.047, &|s| paper(s, 0.96));
        ring(0.193, &|s| paper(s, 1.));
        ring(0.203, &|s| paper(s, 0.83));
        ring(0.213, &|s| paper(s, 1.07));
        ring(0.299, &|s| paper(s, 0.96));
        ring(0.311, &|s| paper(s, 0.81));
        ring(0.311 + aa, &|_| lacquer(6.));
        ring(0.337, &|s| lacquer(23. + 14. * s.side));
        ring(0.35, &|s| lacquer(7. + 0.35 * s.reflection));
        ring(0.386, &|s| lacquer(11. + 0.6 * s.reflection));

        // Pairs of alternating crests and troughs, with a wider quiet gap
        // between tracks. Vary contrast gently instead of using animated noise.
        for i in 0..=2 * grooves {
            let t = i as f32 / (2 * grooves) as f32;
            let track_gap = i / 2 == grooves / 3 || i / 2 == 2 * grooves / 3;
            let (base, specular) = if track_gap {
                (5., 0.48)
            } else if i % 2 == 0 {
                (8., 0.75)
            } else {
                (15. + 1.8 * (i as f32 * 1.7).sin(), 1.14)
            };
            let shine = specular * (0.82 + 0.18 * t);
            ring(0.4 + 0.546 * t, &|s| {
                lacquer(base + shine * s.reflection + 3. * s.side)
            });
        }
        // Raised lip, side light and a one-physical-pixel feather at the edge.
        ring(0.955, &|_| lacquer(6.));
        ring(0.968, &|s| lacquer(25. + 0.65 * s.reflection));
        ring(0.978, &|s| lacquer(9. + 11. * s.side));
        ring(0.99 - 0.5 * aa, &|s| lacquer(25. + 58. * s.side));
        ring(1. - 0.5 * aa, &|_| lacquer(8.));
        ring(1. + 0.5 * aa, &|s| {
            Color32::from_black_alpha((70. * (1. - s.side)) as u8)
        });
        ring(1.07, &|_| Color32::TRANSPARENT);
        mesh
    }

    fn marks(self, mesh: &mut Mesh, rotation: f32) {
        mesh.vertices.clear();
        mesh.indices.clear();
        mesh.reserve_vertices(288);
        mesh.reserve_triangles(384);
        let turn = Rot2::from_angle(rotation);
        let pixel = self.scale.recip();
        // The ends taper to zero opacity. A faint engraving can move around
        // the dead wax without dragging the much brighter reflections with it.
        let mut arc = |r: f32, angle: f32, sweep: f32, opacity: u8| {
            let radius = r * self.radius;
            let half = (self.radius * 0.007).max(pixel * 0.88);
            let steps = ((radius * sweep / 4.).ceil() as usize).clamp(6, 18);
            let step = Rot2::from_angle(sweep / steps as f32);
            let mut axis = turn * Vec2::angled(angle);
            for i in 0..=steps {
                let a = mesh.vertices.len() as u32;
                let alpha = if i == 0 || i == steps { 0 } else { opacity };
                let at = self.center + axis * radius;
                mesh.colored_vertex(at - axis * half, Color32::TRANSPARENT);
                mesh.colored_vertex(at, Color32::from_white_alpha(alpha));
                mesh.colored_vertex(at + axis * half, Color32::TRANSPARENT);
                if i > 0 {
                    for j in [a, a + 1] {
                        mesh.add_triangle(j - 3, j, j + 1);
                        mesh.add_triangle(j - 3, j + 1, j - 2);
                    }
                }
                axis = step * axis;
            }
        };
        arc(0.261, -0.84, 1.64, 128);
        arc(0.261, 2.12, 1.96, 112);
        arc(0.369, -0.45, 0.77, 32);
        arc(0.375, 2.66, 0.38, 23);
        arc(0.58, 1.61, 0.49, 12);
        arc(0.84, -1.12, 0.39, 10);

        // Feather both edges of each printed stroke. A hard one-pixel edge
        // would disappear and reappear as it passes between pixel centers.
        let mut line = |x: f32, y: f32, w: f32, h: f32, alpha: u8| {
            let a = mesh.vertices.len() as u32;
            let at = self.center + turn * (vec2(x, y) * self.radius);
            let half = vec2(w, h) * (0.5 * self.radius);
            let edge = Vec2::splat(0.5 * pixel);
            let core = (half - edge).max(Vec2::splat(0.04 * pixel));
            for (size, color) in [
                (core, Color32::from_white_alpha(alpha)),
                (half + edge, Color32::TRANSPARENT),
            ] {
                let (u, v) = (size.x, size.y);
                for p in [vec2(-u, -v), vec2(u, -v), vec2(u, v), vec2(-u, v)] {
                    mesh.colored_vertex(at + turn * p, color);
                }
            }
            mesh.add_triangle(a, a + 1, a + 2);
            mesh.add_triangle(a, a + 2, a + 3);
            for i in 0..4 {
                let (p, q) = (a + i, a + (i + 1) % 4);
                mesh.add_triangle(p, p + 4, q + 4);
                mesh.add_triangle(p, q + 4, q);
            }
        };
        for (i, h) in [0.035, 0.06, 0.085, 0.052, 0.03].into_iter().enumerate() {
            line((i as f32 - 2.) * 0.03, -0.12, 0.018, h, 186);
        }
        line(0., 0.101, 0.19, 0.018, 139);
        line(0., 0.137, 0.107, 0.012, 102);
    }
}

#[derive(Clone)]
struct Cache {
    disc: Disc,
    surface: Arc<Mesh>,
    angle: f32,
    marks: Arc<Mesh>,
}

/// Draw behind the album sleeve. Rotation is clockwise in radians, and the
/// soft edge shadow extends to 1.07 times the supplied radius in logical points.
pub fn draw_disc(ui: &Ui, center: Pos2, radius: f32, rotation: f32, palette: [[f32; 3]; 4]) {
    if !center.is_finite()
        || !radius.is_finite()
        || radius < 2.
        || !ui.is_rect_visible(Rect::from_center_size(center, Vec2::splat(radius * 2.14)))
    {
        return;
    }
    let disc = Disc {
        center,
        radius,
        scale: ui.ctx().pixels_per_point(),
        paper: label_color(palette),
    };
    let angle = if rotation.is_finite() { rotation } else { 0. };
    let id = ui.make_persistent_id("vinyl-disc");
    let shapes = ui.data_mut(|data| {
        let cache = data.get_temp_mut_or_insert_with(id, || Cache {
            disc,
            surface: Arc::new(disc.surface()),
            angle: f32::NAN,
            marks: Arc::new(Mesh::default()),
        });
        if cache.disc != disc {
            cache.disc = disc;
            cache.surface = Arc::new(disc.surface());
            cache.angle = f32::NAN;
        }
        if cache.angle != angle {
            if let Some(mesh) = Arc::get_mut(&mut cache.marks) {
                disc.marks(mesh, angle);
            } else {
                let mut mesh = Mesh::default();
                disc.marks(&mut mesh, angle);
                cache.marks = Arc::new(mesh);
            }
            cache.angle = angle;
        }
        [
            Shape::Mesh(cache.surface.clone()),
            Shape::Mesh(cache.marks.clone()),
        ]
    });
    ui.painter().extend(shapes);
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{CentralPanel, Context, Frame, RawInput, pos2};

    fn disc(radius: f32, scale: f32) -> Disc {
        Disc {
            center: pos2(150., 150.),
            radius,
            scale,
            paper: [141, 105, 203],
        }
    }

    #[test]
    fn concentric_face_has_bounded_cost_and_visible_directional_light_at_each_scale() {
        for radius in [60., 88., 115.] {
            for scale in [1., 1.25, 1.5, 2., 3., 4.] {
                let disc = disc(radius, scale);
                let mesh = disc.surface();
                assert!(mesh.is_valid());
                assert!(mesh.vertices.len() <= 6500 && mesh.indices.len() <= 39000);
                let (mut previous, mut dark, mut light) = (0_f32, u8::MAX, 0_u8);
                for v in &mesh.vertices {
                    let r = (v.pos - disc.center).length() / radius;
                    assert!(r >= previous - 0.0001 && r < 1.071);
                    previous = r;
                    if (0.4..0.94).contains(&r) && v.pos.x > disc.center.x {
                        dark = dark.min(v.color.g());
                        light = light.max(v.color.g());
                    }
                }
                assert!(dark < 14 && light > 55);
                assert_eq!(mesh.vertices.last().unwrap().color, Color32::TRANSPARENT);
            }
        }
    }

    #[test]
    fn rotating_the_record_reuses_the_surface_and_moves_only_small_rigid_marks() {
        let ctx = Context::default();
        let d = disc(115., 1.);
        let frame = |angle| {
            let mut drawn = None;
            let _ = ctx.run(RawInput::default(), |ctx| {
                CentralPanel::default().frame(Frame::NONE).show(ctx, |ui| {
                    draw_disc(ui, d.center, d.radius, angle, [[0.4; 3]; 4]);
                    let id = ui.make_persistent_id("vinyl-disc");
                    drawn = ui.data(|data| data.get_temp::<Cache>(id));
                });
            });
            drawn.unwrap()
        };
        let first = frame(0.);
        let idle = frame(0.);
        let rotated = frame(TAU * 0.25);
        assert!(Arc::ptr_eq(&first.marks, &idle.marks));
        assert!(Arc::ptr_eq(&first.surface, &rotated.surface));
        assert!(rotated.marks.is_valid() && rotated.marks.vertices.len() <= 288);
        assert_eq!(first.marks.indices, rotated.marks.indices);
        for (a, b) in first.marks.vertices.iter().zip(&rotated.marks.vertices) {
            assert_eq!(a.color, b.color);
            let expected = d.center + Rot2::from_angle(TAU * 0.25) * (a.pos - d.center);
            assert!(expected.distance(b.pos) < 0.001);
        }
    }
}
