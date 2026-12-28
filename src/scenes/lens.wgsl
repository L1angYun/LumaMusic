// All distances are in UI points. Convert the orientation only at the UV boundary.
struct LensSample {
    st: vec2f,
    tint: vec3f,
    keep: f32,
}

fn lens_distance(box_delta: vec2f, radius: f32) -> f32 {
    let q = box_delta + vec2f(radius);
    return length(max(q, vec2f(0.0))) + min(max(q.x, q.y), 0.0) - radius;
}

fn lens_at(st: vec2f) -> LensSample {
    var result = LensSample(st, vec3f(0.0), 1.0);
    let count = min(6u, u32(scene.options.w));
    if count == 0u { return result; }

    let view = max(scene.glass.xy, vec2f(1.0));
    let pos = vec2f(st.x, 1.0 - st.y) * view;
    let footprint = view / max(scene.frame.xy, vec2f(1.0));
    let pixel = clamp(max(footprint.x, footprint.y), 0.25, 2.0);
    let aa = 0.68 * pixel;
    let pointer_delta = (scene.glass.zw - pos) / 116.0;
    let focus = max(0.0, 1.0 - dot(pointer_delta, pointer_delta));
    let spot = focus * focus;

    for (var i = 0u; i < count; i++) {
        let rect = scene.lenses[2u * i];
        let local = pos - rect.xy;
        let bounds = abs(local) - rect.zw;
        let minor = min(rect.z, rect.w);
        if max(bounds.x, bounds.y) > 18.0 || minor < 0.5 { continue; }

        let material = scene.lenses[2u * i + 1u];
        let radius = clamp(material.x, 0.0, minor);
        let d = lens_distance(bounds, radius);
        if d >= 18.0 { continue; }
        let visibility = 1.0 - material.z;
        let coverage = 1.0 - smoothstep(-aa, aa, d);
        let cover = coverage * visibility;

        // A short contact shadow and a softer penumbra, cast down and right.
        if d > -aa {
            let shadow_box = abs(local - vec2f(0.65, 3.1)) - rect.zw;
            let sd = lens_distance(shadow_box, radius);
            let shadow = 0.14 * (1.0 - smoothstep(-5.0, 14.0, sd))
                       + 0.08 * (1.0 - smoothstep(-1.0, 3.5, d));
            let fade = 1.0 - (1.0 - coverage) * shadow * visibility;
            result.keep *= fade;
            result.tint *= fade;
            if d >= aa { continue; }
        }

        // Gently magnify the face. The slanted softbox is fixed to the panel,
        // so a stationary pointer and scene introduce no additional animation.
        let unit = local / rect.zw;
        let stripe = dot(unit, vec2f(0.81, -0.59)) + 0.15;
        let polish = 1.0 - smoothstep(0.035, 0.31, abs(stripe));
        let sky = clamp(0.5 - 0.36 * unit.y - 0.14 * unit.x, 0.0, 1.0);
        let coat = 0.013 + 0.032 * sky * sky + 0.018 * polish + 0.015 * spot;
        var light = vec3f(0.83, 0.91, 1.0) * coat;
        var transmission = (1.0 - clamp(material.y, 0.0, 0.6)) * (1.0 - coat);
        var offset = -local * min(0.023, 4.0 / max(rect.z, rect.w));

        // A wide, low control shelf catches reflected sky light and samples
        // a little higher into the scene. Keep the text plane unwarped.
        if rect.z > 4.0 * rect.w {
            let facing = 1.0 - smoothstep(-1.05, 0.7, unit.y);
            let horizon = 1.0 - smoothstep(0.0, 0.82, abs(unit.x + 0.25));
            let pearl = mix(vec3f(0.60, 0.81, 1.0), vec3f(0.94, 0.75, 1.0), horizon);
            light += pearl * (0.024 + 0.034 * facing + 0.024 * polish + 0.023 * spot);
            offset.y -= (0.17 + 0.28 * facing) * minor * smoothstep(0.0, 14.0, -d);
        }

        let bevel = min(0.66 * minor, clamp(radius * 0.52 + 1.8, 4.3, 15.0));
        if d > -bevel {
            // The gradient of the rounded rectangle gives the azimuth of a
            // circular cross-section. Widen the normal only inside sharp corners.
            let arm = max(bounds + vec2f(max(radius, 0.5 - d)), vec2f(0.0));
            let outward = sign(local) * arm * inverseSqrt(max(dot(arm, arm), 0.00001));
            let slope = clamp(1.0 + d / bevel, 0.0, 1.0);
            let nz = sqrt(max(0.0, 1.0 - slope * slope));
            let normal = vec3f(outward * slope, nz);
            let ray = refract(vec3f(0.0, 0.0, -1.0), normal, 0.72);
            let travel = (1.45 * bevel + 2.0) / max(0.4, -ray.z);
            offset += ray.xy * travel;

            // Fresnel reflection is concentrated on the grazing face. A second,
            // complementary glint comes back from the opposite side of the lip.
            let grazing = 1.0 - nz;
            let g2 = grazing * grazing;
            let fresnel = g2 * g2 * grazing;
            let axis = dot(outward, vec2f(-0.53, -0.848));
            let key = max(axis, 0.0);
            let fill = max(-axis, 0.0);
            let line_mask = 1.0 - smoothstep(0.10, 0.53 + 0.39 * pixel, abs(d + 0.40));
            let bounce = 1.0 - smoothstep(0.04 * bevel, 0.15 * bevel + aa, abs(d + 0.31 * bevel));
            let corner = min(1.0, abs(unit.x * unit.y));
            let glint = (0.050 + 0.28 * key * key + 0.17 * fill * fill + 0.10 * polish + 0.095 * spot
                       + 0.11 * corner * corner * axis * axis)
                       * (0.78 * line_mask + 0.22 * fresnel);
            let b2 = bounce * bounce;
            let inner = bounce * (0.68 + 0.32 * b2 * b2) * (0.010 + 0.023 * polish + 0.018 * spot
                       + (0.033 + 0.060 * min(1.0, unit.x * unit.x)) * fill * fill);
            let fringe = smoothstep(-0.86, 0.86, dot(outward, vec2f(0.85, -0.527)) + 0.4 - 0.62 * slope);
            light += glint * mix(vec3f(0.83, 0.97, 1.0), vec3f(1.0, 0.91, 0.98), fringe);
            light += inner * mix(vec3f(1.0, 0.78, 0.87), vec3f(0.58, 0.88, 1.0), fringe);
            transmission *= (1.0 - glint - inner) * (1.0 - 0.15 * slope * slope);
        }

        // Taper the refracted coordinates before crossing the silhouette. The
        // caller evaluates its actual scene once at the resulting coordinates.
        let bend = smoothstep(-0.25 * aa, max(1.1, 1.9 * aa), -d);
        let delta = offset * (bend * visibility) * vec2f(1.0, -1.0) / view;
        result.st = clamp(result.st + delta, vec2f(0.0), vec2f(1.0));
        let keep = mix(1.0, transmission, cover);
        result.tint = result.tint * keep + light * cover;
        result.keep *= keep;
    }
    return result;
}
