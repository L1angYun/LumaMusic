// One full-screen triangle, with one uniform binding for each viewport.
// All scenes operate in display RGB. Only an sRGB target needs decoding.
struct Params {
    frame: vec4f,       // width, height, seconds, energy
    levels: vec4f,      // bass, mid, treble, beat
    options: vec4f,     // opacity, sRGB target, live samples, number of glass panes
    palette: array<vec4f, 4>,
    glass: vec4f,  // logical width, height and local cursor position
    lenses: array<vec4f, 12>,
    drops: array<vec4f, 3>, // water plane xy, age, amplitude
    bands: array<vec4f, 16>,
    wave: array<vec4f, 64>,
}

@group(0) @binding(0) var<uniform> scene: Params;
override scene_mode: u32 = 0u;

struct VertexOut {
    @builtin(position) position: vec4f,
    @location(0) uv: vec2f,
}

@vertex
fn vs_main(@builtin(vertex_index) id: u32) -> VertexOut {
    // Keep the same bottom-left texture origin as the GL renderer.
    let uv = vec2f(select(0.0, 2.0, id == 1u), select(0.0, 2.0, id == 2u));
    return VertexOut(vec4f(uv * 2.0 - vec2f(1.0), 0.0, 1.0), uv);
}

const PI: f32 = 3.14159265;

fn sq(x: f32) -> f32 {
    return x * x;
}

fn sat(x: f32) -> f32 {
    return clamp(x, 0.0, 1.0);
}

fn hash1(value: f32) -> f32 {
    var x = fract(value * 0.1031);
    x *= x + 33.33;
    return fract(x * (x + x));
}

fn hash2(q: vec2f) -> f32 {
    var a = fract(q.xyx * vec3f(0.1031, 0.1030, 0.0973));
    a += vec3f(dot(a, a.yzx + vec3f(33.33)));
    return fract((a.x + a.y) * a.z);
}

fn noise1(x: f32) -> f32 {
    let i = floor(x);
    return mix(hash1(i), hash1(i + 1.0), smoothstep(0.0, 1.0, fract(x)));
}

fn halo(d: f32, width: f32) -> f32 {
    return 1.0 / (1.0 + sq(d / width));
}

fn edge(d: f32) -> f32 {
    let aa = max(0.0001, fwidth(d) * 0.62);
    return smoothstep(-aa, aa, d);
}

fn stroke(d: f32, width: f32) -> f32 {
    return sat(0.5 + (width - abs(d)) / max(0.0001, fwidth(d)));
}

// Interpolate adjacent packed samples before drawing the waveform or bands.
fn spectrum(x: f32) -> f32 {
    if scene.options.z == 0.0 { return 0.0; }
    let n = 63.0 * sat(x);
    let a = u32(n);
    let b = min(63u, a + 1u);
    return mix(scene.bands[a / 4u][a % 4u], scene.bands[b / 4u][b % 4u],
               smoothstep(0.0, 1.0, fract(n)));
}

fn signal_at(x: f32) -> f32 {
    if scene.options.z == 0.0 { return 0.0; }
    let n = 255.0 * sat(x);
    let a = u32(n);
    let b = min(255u, a + 1u);
    return mix(scene.wave[a / 4u][a % 4u], scene.wave[b / 4u][b % 4u],
               smoothstep(0.0, 1.0, fract(n)));
}

fn hue(color: vec3f) -> vec3f {
    let peak = max(color.r, max(color.g, color.b));
    return color / max(peak, 0.15);
}

fn flow(uv: vec2f) -> vec3f {
    var q = uv;
    let drift = 0.16 * scene.frame.z;
    q += vec2f(0.16, 0.19) * sin(4.2 * q.yx + vec2f(drift, -drift * 0.91));
    // Keep the exposure steady and let the beat move the color field.
    q += vec2f(0.08 + 0.009 * scene.frame.w, 0.13 + 0.014 * scene.levels.x)
       * cos(5.4 * q.yx + vec2f(0.63, 0.87) * drift + vec2f(0.0, 1.8));
    q += (0.032 + 0.004 * scene.levels.w) * sin(9.4 * q + 2.7 * q.yx - vec2f(drift));

    let a = 0.5 + 0.5 * sin(dot(q, vec2f(4.4, -3.8)) - drift * 0.83);
    let b = 0.5 + 0.5 * cos(dot(q, vec2f(3.5, 4.3)) + drift * 0.71);
    let shade = 0.5 + 0.5 * cos(dot(q, vec2f(5.1, 1.9)) - drift + 0.055 * scene.levels.y);
    let tint = mix(mix(scene.palette[0].rgb, scene.palette[1].rgb, a),
                   mix(scene.palette[2].rgb, scene.palette[3].rgb, a), b);
    var color = mix(tint, hue(tint), 0.39);
    let luma_weights = vec3f(0.21, 0.72, 0.07);
    color = max(vec3f(0.0), mix(vec3f(dot(color, luma_weights)), color, 1.14));
    color *= 0.43 + 0.42 * shade;
    color += vec3f(0.042, 0.048, 0.068) * (0.55 + 0.7 * shade);
    color *= 1.0 - 0.19 * smoothstep(0.32, 0.64, uv.x);
    let luma = dot(color, luma_weights);
    return color * (0.49 / sqrt(0.49 * 0.49 + luma * luma));
}

