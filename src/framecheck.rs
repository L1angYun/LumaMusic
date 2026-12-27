//! Quantify whole-window luminance changes inside our own renderer.
//! Readbacks are only active with --snapshot PATH --frames N (muted, no library writes).
#[derive(Default)]
pub(crate) struct Probe {
    pub target: usize,
    pub frames: usize,
    size: [usize; 2],
    last: Vec<u8>,
    resizes: usize,
    max_changed: f32,
    max_diff: f32,
    max_black: f32,
    max_coverage: f32,
    flashes: usize,
}
impl Probe {
    pub fn new(n: usize) -> Self {
        Self {
            target: n.clamp(1, 600),
            ..Default::default()
        }
    }
    pub fn sample(&mut self, image: &egui::ColorImage) -> bool {
        self.frames += 1;
        if self.target == 1 {
            return true;
        }
        let [w, h] = image.size;
        // Sample once per 4x4 pixels. Only one previous sample is retained.
        let bytes: Vec<u8> = image
            .pixels
            .chunks(w)
            .step_by(4)
            .flat_map(|row| row.iter().step_by(4).flat_map(|p| p.to_array()))
            .collect();
        if self.size != image.size {
            self.resizes += usize::from(!self.last.is_empty());
            self.size = image.size;
            self.last.clear();
        }
        if let Some(d) = compare(&self.last, &bytes, w.div_ceil(4), h.div_ceil(4)) {
            self.max_changed = self.max_changed.max(d.changed);
            self.max_diff = self.max_diff.max(d.mean_diff);
            self.max_black = self.max_black.max(d.near_black);
            self.max_coverage = self.max_coverage.max(d.region_coverage);
            self.flashes += usize::from(d.region_coverage >= 0.75 && d.changed >= 0.5);
        }
        self.last = bytes;
        self.frames >= self.target
    }
    pub fn stats(&self) -> String {
        format!(
            "frames={} resizes={} flashes={} max_changed={:.6} max_mean_diff={:.4} max_near_black={:.6} max_region_coverage={:.6}",
            self.frames,
            self.resizes,
            self.flashes,
            self.max_changed,
            self.max_diff,
            self.max_black,
            self.max_coverage
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Delta {
    /// 亮度绝对差超过 10 的像素占比，范围 [0, 1]。
    pub changed: f32,

    /// 全部像素的平均亮度绝对差，范围 [0, 255]。
    pub mean_diff: f32,

    /// 当前帧亮度不超过 10 的像素占比，范围 [0, 1]。
    pub near_black: f32,

    /// 8×6 网格中，变化像素达到区域面积 25% 的区域占比。
    pub region_coverage: f32,
}

const GRID_COLS: usize = 8;
const GRID_ROWS: usize = 6;
const SCALE: u32 = 10_000;
const CHANGE_THRESHOLD: u32 = 10 * SCALE;
const BLACK_THRESHOLD: u32 = 10 * SCALE;

/// Rec.709 加权亮度，保留定点精度。
/// 假定快照 RGB 已表示最终显示颜色，忽略 Alpha。
#[inline]
fn luma(pixel: &[u8]) -> u32 {
    2126 * pixel[0] as u32 + 7152 * pixel[1] as u32 + 722 * pixel[2] as u32
}

/// 比较连续两帧紧密排列的 RGBA8 快照。
/// a 为上一帧，b 为当前帧。
/// 尺寸为零、长度不匹配或尺寸计算溢出时返回 None。
///
/// near_black 仅描述当前帧的亮度分布。
/// 判断闪烁时应结合 changed、mean_diff 和 region_coverage，
/// 避免将静态黑背景或局部动画误判为全窗闪烁。
pub fn compare(a: &[u8], b: &[u8], width: usize, height: usize) -> Option<Delta> {
    let pixels = width.checked_mul(height)?;
    let bytes = pixels.checked_mul(4)?;

    if pixels == 0 || a.len() != bytes || b.len() != bytes {
        return None;
    }

    let cols = width.min(GRID_COLS);
    let rows = height.min(GRID_ROWS);
    let stride = width * 4;

    let mut changed = 0usize;
    let mut near_black = 0usize;
    let mut diff_sum = 0u128;

    let mut region_changed = [0usize; GRID_COLS * GRID_ROWS];
    let mut region_total = [0usize; GRID_COLS * GRID_ROWS];

    for (y, (row_a, row_b)) in a
        .chunks_exact(stride)
        .zip(b.chunks_exact(stride))
        .enumerate()
    {
        let region_y = y * rows / height;

        for (x, (pa, pb)) in row_a
            .as_chunks::<4>()
            .0
            .iter()
            .zip(row_b.as_chunks::<4>().0)
            .enumerate()
        {
            let region_x = x * cols / width;
            let region = region_y * cols + region_x;

            let prev = luma(pa);
            let curr = luma(pb);
            let diff = prev.abs_diff(curr);

            diff_sum += diff as u128;
            region_total[region] += 1;

            if diff > CHANGE_THRESHOLD {
                changed += 1;
                region_changed[region] += 1;
            }

            if curr <= BLACK_THRESHOLD {
                near_black += 1;
            }
        }
    }

    let region_count = cols * rows;

    // 每个区域至少 25% 的像素发生变化才计入覆盖率，
    // 防止零星噪声使全窗变化占比虚高。
    let active_regions = (0..region_count)
        .filter(|&i| region_changed[i] >= region_total[i].div_ceil(4))
        .count();

    Some(Delta {
        changed: changed as f32 / pixels as f32,
        mean_diff: (diff_sum as f64 / pixels as f64 / SCALE as f64) as f32,
        near_black: near_black as f32 / pixels as f32,
        region_coverage: active_regions as f32 / region_count as f32,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn gray(value: u8, pixels: usize) -> Vec<u8> {
        [value, value, value, 255].repeat(pixels)
    }

    fn approx_eq(actual: f32, expected: f32) {
        assert!(
            (actual - expected).abs() < 1e-5,
            "actual={actual}, expected={expected}"
        );
    }

    #[test]
    fn static_black_is_not_flicker() {
        let frame = gray(0, 80 * 60);
        let d = compare(&frame, &frame, 80, 60).unwrap();

        assert_eq!(d.changed, 0.0);
        assert_eq!(d.mean_diff, 0.0);
        assert_eq!(d.near_black, 1.0);
        assert_eq!(d.region_coverage, 0.0);
    }

    #[test]
    fn full_window_blackout() {
        let a = gray(255, 80 * 60);
        let b = gray(0, 80 * 60);
        let d = compare(&a, &b, 80, 60).unwrap();

        assert_eq!(d.changed, 1.0);
        assert_eq!(d.mean_diff, 255.0);
        assert_eq!(d.near_black, 1.0);
        assert_eq!(d.region_coverage, 1.0);
    }

    #[test]
    fn strict_change_threshold() {
        let a = gray(0, 2);
        let b = vec![10, 10, 10, 255, 11, 11, 11, 255];
        let d = compare(&a, &b, 2, 1).unwrap();

        assert_eq!(d.changed, 0.5);
        assert_eq!(d.mean_diff, 10.5);
        assert_eq!(d.near_black, 0.5);
        assert_eq!(d.region_coverage, 0.5);
    }

    #[test]
    fn local_animation_on_black_background() {
        let a = gray(0, 80 * 60);
        let mut b = a.clone();

        // 仅左上角一个 10×10 区域变白。
        for y in 0..10 {
            for x in 0..10 {
                let i = (y * 80 + x) * 4;
                b[i..i + 3].fill(255);
            }
        }

        let d = compare(&a, &b, 80, 60).unwrap();

        approx_eq(d.changed, 1.0 / 48.0);
        approx_eq(d.mean_diff, 255.0 / 48.0);
        approx_eq(d.near_black, 47.0 / 48.0);
        approx_eq(d.region_coverage, 1.0 / 48.0);
    }

    #[test]
    fn sparse_noise_does_not_trigger_region_coverage() {
        let a = gray(0, 80 * 60);
        let mut b = a.clone();

        // 每个区域只有一个像素变化。
        for y in (0..60).step_by(10) {
            for x in (0..80).step_by(10) {
                let i = (y * 80 + x) * 4;
                b[i..i + 3].fill(255);
            }
        }

        let d = compare(&a, &b, 80, 60).unwrap();

        approx_eq(d.changed, 0.01);
        assert_eq!(d.region_coverage, 0.0);
    }

    #[test]
    fn alpha_only_change_is_ignored() {
        let a = [100, 100, 100, 0];
        let b = [100, 100, 100, 255];
        let d = compare(&a, &b, 1, 1).unwrap();

        assert_eq!(d.changed, 0.0);
        assert_eq!(d.mean_diff, 0.0);
        assert_eq!(d.region_coverage, 0.0);
    }

    #[test]
    fn uneven_and_small_dimensions() {
        for (w, h) in [(1, 1), (3, 2), (13, 7), (101, 59)] {
            let a = gray(0, w * h);
            let b = gray(200, w * h);
            let d = compare(&a, &b, w, h).unwrap();

            assert_eq!(d.changed, 1.0);
            assert_eq!(d.mean_diff, 200.0);
            assert_eq!(d.near_black, 0.0);
            assert_eq!(d.region_coverage, 1.0);
        }
    }

    #[test]
    fn rejects_invalid_input() {
        assert!(compare(&[], &[], 0, 0).is_none());
        assert!(compare(&[], &[], 1, 0).is_none());
        assert!(compare(&[0; 3], &[0; 4], 1, 1).is_none());
        assert!(compare(&[0; 4], &[0; 8], 1, 1).is_none());
        assert!(compare(&[], &[], usize::MAX, 2).is_none());
        assert!(compare(&[], &[], usize::MAX, 1).is_none());
    }
}
