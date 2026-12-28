// Ink wash. All pigments use display RGB. The paper and the sun stay still.
fn inkWash(q: vec2f) -> f32 {
    let cell = floor(q);
    let f = fract(q);
    let w = f * f * (vec2f(3.0) - 2.0 * f);
    return mix(mix(hash2(cell), hash2(cell + vec2f(1.0, 0.0)), w.x),
               mix(hash2(cell + vec2f(0.0, 1.0)), hash2(cell + vec2f(1.0)), w.x), w.y);
}

// Sparse, angular pieces of gold leaf. Attenuate subpixel chips in the picker.
fn inkFlecks(p: vec2f, scale: f32, px: f32) -> f32 {
    let q = p * scale;
    let cell = floor(q);
    let seed = hash2(cell);
    let jitter = vec2f(hash2(cell + vec2f(38.9)), hash2(cell - vec2f(3.1)));
    let delta = fract(q) - vec2f(0.16) - 0.68 * jitter;
    let slant = fract(37.0 * seed) * 1.8 - 0.9;
    let d = abs(delta.x + delta.y * slant) + 0.72 * abs(delta.y - delta.x * slant);
    let size = 0.032 + 0.105 * sq(fract(seed * 73.0));
    let aa = max(0.0001, scale * px * 0.65);
    return smoothstep(0.84, 0.98, seed) * smoothstep(-aa, aa, size - d) * sat(2.0 * size / aa);
}

