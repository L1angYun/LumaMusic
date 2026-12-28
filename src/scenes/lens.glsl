// All distances are in UI points. Convert the orientation only at the UV boundary.
struct LensSample {
    vec2 st;
    vec3 tint;
    float keep;
};

float lens_distance(vec2 box_delta, float radius) {
    vec2 q = box_delta + vec2(radius);
    return length(max(q, vec2(0.0))) + min(max(q.x, q.y), 0.0) - radius;
}

LensSample lens_at(vec2 st) {
    LensSample result = LensSample(st, vec3(0.0), 1.0);
    int count = min(6, lensCount);
    if (count <= 0) { return result; }

    vec2 view = max(glass.xy, vec2(1.0));
    vec2 pos = vec2(st.x, 1.0 - st.y) * view;
    vec2 footprint = view / max(frame.xy, vec2(1.0));
    float pixel = clamp(max(footprint.x, footprint.y), 0.25, 2.0);
    float aa = 0.68 * pixel;
    vec2 pointer_delta = (glass.zw - pos) / 116.0;
    float focus = max(0.0, 1.0 - dot(pointer_delta, pointer_delta));
    float spot = focus * focus;

    for (int i = 0; i < count; i++) {
        vec4 rect = lenses[2 * i];
        vec2 local = pos - rect.xy;
        vec2 bounds = abs(local) - rect.zw;
        float minor = min(rect.z, rect.w);
        if (max(bounds.x, bounds.y) > 18.0 || minor < 0.5) { continue; }

        vec4 material = lenses[2 * i + 1];
        float radius = clamp(material.x, 0.0, minor);
        float d = lens_distance(bounds, radius);
        if (d >= 18.0) { continue; }
        float visibility = 1.0 - material.z;
        float coverage = 1.0 - smoothstep(-aa, aa, d);
        float cover = coverage * visibility;

        // A short contact shadow and a softer penumbra, cast down and right.
        if (d > -aa) {
            vec2 shadow_box = abs(local - vec2(0.65, 3.1)) - rect.zw;
            float sd = lens_distance(shadow_box, radius);
            float shadow = 0.14 * (1.0 - smoothstep(-5.0, 14.0, sd))
                       + 0.08 * (1.0 - smoothstep(-1.0, 3.5, d));
            float fade = 1.0 - (1.0 - coverage) * shadow * visibility;
            result.keep *= fade;
            result.tint *= fade;
            if (d >= aa) { continue; }
        }

        // Gently magnify the face. The slanted softbox is fixed to the panel,
        // so a stationary pointer and scene introduce no additional animation.
        vec2 unit = local / rect.zw;
        float stripe = dot(unit, vec2(0.81, -0.59)) + 0.15;
        float polish = 1.0 - smoothstep(0.035, 0.31, abs(stripe));
        float sky = clamp(0.5 - 0.36 * unit.y - 0.14 * unit.x, 0.0, 1.0);
        float coat = 0.013 + 0.032 * sky * sky + 0.018 * polish + 0.015 * spot;
        vec3 light = vec3(0.83, 0.91, 1.0) * coat;
        float transmission = (1.0 - clamp(material.y, 0.0, 0.6)) * (1.0 - coat);
        vec2 offset = -local * min(0.023, 4.0 / max(rect.z, rect.w));

        // Match the wide-shelf light and sample displacement in lens.wgsl.
        if (rect.z > 4.0 * rect.w) {
            float facing = 1.0 - smoothstep(-1.05, 0.7, unit.y);
            float horizon = 1.0 - smoothstep(0.0, 0.82, abs(unit.x + 0.25));
            vec3 pearl = mix(vec3(0.60, 0.81, 1.0), vec3(0.94, 0.75, 1.0), horizon);
            light += pearl * (0.024 + 0.034 * facing + 0.024 * polish + 0.023 * spot);
            offset.y -= (0.17 + 0.28 * facing) * minor * smoothstep(0.0, 14.0, -d);
        }

        float bevel = min(0.66 * minor, clamp(radius * 0.52 + 1.8, 4.3, 15.0));
        if (d > -bevel) {
            // The gradient of the rounded rectangle gives the azimuth of a
            // circular cross-section. Widen the normal only inside sharp corners.
            vec2 arm = max(bounds + vec2(max(radius, 0.5 - d)), vec2(0.0));
            vec2 outward = sign(local) * arm * inversesqrt(max(dot(arm, arm), 0.00001));
            float slope = clamp(1.0 + d / bevel, 0.0, 1.0);
            float nz = sqrt(max(0.0, 1.0 - slope * slope));
            vec3 normal = vec3(outward * slope, nz);
            vec3 ray = refract(vec3(0.0, 0.0, -1.0), normal, 0.72);
            float travel = (1.45 * bevel + 2.0) / max(0.4, -ray.z);
            offset += ray.xy * travel;

            // Fresnel reflection is concentrated on the grazing face. A second,
            // complementary glint comes back from the opposite side of the lip.
            float grazing = 1.0 - nz;
            float g2 = grazing * grazing;
            float fresnel = g2 * g2 * grazing;
            float axis = dot(outward, vec2(-0.53, -0.848));
            float key = max(axis, 0.0);
            float fill = max(-axis, 0.0);
            float line_mask = 1.0 - smoothstep(0.10, 0.53 + 0.39 * pixel, abs(d + 0.40));
            float bounce = 1.0 - smoothstep(0.04 * bevel, 0.15 * bevel + aa, abs(d + 0.31 * bevel));
            float corner = min(1.0, abs(unit.x * unit.y));
            float glint = (0.050 + 0.28 * key * key + 0.17 * fill * fill + 0.10 * polish + 0.095 * spot
                       + 0.11 * corner * corner * axis * axis)
                       * (0.78 * line_mask + 0.22 * fresnel);
            float b2 = bounce * bounce;
            float inner = bounce * (0.68 + 0.32 * b2 * b2) * (0.010 + 0.023 * polish + 0.018 * spot
                       + (0.033 + 0.060 * min(1.0, unit.x * unit.x)) * fill * fill);
            float fringe = smoothstep(-0.86, 0.86, dot(outward, vec2(0.85, -0.527)) + 0.4 - 0.62 * slope);
            light += glint * mix(vec3(0.83, 0.97, 1.0), vec3(1.0, 0.91, 0.98), fringe);
            light += inner * mix(vec3(1.0, 0.78, 0.87), vec3(0.58, 0.88, 1.0), fringe);
            transmission *= (1.0 - glint - inner) * (1.0 - 0.15 * slope * slope);
        }

        // Taper the refracted coordinates before crossing the silhouette. The
        // caller evaluates its actual scene once at the resulting coordinates.
        float bend = smoothstep(-0.25 * aa, max(1.1, 1.9 * aa), -d);
        vec2 delta = offset * (bend * visibility) * vec2(1.0, -1.0) / view;
        result.st = clamp(result.st + delta, vec2(0.0), vec2(1.0));
        float keep = mix(1.0, transmission, cover);
        result.tint = result.tint * keep + light * cover;
        result.keep *= keep;
    }
    return result;
}
