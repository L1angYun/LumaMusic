// A single pass in display RGB. GLSL version and precision come from visuals.rs.
in vec2 baseUV;
vec2 uv;
out vec4 frag;
uniform int mode;
uniform float layerOpacity;
uniform bool reactive;
uniform vec4 frame;   // viewport px, time in seconds, overall energy
uniform vec4 levels;  // bass, mids, treble, beat
uniform vec3 palette[4];
uniform vec4 glass;
uniform vec4 lenses[12];
uniform vec4 drops[3]; // water plane xy, age, amplitude
uniform int lensCount;
uniform vec4 bands[16];
uniform vec4 wave[64];

#define t frame.z
#define energy frame.w
#define bass levels.x
#define mid levels.y
#define highLevel levels.z
#define beat levels.w

const float PI = 3.14159265;
float sq(float x) { return x * x; }
float sat(float x) { return clamp(x, 0.0, 1.0); }
float hash(float x) {
    x = fract(x * 0.1031);
    x *= x + 33.33;
    return fract(x * (x + x));
}
float hash(vec2 q) {
    vec3 a = fract(q.xyx * vec3(0.1031, 0.1030, 0.0973));
    a += dot(a, a.yzx + 33.33);
    return fract((a.x + a.y) * a.z);
}
float noise(float x) {
    float i = floor(x);
    return mix(hash(i), hash(i + 1.0), smoothstep(0.0, 1.0, fract(x)));
}
float halo(float d, float width) { return 1.0 / (1.0 + sq(d / width)); }
float edge(float d) {
    float aa = max(0.0001, fwidth(d) * 0.62);
    return smoothstep(-aa, aa, d);
}
float line(float d, float width) {
    return sat(0.5 + (width - abs(d)) / max(0.0001, fwidth(d)));
}

// Four-channel uniform packing keeps even the 256-sample waveform comfortably
// below the minimum fragment uniform budget. Blend adjacent samples for HiDPI.
float spectrum(float x) {
    if (!reactive) return 0.0;
    float n = 63.0 * sat(x);
    int a = int(n);
    int b = min(63, a + 1);
    return mix(bands[a / 4][a % 4], bands[b / 4][b % 4],
               smoothstep(0.0, 1.0, fract(n)));
}
float signalAt(float x) {
    if (!reactive) return 0.0;
    float n = 255.0 * sat(x);
    int a = int(n);
    int b = min(255, a + 1);
    return mix(wave[a / 4][a % 4], wave[b / 4][b % 4],
               smoothstep(0.0, 1.0, fract(n)));
}

// Preserve the album hue even for near-black photography.
vec3 hue(vec3 color) {
    float peak = max(color.r, max(color.g, color.b));
    return color / max(peak, 0.15);
}

vec3 flow() {
    vec2 q = uv;
    float drift = 0.16 * t;
    q += vec2(0.16, 0.19) * sin(4.2 * q.yx + vec2(drift, -drift * 0.91));
    // Displace the color field locally. A kick should never change the
    // exposure of the whole screen behind the lyrics.
    q += vec2(0.08 + 0.009 * energy, 0.13 + 0.014 * bass)
       * cos(5.4 * q.yx + vec2(0.63, 0.87) * drift + vec2(0.0, 1.8));
    q += (0.032 + 0.004 * beat) * sin(9.4 * q.xy + 2.7 * q.yx - drift);

    float a = 0.5 + 0.5 * sin(dot(q, vec2(4.4, -3.8)) - drift * 0.83);
    float b = 0.5 + 0.5 * cos(dot(q, vec2(3.5, 4.3)) + drift * 0.71);
    float shade = 0.5 + 0.5 * cos(dot(q, vec2(5.1, 1.9)) - drift + 0.055 * mid);
    vec3 tint = mix(mix(palette[0], palette[1], a),
                    mix(palette[2], palette[3], a), b);
    vec3 color = mix(tint, hue(tint), 0.39);
    color = max(vec3(0.0), mix(vec3(dot(color, vec3(0.21, 0.72, 0.07))), color, 1.14));
    color *= 0.43 + 0.42 * shade;
    color += vec3(0.042, 0.048, 0.068) * (0.55 + 0.7 * shade);
    color *= 1.0 - 0.19 * smoothstep(0.32, 0.64, uv.x);
    float luma = dot(color, vec3(0.21, 0.72, 0.07));
    color *= 0.49 / sqrt(0.49 * 0.49 + luma * luma);
    return color;
}

