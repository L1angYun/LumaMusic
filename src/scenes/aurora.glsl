// Polar night. Fold the view at the shoreline so a single evaluation of the
// luminous sheets also supplies the broken reflection in the foreground.
vec3 aurora(vec2 p, vec2 st) {
    float clock = frame.z * 0.11;
    float sx = (st.x - 0.5) * 1.26 + p.x * 0.22;
    float altitude = st.y - 0.322;
    float pixel = 1.0 / frame.y;
    float x = sx;
    float h = altitude;
    float reflection = 1.0;
    float stars = 0.0;

    if (altitude < 0.0) {
        // Short horizontal ripples stretch and fragment the reflected rays.
        float depth = -altitude;
        float swell = sin(10.0 * x - 1.7 * clock + 54.0 * depth);
        float wavelet = noise(423.0 * depth + 1.1 * swell + 0.95 * clock) - 0.5;
        float chop = noise(184.0 * depth + 1.8 * sin(17.0 * x + 1.2 * clock)
                       - 0.8 * clock) - 0.5;
        float rough = smoothstep(0.0, 0.106, depth);
        h = depth * 1.84 + rough * (0.091 * wavelet + 0.077 * chop);
        x += rough * (0.034 * chop + 0.009 * swell);
        reflection = (0.51 + 0.32 * wavelet - 0.21 * chop)
                   * (1.0 - 0.80 * smoothstep(0.103, 0.267, depth));
    } else {
        // Sparse stationary points remain fixed behind the moving curtains.
        vec2 grid = p * 21.0;
        vec2 cell = floor(grid);
        float seed = hash(cell);
        vec2 delta = fract(grid) - vec2(0.16)
                  - 0.68 * vec2(hash(cell + vec2(5.1)), hash(cell - vec2(8.2)));
        float radius = clamp(14.0 / min(frame.x, frame.y), 0.013, 0.062);
        stars = exp2(-dot(delta, delta) / sq(radius)) * smoothstep(0.83, 1.0, seed)
              * smoothstep(0.06, 0.28, h);
    }

    vec3 sky = mix(vec3(0.019, 0.021, 0.088), vec3(0.135, 0.205, 0.353),
                  halo(h, 0.195));
    vec3 color = sky + vec3(0.091, 0.052, 0.158) * halo(x + 0.34, 0.43) * halo(h, 0.19)
              + vec3(0.67, 0.79, 0.99) * stars;
    float band = spectrum(0.048 + 0.90 * st.x);
    float tilt = x + (x - 0.27) * (0.19 * h + 0.048 * h * h);
    vec3 violet = vec3(0.67, 0.29, 1.0);

    // The more distant arc has a low, diffuse edge and slower drift.
    float arc = 0.133 + 0.056 * sin(4.18 * tilt + 1.8 - 0.39 * clock)
            + 0.034 * sin(8.3 * tilt + 0.7 + 0.46 * clock) + 0.012 * levels.y;
    float far_d = h - arc;
    vec3 far_light = mix(vec3(0.073, 0.79, 0.68), violet,
                        0.5 + 0.42 * sin(5.4 * tilt + 0.71 * clock));
    color += far_light * (0.15 * halo(far_d, 0.047)
          + (0.17 + 0.15 * noise(62.0 * tilt + clock)) * smoothstep(-0.012, 0.037, far_d)
          * exp2(-11.0 * max(far_d, 0.0)));

    // A folded lower edge, with independent slow motion at each scale.
    float q = tilt + 0.047 * sin(9.7 * tilt + 0.4 + 0.62 * sin(clock));
    float fold = 5.1 * q + 0.60 * sin(4.35 * q - 0.4 - 0.65 * clock) + 0.22;
    float base = 0.241 + 0.083 * sin(fold + 0.24 * sin(clock))
             + 0.039 * sin(11.5 * q - 0.23 + 0.68 * clock)
             + 0.025 * cos(15.9 * q - 1.4 - 0.87 * clock)
             + tilt * (0.064 * tilt - 0.072) + 0.015 * band;
    float d = h - base;
    float ray = tilt + 0.023 * sin(11.6 * tilt + 0.73 * clock)
            + 0.004 * sin(35.8 * tilt - 0.61 * clock);
    // Resolve narrow shafts to their mean before they become subpixel.
    float footprint = fwidth(ray);
    float wisps = noise(43.0 * ray - 0.93 * clock);
    float fine = mix(noise(184.0 * ray + clock), 0.5, smoothstep(0.36, 1.0, 184.0 * footprint));
    float hair = mix(noise(413.0 * ray - 1.5 * clock), 0.5, smoothstep(0.36, 1.0, 413.0 * footprint));
    float rise = max(d, 0.0) / (0.143 + 0.095 * wisps + 0.047 * band + 0.014 * levels.x);
    float shafts = 0.42 + 0.29 * wisps + 0.38 * fine + 0.21 * sq(hair);
    float density = (0.79 + 0.21 * cos(8.7 * q + 0.53 * clock))
                * (1.0 - 0.59 * smoothstep(0.48, 0.94, abs(tilt)));
    vec3 mint = mix(vec3(0.108, 1.0, 0.57), vec3(0.13, 0.74, 1.0),
                   smoothstep(-0.23, 0.47, q + 0.1 * sin(6.5 * q - 0.5 * clock)));
    vec3 curtain = mix(mint, violet, smoothstep(0.12, 1.05, rise + 0.39 * smoothstep(0.12, 0.61, q)));
    float body = smoothstep(-0.013, 0.045, d) * exp2(-1.86 * rise);
    color += density * (mint * (0.21 * halo(d - 0.012, 0.073) + 0.14 * halo(d, 0.015))
           + curtain * shafts * body * 1.14);

    // Dark low headlands frame the open center of the water.
    if (abs(altitude) < 0.10) {
        float bank = 0.003 + smoothstep(0.06, 0.82, abs(sx))
                 * (0.011 + 0.041 * noise(7.3 * sx + 5.2) + 0.01 * noise(36.0 * sx));
        float shore = bank + 0.003 * noise(125.0 * sx + 1.2);
        vec3 land = vec3(0.016, 0.028, 0.068);
        color = mix(land, color, smoothstep(shore - pixel, shore + pixel, h));
    }
    color *= reflection;
    return color / (vec3(1.0) + 0.19 * color);
}
