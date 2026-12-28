// Interleaved log bands: even bins in front, odd bins behind. Inverting
// the projection gives exactly one prism per row at a pixel, even at 4K.
vec3 city_tint(float u) {
    vec3 peach = vec3(1.0, 0.408, 0.135);
    vec3 coral = vec3(1.0, 0.066, 0.245);
    vec3 violet = vec3(0.55, 0.122, 1.0);
    vec3 ice = vec3(0.082, 0.569, 1.0);
    vec3 warm = mix(peach, coral, smoothstep(0.04, 0.40, u));
    vec3 plum = mix(warm, violet, smoothstep(0.31, 0.66, u));
    return mix(plum, ice, smoothstep(0.61, 0.97, u));
}

vec3 city_row(vec3 under, vec2 px, float span, float rear) {
    float h = frame.y;
    float width = span * mix(0.931, 0.79, rear);
    float x = px.x - (rear - 0.5) * 0.016 * span;
    float bend = mix(0.91, 0.50, rear);
    float screen_x = 2.0 * x / width;
    float world_x = screen_x / sqrt(max(0.25, 1.0 + bend * (1.0 - sq(screen_x))));
    float column = clamp(floor((world_x + 1.0) * 16.0), 0.0, 31.0);
    float bin = 2.0 * column + rear;
    float freq = bin / 63.0;
    float key = (column + 0.5) / 16.0 - 1.0;
    float depth = 1.0 / sqrt(1.0 + bend * sq(key));
    float projection = width * sqrt(1.0 + bend) * depth;
    float pitch = projection * sq(depth) / 32.0;
    float local_x = x - 0.5 * projection * key;

    // A diamond cross-section. Both slopes share the same front vertical
    // edge, so side faces, top plate and their mirrored feet meet exactly.
    float radius = pitch * 0.394;
    float spine = radius * (0.16 + 0.37 * key);
    float rise = pitch * 0.18;
    float left_d = radius + local_x;
    float right_d = radius - local_x;
    float side_d = min(left_d, right_d);
    float front = sat(min(left_d / (radius + spine), right_d / (radius - spine)));
    float back = sat(min(left_d / (radius - spine), right_d / (radius + spine)));
    float cap_height = rise * (front + back);

    // Quiet keys retain a sculpted profile. Only local band energy changes
    // their extension, with a soft shoulder below the window controls.
    float level = spectrum(freq);
    float drift_a = (0.13 + 0.87 * frame.w) * sin(0.39 * frame.z);
    float drift_b = (0.23 + 0.32 * frame.w) * cos(0.47 * frame.z);
    float arch = 0.5 + 0.5 * sin(17.6 * freq + 2.0 * rear + 1.5 + drift_a);
    float accent = 0.5 + 0.5 * sin(44.1 * freq + 2.4 * rear + drift_b);
    float idle = 0.074 + 0.163 * sq(arch) + 0.071 * sq(accent)
             + 0.042 * hash(bin + 17.0) + 0.047 * rear;
    float response = 0.255 * level * (0.4 + 0.6 * level)
                 + 0.014 * level * (1.0 - freq) * levels.w + 0.003 * signalAt(freq);
    float base_y = h * (0.294 + 0.116 * rear + 0.32 * (1.0 - depth));
    float desired = h * (idle + response) * depth * (1.0 - 0.22 * sq(key));
    float room = 0.88 * h - base_y;
    float excess = max(0.0, desired - 0.8 * room);
    float height = desired - sq(excess) / (0.2 * room + excess);
    float v = px.y - base_y + rise * front;
    float top_d = v - height;
    float progress = sat(v / max(height, 1.0));

    // Pixel-space coverage stays stable at discontinuous bin boundaries.
    // Fade the cut-glass detail before it can alias in the scene picker.
    float aa = 0.78;
    float detail = smoothstep(2.0, 11.0, pitch);
    float across = smoothstep(-aa, aa, side_d);
    float coverage = across * smoothstep(-aa, aa, v) * smoothstep(-aa, aa, cap_height - top_d);
    float side = smoothstep(-aa, aa, local_x - spine);
    float rim = halo(side_d - 0.87, 0.37 + 0.012 * pitch);
    float corner = halo(local_x - spine, 0.38 + 0.012 * pitch);
    float shine = halo(front - 0.22, 0.043) * detail;
    float bevel = (0.47 * rim + 0.46 * corner + 0.22 * shine) * detail;
    float slope = 0.5 + 0.5 * cos(5.24 * front - 0.53 * progress + 0.12 * rear);
    float caustic = 0.20 * sq(front) + 0.13 * slope + 0.18 * sq(1.0 - front);
    float density = mix(0.432, 0.041, side) + 0.52 * caustic;
    float key_light = sq(1.0 - front) * mix(0.27, 0.11, side);
    float diagonal = progress + 0.127 * front;
    float sheen = mix(0.25, 0.045, side) * smoothstep(0.52, 0.552, diagonal)
              * (1.0 - smoothstep(0.78, 1.07, diagonal));
    float light = density * (0.37 + 0.81 * progress) + 0.40 * halo(top_d, 0.31 * pitch) + key_light;
    float base_glow = 0.27 * halo(v - 0.043 * height, 0.026 * height);
    vec3 tint = city_tint(freq);
    vec3 hot = mix(tint, vec3(1.0), 0.45);
    vec3 body = 0.119 * under + tint * (light + base_glow + sheen) + hot * bevel;
    vec3 lid = mix(tint, hot, 0.65 + 0.25 * front) * (1.48 + 0.40 * level);
    float glint = detail * (halo(top_d, 0.78) + 0.92 * halo(top_d - cap_height, 0.85));
    vec3 glass = mix(body, lid, smoothstep(-aa, aa, top_d))
              + hot * (0.925 * glint + 0.48 * halo(v, 0.75));

    // Short, depth-softened reflections on the dark floor. Keep the last
    // sixth of the frame clear, including with the transport controls open.
    float blur = 0.85 + sat(-v / h * 7.2) * pitch * 0.19;
    float reflected = smoothstep(0.16, 0.26, px.y / h) * smoothstep(-aa, aa, -v)
                  * smoothstep(-blur, blur, side_d) * exp2(min(0.0, v / h) * 14.0);
    float mirror = reflected * smoothstep(-0.042 * h, 0.012 * h, v + 0.70 * height)
               * (0.156 + 0.48 * density + 0.39 * bevel + 0.62 * halo(v + 0.72 * height, 0.018 * h));
    float spill = smoothstep(-0.11 * pitch, 0.27 * pitch, side_d);
    float bloom = 0.29 * halo(top_d - 0.5 * cap_height, 0.58 * pitch);
    float beam = halo(top_d, 0.21 * h) * (0.019 + 0.012 * level)
             * smoothstep(0.22, 0.38, px.y / h) * (1.0 - smoothstep(0.70, 0.97, px.y / h));
    float foot = 0.17 * halo(v, 0.26 * pitch) * across;
    float fade = mix(1.15, 0.713, rear);
    float opacity = coverage * mix(0.97, 0.9025, rear);
    return mix(under, glass * fade, opacity) + tint * fade * ((bloom + beam) * spill + foot + mirror);
}

