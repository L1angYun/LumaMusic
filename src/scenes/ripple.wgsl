// The water is a plane viewed at a grazing angle. Accumulate slopes
// before evaluating any light: crossing rings share one reflecting surface.
fn rippleDrop(delta: vec2f, footprint: vec2f, shape: vec4f, strength: f32) -> vec3f {
    let r2: f32 = dot(delta, delta) + 0.00004;
    if (r2 >= sq(shape.w)) { return vec3f(0.0); }
    let r: f32 = sqrt(r2);
    let dir: vec2f = delta / r;
    let travel: f32 = scene.frame.z * shape.y;
    let angle: f32 = r * (shape.x - 11.0 * r) - travel + shape.z;
    let pulse: f32 = 0.5 + 0.5 * cos(12.0 * r - 0.184 * travel + 1.7 * shape.z);
    // Suppress unresolved wave trains without taking derivatives in a branch.
    let detail: f32 = 1.0 - smoothstep(1.0, 2.8, shape.x * dot(abs(dir), footprint));
    let weight: f32 = strength * detail * (1.0 - smoothstep(0.08, shape.w, r))
                     * (0.38 + 0.62 * sq(pulse));
    let crest: f32 = cos(angle);
    return weight * vec3f(dir * sin(angle) * (1.0 + 0.34 * crest), crest);
}

// A touch launches one compact wave packet on the same lake plane. Its clock
// is independent of playback. Differentiate the envelope as well as the wave
// so the slope and height both meet still water smoothly at either edge.
fn rippleTap(delta: vec2f, footprint: vec2f, age: f32, strength: f32) -> vec3f {
    let radius: f32 = 0.018 + 0.255 * age;
    let span: f32 = 0.060 + 0.068 * age;
    let r2: f32 = dot(delta, delta) + 0.000009;
    if (r2 > sq(radius + span) || r2 < sq(max(0.0, radius - span))) {
        return vec3f(0.0);
    }
    let r: f32 = sqrt(r2);
    let dir: vec2f = delta / r;
    let offset: f32 = r - radius;
    let u: f32 = offset / span;
    let envelope: f32 = max(0.0, 1.0 - sq(u));
    let phase: f32 = 74.0 * offset - 2.2 * age;
    let crest: f32 = cos(phase);
    let slope: f32 = envelope * sin(phase) + 4.0 * u * crest / (74.0 * span);
    let detail: f32 = 1.0 - smoothstep(1.0, 2.8, 74.0 * dot(abs(dir), footprint));
    let weight: f32 = 1.48 * strength * detail * envelope / sqrt(1.0 + 1.35 * age);
    return weight * vec3f(dir * slope, envelope * crest);
}

// Each lamp and its reflection use the same drifting position. The broad
// scattered bloom stays close to the lamp while its core breaks into glints.
fn rippleLamp(ray: vec4f, sheen: vec3f, lamp: vec3f, tint: vec3f) -> vec3f {
    let cx: f32 = lamp.x + 0.008 * sin(0.17 * scene.frame.z + 13.0 * lamp.x);
    let cy: f32 = lamp.y + 0.006 * cos(0.31 * scene.frame.z + 16.0 * cx);
    let radius: f32 = lamp.z;
    let dx: f32 = ray.x - cx;
    if (ray.y < 0.0) {
        let dy: f32 = ray.y + cy;
        let dist: f32 = length(vec2f(dx, 0.89 * dy));
        let bulb: f32 = 1.0 - smoothstep(0.48 * radius, 1.18 * radius, dist);
        let bloom: f32 = 0.50 * halo(dist, 1.7 * radius) + 0.19 * halo(dist, 5.0 * radius)
                        + 0.045 * halo(dist, 15.0 * radius)
                        + 0.16 * halo(dx, 0.030) * halo(dy, 0.002);
        return tint * (2.1 * bulb + bloom) + vec3f(1.0, 0.88, 0.63) * (0.69 * bulb);
    }
    let column: f32 = halo(ray.z - cx, 0.021 + 2.3 * radius);
    let spot: f32 = halo(ray.z - cx, 0.009 + 0.4 * radius);
    let glow: f32 = halo(dx, 9.0 * radius + 0.03);
    let lobe: f32 = halo(ray.w - cy, 0.047 + 1.5 * radius);
    return tint * ((0.67 * column + 2.20 * spot) * sq(lobe)
                 + 0.31 * column * sheen.x + glow * (sheen.y + 0.63 * sheen.z));
}

