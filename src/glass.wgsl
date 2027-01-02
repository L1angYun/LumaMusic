// Native-resolution GPU Liquid Glass compose shader.
// Prepended with `miuix::MATERIAL_WGSL` at runtime so silhouette SDF,
// analytical gradient, edge slope, and grounded shadow stay 1:1 with Miuix.

struct GlassUniforms {
    profile: array<vec4f, 6>,    // Miuix GlassSilhouette::shader_uniforms
    shadow_params: vec4f,        // offset_x_px, offset_y_px, reach_px, dispersion
    shadow_color: vec4f,         // r, g, b, a (sRGB; a == 0 disables shadow)
    draw_rect: vec4f,            // min_x, min_y, width, height (logical pt)
    surface_rect: vec4f,         // min_x, min_y, width, height (logical pt)
    backdrop_rect: vec4f,        // min_x, min_y, width, height (logical pt)
    optics: vec4f,               // edge_width_pt, edge_pow, refract_pt, dispersion_pt
    grade: vec4f,                // saturation, brightness, tint_strength, wide_mix
    tint: vec4f,                 // r, g, b, body_alpha (sRGB)
    rim: vec4f,                  // key_strength, cool_strength, inner_glow, top_sheen
    pointer: vec4f,              // cursor_x_pt, cursor_y_pt, highlight_strength, active
    flags: vec4f,                // pixels_per_point, is_srgb, has_backdrop, edge_clarity
}

@group(0) @binding(0) var<uniform> u: GlassUniforms;
@group(0) @binding(1) var src_tex: texture_2d<f32>;
@group(0) @binding(2) var blur_tex: texture_2d<f32>;
@group(0) @binding(3) var wide_tex: texture_2d<f32>;
@group(0) @binding(4) var linear_sampler: sampler;

struct VertexOut {
    @builtin(position) position: vec4f,
    @location(0) uv: vec2f,
}

@vertex
fn vs_main(@builtin(vertex_index) id: u32) -> VertexOut {
    let uv = vec2f(select(0.0, 2.0, id == 1u), select(0.0, 2.0, id == 2u));
    return VertexOut(vec4f(uv.x * 2.0 - 1.0, 1.0 - uv.y * 2.0, 0.0, 1.0), uv);
}

fn luma_srgb(c: vec3f) -> f32 {
    return dot(c, vec3f(0.2126, 0.7152, 0.0722));
}

fn srgb_to_linear_vec(c: vec3f) -> vec3f {
    let clamped = clamp(c, vec3f(0.0), vec3f(1.0));
    let high = pow((clamped + vec3f(0.055)) / 1.055, vec3f(2.4));
    return select(high, clamped / 12.92, clamped <= vec3f(0.04045));
}

fn dither_tri(pos: vec2f) -> f32 {
    var a = fract(pos.xyx * vec3f(0.1031, 0.1030, 0.0973));
    a += vec3f(dot(a, a.yzx + vec3f(33.33)));
    let h1 = fract((a.x + a.y) * a.z);
    let h2 = fract((a.y + a.z) * a.x);
    return (h1 + h2 - 1.0);
}

fn to_backdrop_uv(pt: vec2f) -> vec2f {
    let uv = (pt - u.backdrop_rect.xy) / max(u.backdrop_rect.zw, vec2f(1.0));
    return clamp(uv, vec2f(0.002), vec2f(0.998));
}