fn dust(p: vec2f, scale: f32, speed: f32) -> f32 {
    let t = scene.frame.z;
    let q = (p + t * speed * vec2f(0.013, 0.028)) * scale;
    let cell = floor(q);
    let seed = hash2(cell);
    let d = fract(q) - vec2f(0.14)
          - 0.72 * vec2f(hash2(cell + vec2f(7.2)), hash2(cell - vec2f(9.1)));
    let width = max(0.026, 0.73 * scale / min(scene.frame.x, scene.frame.y));
    let light = exp2(-dot(d, d) / sq(width)) + 0.14 * exp2(-dot(d, d) / sq(3.0 * width));
    return light * smoothstep(0.70, 1.0, seed)
         * (0.65 + 0.35 * sin(48.0 * seed + t * (0.55 + seed)));
}

// Fade individual threads to their mean as the ribbon folds below one pixel.
fn ribbon(y: f32, center: f32, span: f32, tint: vec3f) -> vec3f {
    let d = y - center;
    let extent = max(abs(span), 0.0015);
    let s = d / extent;
    let inside = edge(extent - abs(d));
    let phase = s * 68.0 + 1.7 * sin(3.0 * s);
    let detail = 1.0 - smoothstep(1.1, PI, fwidth(phase));
    let threads = mix(0.23, sq(sq(0.5 + 0.5 * cos(phase))), detail);
    let fold = sq(s) * inside;
    let rim = halo(abs(d) - extent, 0.003);
    let spec = stroke(abs(d) - extent, 0.0007);
    let weight = 0.52 + 0.48 * smoothstep(0.001, 0.04, extent);
    return weight * (tint * (0.19 * halo(d, 0.085) + 0.35 * rim
                          + 0.38 * fold + inside * (0.08 + 0.30 * threads))
                   + mix(tint, vec3f(1.0), 0.5) * spec * 0.49);
}

fn silk(p: vec2f, x: f32) -> vec3f {
    let wave_x = x * 11.0;
    let motion = scene.frame.z * 0.54;
    let s = signal_at(x);
    let eq = spectrum(x);
    let amplitude = 0.86 + 0.36 * scene.levels.x + 0.08 * scene.levels.w;
    let left = mix(vec3f(0.12, 0.85, 1.0), hue(scene.palette[1].rgb), 0.22);
    let right = mix(vec3f(1.0, 0.20, 0.65), hue(scene.palette[2].rgb), 0.20);
    let violet = vec3f(0.46, 0.27, 1.0);
    let tint = mix(left, right, smoothstep(0.10, 0.92, x));
    let center = amplitude * (0.103 * sin(0.97 * wave_x + motion)
               + 0.043 * sin(1.8 * wave_x - motion + 1.9));
    let offset = 0.121 * cos(0.76 * wave_x - motion * 0.66 + 1.1);
    let width = 0.073 + 0.027 * scene.levels.y + 0.029 * eq;
    var c = vec3f(0.014, 0.018, 0.056);
    c += 0.17 * mix(violet, tint, 0.49) * halo(p.y, 0.23);
    c += ribbon(p.y, 0.46 * center + offset, width * cos(wave_x - 0.7 * motion), violet) * 0.61;
    c += ribbon(p.y, -0.85 * center, width * sin(1.07 * wave_x + motion + 1.8), tint.zyx) * 0.75;
    c += ribbon(p.y, center + 0.011 * s, width * sin(0.6 * wave_x - motion * 0.81), tint);
    let strand = p.y - 0.32 * center - 0.075 * s;
    c += (tint + vec3f(0.31)) * (0.18 * halo(strand, 0.005)
         + (0.39 + 0.46 * scene.frame.w) * stroke(strand, 0.0009));
    c += (0.36 + 0.48 * scene.levels.z) * dust(p, 32.0, 0.7) * (tint + vec3f(0.36));
    return c / (vec3f(1.0) + 0.34 * c);
}

