// The water is a plane viewed at a grazing angle. Accumulate slopes
// before evaluating any light: crossing rings share one reflecting surface.
vec3 rippleDrop(vec2 delta, vec2 footprint, vec4 shape, float strength) {
    float r2 = dot(delta, delta) + 0.00004;
    if (r2 >= sq(shape.w)) { return vec3(0.0); }
    float r = sqrt(r2);
    vec2 dir = delta / r;
    float travel = frame.z * shape.y;
    float angle = r * (shape.x - 11.0 * r) - travel + shape.z;
    float pulse = 0.5 + 0.5 * cos(12.0 * r - 0.184 * travel + 1.7 * shape.z);
    // Suppress unresolved wave trains without taking derivatives in a branch.
    float detail = 1.0 - smoothstep(1.0, 2.8, shape.x * dot(abs(dir), footprint));
    float weight = strength * detail * (1.0 - smoothstep(0.08, shape.w, r))
                     * (0.38 + 0.62 * sq(pulse));
    float crest = cos(angle);
    return weight * vec3(dir * sin(angle) * (1.0 + 0.34 * crest), crest);
}

// A touch launches one compact wave packet on the same lake plane. Its clock
// is independent of playback. Differentiate the envelope as well as the wave
// so the slope and height both meet still water smoothly at either edge.
vec3 rippleTap(vec2 delta, vec2 footprint, float age, float strength) {
    float radius = 0.018 + 0.255 * age;
    float span = 0.060 + 0.068 * age;
    float r2 = dot(delta, delta) + 0.000009;
    if (r2 > sq(radius + span) || r2 < sq(max(0.0, radius - span))) {
        return vec3(0.0);
    }
    float r = sqrt(r2);
    vec2 dir = delta / r;
    float offset = r - radius;
    float u = offset / span;
    float envelope = max(0.0, 1.0 - sq(u));
    float phase = 74.0 * offset - 2.2 * age;
    float crest = cos(phase);
    float slope = envelope * sin(phase) + 4.0 * u * crest / (74.0 * span);
    float detail = 1.0 - smoothstep(1.0, 2.8, 74.0 * dot(abs(dir), footprint));
    float weight = 1.48 * strength * detail * envelope / sqrt(1.0 + 1.35 * age);
    return weight * vec3(dir * slope, envelope * crest);
}

// Each lamp and its reflection use the same drifting position. The broad
// scattered bloom stays close to the lamp while its core breaks into glints.
vec3 rippleLamp(vec4 ray, vec3 sheen, vec3 lamp, vec3 tint) {
    float cx = lamp.x + 0.008 * sin(0.17 * frame.z + 13.0 * lamp.x);
    float cy = lamp.y + 0.006 * cos(0.31 * frame.z + 16.0 * cx);
    float radius = lamp.z;
    float dx = ray.x - cx;
    if (ray.y < 0.0) {
        float dy = ray.y + cy;
        float dist = length(vec2(dx, 0.89 * dy));
        float bulb = 1.0 - smoothstep(0.48 * radius, 1.18 * radius, dist);
        float bloom = 0.50 * halo(dist, 1.7 * radius) + 0.19 * halo(dist, 5.0 * radius)
                        + 0.045 * halo(dist, 15.0 * radius)
                        + 0.16 * halo(dx, 0.030) * halo(dy, 0.002);
        return tint * (2.1 * bulb + bloom) + vec3(1.0, 0.88, 0.63) * (0.69 * bulb);
    }
    float column = halo(ray.z - cx, 0.021 + 2.3 * radius);
    float spot = halo(ray.z - cx, 0.009 + 0.4 * radius);
    float glow = halo(dx, 9.0 * radius + 0.03);
    float lobe = halo(ray.w - cy, 0.047 + 1.5 * radius);
    return tint * ((0.67 * column + 2.20 * spot) * sq(lobe)
                 + 0.31 * column * sheen.x + glow * (sheen.y + 0.63 * sheen.z));
}

// A pair of sparse, jittered rows gives the far bank scale. Fall off inside
// each cell so the jitter never cuts a light in half.
vec3 rippleShore(vec2 q, vec2 sway, float scale, float offset) {
    float cell = q.x * scale + offset;
    float id = floor(cell);
    float dx = (fract(cell) - 0.5 - 0.47 * (hash(id + 1.9) - 0.5)) / scale;
    float size = (0.051 + 0.084 * hash(id + 18.6)) / scale;
    vec3 tint = mix(vec3(1.0, 0.46, 0.17), vec3(0.18, 0.85, 1.0),
                          smoothstep(0.35, 0.75, hash(id + 72.0)))
                     * (0.11 + 0.89 * sq(hash(id + 23.4)));
    if (q.y < 0.0) {
        float altitude = 0.009 + 0.037 * sq(hash(id + 7.3)) + 0.012 * hash(id + 53.0);
        float r = length(vec2(dx, q.y + altitude));
        float bulb = 1.0 - smoothstep(0.75 * size, 1.33 * size, r);
        return tint * (0.43 * halo(r, 2.4 * size) + 0.91 * bulb)
             * (1.0 - smoothstep(0.15, 0.263, r * scale));
    }
    return tint * (1.0 - smoothstep(0.15, 0.263, abs(dx) * scale))
         * halo(dx + 0.009 * sway.x, 1.15 * size) * sq(halo(q.y, 0.058))
         * (0.35 + 0.19 * sway.y);
}

