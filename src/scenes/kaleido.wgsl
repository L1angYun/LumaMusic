// Fold a rotating octagon into one half-petal, without an angular seam at the origin.
fn kaleidoFold(p: vec2f, spin: f32) -> vec2f {
    let axis = vec2f(cos(spin), sin(spin));
    let q = abs(vec2f(dot(p, axis), dot(p, vec2f(-axis.y, axis.x))));
    let wedge = vec2f(max(q.x, q.y), min(q.x, q.y));
    return vec2f(dot(wedge, vec2f(0.92387953, 0.38268343)),
                 abs(dot(wedge, vec2f(0.38268343, -0.92387953))));
}

// The shoulders, table and crown share a girdle. The rim absorbs light on
// one side and catches the key light on the other, above a soft cast shadow.
fn kaleidoPane(under: vec3f, q: vec2f, cuts: vec3f, width: f32,
               body: vec3f, fire: vec3f, key: f32, aa: f32) -> vec3f {
    let root = (q.x - cuts.x) / (cuts.y - cuts.x);
    let tip = (cuts.z - q.x) / (cuts.z - cuts.y);
    let flank = min(root, tip);
    let d = width * (flank + 0.24 * flank * (1.0 - sat(flank))) - q.y;
    let shade = 1.0 - 0.66 * halo(d, 0.010);
    if (d <= -aa) {
        return under * shade;
    }
    let side = sat(q.y / width);
    let table = width * min(root - 0.40 - 0.60 * side, tip - 0.46 - 0.54 * side);
    let facetCut = q.x - cuts.y + width * (1.0 - side) * 0.32;
    let crown = smoothstep(-aa, aa, facetCut);
    let inset = smoothstep(-aa, aa, table);
    let glint = sq(sat(0.65 * key + 0.55 * side));

    var glass = mix(body, fire, 0.10 + 0.47 * crown + 0.23 * glint);
    glass *= 0.36 + 0.29 * key + 0.21 * side + 0.19 * crown;
    let face = mix(body, fire, 0.12 + 0.48 * side + 0.26 * (1.0 - crown));
    glass = mix(glass, face * (0.49 + 0.46 * key + 0.30 * sat(tip) - 0.22 * side), inset);
    // A smaller inverted pair of cuts refracts the far side of each pane.
    let keel = width * min(root - 0.64 + 0.40 * side, tip - 0.77 + 0.58 * side);
    let split = smoothstep(-aa, aa, keel);
    let fold = smoothstep(-aa, aa, width * (side - 0.83 * sat(flank) + 0.32 * sat(root)));
    glass *= (0.36 + 0.36 * crown + 0.31 * side) + inset * (0.48 * split - 0.24 * fold);
    glass += 0.15 * under + fire * (0.20 * halo(facetCut, 0.004) + 0.08 * halo(q.y, 0.004));
    glass += fire * inset * (0.35 * halo(keel, 0.0045) + 0.17 * glint * split);
    let gleam = width * (tip + 0.44 * side - 0.83 - 0.35 * key);
    let flare = halo(gleam, max(aa, 0.0023)) * inset;
    glass += mix(fire, vec3f(1.0), 0.69) * (0.57 * flare * (0.26 + 0.74 * key));
    let bevel = halo(table, max(aa, 0.0014)) * (0.14 + 0.48 * glint);
    let rim = halo(d - 0.0036, max(aa, 0.0012)) * (0.18 + 0.69 * key);
    let detail = 1.0 - smoothstep(0.003, 0.012, aa);
    glass += detail * mix(fire, vec3f(1.0), 0.46) * (bevel + rim);
    let lead = smoothstep(0.0, 0.005 + aa, d);
    glass *= 0.22 + 0.78 * lead;
    return mix(under * shade, glass, smoothstep(-aa, aa, d));
}