// Sub-pixel dust on a jittered grid. Each layer has its own parallax speed.
float dust(vec2 p, float scale, float speed) {
    vec2 q = (p + t * speed * vec2(0.013, 0.028)) * scale;
    vec2 cell = floor(q);
    float seed = hash(cell);
    vec2 d = fract(q) - 0.14 - 0.72 * vec2(hash(cell + 7.2), hash(cell - 9.1));
    float width = max(0.026, 0.73 * scale / min(frame.x, frame.y));
    float light = exp2(-dot(d,d) / sq(width)) + 0.14 * exp2(-dot(d,d) / sq(3.0 * width));
    return light * smoothstep(0.70, 1.0, seed)
          * (0.65 + 0.35 * sin(48.0 * seed + t * (0.55 + seed)));
}

// A ribbon is parameterized by two continuously folding boundaries. The
// fine filaments fade to their average before they can alias at a crossing.
vec3 ribbon(float y, float center, float span, vec3 tint) {
    float d = y - center;
    float extent = max(abs(span), 0.0015);
    float s = d / extent;
    float inside = edge(extent - abs(d));
    float phase = s * 68.0 + 1.7 * sin(3.0 * s);
    float detail = 1.0 - smoothstep(1.1, PI, fwidth(phase));
    float threads = mix(0.23, sq(sq(0.5 + 0.5 * cos(phase))), detail);
    float fold = sq(s) * inside;
    float rim = halo(abs(d) - extent, 0.003);
    float spec = line(abs(d) - extent, 0.0007);
    float weight = 0.52 + 0.48 * smoothstep(0.001, 0.04, extent);
    return weight * (tint * (0.19 * halo(d, 0.085) + 0.35 * rim
                          + 0.38 * fold + inside * (0.08 + 0.30 * threads))
                   + mix(tint, vec3(1.0), 0.5) * spec * 0.49);
}

vec3 silk(vec2 p) {
    float x = uv.x;
    float waveX = x * 11.0;
    float motion = t * 0.54;
    float s = signalAt(x);
    float eq = spectrum(x);
    float amplitude = 0.86 + 0.36 * bass + 0.08 * beat;
    vec3 left = mix(vec3(0.12, 0.85, 1.0), hue(palette[1]), 0.22);
    vec3 right = mix(vec3(1.0, 0.20, 0.65), hue(palette[2]), 0.20);
    vec3 violet = vec3(0.46, 0.27, 1.0);
    vec3 tint = mix(left, right, smoothstep(0.10, 0.92, x));
    float center = amplitude * (0.103 * sin(0.97 * waveX + motion)
                 + 0.043 * sin(1.8 * waveX - motion + 1.9));
    float offset = 0.121 * cos(0.76 * waveX - motion * 0.66 + 1.1);
    float width = 0.073 + 0.027 * mid + 0.029 * eq;
    vec3 c = vec3(0.014, 0.018, 0.056);
    c += 0.17 * mix(violet, tint, 0.49) * halo(p.y, 0.23);
    c += ribbon(p.y, 0.46 * center + offset, width * cos(waveX - 0.7 * motion), violet) * 0.61;
    c += ribbon(p.y, -0.85 * center, width * sin(1.07 * waveX + motion + 1.8), tint.zyx) * 0.75;
    c += ribbon(p.y, center + 0.011 * s, width * sin(0.6 * waveX - motion * 0.81), tint);
    float thread = p.y - 0.32 * center - 0.075 * s;
    c += (tint + 0.31) * (0.18 * halo(thread, 0.005)
         + (0.39 + 0.46 * energy) * line(thread, 0.0009));
    c += (0.36 + 0.48 * highLevel) * dust(p, 32.0, 0.7) * (tint + 0.36);
    return c / (1.0 + 0.34 * c);
}

