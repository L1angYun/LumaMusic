// An ellipsoid stores squared depth in z and minus half its gradient in xy.
// This makes normals available analytically even between merging droplets.
fn prismDrop(offset: vec2f, axis: vec2f, radius: f32) -> vec3f {
    let slope = offset - axis * dot(offset, axis);
    return vec3f(slope, sq(radius) - dot(offset, slope));
}

fn prismJoin(a: vec3f, b: vec3f, softness: f32) -> vec3f {
    let h = sat(0.5 + 0.5 * (a.z - b.z) / softness);
    let w = h * h * (3.0 - 2.0 * h);
    // Integral of the cubic blend weight, continuous through two derivatives.
    return mix(b, a, w) + vec3f(0.0, 0.0, 3.0 * softness * sq(h * (1.0 - h)));
}

fn prismBand(distances: vec3f, width: f32) -> vec3f {
    let d = distances / width;
    return vec3f(1.0) / (vec3f(1.0) + d * d);
}

// A bank of diagonal lights shared by the backdrop and its refracted image.
// Separate distances for RGB allow dispersion without sampling any textures.
fn prismLights(d: vec3f, along: f32, blur: f32) -> vec3f {
    let side = smoothstep(-0.35, 0.28, along);
    let fine = max(0.004, blur);
    let cold = vec3f(0.24, 0.68, 1.0) * (1.07 * (0.53 + 0.82 * side));
    let warm = vec3f(1.0, 0.47, 0.28) * (1.38 * (1.0 - 0.36 * side));
    return cold * prismBand(d - vec3f(0.062), 0.022)
         + warm * prismBand(d + vec3f(0.085), 0.018)
         + vec3f(0.60, 0.17, 0.93) * prismBand(d + vec3f(0.138), 0.027)
         + vec3f(0.047, 0.198, 0.695) * prismBand(d - vec3f(0.116), 0.072)
         + (0.004 / fine) * (vec3f(1.40, 1.78, 1.87) * prismBand(d - vec3f(0.038), fine)
                           + vec3f(1.07, 0.74, 0.61) * prismBand(d + vec3f(0.060), fine));
}

