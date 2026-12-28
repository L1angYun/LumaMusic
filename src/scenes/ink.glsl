// Ink wash. All pigments use display RGB. The paper and the sun stay still.
float inkWash(vec2 q) {
    vec2 cell = floor(q);
    vec2 f = fract(q);
    vec2 w = f * f * (vec2(3.0) - 2.0 * f);
    return mix(mix(hash(cell), hash(cell + vec2(1.0, 0.0)), w.x),
               mix(hash(cell + vec2(0.0, 1.0)), hash(cell + vec2(1.0)), w.x), w.y);
}

// Sparse, angular pieces of gold leaf. Attenuate subpixel chips in the picker.
float inkFlecks(vec2 p, float scale, float px) {
    vec2 q = p * scale;
    vec2 cell = floor(q);
    float seed = hash(cell);
    vec2 jitter = vec2(hash(cell + vec2(38.9)), hash(cell - vec2(3.1)));
    vec2 delta = fract(q) - vec2(0.16) - 0.68 * jitter;
    float slant = fract(37.0 * seed) * 1.8 - 0.9;
    float d = abs(delta.x + delta.y * slant) + 0.72 * abs(delta.y - delta.x * slant);
    float size = 0.032 + 0.105 * sq(fract(seed * 73.0));
    float aa = max(0.0001, scale * px * 0.65);
    return smoothstep(0.84, 0.98, seed) * smoothstep(-aa, aa, size - d) * sat(2.0 * size / aa);
}