// A tilted accretion disk passes behind the upper hemisphere and in front
// of the lower one. A mirrored log-frequency profile drives the outer corona.
vec3 orbit(vec2 p) {
    float r = length(p);
    float radius = 0.173 + 0.009 * bass + 0.004 * beat;
    float d = r - radius;
    float angle = atan(p.y, abs(p.x) + 0.0001);
    float theta = angle / PI + 0.5;
    float eq = spectrum(theta);
    float corona = d - 0.012 - eq * 0.068;
    vec3 blue = mix(vec3(0.19, 0.52, 1.0), hue(palette[0]), 0.19);
    vec3 amber = mix(vec3(1.0, 0.42, 0.16), hue(palette[2]), 0.15);
    vec3 light = mix(blue, amber, smoothstep(-0.22, 0.17, -p.x + p.y * 0.4));
    vec3 warm = mix(light, vec3(1.0, 0.89, 0.84), 0.48);
    vec3 c = vec3(0.018, 0.023, 0.048);
    c += light * (0.1 * halo(d, 0.21) + 0.18 * halo(d, 0.051));
    vec2 stars = p * (1.0 - 0.012 / (0.026 + r*r));
    c += vec3(0.82, 0.86, 1.0) * (0.58 * dust(stars, 56.0, 0.06)
           + 0.86 * dust(stars + 38.9, 23.0, -0.19)) * (0.70 + 0.36 * highLevel);
    float rays = 0.5 + 0.5 * cos(390.0 * angle);
    float plasma = 0.5 + 0.5 * sin(angle * 16.0 + 1.9 * t + 18.0 * d);
    c += light * (0.28 + 0.58 * eq) * (0.30 + 0.70 * sq(rays))
       * edge(-corona) * smoothstep(0.004, 0.013, d);
    c += light * (0.16 + 0.26 * eq) * halo(corona, 0.004);
    c += light * (0.8 + 0.34 * plasma) * halo(d, 0.009);
    float visible = edge(d);
    c = mix(vec3(0.006, 0.008, 0.021), c, visible);
    c += warm * (1.38 * line(d, 0.0011) + 0.87 * halo(d, 0.0028));

    vec2 q = mat2(0.978, -0.208, 0.208, 0.978) * p;
    q.y *= 5.7 + 0.36 * sin(t * 0.16);
    float ring = length(q);
    float phi = atan(q.y, q.x + 0.00001);
    float noisePhase = 4.0 * phi - 1.45 * t;
    float strands = ring + 0.004 * sin(noisePhase) + 0.003 * sin(16.0 * phi - t);
    float aa = fwidth(strands);
    float threads = 0.49 + 0.18 * sin(strands * 287.0) * (1.0 - smoothstep(1.2, PI, aa * 287.0))
                         + 0.22 * sin(strands * 136.0 - 2.0 * phi)
                         + 0.11 * sin(strands * 503.0) * (1.0 - smoothstep(1.2, PI, aa * 503.0));
    float disc = halo(ring - 0.315 - 0.028 * mid, 0.066)
               * smoothstep(0.18, 0.26, ring) * (1.0 - smoothstep(0.45, 0.69, ring));
    disc *= (q.y > 0.0 ? visible : 1.0);
    c += disc * (light * (0.26 + 1.24 * threads + 0.19 * energy)
               + warm * sq(sq(threads)) * 0.54);
    c += warm * halo(q.y, 0.021) * halo(d - 0.105, 0.091) * 0.6 * visible;
    return 1.0 - exp(-1.35 * c);
}

float ridge(float x) {
    return noise(x) * 0.55 + noise(2.31 * x) * 0.24
         + noise(5.92 * x) * 0.12 + noise(15.7 * x) * 0.058
         + noise(47.3 * x) * 0.025 + noise(133.0 * x) * 0.012;
}