// A pair of sparse, jittered rows gives the far bank scale. Fall off inside
// each cell so the jitter never cuts a light in half.
fn rippleShore(q: vec2f, sway: vec2f, scale: f32, offset: f32) -> vec3f {
    let cell: f32 = q.x * scale + offset;
    let id: f32 = floor(cell);
    let dx: f32 = (fract(cell) - 0.5 - 0.47 * (hash1(id + 1.9) - 0.5)) / scale;
    let size: f32 = (0.051 + 0.084 * hash1(id + 18.6)) / scale;
    let tint: vec3f = mix(vec3f(1.0, 0.46, 0.17), vec3f(0.18, 0.85, 1.0),
                          smoothstep(0.35, 0.75, hash1(id + 72.0)))
                     * (0.11 + 0.89 * sq(hash1(id + 23.4)));
    if (q.y < 0.0) {
        let altitude: f32 = 0.009 + 0.037 * sq(hash1(id + 7.3)) + 0.012 * hash1(id + 53.0);
        let r: f32 = length(vec2f(dx, q.y + altitude));
        let bulb: f32 = 1.0 - smoothstep(0.75 * size, 1.33 * size, r);
        return tint * (0.43 * halo(r, 2.4 * size) + 0.91 * bulb)
             * (1.0 - smoothstep(0.15, 0.263, r * scale));
    }
    return tint * (1.0 - smoothstep(0.15, 0.263, abs(dx) * scale))
         * halo(dx + 0.009 * sway.x, 1.15 * size) * sq(halo(q.y, 0.058))
         * (0.35 + 0.19 * sway.y);
}

fn rippleMotes(q: vec2f, scale: f32, offset: f32) -> vec3f {
    let cell: f32 = q.x * scale + offset;
    let id: f32 = floor(cell);
    let k: f32 = hash1(id + 9.13);
    let dx: f32 = (fract(cell) - 0.5 + 0.37 * (k - 0.5)
                 + 0.045 * sin(0.21 * scene.frame.z + 9.0 * k)) / scale;
    let dy: f32 = q.y - 0.04 * (hash1(id + 1.87) - 0.5) - 0.077 * (hash1(id + 30.7) - 0.5)
                + 0.006 * sin(0.27 * scene.frame.z + 12.0 * k);
    let size: f32 = 0.00155 + 0.0035 * hash1(4.78 * id + 2.0);
    let r: f32 = length(vec2f(dx, dy));
    let bulb: f32 = 1.0 - smoothstep(0.55 * size, 1.4 * size, r);
    let tint: vec3f = mix(vec3f(0.35, 0.8, 1.0), vec3f(1.0, 0.58, 0.16), smoothstep(0.38, 0.73, k));
    return tint * smoothstep(0.1, 0.94, hash1(id + 27.9))
         * (0.42 * bulb + 0.10 * halo(r, 0.008) + 0.028 * halo(r, 0.018))
         * (1.0 - smoothstep(0.20, 0.31, r * scale));
}