fn kaleido(p: vec2f, st: vec2f) -> vec3f {
    let aa = max(0.00025, 0.85 / min(scene.frame.x, scene.frame.y));
    let clock = scene.frame.z;
    let spin = 0.037 * clock;
    let breath = sin(0.29 * clock);
    let r = length(p);
    let key = sat(0.56 + dot(p, vec2f(-0.31, 0.33)) / max(r, 0.036));
    let cool = kaleidoFold(p, spin + 0.39269908);
    let warm = kaleidoFold(p, spin + 0.051 * breath);
    let heart = kaleidoFold(p, spin + 0.39269908 - 0.078 * breath);
    let vault = kaleidoFold(p, -0.014 * clock + 0.13);

    // Open each tier with a different band, leaving the exposure fixed.
    let low = sat(0.56 * scene.levels.x + 0.44 * spectrum(0.14));
    let middle = sat(0.56 * scene.levels.y + 0.44 * spectrum(0.42));
    let upper = sat(0.56 * scene.levels.z + 0.44 * spectrum(0.71));
    let reach = 0.344 + 0.026 * low + 0.004 * breath;
    let coral = vec3f(1.0, 0.205, 0.17);
    let gold = vec3f(1.0, 0.765, 0.416);
    let aqua = vec3f(0.26, 0.99, 0.95);
    let blue = vec3f(0.079, 0.275, 0.84);

    // Translucent arches behind the rosette drift in the opposite direction.
    let arch = length(vault - vec2f(0.302, -0.242)) - 0.407;
    let fan = sat(1.0 - 2.41421356 * vault.y / max(vault.x, 0.04));
    var c = vec3f(0.018, 0.026, 0.066);
    c += mix(vec3f(0.085, 0.055, 0.13), vec3f(0.016, 0.19, 0.26), fan)
       * halo(r - 0.31, 0.28) * (0.40 + 0.60 * key);
    c += blue * (0.090 * halo(arch, 0.041) + 0.090 * halo(arch, max(aa, 0.002)));
    let lancet = vault.x - 0.49 + 1.8 * vault.y;
    let arcLight = halo(lancet, 0.045) + 0.50 * halo(lancet, max(aa, 0.002));
    c += mix(coral, aqua, key) * (0.086 * arcLight + 0.060 * halo(vault.y, 0.026))
       * halo(r - 0.41, 0.19);
    c += aqua * 0.095 * halo(length(cool - vec2f(reach, 0.0)), 0.067);
    let ring = r - 0.308;
    let pin = length(warm - vec2f(0.308, 0.0));
    c += gold * ((0.052 + 0.13 * key) * halo(ring, max(aa, 0.0011))
       + 0.22 * halo(pin, 0.018) + 0.56 * halo(pin, max(aa, 0.004)));

    let foil = length(warm - vec2f(0.229, -0.146)) - 0.167;
    c += mix(coral, gold, key) * (0.19 * halo(foil, 0.012) + 0.37 * halo(foil, max(aa, 0.0012)))
       * smoothstep(0.191, 0.245, r);
    c = kaleidoPane(c, cool, vec3f(0.051, 0.228, reach), 0.069 + 0.008 * low,
                    blue, aqua, key, aa);
    c = kaleidoPane(c, warm, vec3f(0.034, 0.166, 0.257 + 0.025 * middle),
                    0.054 + 0.007 * middle, coral, gold, 0.92 - 0.62 * key, aa);
    c = kaleidoPane(c, heart, vec3f(0.016, 0.095, 0.149 + 0.015 * upper),
                    0.030 + 0.004 * upper, vec3f(0.024, 0.37, 0.51), aqua, key, aa);

    // A small, flat-cut opal covers the meeting point of the petals.
    let jewel = heart.x - 0.045;
    let facet = sat(2.41421356 * heart.y / max(heart.x, 0.003));
    let opal = mix(gold, vec3f(1.0, 0.96, 0.83), 0.45 + 0.45 * key);
    let seat = mix(coral * (0.46 + 0.50 * facet), opal, 0.22 + 0.48 * key);
    c = mix(c, seat, 1.0 - smoothstep(-aa, aa, jewel));
    let star = smoothstep(-aa, aa, 0.016 - 0.36 * heart.x - 1.55 * heart.y);
    c = mix(c, opal * (0.58 + 0.33 * facet + 0.48 * star), 1.0 - smoothstep(-aa, aa, jewel + 0.010));
    c += (opal + aqua) * 0.49 * halo(r, 0.015);
    c += gold * (0.25 * halo(jewel, max(aa, 0.0015)) + 0.11 * halo(r, 0.077));
    c += mix(blue, coral, smoothstep(0.20, 0.30, warm.x)) * 0.18 * halo(pin, 0.057);
    c *= 0.52 + 0.48 * smoothstep(0.135, 0.244, st.y);
    // Soft shoulder for overlapping highlights; keep the RGB ratios intact.
    let peak = max(c.r, max(c.g, c.b));
    let excess = max(0.0, peak - 0.80);
    return c * (1.0 - sq(excess) / (max(peak, 0.80) * (excess + 0.20)));
}
