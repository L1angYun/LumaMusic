// OpenGL 3.1 / ES 3.0 Liquid Glass fragment shader.
// Matches src/glass.wgsl optics, Miuix squircle SDF, meniscus refraction,
// chromatic dispersion, Fresnel dual-rim specular, and grounded shadow.

in vec2 vUv;
out vec4 fragColor;

uniform vec4 uProfile[6];
uniform vec4 uShadowParams;
uniform vec4 uShadowColor;
uniform vec4 uDrawRect;
uniform vec4 uSurfaceRect;
uniform vec4 uBackdropRect;
uniform vec4 uOptics;
uniform vec4 uGrade;
uniform vec4 uTint;
uniform vec4 uRim;
uniform vec4 uPointer;
uniform vec4 uFlags;
uniform sampler2D uSrcTex;
uniform sampler2D uBlurTex;
uniform sampler2D uWideTex;

float miuix_radius(vec2 local, vec2 extent, vec4 radii) {
    float top = local.x < extent.x ? radii.x : radii.y;
    float bottom = local.x < extent.x ? radii.z : radii.w;
    return clamp(local.y < extent.y ? top : bottom, 0.0, min(extent.x, extent.y));
}

float miuix_rounded_box(vec2 edge, float radius) {
    vec2 q = vec2(radius) - edge;
    return min(max(q.x, q.y), 0.0) + length(max(q, vec2(0.0))) - radius;
}

float miuix_glass_sdf(vec2 local) {
    vec2 size = uProfile[0].xy;
    vec2 extent = size * 0.5;
    vec2 edge = min(local, size - local);
    if (uProfile[0].z == 0.0) {
        return miuix_rounded_box(edge, miuix_radius(local, extent, uProfile[1]));
    }
    bool left = local.x < extent.x;
    vec4 top = left ? uProfile[2] : uProfile[3];
    vec4 bottom = left ? uProfile[5] : uProfile[4];
    vec4 corner = local.y < extent.y ? top : bottom;
    float bounds = -min(edge.x, edge.y);
    if (edge.x >= corner.x || edge.y >= corner.y) return bounds;
    if (max(edge.x, edge.y) < 0.0) bounds = length(edge);
    if (corner.x <= 0.0 || corner.y <= 0.0) return bounds;
    vec2 q = vec2(1.0) - max(edge, vec2(0.0)) / corner.xy;
    vec2 excess = corner.zw * 0.5;
    vec2 power = pow(max(q, vec2(1e-10)), excess);
    vec2 slope = ((vec2(1.0) + excess) * power) / corner.xy;
    vec2 terms = q * power + max(-edge, vec2(0.0)) * slope;
    float radial = length(terms);
    if (radial == 0.0) return bounds;
    return max((radial - 1.0) / length((terms / radial) * slope), bounds);
}

vec4 miuix_glass_shadow(vec2 local) {
    float d = miuix_glass_sdf(local - uShadowParams.xy);
    float reach = max(uShadowParams.z, 0.5);
    if (d >= reach) return vec4(0.0);
    float alpha = uShadowColor.a;
    if (d > 0.0) {
        alpha *= pow(1.0 - d / reach, 1.0 / max(uShadowParams.w, 0.05));
    }
    return vec4(uShadowColor.rgb * alpha, alpha);
}

vec2 miuix_glass_gradient(vec2 local) {
    float dx = miuix_glass_sdf(local + vec2(0.5, 0.0)) - miuix_glass_sdf(local - vec2(0.5, 0.0));
    float dy = miuix_glass_sdf(local + vec2(0.0, 0.5)) - miuix_glass_sdf(local - vec2(0.0, 0.5));
    vec2 g = vec2(dx, dy);
    float len = length(g);
    if (len < 1e-4) return vec2(0.0);
    return g / len;
}

float miuix_smooth5(float t) {
    float u = clamp(0.5 + t * 0.5, 0.0, 1.0);
    return (u * u * u * (u * (u * 6.0 - 15.0) + 10.0) - 0.5) * 2.0;
}

float miuix_edge_slope(float depth, float power) {
    if (depth >= 0.85) return 0.0;
    float t = sqrt(clamp(depth, 1e-6, 1.0));
    float u = 0.5 + 0.5 * t;
    float slope = 15.0 * u * u * (u - 1.0) * (u - 1.0) / t;
    return power * pow(max(1.0 - miuix_smooth5(t), 0.0), power - 1.0) * slope;
}

