pub fn extract(img: &image::RgbaImage) -> [[f32; 3]; 4] {
    type Rgb = [f32; 3];

    fn luma([r, g, b]: Rgb) -> f32 {
        0.2126 * r + 0.7152 * g + 0.0722 * b
    }

    fn chroma([r, g, b]: Rgb) -> f32 {
        r.max(g).max(b) - r.min(g).min(b)
    }

    // 分层抖动采样，最多读取 16384 个像素。
    let (w, h) = img.dimensions();
    let (nx, ny) = (w.min(128), h.min(128));
    let mut hist = [[0u32; 4]; 512];
    let mut seed = 0x9e3779b9u32;
    let coord = |i: u32, n: u32, len: u32, jitter: u32| {
        (((i as u64 * 65536 + jitter as u64) * len as u64) / (n as u64 * 65536)) as u32
    };

    for j in 0..ny {
        for i in 0..nx {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            let x = coord(i, nx, w, seed & 65535);
            let y = coord(j, ny, h, seed >> 16);
            let [r, g, b, a] = img.get_pixel(x, y).0.map(u32::from);
            let k = ((r >> 5) << 6 | (g >> 5) << 3 | (b >> 5)) as usize;
            let bin = &mut hist[k];
            bin[0] += r * a;
            bin[1] += g * a;
            bin[2] += b * a;
            bin[3] += a;
        }
    }

    // 量化桶保留透明度加权的真实 sRGB 均值。
    let colors: Vec<(Rgb, f32)> = hist
        .into_iter()
        .filter(|v| v[3] != 0)
        .map(|[r, g, b, a]| {
            let c = [r, g, b].map(|v| v as f32 / (255 * a) as f32);
            (c, (a as f32).sqrt())
        })
        .collect();

    if colors.is_empty() {
        return [[0.0; 3]; 4];
    }

    let peak = colors.iter().map(|v| v.1).fold(0.0_f32, f32::max);
    let mut out = [[0.0_f32; 3]; 4];

    for i in 0..3 {
        let mut best = 0.0;
        for &(c @ [r, g, b], weight) in &colors {
            if weight < peak * 0.04 {
                continue;
            }
            let sat = chroma(c);
            let d = out[..i]
                .iter()
                .map(|&p| {
                    (r - p[0]).powi(2)
                        + (g - p[1]).powi(2)
                        + (b - p[2]).powi(2)
                        + (luma(c) - luma(p)).powi(2)
                })
                .fold(4.0_f32, f32::min)
                .sqrt();

            if d < 0.08 {
                continue;
            }
            let opposite = (-(r - b) * (out[0][0] - out[0][2])).max(0.0);
            let score = match i {
                0 => weight * (1.0 + 0.45 * sat),
                1 => weight * d * (1.0 + 0.7 * sat + 0.6 * opposite),
                _ => weight.sqrt() * d * (0.18 + sat) * (0.7 + luma(c)),
            };
            if score > best {
                best = score;
                out[i] = c;
            }
        }

        if best == 0.0 {
            out[i] = match i {
                1 if luma(out[0]) > 0.45 => out[0].map(|v| v * 0.65),
                1 => out[0].map(|v| v + (1.0 - v) * 0.18),
                _ => *out[..2]
                    .iter()
                    .max_by(|&&a, &&b| (chroma(a) + luma(a)).total_cmp(&(chroma(b) + luma(b))))
                    .unwrap(),
            };
        }
    }

    let dark = colors
        .iter()
        .filter(|v| v.1 >= peak * 0.12)
        .min_by(|a, b| luma(a.0).total_cmp(&luma(b.0)))
        .map_or(out[0], |v| v.0);
    let scale = 0.7_f32.min(0.18 / dark.into_iter().fold(0.001, f32::max));
    out[3] = dark.map(|v| v * scale);
    out
}

#[cfg(test)]
mod tests {
    use super::extract;
    use image::{Rgba, RgbaImage};

    #[test]
    fn grayscale_and_empty() {
        assert_eq!(extract(&RgbaImage::new(0, 0)), [[0.0; 3]; 4]);
        let img = RgbaImage::from_fn(256, 1, |x, _| {
            let v = x as u8;
            Rgba([v, v, v, 255])
        });
        for [r, g, b] in extract(&img) {
            assert!(r == g && g == b && (0.0..=1.0).contains(&r));
        }
    }

    #[test]
    fn warm_cool_and_alpha() {
        let img = RgbaImage::from_fn(4, 1, |x, _| {
            Rgba(match x {
                0 | 1 => [255, 40, 0, 255],
                2 => [0, 60, 255, 255],
                _ => [0, 255, 0, 0],
            })
        });
        let p = extract(&img);
        assert!(p[0][0] > 0.9 && p[1][2] > 0.9);
        assert!(p[3].iter().all(|&v| v <= 0.181));
    }
}