vec3 rippleMotes(vec2 q, float scale, float offset) {
    float cell = q.x * scale + offset;
    float id = floor(cell);
    float k = hash(id + 9.13);
    float dx = (fract(cell) - 0.5 + 0.37 * (k - 0.5)
                 + 0.045 * sin(0.21 * frame.z + 9.0 * k)) / scale;
    float dy = q.y - 0.04 * (hash(id + 1.87) - 0.5) - 0.077 * (hash(id + 30.7) - 0.5)
                + 0.006 * sin(0.27 * frame.z + 12.0 * k);
    float size = 0.00155 + 0.0035 * hash(4.78 * id + 2.0);
    float r = length(vec2(dx, dy));
    float bulb = 1.0 - smoothstep(0.55 * size, 1.4 * size, r);
    vec3 tint = mix(vec3(0.35, 0.8, 1.0), vec3(1.0, 0.58, 0.16), smoothstep(0.38, 0.73, k));
    return tint * smoothstep(0.1, 0.94, hash(id + 27.9))
         * (0.42 * bulb + 0.10 * halo(r, 0.008) + 0.028 * halo(r, 0.018))
         * (1.0 - smoothstep(0.20, 0.31, r * scale));
}

vec3 ripple(vec2 p, vec2 st) {
    float x = p.x;
    float d = 0.735 - st.y;
    float now = frame.z;
    vec4 ray = vec4(x, d, 0.0, 0.0);
    vec3 sheen = vec3(0.0);
    vec2 sway = vec2(0.0);
    vec3 c = vec3(0.0);
    if (d < 0.0) {
        float bank = 0.006 + 0.036 * noise(7.0 * x + 3.0) + 0.031 * noise(19.0 * x + 1.0)
                      + 0.012 * noise(63.0 * x + 1.0);
        vec3 sky = vec3(0.014, 0.028, 0.066) + vec3(0.028, 0.14, 0.195) * halo(d, 0.132);
        c = mix(sky, vec3(0.009, 0.025, 0.05), 0.71 * (1.0 - smoothstep(bank - 0.009, bank + 0.009, -d)));
        c += vec3(0.036, 0.072, 0.091) * halo(d, 0.023);
        c += rippleMotes(vec2(x, st.y - 0.829), 10.0, 15.2);
        c += rippleMotes(vec2(x, st.y - 0.881), 14.0, 32.4);
    } else {
        // Project onto the lake. Circles in this plane become progressively
        // narrower ellipses near the horizon, with no screen-space stretching.
        float k = 0.45 / (d + 0.085);
        vec2 q = vec2(x * k, 1.38 * (k - 1.0));
        float pixel = 1.0 / max(1.0, min(frame.x, frame.y));
        vec2 footprint = pixel * k * vec2(1.0 + abs(x) * k / 0.45, 1.38 * k / 0.45);

        // Independent spectral envelopes affect local slope, never exposure.
        vec3 rings = rippleDrop(q - vec2(-0.24, 0.22), footprint, vec4(69.0, 4.4, 2.0, 0.83),
                                     1.18 + 0.20 * levels.x + 0.12 * spectrum(0.08));
        rings += rippleDrop(q - vec2(0.37, 0.87), footprint, vec4(81.0, 5.2, 1.4, 0.87),
                            1.00 + 0.11 * levels.y + 0.14 * spectrum(0.48));
        rings += rippleDrop(q - vec2(0.30, -0.14), footprint, vec4(56.0, 3.7, 3.8, 0.70),
                            0.85 + 0.10 * levels.w + 0.17 * spectrum(0.21));
        rings += rippleDrop(q - vec2(-0.88, 1.26), footprint, vec4(95.0, 6.3, 0.5, 0.78),
                            0.93 + 0.11 * levels.z + 0.20 * spectrum(0.89));
        rings += rippleDrop(q - vec2(-0.67, -0.18), footprint, vec4(64.0, 4.2, 3.1, 0.78),
                            0.70 + 0.30 * spectrum(0.66));

        for (int i = 0; i < 3; i++) {
            vec4 tap = drops[i];
            if (tap.w > 0.0) {
                rings += rippleTap(q - tap.xy, footprint, tap.z, tap.w);
            }
        }

        // Short capillary waves break up reflections, fading below a pixel.
        float curl = sin(dot(q, vec2(17.0, -8.0)) + 0.31 * now)
                      + 0.6 * cos(dot(q, vec2(29.0, 14.0)) - 0.4 * now);
        float fy = footprint.y;
        float chop = (1.0 - smoothstep(0.95, 3.0, 246.0 * fy))
                      * sin(dot(q, vec2(99.0, 232.0)) - 4.5 * now + 1.2 * curl);
        float micro = (1.0 - smoothstep(0.8, 3.0, 118.0 * fy))
                       * sin(dot(q, vec2(23.0, 113.0)) - 2.2 * now + 2.57 * curl);
        float fine = (1.0 - smoothstep(0.8, 3.0, 179.0 * fy))
                      * sin(dot(q, vec2(-50.0, 175.0)) + 3.2 * now
                          + 1.7 * cos(dot(q, vec2(26.0, 5.0)) + 0.7 * now));
        float fade = smoothstep(0.74, 2.75, 42.0 * fy);
        float sx = rings.x + 0.05 * micro - 0.04 * fine + 0.024 * chop
                    + (1.0 - 0.62 * fade) * 0.04 * sin(dot(q, vec2(29.0, 32.0)) - 0.7 * now + curl);
        float sy = rings.y + 0.105 * micro + 0.073 * fine + 0.039 * chop
                    + (1.0 - 0.65 * fade) * 0.072 * sin(dot(q, vec2(18.0, -38.0)) + 0.64 * now + 1.67 * curl)
                    + 0.020 * sin(33.0 * x + 87.0 * d + 3.0 * sin(19.0 * x + 0.31 * now) + 0.93 * now);
        vec3 normal = normalize(vec3(-0.165 * sx, 1.0, -0.142 * sy));
        vec3 reflected = reflect(vec3(x, -d - 0.034, 1.32), normal);
        vec2 env = reflected.xy * (1.32 / max(0.4, reflected.z));
        ray = vec4(x, d, env);
        sway = vec2(sy, curl);

        float crest = smoothstep(0.15, 0.96, -sy + 0.19 * rings.z);
        float glint = 0.69 * halo(env.y - 0.05, 0.052) + 0.19 * halo(env.y, 0.17)
                       + 0.14 * halo(d, 0.45);
        float arc = halo(env.y - 0.035, 0.027 + 0.008 * sat(60.0 * fy))
                     * (smoothstep(0.1, 0.61, -sy) + 0.25) * (0.75 + 0.16 * chop);
        sheen = vec3(glint, 0.14 * halo(d, 0.35) + 0.49 * crest, arc);
        float spark = halo(env.y - 0.037, 0.017 + 0.018 * sat(60.0 * fy))
                       * sq(smoothstep(0.35, 0.81, abs(micro - fine))) * smoothstep(0.135, 0.54, -sy)
                       * (0.64 + 0.29 * curl);
        c = vec3(0.006, 0.018, 0.042) + vec3(0.017, 0.107, 0.158) * halo(env.y, 0.24)
          + vec3(0.015, 0.07, 0.10) * halo(d, 0.27);
        c += vec3(0.12, 0.58, 0.72) * (0.50 * crest + 0.115 * sq(rings.z));
        c += vec3(0.36, 0.86, 1.0) * (0.38 * arc + 0.28 * halo(sy + 0.74, 0.083) * sq(crest));
        c += vec3(0.75, 0.945, 1.0) * spark * (1.4 + 0.52 * levels.z);
    }
    vec3 cyan = mix(vec3(0.14, 0.75, 0.89), hue(palette[0]), 0.065);
    vec3 amber = mix(vec3(1.0, 0.37, 0.105), hue(palette[2]), 0.055);
    vec3 rose = vec3(1.0, 0.24, 0.29);
    c += 1.13 * rippleLamp(ray, sheen, vec3(-0.490, 0.062, 0.0110), cyan);
    c += 0.85 * rippleLamp(ray, sheen, vec3(-0.435, 0.031, 0.0065), amber);
    c += 1.50 * rippleLamp(ray, sheen, vec3(-0.180, 0.128, 0.0180), amber);
    c += 0.62 * rippleLamp(ray, sheen, vec3(-0.115, 0.079, 0.0060), rose);
    c += 0.82 * rippleLamp(ray, sheen, vec3( 0.113, 0.039, 0.0080), rose);
    c += 1.20 * rippleLamp(ray, sheen, vec3( 0.387, 0.096, 0.0130), cyan);
    c += 1.15 * rippleLamp(ray, sheen, vec3( 0.515, 0.038, 0.0090), amber);
    if (d < 0.23) {
        c += rippleShore(ray.xy, sway, 24.0, 19.4) + 0.81 * rippleShore(ray.xy, sway, 43.0, 8.3);
    }
    c *= 0.39 + 0.61 * smoothstep(0.09, 0.26, st.y);
    return vec3(1.0) - exp(-1.28 * c);
}