float luma_srgb(vec3 c) {
    return dot(c, vec3(0.2126, 0.7152, 0.0722));
}

float dither_tri(vec2 pos) {
    vec3 a = fract(pos.xyx * vec3(0.1031, 0.1030, 0.0973));
    a += vec3(dot(a, a.yzx + vec3(33.33)));
    float h1 = fract((a.x + a.y) * a.z);
    float h2 = fract((a.y + a.z) * a.x);
    return (h1 + h2 - 1.0);
}

vec2 to_backdrop_uv(vec2 pt) {
    vec2 uv = (pt - uBackdropRect.xy) / max(uBackdropRect.zw, vec2(1.0));
    return clamp(uv, vec2(0.002), vec2(0.998));
}

void main() {
    float ppp = max(uFlags.x, 0.5);
    vec2 screen_pt = uDrawRect.xy + vUv * uDrawRect.zw;
    vec2 local_px = (screen_pt - uSurfaceRect.xy) * ppp;
    float d = miuix_glass_sdf(local_px);
    float coverage = 1.0 - smoothstep(-0.62, 0.62, d);

    float sh_a = 0.0;
    if (uShadowColor.a > 0.001 && coverage < 0.999) {
        vec4 soft = miuix_glass_shadow(local_px);
        float d_contact = miuix_glass_sdf(local_px - vec2(0.0, 2.0 * ppp));
        float contact_a = uShadowColor.a * 0.40 * exp(-max(d_contact, 0.0) / (4.2 * ppp));
        sh_a = clamp(soft.a + contact_a * (1.0 - soft.a), 0.0, 0.88) * (1.0 - coverage);
    }

    float noise = dither_tri(screen_pt * ppp);
    if (coverage <= 0.001) {
        if (sh_a <= 0.001) {
            fragColor = vec4(0.0);
            return;
        }
        float sh_dither = clamp(sh_a + noise * 0.0025, 0.0, 1.0);
        fragColor = vec4(uShadowColor.rgb * sh_dither, sh_dither);
        return;
    }

    vec2 size_pt = max(uSurfaceRect.zw, vec2(1.0));
    vec2 unit = clamp((screen_pt - uSurfaceRect.xy) / size_pt, vec2(0.0), vec2(1.0));
    float depth_pt = max(-d / ppp, 0.0);
    float edge_w = min(max(uOptics.x, 2.0), min(size_pt.x, size_pt.y) * 0.44);
    float edge_t = clamp(depth_pt / edge_w, 0.0, 1.0);
    float rim_t = 1.0 - edge_t;
    float bevel_curve = pow(rim_t, max(uOptics.y, 1.2));

    vec2 grad = miuix_glass_gradient(local_px);
    float grad_len = length(grad);
    vec2 outward = grad_len > 0.05 ? grad / max(grad_len, 1e-4) : vec2(0.0);
    float slope = clamp(miuix_edge_slope(edge_t, max(uOptics.y, 1.2)) * 0.42, 0.0, 2.1);
    vec3 normal = normalize(vec3(outward * slope, 1.0));
    float grazing = 1.0 - normal.z;

    vec3 col;
    float body_a;

    if (uFlags.z > 0.5) {
        vec3 ray = refract(vec3(0.0, 0.0, -1.0), normal, 1.0 / 1.50);
        vec2 centered = (unit - vec2(0.5)) * size_pt;
        vec2 mag_pt = -centered * min(0.016, 2.2 / max(size_pt.x, size_pt.y));
        vec2 refract_pt = ray.xy * uOptics.z + mag_pt;

        vec2 disp_pt = outward * (uOptics.w * bevel_curve);
        vec2 uv_r = to_backdrop_uv(screen_pt + refract_pt + disp_pt);
        vec2 uv_g = to_backdrop_uv(screen_pt + refract_pt);
        vec2 uv_b = to_backdrop_uv(screen_pt + refract_pt - disp_pt);

        float blur_r = texture(uBlurTex, uv_r).r;
        float blur_g = texture(uBlurTex, uv_g).g;
        float blur_b = texture(uBlurTex, uv_b).b;
        vec3 bg = vec3(blur_r, blur_g, blur_b);
        vec3 wide_col = texture(uWideTex, uv_g).rgb;
        bg = mix(bg, wide_col, clamp(uGrade.w, 0.0, 0.55));

        float lip = pow(rim_t, 2.5) * smoothstep(0.0, 1.4, depth_pt) * clamp(uFlags.w, 0.0, 0.45);
        if (lip > 0.005) {
            float sr = texture(uSrcTex, uv_r).r;
            float sg = texture(uSrcTex, uv_g).g;
            float sb = texture(uSrcTex, uv_b).b;
            bg = mix(bg, vec3(sr, sg, sb), lip);
        }

        float bg_luma = luma_srgb(bg);
        bg = mix(vec3(bg_luma), bg, uGrade.x);
        bg = max(bg + vec3(uGrade.y), vec3(0.0));
        bg = bg / (vec3(1.0) + 0.14 * max(bg - vec3(0.74), vec3(0.0)));

        float post_luma = luma_srgb(bg);
        float adaptive = clamp(uGrade.z + 0.28 * smoothstep(0.28, 0.85, post_luma), 0.0, 0.90);
        col = mix(bg, uTint.rgb, adaptive);
        col *= mix(1.025, 0.945, smoothstep(0.0, 1.0, unit.y));
        body_a = coverage;
    } else {
        float top_lift = pow(1.0 - unit.y, 2.0) * 0.024;
        float bot_weight = pow(unit.y, 2.0) * 0.012;
        col = uTint.rgb + vec3(top_lift * 0.82, top_lift * 0.94, top_lift * 1.28) - vec3(bot_weight);
        body_a = clamp(uTint.a, 0.0, 1.0) * coverage;
    }

    vec2 key_dir = normalize(vec2(-0.46, -0.888));
    float axis = dot(outward, key_dir);
    float key_face = max(axis, 0.0);
    float cool_face = max(-axis, 0.0);
    float corner_catch = pow(clamp(abs(outward.x * outward.y) * 2.0, 0.0, 1.0), 1.4);

    float px_depth = depth_pt * ppp;
    float hairline = 1.0 - smoothstep(0.0, 1.40, abs(px_depth - 0.72));
    float base_rim = 0.075;
    float key_rim = pow(key_face, 1.55) * uRim.x * (1.0 + 0.25 * corner_catch);
    float cool_rim = pow(cool_face, 1.75) * uRim.y * (1.0 + 0.20 * corner_catch);
    vec3 key_col = vec3(0.91, 0.95, 1.00);
    vec3 cool_col = vec3(0.62, 0.79, 1.00);
    vec3 hairline_light =
        key_col * (base_rim + key_rim) * hairline
        + cool_col * cool_rim * hairline;

    float meniscus_band = exp(-depth_pt / 5.2) * smoothstep(0.0, 1.1, depth_pt) * (0.24 + 0.76 * grazing);
    float inner_energy = meniscus_band * uRim.z * (0.18 + 0.82 * key_face + 0.34 * cool_face);
    vec3 inner_light = mix(cool_col, key_col, key_face) * inner_energy;

    float dome_y = pow(clamp(1.0 - unit.y / 0.32, 0.0, 1.0), 2.1);
    float dome_x = 0.68 + 0.32 * (1.0 - abs(unit.x - 0.44) * 1.35);
    vec3 dome_light = vec3(0.76, 0.88, 1.00) * (dome_y * clamp(dome_x, 0.35, 1.0) * uRim.w);

    vec3 pointer_light = vec3(0.0);
    if (uPointer.w > 0.5 && uPointer.z > 0.001) {
        float p_dist = length(screen_pt - uPointer.xy);
        float p_fall = pow(clamp(1.0 - p_dist / 138.0, 0.0, 1.0), 2.3) * uPointer.z;
        float p_rim = hairline * p_fall * 0.46;
        float p_meniscus = meniscus_band * p_fall * 0.20;
        float p_coat = p_fall * 0.048;
        pointer_light = vec3(0.79, 0.90, 1.00) * (p_rim + p_meniscus + p_coat);
    }

    vec3 spec = hairline_light + inner_light + dome_light + pointer_light;
    col = col + spec * (vec3(1.0) - col * 0.52);
    col = clamp(col + vec3(noise * 0.0045), vec3(0.0), vec3(1.0));

    vec3 out_rgb = col * body_a + uShadowColor.rgb * sh_a * (1.0 - body_a);
    float out_a = body_a + sh_a * (1.0 - body_a);
    fragColor = vec4(out_rgb, out_a);
}