fn ink(p: vec2f, st: vec2f) -> vec3f {
    let px = 1.0 / min(scene.frame.x, scene.frame.y);
    let drift = 0.11 * scene.frame.z;
    let paper = hash2(floor(p * 732.0)) - 0.5;
    let mist = inkWash(p * vec2f(3.1, 5.4) + vec2f(6.1 - 0.26 * drift, 0.35));
    let bloom = inkWash(p * vec2f(6.3, 15.7) + vec2f(9.2 + 0.19 * drift, 1.8 * mist + 2.75));
    let haze = halo(p.y - 0.09 - 0.12 * p.x + 0.10 * (mist - 0.5), 0.285) * halo(p.x + 0.035, 0.57);
    var color = vec3f(0.016, 0.045, 0.057) + vec3f(0.075, 0.152, 0.16)
              * (0.31 + 0.69 * mist) * (0.47 + 0.53 * bloom) * (0.28 + 0.88 * haze);
    color += vec3f(0.6, 0.88, 1.0) * (0.018 * paper);

    // Thin, low-contrast banks of mist cross the lower edge of the vermilion sun.
    let solar = p - vec2f(0.068, 0.09);
    let sunD = length(solar);
    color += vec3f(0.18, 0.060, 0.024) * halo(sunD, 0.09);
    let sun = mix(vec3f(0.74, 0.139, 0.085), vec3f(1.0, 0.398, 0.214), smoothstep(-0.037, 0.049, solar.y));
    color = mix(color, sun + vec3f(1.0, 0.79, 0.81) * (0.048 * paper), edge(0.045 - sunD));
    let cloud = inkWash(vec2f(5.6 * p.x + 0.38 * drift + 3.3, 132.0 * p.y + 1.6 * mist));
    let wisps = smoothstep(0.41, 0.88, cloud) * halo(p.y - 0.046 - 0.019 * p.x, 0.023) * halo(p.x - 0.09, 0.24);
    color = mix(color, vec3f(0.428, 0.514, 0.483), 0.53 * wisps);

    // Place the polar seam in the opening. Only the rising tip takes pressure
    // from the spectrum, keeping the broad silver stroke steady on a kick.
    let q = vec2f(0.913 * (p.x + 0.016) - 0.054 * p.y, 1.01 * (p.y - 0.014));
    let angle = atan2(q.y, q.x + 0.00001);
    let u = fract((angle - 0.54) / (2.0 * PI));
    let clear = smoothstep(0.16, 0.21, st.y);
    let gate = smoothstep(0.019, 0.053, u) * (1.0 - smoothstep(0.904, 0.979, u)) * clear;
    let tip = smoothstep(0.585, 0.836, u);
    let band = spectrum((u - 0.55) * 2.25);
    let d = length(q) - (0.31 + 0.010 * sin(3.0 * angle + 1.0)
          + 0.007 * cos(2.0 * angle + 0.17) + 0.002 * sin(5.0 * angle - 0.71 * drift));
    let rough = 0.006 * (noise1(u * 13.5) - 0.5) + 0.0015 * (noise1(u * 39.5) - 0.5);
    let pressure = 0.009 + 0.059 * (1.0 - smoothstep(0.28, 0.915, u))
                 + 0.008 * sin(2.0 * angle + 1.1) + 0.003 * cos(4.0 * angle - 1.1);
    let spread = max(0.007, pressure + 0.63 * rough + 0.008 * band * tip);
    let z = clamp((d - rough - 0.004 * sin(11.0 * angle + 1.2 * drift) * tip) / spread, -2.0, 2.0);

    // Keep fibers continuous along the brush. Pool ink locally between the
    // bristles, fading both levels to their mean as the stroke narrows.
    let pools = inkWash(vec2f(23.0 * u + 2.4, 5.7 * z + 1.45 * sin(4.0 * angle)));
    let track = z + 0.073 * sin(4.0 * angle + 1.7 * z)
              + 0.018 * sin(10.0 * angle - 0.87 * z) + 0.049 * (pools - 0.5);
    let coarse = mix(noise1(10.5 * track + 4.6), 0.5, smoothstep(0.56, 1.3, 10.5 * px / spread));
    let fine = mix(noise1(29.3 * track + 0.44 * coarse + 51.4), 0.5, smoothstep(0.56, 1.3, 31.0 * px / spread));
    let body = 0.26 * coarse + 0.335 * fine + 0.405 * pools + 0.11 * paper;
    let rim = 1.0 + 0.25 * (coarse - 0.5) + 0.22 * (pools - 0.5) + 0.16 * (fine - 0.5);
    let head = smoothstep(0.050, 0.096, u + 0.016 * z + 0.068 * (body - 0.5));
    let dry = 1.0 - smoothstep(0.618, 0.951, u + 0.108 * (0.5 - body) + 0.042 * z);
    let amount = head * dry * gate;
    let cover = smoothstep(0.21, 0.665, body + 0.11 * (1.0 - abs(z)) - 0.173 * u);
    let wash = halo(d + 0.013, 0.082) * gate * (0.25 + 0.75 * amount);
    color = mix(color, vec3f(0.19, 0.343, 0.35), wash * (0.1 + 0.49 * mist + 0.23 * bloom));
    let silver = mix(vec3f(0.373, 0.579, 0.60), vec3f(1.0, 0.974, 0.876),
                     smoothstep(0.18, 0.72, body + 0.11 * coarse - 0.054 * z));
    let pigment = (0.075 + 0.893 * cover) * amount * smoothstep(-0.17, 0.10, rim - abs(z));
    color = mix(color, silver, pigment);
    let strays = smoothstep(0.41, 0.83, 0.41 * coarse + 0.59 * fine + 0.125 * paper)
               * smoothstep(-0.4, -0.02, -abs(abs(z) - 1.058)) * gate * head;
    color = mix(color, vec3f(0.71, 0.807, 0.758), 0.56 * strays);

    // A pair of gilded hairs carries the waveform up the right-hand edge.
    let gold = vec3f(1.0, 0.806, 0.495);
    let path = d - 0.045 - 0.027 * sin(2.0 * angle - 0.7) - 0.012 * sin(3.0 * angle + drift) - 0.28 * rough;
    let waveform = clamp(signal_at((u - 0.55) * 2.25), -1.0, 1.0);
    let gilded = path + tip * (0.016 * band + 0.008 * waveform);
    let leaf = gate * (0.46 + 0.54 * smoothstep(0.16, 0.76, noise1(15.0 * u + 2.18)));
    let wire = stroke(gilded, 0.00088 + 0.00042 * band * tip) * leaf;
    let pin = stroke(gilded - 0.008 - 0.008 * sin(6.0 * angle + 0.8), 0.00043) * leaf * smoothstep(0.14, 0.75, u);
    let inner = stroke(d + 0.072 - 0.012 * sin(3.0 * angle + 0.64 * drift) - 0.5 * rough, 0.00066)
              * gate * smoothstep(0.14, 0.31, u) * (1.0 - smoothstep(0.48, 0.68, u));
    color = mix(color, gold, sat(0.978 * wire + 0.73 * pin + 0.76 * inner));
    let chips = inkFlecks(p, 36.0, px) + 0.77 * inkFlecks(p + vec2f(0.691, -0.18), 81.0, px);
    let foil = chips * halo(d, 0.10) * (0.38 + 0.62 * smoothstep(0.38, 0.69, bloom)) * clear;
    return mix(color, gold, sat(1.65 * foil));
}