fn prism(p: vec2f, st: vec2f) -> vec3f {
    let drift = 0.29 * scene.frame.z;
    let pixel = 1.0 / min(scene.frame.x, scene.frame.y);
    let stage = 0.708 + 0.292 * smoothstep(1.0, 1.58, scene.frame.x / scene.frame.y);
    let low = sat(0.59 * scene.levels.x + 0.27 * spectrum(0.18) + 0.14 * scene.levels.w);
    let upper = sat(0.54 * scene.levels.y + 0.30 * spectrum(0.46) + 0.16 * scene.frame.w);
    let treble = sat(0.62 * scene.levels.z + 0.38 * spectrum(0.73));

    let phase = vec2f(9.7 * p.y + 0.84 * drift + 0.2,
                      11.1 * p.x / stage + 0.65 * drift + 0.6);
    let q = vec2f(p.x / stage, p.y - 0.016) + vec2f(0.017, 0.021) * sin(phase);
    let core = vec2f(-0.023 + 0.046 * sin(0.83 * drift), 0.002 + 0.050 * sin(0.79 * drift));
    let west = vec2f(-0.388 + 0.062 * cos(0.63 * drift + 0.3), -0.144 + 0.044 * sin(drift - 0.7));
    let east = vec2f(0.347 + 0.049 * sin(0.75 * drift), 0.115 + 0.045 * cos(0.73 * drift + 0.4));
    let bead = vec2f(-0.223 + 0.067 * sin(0.53 * drift + 0.24), 0.220 + 0.048 * sin(1.1 * drift));
    let first = prismDrop(q - core, vec2f(0.40, -0.37), 0.209 + 0.015 * low);
    let second = prismDrop(q - west, vec2f(0.47, 0.18), 0.159 + 0.015 * upper);
    let third = prismDrop(q - east, vec2f(0.55, 0.08), 0.168 + 0.016 * low);
    let fourth = prismDrop(q - bead, vec2f(-0.18, 0.26), 0.078 + 0.009 * treble);
    let shape = prismJoin(prismJoin(prismJoin(first, second, 0.046), third, 0.054), fourth, 0.025);

    // Apply the transpose of the warp Jacobian before normalizing the slope.
    let slope = (shape.xy + shape.yx * vec2f(0.2331, 0.1649) * cos(phase.yx)) / vec2f(stage, 1.0);
    let depth = sqrt(max(0.0, shape.z));
    let radius = sqrt(max(0.000001, dot(slope, slope) + sq(depth)));
    let n = vec3f(slope, depth) / radius;
    let distanceIn = 0.5 * shape.z / radius;
    let cover = smoothstep(-0.75 * pixel, 0.75 * pixel, distanceIn);
    let tilt = -0.482 + 0.144 * sin(0.37 * drift);
    let crossLight = vec2f(tilt, sqrt(1.0 - sq(tilt)));
    let alongLight = vec2f(crossLight.y, -crossLight.x);
    let stripe = dot(p, crossLight) - 0.041 * sin(0.8 * drift + 0.3) - 0.016 * upper;
    let span = dot(p, alongLight);
    let edgeColor = mix(vec3f(0.24, 0.68, 1.0), vec3f(1.0, 0.47, 0.28),
                         smoothstep(-0.65, 0.51, 0.71 * n.x - 0.90 * n.y));
    let sky = halo(p.x + 0.28, 0.58) * halo(p.y - 0.1, 0.47);
    let backdrop = vec3f(0.010, 0.014, 0.032) + vec3f(0.023, 0.060, 0.129) * sky
                  + 0.113 * prismLights(vec3f(stripe), span, pixel * 0.65) * halo(span, 0.78)
                  + 0.051 * edgeColor * halo(distanceIn, 0.05);
    var result = backdrop;
    if (cover > 0.0) {
        // Two Snell bends through a locally spherical lens (air/glass = 0.70).
        // Predict the displacement at the light plane with no ray marching.
        let transmitted = sqrt(0.51 + 0.49 * sq(n.z));
        let bend = transmitted - 0.70 * n.z;
        let turnCos = n.z * transmitted + 0.70 * (1.0 - sq(n.z));
        let travel = bend * ((0.22 + 0.55 * depth) * transmitted + 1.113 * turnCos);
        let incidence = dot(n.xy, crossLight);
        let side = span - travel * dot(n.xy, alongLight);
        let rim = sq(1.0 - n.z);
        let split = vec3f(-1.0, 0.0, 1.0);
        let lens = vec3f(stripe - incidence * travel) + split * ((0.011 + 0.028 * rim) * incidence);
        let blur = pixel * (0.78 + 0.08 / max(radius, 0.03));
        let inside = vec3f(0.010, 0.019, 0.049) + vec3f(0.006, 0.011, 0.016) * n.z
                    + prismLights(lens, side, blur) * (0.78 - 0.57 * rim);
        var glass = inside * (1.0 - 0.79 * halo(n.z - 0.24, 0.124));

        // Reflect a large softbox and two narrow strips into the front surface.
        let ray = reflect(vec3f(0.0, 0.0, -1.0), n);
        let across = dot(ray, vec3f(-0.51, 0.88, 0.135));
        let tangent = dot(ray.xy, vec2f(0.84, 0.54));
        let key = smoothstep(0.698, 0.78, across) * smoothstep(-0.10, 0.68, ray.z)
                  * smoothstep(-0.51, 0.25, tangent) * (1.0 - smoothstep(0.18, 0.68, tangent));
        let lip = halo(across - 0.712, 0.017) * smoothstep(-0.22, 0.2, ray.z)
                  * smoothstep(-0.77, -0.1, tangent);
        let fill = halo(dot(ray, vec3f(0.61, -0.77, -0.33)) - 0.86, 0.028)
                   * smoothstep(0.08, 0.72, ray.x) * smoothstep(-0.6, -0.02, -ray.y);
        let floorGlow = halo(dot(ray, vec3f(0.08, 0.94, -0.33)) + 0.61, 0.072)
                        * smoothstep(-0.52, 0.41, -ray.x) * smoothstep(0.19, 0.76, -ray.z);
        let glint = sq(halo(dot(ray, vec3f(0.87, 0.46, -0.58)) - 0.97, 0.021))
                    * (0.38 + 0.30 * treble) * smoothstep(-0.2, 0.2, ray.x);
        let crest = halo(dot(ray, vec3f(0.67, 0.72, 0.07)) - 0.87, 0.014)
                    * smoothstep(0.34, 0.87, ray.y) * smoothstep(0.03, 0.74, ray.z);
        glass += vec3f(0.80, 0.94, 1.0) * (3.36 * key + 0.45 * lip)
               + vec3f(1.0, 0.74, 0.60) * (1.85 * fill) + vec3f(0.45, 0.69, 1.0) * (1.1 * floorGlow)
               + vec3f(0.76, 0.80, 1.0) * glint + vec3f(0.63, 0.84, 1.0) * (1.27 * crest);

        // Grazing reflection and two dispersed caustics within the silhouette.
        let angle = 0.20 + 0.80 * sq(0.83 * n.y - 0.51 * n.x);
        let contour = halo(distanceIn - 0.0015, max(0.0011, 0.55 * pixel));
        glass += edgeColor * ((0.25 * rim + 1.85 * sq(rim)) * angle)
               + vec3f((0.57 + 1.14 * angle) * contour)
               + vec3f(0.93, 0.24, 0.77) * prismBand(lens + vec3f(0.255), 0.017)
               * (1.14 * smoothstep(-0.2, 0.2, n.y));
        glass += 1.35 * edgeColor * prismBand(vec3f(n.z - 0.26) + 0.022 * split, 0.037)
               * (0.28 + 0.72 * sq(angle));
        let arc = 0.77 * prismBand(vec3f(n.z - 0.42 - 0.096 * n.x) + 0.025 * split, 0.031)
                 + vec3f(0.53 * halo(n.z - 0.49 - 0.05 * n.x, 0.014));
        glass += vec3f(0.35, 0.65, 0.86) * smoothstep(0.2, 0.64, -n.y) * arc;
        result = mix(backdrop, glass, cover);
    }
    return (vec3f(1.0) - exp(-1.3 * result)) * smoothstep(0.05, 0.27, st.y) + vec3f(0.016);
}
