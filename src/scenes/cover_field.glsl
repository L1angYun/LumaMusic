// The neutral tint keeps black-and-white artwork luminous without amplifying
// small color errors in near-black samples.
vec3 cover_tint(vec3 rgb) {
    float peak = max(rgb.r, max(rgb.g, rgb.b));
    float chroma = peak - min(rgb.r, min(rgb.g, rgb.b));
    return mix(vec3(0.67, 0.79, 0.99), rgb / max(peak, 0.13),
               0.16 + 0.74 * smoothstep(0.035, 0.32, chroma));
}

// A bright selvedge, translucent fabric to one side and fine, unequally
// spaced threads. Fade the threads as their pitch approaches two pixels.
float cover_sheet(float d, float pitch, float pixel) {
    float n = d / pitch;
    float phase = n - 0.046 * n * n;
    float offset = (fract(phase + 0.5) - 0.5) * pitch;
    float rate = abs(1.0 - 0.092 * n) * 1.25 * pixel / pitch;
    float aa = 0.81 * pixel;
    float thread = exp2(-sq(offset / max(0.00215, aa * 0.735)))
               * (1.0 - smoothstep(0.225, 0.5, rate));
    float weight = exp2(-sq(n / 4.3)) * (0.72 - 0.25 * smoothstep(-0.45, 0.45, n));
    float core = exp2(-sq(d / max(0.0033, aa)));
    float veil = smoothstep(-0.21, 0.32, -n) * exp2(-0.54 * max(0.0, -n));
    return weight * (0.079 + 0.216 * thread) + 0.128 * core
         + 0.096 * exp2(-sq(d / 0.025)) + 0.284 * veil;
}

// Landscape now-playing panel, bottom-left origin, display RGB.
vec3 cover_field(vec2 st) {
    float x = st.x;
    float y = st.y;
    float pixel = 1.0 / max(frame.y, 1.0);
    float clock = frame.z * 0.145;
    vec3 soft = cover_tint(mix(palette[0], palette[1], 0.65));
    vec3 hot = cover_tint(mix(palette[2], palette[1], 0.10));
    vec3 glint = mix(soft, vec3(1.0, 0.98, 1.0), 0.45);

    // Audio displaces only the path. Its exposure and the pool of light
    // behind the record are independent of the audio envelope.
    float u = x + 0.008 * sin(7.6 * x + 0.9 * clock) + 0.00047 * levels.x;
    float spine = 0.198 + 0.063 * sin(11.9 * u + 0.35 + 0.22 * sin(clock))
              + 0.390 * smoothstep(0.364, 0.747, u) + 0.524 * smoothstep(0.732, 1.032, u)
              + 0.017 * sin(8.1 * x - 0.87 * clock + 0.4) + 0.00082 * levels.y;
    float d = y - spine;
    float fold = 0.21 * sin(13.1 * x - 5.21 + 0.19 * sin(0.63 * clock));
    float rim = d - 0.637 * fold;
    float pitch_a = 0.037 + 0.017 * cos(17.0 * x - 2.9 + 0.75 * sin(clock));
    float pitch_b = 0.031 + 0.009 * sin(16.0 * x - 1.2);
    vec3 first = mix(soft, hot, 0.126 * smoothstep(0.36, 0.69, x))
              * cover_sheet(rim, pitch_a, pixel);
    vec3 second = hot * 0.84 * cover_sheet(-d - 0.62 * fold, pitch_b, pixel);
    vec3 shine = glint * (0.069 * exp2(-sq((rim + 0.015) / 0.06))
              + 0.138 * exp2(-sq(rim / max(0.0038, 0.81 * pixel))));
    vec3 glow = mix(soft, hot, smoothstep(0.4, 0.83, x)) * 0.097 * exp2(-sq((d - 0.03) / 0.30));

    vec3 paper = vec3(0.048, 0.059, 0.089) * (0.84 + 0.26 * exp2(-sq((y - 0.38) / 0.42)))
              + 0.12 * palette[3];
    vec3 back = soft * 0.20 * exp2(-sq((x - 0.705) / 0.226) - sq((y - 0.64) / 0.51));
    vec3 front = hot * 0.148 * exp2(-sq((x - 0.885) / 0.249) - sq((y - 0.41) / 0.61));
    float lower = d + 0.195 - 0.069 * cos(15.0 * x - 0.36 * clock);
    vec3 echo = mix(soft, hot, 0.26) * smoothstep(0.08, 0.58, x)
             * (0.068 * exp2(-sq(lower / 0.077)) + 0.038 * exp2(-sq(lower / 0.019))
              + 0.041 * exp2(-sq((lower + 0.026) / 0.006)));

    // Leave a faint trace under the glass controls and reserve the brightest
    // crossing for the gap between the title and the artwork.
    float reveal = 0.161 + 0.839 * smoothstep(0.369, 0.619, x);
    vec3 color = paper + back + front + echo + reveal * (glow + first + second + shine);
    float luma = dot(color, vec3(0.21, 0.72, 0.07));
    return color / (vec3(1.0 + 0.17 * sq(luma)) + 0.34 * color);
}