vec3 mountains(vec2 p) {
    vec3 sky = mix(vec3(0.065, 0.077, 0.19), hue(palette[0]) * 0.18, 0.22);
    vec3 mist = vec3(0.92, 0.45, 0.37);
    vec3 sun = vec3(1.0, 0.83, 0.56);
    vec3 shade = mix(vec3(0.10, 0.15, 0.28), hue(palette[1]) * 0.24, 0.23);
    float sunD = length(p - vec2(0.0, 0.072));
    float glow = halo(sunD, 0.25);
    float height = sat(1.0 - (p.y + 0.05) * 2.22);
    vec3 c = mix(sky, mist, sq(height));
    c += sun * (0.61 + 0.08 * energy * glow) * glow;
    c += vec3(0.75, 0.80, 1.0) * dust(p, 40.0, 0.05)
       * smoothstep(0.11, 0.38, p.y) * (0.51 + highLevel * 0.36);
    c = mix(c, sun + vec3(0.1, 0.09, 0.07), edge(0.096 + 0.006 * bass - sunD));

    // The farther ridges move more slowly. Adjacent ranges listen to
    // different parts of the spectrum so the terrain keeps its depth.
    for (int i = 0; i < 7; i++) {
        float z = float(i) / 6.0;
        float x = p.x * (4.7 - z * 2.3) + 5.97 * float(i) + t * (0.012 + z * 0.034);
        float freq = mix(uv.x, 1.0 - uv.x, float(i % 2));
        float eq = spectrum(0.72 * freq + 0.28 * z);
        float top = -0.043 - z * 0.268 + (ridge(x) - 0.48) * (0.18 + 0.12 * z);
        top += (0.17 + 0.056 * z) * abs(p.x) + (0.029 + 0.025 * z) * eq;
        float d = top - p.y;
        float light = halo(p.x, 0.31 - z * 0.18);
        vec3 back = mix(mist * 0.69, sun, light * 0.68);
        vec3 rock = mix(back, shade, smoothstep(-0.20, 0.67, z));
        rock *= 1.0 - 0.78 * smoothstep(0.42, 1.0, z);
        rock += (sun * light * 0.33 + mist * 0.19) * (1.0 - z)
              * (1.0 - exp(-max(d, 0.0) * 14.0));
        rock += sun * (0.05 + eq * 0.21) * halo(d, 0.002) * (1.0 - z);
        c = mix(c, rock, edge(d));
    }
    return c;
}

// LUMA_SCENES

void main() {
    LensSample lens = lens_at(baseUV);
    uv = lens.st;
    vec2 p = (uv - vec2(0.5, 0.55)) * frame.xy / min(frame.x, frame.y);
    vec3 c;
    if (mode == 1) c = silk(p);
    else if (mode == 2) c = orbit(p);
    else if (mode == 3) c = mountains(p);
    else if (mode == 4) c = aurora(p, uv);
    else if (mode == 5) c = prism(p, uv);
    else if (mode == 6) c = spectrum_city(p, uv);
    else if (mode == 7) c = ink(p, uv);
    else if (mode == 8) c = ripple(p, uv);
    else if (mode == 9) c = kaleido(p, uv);
    else if (mode == 10) c = cover_field(uv);
    else c = flow();

    // Keep the text and transport legible in every mode. Static dither
    // mitigates dark-gradient banding without adding temporal shimmer.
    float vignette = 1.0 - 0.52 * dot(uv - 0.5, uv - 0.5);
    float floorLight = mode == 0 ? 0.42 : 0.69;
    float footer = mix(floorLight, 1.0, smoothstep(-0.018, 0.32, uv.y));
    float header = 1.0 - 0.17 * smoothstep(0.83, 1.02, uv.y);
    float grain = hash(gl_FragCoord.xy) - 0.5;
    if (mode == 10) {
        vec2 half_size = 0.5 * glass.xy;
        float d = lens_distance(abs(baseUV - 0.5) * glass.xy - half_size, 19.0);
        float pixel = glass.x / max(frame.x, 1.0);
        float rim = 1.0 - smoothstep(0.0, 1.1 * pixel, abs(d + 0.6 * pixel));
        c = c * lens.keep + lens.tint + vec3(grain * 0.013 + 0.070 * rim);
        c = mix(c, vec3(21.0, 23.0, 28.0) / 255.0, smoothstep(-0.6 * pixel, 0.6 * pixel, d));
    } else {
        c = c * vignette * footer * header * lens.keep + lens.tint;
        c += vec3(grain * (mode == 0 ? 0.023 : 0.014));
    }
    frag = vec4(clamp(c, 0.0, 1.0) * layerOpacity, layerOpacity);
}