vec3 spectrum_city(vec2 p, vec2 st) {
    float h = frame.y;
    float span = min(frame.x, 2.10 * h);
    vec2 px = vec2(p.x * min(frame.x, h), st.y * h);
    float u = px.x / span + 0.5;
    vec3 tint = city_tint(sat((u - 0.07) / 0.86));
    float sky = halo(p.y + 0.022, 0.29) * halo(p.x, 0.68);
    vec3 mist = vec3(0.007, 0.009, 0.031) + vec3(0.041, 0.028, 0.091) * sky
             + tint * (0.125 * sky + 0.115 * halo(st.y - 0.427, 0.133) * halo(p.x, 0.74));
    vec3 far_row = city_row(mist, px, span, 1.0);
    vec3 near_row = city_row(far_row, px, span, 0.0);

    // Trace the PCM waveform along the foot of the installation.
    float gate = smoothstep(0.016, 0.134, u) * (1.0 - smoothstep(0.866, 0.984, u));
    float floor_y = 0.245 + 0.363 * sq(u - 0.5) + 0.013 * signalAt(u);
    float strand = (st.y - floor_y) * h;
    float width = clamp(0.65 + 0.27 * fwidth(strand), 0.92, 2.25);
    vec3 trace = (tint + vec3(0.40)) * gate * (halo(strand, width) * (0.26 + 0.62 * frame.w)
              + 0.07 * halo(strand, 0.014 * h));
    vec3 color = near_row + trace;
    return color / (vec3(0.636) + 0.655 * color);
}