vec3 ink(vec2 p, vec2 st) {
    float px = 1.0 / min(frame.x, frame.y);
    float drift = 0.11 * frame.z;
    float paper = hash(floor(p * 732.0)) - 0.5;
    float mist = inkWash(p * vec2(3.1, 5.4) + vec2(6.1 - 0.26 * drift, 0.35));
    float bloom = inkWash(p * vec2(6.3, 15.7) + vec2(9.2 + 0.19 * drift, 1.8 * mist + 2.75));
    float haze = halo(p.y - 0.09 - 0.12 * p.x + 0.10 * (mist - 0.5), 0.285) * halo(p.x + 0.035, 0.57);
    vec3 color = vec3(0.016, 0.045, 0.057) + vec3(0.075, 0.152, 0.16)
              * (0.31 + 0.69 * mist) * (0.47 + 0.53 * bloom) * (0.28 + 0.88 * haze);
    color += vec3(0.6, 0.88, 1.0) * (0.018 * paper);

    // Thin, low-contrast banks of mist cross the lower edge of the vermilion sun.
    vec2 solar = p - vec2(0.068, 0.09);
    float sunD = length(solar);
    color += vec3(0.18, 0.060, 0.024) * halo(sunD, 0.09);
    vec3 sun = mix(vec3(0.74, 0.139, 0.085), vec3(1.0, 0.398, 0.214), smoothstep(-0.037, 0.049, solar.y));
    color = mix(color, sun + vec3(1.0, 0.79, 0.81) * (0.048 * paper), edge(0.045 - sunD));
    float cloud = inkWash(vec2(5.6 * p.x + 0.38 * drift + 3.3, 132.0 * p.y + 1.6 * mist));
    float wisps = smoothstep(0.41, 0.88, cloud) * halo(p.y - 0.046 - 0.019 * p.x, 0.023) * halo(p.x - 0.09, 0.24);
    color = mix(color, vec3(0.428, 0.514, 0.483), 0.53 * wisps);

    // Place the polar seam in the opening. Only the rising tip takes pressure
    // from the spectrum, keeping the broad silver stroke steady on a kick.
    vec2 q = vec2(0.913 * (p.x + 0.016) - 0.054 * p.y, 1.01 * (p.y - 0.014));
    float angle = atan(q.y, q.x + 0.00001);
    float u = fract((angle - 0.54) / (2.0 * PI));
    float clear = smoothstep(0.16, 0.21, st.y);
    float gate = smoothstep(0.019, 0.053, u) * (1.0 - smoothstep(0.904, 0.979, u)) * clear;
    float tip = smoothstep(0.585, 0.836, u);
    float band = spectrum((u - 0.55) * 2.25);
    float d = length(q) - (0.31 + 0.010 * sin(3.0 * angle + 1.0)
          + 0.007 * cos(2.0 * angle + 0.17) + 0.002 * sin(5.0 * angle - 0.71 * drift));
    float rough = 0.006 * (noise(u * 13.5) - 0.5) + 0.0015 * (noise(u * 39.5) - 0.5);
    float pressure = 0.009 + 0.059 * (1.0 - smoothstep(0.28, 0.915, u))
                 + 0.008 * sin(2.0 * angle + 1.1) + 0.003 * cos(4.0 * angle - 1.1);
    float spread = max(0.007, pressure + 0.63 * rough + 0.008 * band * tip);
    float z = clamp((d - rough - 0.004 * sin(11.0 * angle + 1.2 * drift) * tip) / spread, -2.0, 2.0);

    // Keep fibers continuous along the brush. Pool ink locally between the
    // bristles, fading both levels to their mean as the stroke narrows.
    float pools = inkWash(vec2(23.0 * u + 2.4, 5.7 * z + 1.45 * sin(4.0 * angle)));
    float track = z + 0.073 * sin(4.0 * angle + 1.7 * z)
              + 0.018 * sin(10.0 * angle - 0.87 * z) + 0.049 * (pools - 0.5);
    float coarse = mix(noise(10.5 * track + 4.6), 0.5, smoothstep(0.56, 1.3, 10.5 * px / spread));
    float fine = mix(noise(29.3 * track + 0.44 * coarse + 51.4), 0.5, smoothstep(0.56, 1.3, 31.0 * px / spread));
    float body = 0.26 * coarse + 0.335 * fine + 0.405 * pools + 0.11 * paper;
    float rim = 1.0 + 0.25 * (coarse - 0.5) + 0.22 * (pools - 0.5) + 0.16 * (fine - 0.5);
    float head = smoothstep(0.050, 0.096, u + 0.016 * z + 0.068 * (body - 0.5));
    float dry = 1.0 - smoothstep(0.618, 0.951, u + 0.108 * (0.5 - body) + 0.042 * z);
    float amount = head * dry * gate;
    float cover = smoothstep(0.21, 0.665, body + 0.11 * (1.0 - abs(z)) - 0.173 * u);
    float wash = halo(d + 0.013, 0.082) * gate * (0.25 + 0.75 * amount);
    color = mix(color, vec3(0.19, 0.343, 0.35), wash * (0.1 + 0.49 * mist + 0.23 * bloom));
    vec3 silver = mix(vec3(0.373, 0.579, 0.60), vec3(1.0, 0.974, 0.876),
                     smoothstep(0.18, 0.72, body + 0.11 * coarse - 0.054 * z));
    float pigment = (0.075 + 0.893 * cover) * amount * smoothstep(-0.17, 0.10, rim - abs(z));
    color = mix(color, silver, pigment);
    float strays = smoothstep(0.41, 0.83, 0.41 * coarse + 0.59 * fine + 0.125 * paper)
               * smoothstep(-0.4, -0.02, -abs(abs(z) - 1.058)) * gate * head;
    color = mix(color, vec3(0.71, 0.807, 0.758), 0.56 * strays);

    // A pair of gilded hairs carries the waveform up the right-hand edge.
    vec3 gold = vec3(1.0, 0.806, 0.495);
    float path = d - 0.045 - 0.027 * sin(2.0 * angle - 0.7) - 0.012 * sin(3.0 * angle + drift) - 0.28 * rough;
    float waveform = clamp(signalAt((u - 0.55) * 2.25), -1.0, 1.0);
    float gilded = path + tip * (0.016 * band + 0.008 * waveform);
    float leaf = gate * (0.46 + 0.54 * smoothstep(0.16, 0.76, noise(15.0 * u + 2.18)));
    float wire = line(gilded, 0.00088 + 0.00042 * band * tip) * leaf;
    float pin = line(gilded - 0.008 - 0.008 * sin(6.0 * angle + 0.8), 0.00043) * leaf * smoothstep(0.14, 0.75, u);
    float inner = line(d + 0.072 - 0.012 * sin(3.0 * angle + 0.64 * drift) - 0.5 * rough, 0.00066)
              * gate * smoothstep(0.14, 0.31, u) * (1.0 - smoothstep(0.48, 0.68, u));
    color = mix(color, gold, sat(0.978 * wire + 0.73 * pin + 0.76 * inner));
    float chips = inkFlecks(p, 36.0, px) + 0.77 * inkFlecks(p + vec2(0.691, -0.18), 81.0, px);
    float foil = chips * halo(d, 0.10) * (0.38 + 0.62 * smoothstep(0.38, 0.69, bloom)) * clear;
    return mix(color, gold, sat(1.65 * foil));
}
