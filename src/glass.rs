//! Lightweight foreground glass. One mesh covers the face, bevel and soft shadow.
use egui::{Color32, Mesh, Pos2, Rect, Ui, Vec2, vec2};

const BANDS: usize = 7;
const REACH: f32 = 112.;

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
pub fn surface(ui: &Ui, r: Rect, radius: f32, base: Color32, highlight: f32) {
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
    painter.add(mesh(r, radius, base, strength, px, pointer));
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
            mesh.colored_vertex(
                cursor,
                Color32::from_rgb(189, 222, 255).gamma_multiply_u8(alpha),
            );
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
                let m = mesh(r, radius, Color32::BLACK, 0.75, px, Some(r.center()));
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
        let resting = mesh(r, 22., base, 1., 0.5, None);
        let lit = mesh(r, 22., base, 1., 0.5, Some(cursor));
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
}