@fragment
fn fs_glass(input: VertexOut) -> @location(0) vec4f {
    let ppp = max(u.flags.x, 0.5);
    let screen_pt = u.draw_rect.xy + input.uv * u.draw_rect.zw;
    let local_px = (screen_pt - u.surface_rect.xy) * ppp;
    let d = miuix_glass_sdf(local_px, u.profile);
    let coverage = 1.0 - smoothstep(-0.62, 0.62, d);

    // 1. Grounded Miuix elevation shadow + tight contact shadow outside silhouette.
    var sh_a = 0.0;
    if u.shadow_color.a > 0.001 && coverage < 0.999 {
        let soft = miuix_glass_shadow(local_px, u.profile, u.shadow_params, u.shadow_color);
        let d_contact = miuix_glass_sdf(local_px - vec2f(0.0, 2.0 * ppp), u.profile);
        let contact_a = u.shadow_color.a * 0.40 * exp(-max(d_contact, 0.0) / (4.2 * ppp));
        sh_a = clamp(soft.a + contact_a * (1.0 - soft.a), 0.0, 0.88) * (1.0 - coverage);
    }

    let noise = dither_tri(screen_pt * ppp);
    if coverage <= 0.001 {
        if sh_a <= 0.001 {
            return vec4f(0.0);
        }
        let sh_dither = clamp(sh_a + noise * 0.0025, 0.0, 1.0);
        let sh_rgb = select(u.shadow_color.rgb, srgb_to_linear_vec(u.shadow_color.rgb), u.flags.y > 0.5);
        return vec4f(sh_rgb * sh_dither, sh_dither);
    }

    // 2. Curved meniscus geometry inside the squircle.
    let size_pt = max(u.surface_rect.zw, vec2f(1.0));
    let unit = clamp((screen_pt - u.surface_rect.xy) / size_pt, vec2f(0.0), vec2f(1.0));
    let depth_pt = max(-d / ppp, 0.0);
    let edge_w = min(max(u.optics.x, 2.0), min(size_pt.x, size_pt.y) * 0.44);
    let edge_t = clamp(depth_pt / edge_w, 0.0, 1.0);
    let rim_t = 1.0 - edge_t;
    let bevel_curve = pow(rim_t, max(u.optics.y, 1.2));

    let grad = miuix_glass_gradient(local_px, u.profile);
    let grad_len = length(grad);
    let outward = select(vec2f(0.0), grad / max(grad_len, 1e-4), grad_len > 0.05);
    let slope = clamp(miuix_edge_slope(edge_t, max(u.optics.y, 1.2)) * 0.42, 0.0, 2.1);
    let normal = normalize(vec3f(outward * slope, 1.0));
    let grazing = 1.0 - normal.z;

    // 3. Refracted optical backdrop or smoked dark crystal base.
    var col: vec3f;
    var body_a: f32;

    if u.flags.z > 0.5 {
        // Physical Snell's law meniscus bending + subtle center magnification.
        let ray = refract(vec3f(0.0, 0.0, -1.0), normal, 1.0 / 1.50);
        let centered = (unit - vec2f(0.5)) * size_pt;
        let mag_pt = -centered * min(0.016, 2.2 / max(size_pt.x, size_pt.y));
        let refract_pt = ray.xy * u.optics.z + mag_pt;

        // Subtle chromatic dispersion along the grazing meniscus lip.
        let disp_pt = outward * (u.optics.w * bevel_curve);
        let uv_r = to_backdrop_uv(screen_pt + refract_pt + disp_pt);
        let uv_g = to_backdrop_uv(screen_pt + refract_pt);
        let uv_b = to_backdrop_uv(screen_pt + refract_pt - disp_pt);

        let blur_r = textureSampleLevel(blur_tex, linear_sampler, uv_r, 0.0).r;
        let blur_g = textureSampleLevel(blur_tex, linear_sampler, uv_g, 0.0).g;
        let blur_b = textureSampleLevel(blur_tex, linear_sampler, uv_b, 0.0).b;
        var bg = vec3f(blur_r, blur_g, blur_b);

        // Wide ambient color bloom gives thick luminous crystal depth.
        let wide_col = textureSampleLevel(wide_tex, linear_sampler, uv_g, 0.0).rgb;
        bg = mix(bg, wide_col, clamp(u.grade.w, 0.0, 0.55));

        // Signature Liquid Glass lip: slightly clearer curved lens rim around
        // the perimeter while keeping the control core silky frosted.
        let lip = pow(rim_t, 2.5) * smoothstep(0.0, 1.4, depth_pt) * clamp(u.flags.w, 0.0, 0.45);
        if lip > 0.005 {
            let sr = textureSampleLevel(src_tex, linear_sampler, uv_r, 0.0).r;
            let sg = textureSampleLevel(src_tex, linear_sampler, uv_g, 0.0).g;
            let sb = textureSampleLevel(src_tex, linear_sampler, uv_b, 0.0).b;
            bg = mix(bg, vec3f(sr, sg, sb), lip);
        }

        // Luma-preserving saturation boost + soft highlight compression.
        let bg_luma = luma_srgb(bg);
        bg = mix(vec3f(bg_luma), bg, u.grade.x);
        bg = max(bg + vec3f(u.grade.y), vec3f(0.0));
        bg = bg / (vec3f(1.0) + 0.14 * max(bg - vec3f(0.74), vec3f(0.0)));

        // Adaptive dark-crystal tint: airy over dark UI, automatically deepens
        // over bright content so foreground text always holds >= 4.5:1 contrast.
        let post_luma = luma_srgb(bg);
        let adaptive = clamp(u.grade.z + 0.28 * smoothstep(0.28, 0.85, post_luma), 0.0, 0.90);
        col = mix(bg, u.tint.rgb, adaptive);
        // Subtle vertical depth inside the crystal slab.
        let depth_shade = mix(1.025, 0.945, smoothstep(0.0, 1.0, unit.y));
        col *= depth_shade;
        body_a = coverage;
    } else {
        // Non-backdrop smoked dark crystal (default dark theme cards, inputs,
        // active nav pill, floating desktop lyrics).
        let top_lift = pow(1.0 - unit.y, 2.0) * 0.024;
        let bot_weight = pow(unit.y, 2.0) * 0.012;
        col = u.tint.rgb + vec3f(top_lift * 0.82, top_lift * 0.94, top_lift * 1.28) - vec3f(bot_weight);
        body_a = clamp(u.tint.a, 0.0, 1.0) * coverage;
    }

    // 4. Dual-directional physical Fresnel specular rim & optical coat.
    let key_dir = normalize(vec2f(-0.46, -0.888));
    let axis = dot(outward, key_dir);
    let key_face = max(axis, 0.0);
    let cool_face = max(-axis, 0.0);
    // Corner accent where horizontal and vertical edges meet smoothly.
    let corner_catch = pow(clamp(abs(outward.x * outward.y) * 2.0, 0.0, 1.0), 1.4);

    // Crisp 1-physical-pixel outer hairline rim.
    let px_depth = depth_pt * ppp;
    let hairline = 1.0 - smoothstep(0.0, 1.40, abs(px_depth - 0.72));
    let base_rim = 0.075;
    let key_rim = pow(key_face, 1.55) * u.rim.x * (1.0 + 0.25 * corner_catch);
    let cool_rim = pow(cool_face, 1.75) * u.rim.y * (1.0 + 0.20 * corner_catch);
    let key_col = vec3f(0.91, 0.95, 1.00);
    let cool_col = vec3f(0.62, 0.79, 1.00);
    let hairline_light =
        key_col * (base_rim + key_rim) * hairline
        + cool_col * cool_rim * hairline;

    // Delicate inner meniscus light trap tightly hugging outer 2-7pt lip.
    let meniscus_band = exp(-depth_pt / 5.2) * smoothstep(0.0, 1.1, depth_pt) * (0.24 + 0.76 * grazing);
    let inner_energy = meniscus_band * u.rim.z * (0.18 + 0.82 * key_face + 0.34 * cool_face);
    let inner_light = mix(cool_col, key_col, key_face) * inner_energy;

    // Soft top dome reflection across the upper ~30% of the polished face.
    let dome_y = pow(clamp(1.0 - unit.y / 0.32, 0.0, 1.0), 2.1);
    let dome_x = 0.68 + 0.32 * (1.0 - abs(unit.x - 0.44) * 1.35);
    let dome_light = vec3f(0.76, 0.88, 1.00) * (dome_y * clamp(dome_x, 0.35, 1.0) * u.rim.w);

    // Interactive pointer caustic along the rim & subtle inner specular.
    var pointer_light = vec3f(0.0);
    if u.pointer.w > 0.5 && u.pointer.z > 0.001 {
        let p_dist = length(screen_pt - u.pointer.xy);
        let p_fall = pow(clamp(1.0 - p_dist / 138.0, 0.0, 1.0), 2.3) * u.pointer.z;
        let p_rim = hairline * p_fall * 0.46;
        let p_meniscus = meniscus_band * p_fall * 0.20;
        let p_coat = p_fall * 0.048;
        pointer_light = vec3f(0.79, 0.90, 1.00) * (p_rim + p_meniscus + p_coat);
    }

    // Screen-like highlight blend so bright rims stay crisp without clipping harshly.
    let spec = hairline_light + inner_light + dome_light + pointer_light;
    col = col + spec * (vec3f(1.0) - col * 0.52);

    // 5. Anti-banding triangular dither.
    col = clamp(col + vec3f(noise * 0.0045), vec3f(0.0), vec3f(1.0));

    // 6. Premultiplied output composited over grounded shadow.
    let body_rgb = select(col, srgb_to_linear_vec(col), u.flags.y > 0.5);
    let sh_rgb = select(u.shadow_color.rgb, srgb_to_linear_vec(u.shadow_color.rgb), u.flags.y > 0.5);
    let out_rgb = body_rgb * body_a + sh_rgb * sh_a * (1.0 - body_a);
    let out_a = body_a + sh_a * (1.0 - body_a);
    return vec4f(out_rgb, out_a);
}