fn orbit(p: vec2f) -> vec3f {
    let t = scene.frame.z;
    let r = length(p);
    let radius = 0.173 + 0.009 * scene.levels.x + 0.004 * scene.levels.w;
    let d = r - radius;
    let angle = atan2(p.y, abs(p.x) + 0.0001);
    let theta = angle / PI + 0.5;
    let eq = spectrum(theta);
    let corona = d - 0.012 - eq * 0.068;
    let blue = mix(vec3f(0.19, 0.52, 1.0), hue(scene.palette[0].rgb), 0.19);
    let amber = mix(vec3f(1.0, 0.42, 0.16), hue(scene.palette[2].rgb), 0.15);
    let light = mix(blue, amber, smoothstep(-0.22, 0.17, -p.x + p.y * 0.4));
    let warm = mix(light, vec3f(1.0, 0.89, 0.84), 0.48);
    var c = vec3f(0.018, 0.023, 0.048);
    c += light * (0.1 * halo(d, 0.21) + 0.18 * halo(d, 0.051));
    let stars = p * (1.0 - 0.012 / (0.026 + r * r));
    c += vec3f(0.82, 0.86, 1.0) * (0.58 * dust(stars, 56.0, 0.06)
       + 0.86 * dust(stars + vec2f(38.9), 23.0, -0.19)) * (0.70 + 0.36 * scene.levels.z);
    let rays = 0.5 + 0.5 * cos(390.0 * angle);
    let plasma = 0.5 + 0.5 * sin(angle * 16.0 + 1.9 * t + 18.0 * d);
    c += light * (0.28 + 0.58 * eq) * (0.30 + 0.70 * sq(rays))
       * edge(-corona) * smoothstep(0.004, 0.013, d);
    c += light * (0.16 + 0.26 * eq) * halo(corona, 0.004);
    c += light * (0.8 + 0.34 * plasma) * halo(d, 0.009);
    let visible = edge(d);
    c = mix(vec3f(0.006, 0.008, 0.021), c, visible);
    c += warm * (1.38 * stroke(d, 0.0011) + 0.87 * halo(d, 0.0028));

    // The upper half of the tilted ring is occluded by the sphere.
    let rotated = mat2x2f(vec2f(0.978, -0.208), vec2f(0.208, 0.978)) * p;
    let q = rotated * vec2f(1.0, 5.7 + 0.36 * sin(t * 0.16));
    let ring = length(q);
    let phi = atan2(q.y, q.x + 0.00001);
    let noise_phase = 4.0 * phi - 1.45 * t;
    let strands = ring + 0.004 * sin(noise_phase) + 0.003 * sin(16.0 * phi - t);
    let aa = fwidth(strands);
    let threads = 0.49 + 0.18 * sin(strands * 287.0) * (1.0 - smoothstep(1.2, PI, aa * 287.0))
                + 0.22 * sin(strands * 136.0 - 2.0 * phi)
                + 0.11 * sin(strands * 503.0) * (1.0 - smoothstep(1.2, PI, aa * 503.0));
    let disc = halo(ring - 0.315 - 0.028 * scene.levels.y, 0.066)
             * smoothstep(0.18, 0.26, ring) * (1.0 - smoothstep(0.45, 0.69, ring))
             * select(1.0, visible, q.y > 0.0);
    c += disc * (light * (0.26 + 1.24 * threads + 0.19 * scene.frame.w)
               + warm * sq(sq(threads)) * 0.54);
    c += warm * halo(q.y, 0.021) * halo(d - 0.105, 0.091) * 0.6 * visible;
    return vec3f(1.0) - exp(-1.35 * c);
}

fn ridge(x: f32) -> f32 {
    return noise1(x) * 0.55 + noise1(2.31 * x) * 0.24
         + noise1(5.92 * x) * 0.12 + noise1(15.7 * x) * 0.058
         + noise1(47.3 * x) * 0.025 + noise1(133.0 * x) * 0.012;
}

