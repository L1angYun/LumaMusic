// Polar night. Fold the view at the shoreline so a single evaluation of the
// luminous sheets also supplies the broken reflection in the foreground.
fn aurora(p: vec2f, st: vec2f) -> vec3f {
    let clock = scene.frame.z * 0.11;
    let sx = (st.x - 0.5) * 1.26 + p.x * 0.22;
    let altitude = st.y - 0.322;
    let pixel = 1.0 / scene.frame.y;
    var x = sx;
    var h = altitude;
    var reflection = 1.0;
    var stars = 0.0;

    if altitude < 0.0 {
        // Short horizontal ripples stretch and fragment the reflected rays.
        let depth = -altitude;
        let swell = sin(10.0 * x - 1.7 * clock + 54.0 * depth);
        let wavelet = noise1(423.0 * depth + 1.1 * swell + 0.95 * clock) - 0.5;
        let chop = noise1(184.0 * depth + 1.8 * sin(17.0 * x + 1.2 * clock)
                       - 0.8 * clock) - 0.5;
        let rough = smoothstep(0.0, 0.106, depth);
        h = depth * 1.84 + rough * (0.091 * wavelet + 0.077 * chop);
        x += rough * (0.034 * chop + 0.009 * swell);
        reflection = (0.51 + 0.32 * wavelet - 0.21 * chop)
                   * (1.0 - 0.80 * smoothstep(0.103, 0.267, depth));
    } else {
        // Sparse stationary points remain fixed behind the moving curtains.
        let grid = p * 21.0;
        let cell = floor(grid);
        let seed = hash2(cell);
        let delta = fract(grid) - vec2f(0.16)
                  - 0.68 * vec2f(hash2(cell + vec2f(5.1)), hash2(cell - vec2f(8.2)));
        let radius = clamp(14.0 / min(scene.frame.x, scene.frame.y), 0.013, 0.062);
        stars = exp2(-dot(delta, delta) / sq(radius)) * smoothstep(0.83, 1.0, seed)
              * smoothstep(0.06, 0.28, h);
    }

    let sky = mix(vec3f(0.019, 0.021, 0.088), vec3f(0.135, 0.205, 0.353),
                  halo(h, 0.195));
    var color = sky + vec3f(0.091, 0.052, 0.158) * halo(x + 0.34, 0.43) * halo(h, 0.19)
              + vec3f(0.67, 0.79, 0.99) * stars;
    let band = spectrum(0.048 + 0.90 * st.x);
    let tilt = x + (x - 0.27) * (0.19 * h + 0.048 * h * h);
    let violet = vec3f(0.67, 0.29, 1.0);

    // The more distant arc has a low, diffuse edge and slower drift.
    let arc = 0.133 + 0.056 * sin(4.18 * tilt + 1.8 - 0.39 * clock)
            + 0.034 * sin(8.3 * tilt + 0.7 + 0.46 * clock) + 0.012 * scene.levels.y;
    let far_d = h - arc;
    let far_light = mix(vec3f(0.073, 0.79, 0.68), violet,
                        0.5 + 0.42 * sin(5.4 * tilt + 0.71 * clock));
    color += far_light * (0.15 * halo(far_d, 0.047)
          + (0.17 + 0.15 * noise1(62.0 * tilt + clock)) * smoothstep(-0.012, 0.037, far_d)
          * exp2(-11.0 * max(far_d, 0.0)));

    // A folded lower edge, with independent slow motion at each scale.
    let q = tilt + 0.047 * sin(9.7 * tilt + 0.4 + 0.62 * sin(clock));
    let fold = 5.1 * q + 0.60 * sin(4.35 * q - 0.4 - 0.65 * clock) + 0.22;
    let base = 0.241 + 0.083 * sin(fold + 0.24 * sin(clock))
             + 0.039 * sin(11.5 * q - 0.23 + 0.68 * clock)
             + 0.025 * cos(15.9 * q - 1.4 - 0.87 * clock)
             + tilt * (0.064 * tilt - 0.072) + 0.015 * band;
    let d = h - base;
    let ray = tilt + 0.023 * sin(11.6 * tilt + 0.73 * clock)
            + 0.004 * sin(35.8 * tilt - 0.61 * clock);
    // Resolve narrow shafts to their mean before they become subpixel.
    let footprint = fwidth(ray);
    let wisps = noise1(43.0 * ray - 0.93 * clock);
    let fine = mix(noise1(184.0 * ray + clock), 0.5, smoothstep(0.36, 1.0, 184.0 * footprint));
    let hair = mix(noise1(413.0 * ray - 1.5 * clock), 0.5, smoothstep(0.36, 1.0, 413.0 * footprint));
    let rise = max(d, 0.0) / (0.143 + 0.095 * wisps + 0.047 * band + 0.014 * scene.levels.x);
    let shafts = 0.42 + 0.29 * wisps + 0.38 * fine + 0.21 * sq(hair);
    let density = (0.79 + 0.21 * cos(8.7 * q + 0.53 * clock))
                * (1.0 - 0.59 * smoothstep(0.48, 0.94, abs(tilt)));
    let mint = mix(vec3f(0.108, 1.0, 0.57), vec3f(0.13, 0.74, 1.0),
                   smoothstep(-0.23, 0.47, q + 0.1 * sin(6.5 * q - 0.5 * clock)));
    let curtain = mix(mint, violet, smoothstep(0.12, 1.05, rise + 0.39 * smoothstep(0.12, 0.61, q)));
    let body = smoothstep(-0.013, 0.045, d) * exp2(-1.86 * rise);
    color += density * (mint * (0.21 * halo(d - 0.012, 0.073) + 0.14 * halo(d, 0.015))
           + curtain * shafts * body * 1.14);

    // Dark low headlands frame the open center of the water.
    if abs(altitude) < 0.10 {
        let bank = 0.003 + smoothstep(0.06, 0.82, abs(sx))
                 * (0.011 + 0.041 * noise1(7.3 * sx + 5.2) + 0.01 * noise1(36.0 * sx));
        let shore = bank + 0.003 * noise1(125.0 * sx + 1.2);
        let land = vec3f(0.016, 0.028, 0.068);
        color = mix(land, color, smoothstep(shore - pixel, shore + pixel, h));
    }
    color *= reflection;
    return color / (vec3f(1.0) + 0.19 * color);
}