fn ripple(p: vec2f, st: vec2f) -> vec3f {
    let x: f32 = p.x;
    let d: f32 = 0.735 - st.y;
    let now: f32 = scene.frame.z;
    var ray: vec4f = vec4f(x, d, 0.0, 0.0);
    var sheen: vec3f = vec3f(0.0);
    var sway: vec2f = vec2f(0.0);
    var c: vec3f = vec3f(0.0);
    if (d < 0.0) {
        let bank: f32 = 0.006 + 0.036 * noise1(7.0 * x + 3.0) + 0.031 * noise1(19.0 * x + 1.0)
                      + 0.012 * noise1(63.0 * x + 1.0);
        let sky: vec3f = vec3f(0.014, 0.028, 0.066) + vec3f(0.028, 0.14, 0.195) * halo(d, 0.132);
        c = mix(sky, vec3f(0.009, 0.025, 0.05), 0.71 * (1.0 - smoothstep(bank - 0.009, bank + 0.009, -d)));
        c += vec3f(0.036, 0.072, 0.091) * halo(d, 0.023);
        c += rippleMotes(vec2f(x, st.y - 0.829), 10.0, 15.2);
        c += rippleMotes(vec2f(x, st.y - 0.881), 14.0, 32.4);
    } else {
        // Project onto the lake. Circles in this plane become progressively
        // narrower ellipses near the horizon, with no screen-space stretching.
        let k: f32 = 0.45 / (d + 0.085);
        let q: vec2f = vec2f(x * k, 1.38 * (k - 1.0));
        let pixel: f32 = 1.0 / max(1.0, min(scene.frame.x, scene.frame.y));
        let footprint: vec2f = pixel * k * vec2f(1.0 + abs(x) * k / 0.45, 1.38 * k / 0.45);

        // Independent spectral envelopes affect local slope, never exposure.
        var rings: vec3f = rippleDrop(q - vec2f(-0.24, 0.22), footprint, vec4f(69.0, 4.4, 2.0, 0.83),
                                     1.18 + 0.20 * scene.levels.x + 0.12 * spectrum(0.08));
        rings += rippleDrop(q - vec2f(0.37, 0.87), footprint, vec4f(81.0, 5.2, 1.4, 0.87),
                            1.00 + 0.11 * scene.levels.y + 0.14 * spectrum(0.48));
        rings += rippleDrop(q - vec2f(0.30, -0.14), footprint, vec4f(56.0, 3.7, 3.8, 0.70),
                            0.85 + 0.10 * scene.levels.w + 0.17 * spectrum(0.21));
        rings += rippleDrop(q - vec2f(-0.88, 1.26), footprint, vec4f(95.0, 6.3, 0.5, 0.78),
                            0.93 + 0.11 * scene.levels.z + 0.20 * spectrum(0.89));
        rings += rippleDrop(q - vec2f(-0.67, -0.18), footprint, vec4f(64.0, 4.2, 3.1, 0.78),
                            0.70 + 0.30 * spectrum(0.66));

        for (var i = 0u; i < 3u; i++) {
            let tap: vec4f = scene.drops[i];
            if (tap.w > 0.0) {
                rings += rippleTap(q - tap.xy, footprint, tap.z, tap.w);
            }
        }

        // Short capillary waves break up reflections, fading below a pixel.
        let curl: f32 = sin(dot(q, vec2f(17.0, -8.0)) + 0.31 * now)
                      + 0.6 * cos(dot(q, vec2f(29.0, 14.0)) - 0.4 * now);
        let fy: f32 = footprint.y;
        let chop: f32 = (1.0 - smoothstep(0.95, 3.0, 246.0 * fy))
                      * sin(dot(q, vec2f(99.0, 232.0)) - 4.5 * now + 1.2 * curl);
        let micro: f32 = (1.0 - smoothstep(0.8, 3.0, 118.0 * fy))
                       * sin(dot(q, vec2f(23.0, 113.0)) - 2.2 * now + 2.57 * curl);
        let fine: f32 = (1.0 - smoothstep(0.8, 3.0, 179.0 * fy))
                      * sin(dot(q, vec2f(-50.0, 175.0)) + 3.2 * now
                          + 1.7 * cos(dot(q, vec2f(26.0, 5.0)) + 0.7 * now));
        let fade: f32 = smoothstep(0.74, 2.75, 42.0 * fy);
        let sx: f32 = rings.x + 0.05 * micro - 0.04 * fine + 0.024 * chop
                    + (1.0 - 0.62 * fade) * 0.04 * sin(dot(q, vec2f(29.0, 32.0)) - 0.7 * now + curl);
        let sy: f32 = rings.y + 0.105 * micro + 0.073 * fine + 0.039 * chop
                    + (1.0 - 0.65 * fade) * 0.072 * sin(dot(q, vec2f(18.0, -38.0)) + 0.64 * now + 1.67 * curl)
                    + 0.020 * sin(33.0 * x + 87.0 * d + 3.0 * sin(19.0 * x + 0.31 * now) + 0.93 * now);
        let normal: vec3f = normalize(vec3f(-0.165 * sx, 1.0, -0.142 * sy));
        let reflected: vec3f = reflect(vec3f(x, -d - 0.034, 1.32), normal);
        let env: vec2f = reflected.xy * (1.32 / max(0.4, reflected.z));
        ray = vec4f(x, d, env);
        sway = vec2f(sy, curl);

        let crest: f32 = smoothstep(0.15, 0.96, -sy + 0.19 * rings.z);
        let glint: f32 = 0.69 * halo(env.y - 0.05, 0.052) + 0.19 * halo(env.y, 0.17)
                       + 0.14 * halo(d, 0.45);
        let arc: f32 = halo(env.y - 0.035, 0.027 + 0.008 * sat(60.0 * fy))
                     * (smoothstep(0.1, 0.61, -sy) + 0.25) * (0.75 + 0.16 * chop);
        sheen = vec3f(glint, 0.14 * halo(d, 0.35) + 0.49 * crest, arc);
        let spark: f32 = halo(env.y - 0.037, 0.017 + 0.018 * sat(60.0 * fy))
                       * sq(smoothstep(0.35, 0.81, abs(micro - fine))) * smoothstep(0.135, 0.54, -sy)
                       * (0.64 + 0.29 * curl);
        c = vec3f(0.006, 0.018, 0.042) + vec3f(0.017, 0.107, 0.158) * halo(env.y, 0.24)
          + vec3f(0.015, 0.07, 0.10) * halo(d, 0.27);
        c += vec3f(0.12, 0.58, 0.72) * (0.50 * crest + 0.115 * sq(rings.z));
        c += vec3f(0.36, 0.86, 1.0) * (0.38 * arc + 0.28 * halo(sy + 0.74, 0.083) * sq(crest));
        c += vec3f(0.75, 0.945, 1.0) * spark * (1.4 + 0.52 * scene.levels.z);
    }
    let cyan: vec3f = mix(vec3f(0.14, 0.75, 0.89), hue(scene.palette[0].rgb), 0.065);
    let amber: vec3f = mix(vec3f(1.0, 0.37, 0.105), hue(scene.palette[2].rgb), 0.055);
    let rose: vec3f = vec3f(1.0, 0.24, 0.29);
    c += 1.13 * rippleLamp(ray, sheen, vec3f(-0.490, 0.062, 0.0110), cyan);
    c += 0.85 * rippleLamp(ray, sheen, vec3f(-0.435, 0.031, 0.0065), amber);
    c += 1.50 * rippleLamp(ray, sheen, vec3f(-0.180, 0.128, 0.0180), amber);
    c += 0.62 * rippleLamp(ray, sheen, vec3f(-0.115, 0.079, 0.0060), rose);
    c += 0.82 * rippleLamp(ray, sheen, vec3f( 0.113, 0.039, 0.0080), rose);
    c += 1.20 * rippleLamp(ray, sheen, vec3f( 0.387, 0.096, 0.0130), cyan);
    c += 1.15 * rippleLamp(ray, sheen, vec3f( 0.515, 0.038, 0.0090), amber);
    if (d < 0.23) {
        c += rippleShore(ray.xy, sway, 24.0, 19.4) + 0.81 * rippleShore(ray.xy, sway, 43.0, 8.3);
    }
    c *= 0.39 + 0.61 * smoothstep(0.09, 0.26, st.y);
    return vec3f(1.0) - exp(-1.28 * c);
}