fn mountains(p: vec2f, u: f32) -> vec3f {
    let sky = mix(vec3f(0.065, 0.077, 0.19), hue(scene.palette[0].rgb) * 0.18, 0.22);
    let mist = vec3f(0.92, 0.45, 0.37);
    let sun = vec3f(1.0, 0.83, 0.56);
    let shade = mix(vec3f(0.10, 0.15, 0.28), hue(scene.palette[1].rgb) * 0.24, 0.23);
    let sun_d = length(p - vec2f(0.0, 0.072));
    let glow = halo(sun_d, 0.25);
    let height = sat(1.0 - (p.y + 0.05) * 2.22);
    var c = mix(sky, mist, sq(height));
    c += sun * (0.61 + 0.08 * scene.frame.w * glow) * glow;
    c += vec3f(0.75, 0.80, 1.0) * dust(p, 40.0, 0.05)
       * smoothstep(0.11, 0.38, p.y) * (0.51 + scene.levels.z * 0.36);
    c = mix(c, sun + vec3f(0.1, 0.09, 0.07), edge(0.096 + 0.006 * scene.levels.x - sun_d));

    for (var i = 0u; i < 7u; i++) {
        let z = f32(i) / 6.0;
        let x = p.x * (4.7 - z * 2.3) + 5.97 * f32(i) + scene.frame.z * (0.012 + z * 0.034);
        let freq = mix(u, 1.0 - u, f32(i % 2u));
        let eq = spectrum(0.72 * freq + 0.28 * z);
        let top = -0.043 - z * 0.268 + (ridge(x) - 0.48) * (0.18 + 0.12 * z)
                + (0.17 + 0.056 * z) * abs(p.x) + (0.029 + 0.025 * z) * eq;
        let d = top - p.y;
        let light = halo(p.x, 0.31 - z * 0.18);
        let back = mix(mist * 0.69, sun, light * 0.68);
        var rock = mix(back, shade, smoothstep(-0.20, 0.67, z));
        rock *= 1.0 - 0.78 * smoothstep(0.42, 1.0, z);
        rock += (sun * light * 0.33 + mist * 0.19) * (1.0 - z)
              * (1.0 - exp(-max(d, 0.0) * 14.0));
        rock += sun * (0.05 + eq * 0.21) * halo(d, 0.002) * (1.0 - z);
        c = mix(c, rock, edge(d));
    }
    return c;
}

// LUMA_SCENES

@fragment
fn fs_main(input: VertexOut) -> @location(0) vec4f {
    let lens = lens_at(input.uv);
    let uv = lens.st;
    let p = (uv - vec2f(0.5, 0.55)) * scene.frame.xy / min(scene.frame.x, scene.frame.y);
    let mode = scene_mode;
    var c: vec3f;
    switch mode {
        case 1u: { c = silk(p, uv.x); }
        case 2u: { c = orbit(p); }
        case 3u: { c = mountains(p, uv.x); }
        case 4u: { c = aurora(p, uv); }
        case 5u: { c = prism(p, uv); }
        case 6u: { c = spectrum_city(p, uv); }
        case 7u: { c = ink(p, uv); }
        case 8u: { c = ripple(p, uv); }
        case 9u: { c = kaleido(p, uv); }
        case 10u: { c = cover_field(uv); }
        default: { c = flow(uv); }
    }
    let distance = uv - vec2f(0.5);
    let vignette = 1.0 - 0.52 * dot(distance, distance);
    let floor_light = select(0.69, 0.42, mode == 0u);
    let footer = mix(floor_light, 1.0, smoothstep(-0.018, 0.32, uv.y));
    let header = 1.0 - 0.17 * smoothstep(0.83, 1.02, uv.y);
    let grain = hash2(input.position.xy) - 0.5;
    if mode == 10u {
        let half_size = 0.5 * scene.glass.xy;
        let d = lens_distance(abs(input.uv - 0.5) * scene.glass.xy - half_size, 19.0);
        let pixel = scene.glass.x / max(scene.frame.x, 1.0);
        let rim = 1.0 - smoothstep(0.0, 1.1 * pixel, abs(d + 0.6 * pixel));
        c = c * lens.keep + lens.tint + vec3f(grain * 0.013 + 0.070 * rim);
        c = mix(c, vec3f(21.0, 23.0, 28.0) / 255.0, smoothstep(-0.6 * pixel, 0.6 * pixel, d));
    } else {
        c = c * vignette * footer * header * lens.keep + lens.tint;
        c += vec3f(grain * select(0.014, 0.023, mode == 0u));
    }
    c = clamp(c, vec3f(0.0), vec3f(1.0));
    if scene.options.y > 0.5 {
        let high = pow((c + vec3f(0.055)) / 1.055, vec3f(2.4));
        c = select(high, c / 12.92, c <= vec3f(0.04045));
    }
    return vec4f(c * scene.options.x, scene.options.x);
}
