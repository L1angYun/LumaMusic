//! Quantify whole-window luminance changes inside our own renderer.
//! Readbacks are only active with --snapshot PATH --frames N (muted, no library writes).
#[derive(Default)]
pub(crate) struct Probe {
    pub target: usize,
    pub frames: usize,
    size: [usize; 2],
    last: Vec<u8>,
    scratch: Vec<u8>,
    previous: Option<(usize, Transition)>,
    resizes: usize,
    max_changed: f32,
    max_diff: f32,
    max_black: f32,
    max_coverage: f32,
    flashes: usize,
    max_luma_step: f32,
    brightness_pulses: usize,
    blank_frames: usize,
    first_transient: usize,
}
impl Probe {
    pub fn new(n: usize) -> Self {
        Self {
            target: n.clamp(1, 1800),
            ..Default::default()
        }
    }
    pub fn size(&self) -> [usize; 2] {
        self.size
    }
    pub fn sample(&mut self, image: &egui::ColorImage) -> bool {
        let [w, h] = image.size;
        if w == 0 || h == 0 || w.checked_mul(h) != Some(image.pixels.len()) {
            self.last.clear();
            self.previous = None;
            return false;
        }
        self.frames += 1;
        if self.size != image.size {
            self.resizes += usize::from(!self.last.is_empty());
            self.size = image.size;
            self.last.clear();
            self.previous = None;
        }
        if self.target == 1 {
            return true;
        }
        // Reuse both 1-in-16 sample buffers. The third frame only needs a summary.
        let (cols, rows) = (w.div_ceil(4), h.div_ceil(4));
        self.scratch.clear();
        self.scratch.reserve(cols * rows * 4);
        for row in image.pixels.chunks_exact(w).step_by(4) {
            for pixel in row.iter().step_by(4) {
                self.scratch.extend_from_slice(&pixel.to_array());
            }
        }
        if let Some(step) = measure(&self.last, &self.scratch, cols, rows) {
            self.observe(step);
        }
        std::mem::swap(&mut self.scratch, &mut self.last);
        self.frames >= self.target
    }

    fn observe(&mut self, step: Transition) {
        let d = step.delta;
        self.max_changed = self.max_changed.max(d.changed);
        self.max_diff = self.max_diff.max(d.mean_diff);
        self.max_black = self.max_black.max(d.near_black);
        self.max_coverage = self.max_coverage.max(d.region_coverage);
        self.max_luma_step = self.max_luma_step.max(step.luma_step.abs());
        self.flashes += usize::from(step.broad());

        if let Some((start, prev)) = self.previous {
            // A brief brightness excursion can span more than one readback.
            // Keep its onset for up to three frames while the image holds.
            if self.frames - start < 3 && prev.coherent() && step.delta.mean_diff <= 0.25 {
                return;
            }
            let pulse = prev.pulse(step);
            let blank = self.frames == start + 1 && prev.cleared(step);
            self.brightness_pulses += usize::from(pulse);
            self.blank_frames += usize::from(blank);
            if pulse || blank {
                if self.first_transient == 0 {
                    self.first_transient = start;
                }
                // Preserve the existing per-edge counter. Add a newly detected
                // event once only if neither edge already counted it.
                self.flashes += usize::from(!prev.broad() && !step.broad());
                // A recovery is not a new onset between two identical flashes.
                self.previous = None;
                return;
            }
        }
        self.previous = Some((self.frames, step));
    }

    pub fn stats(&self) -> String {
        format!(
            concat!(
                "frames={} resizes={} flashes={} max_changed={:.6} max_mean_diff={:.4}",
                " max_near_black={:.6} max_region_coverage={:.6} max_luma_step={:.4}",
                " brightness_pulses={} blank_frames={} first_transient={}"
            ),
            self.frames,
            self.resizes,
            self.flashes,
            self.max_changed,
            self.max_diff,
            self.max_black,
            self.max_coverage,
            self.max_luma_step,
            self.brightness_pulses,
            self.blank_frames,
            self.first_transient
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

#[derive(Clone, Copy)]
struct Transition {
    delta: Delta,
    luma_step: f32,
    directed_fraction: f32,
    detail_fraction: f32,
    detail_coverage: f32,
    flat: bool,
    black_or_white: bool,
}

impl Transition {
    fn broad(self) -> bool {
        self.delta.region_coverage >= 0.75 && self.delta.changed >= 0.5
    }

    fn coherent(self) -> bool {
        self.luma_step.abs() >= 3.0 && self.directed_fraction.abs() >= 0.75
    }

    // A -> B -> C. Confirm that C returned close to A before tagging B.
    fn restored(self, next: Self) -> bool {
        let amplitude = self.luma_step.abs().min(next.luma_step.abs());
        (self.luma_step + next.luma_step).abs() <= (amplitude * 0.2).max(1.0)
    }

    fn pulse(self, next: Self) -> bool {
        self.coherent()
            && next.coherent()
            && self.restored(next)
            && self.directed_fraction.signum() != next.directed_fraction.signum()
    }

    fn cleared(self, next: Self) -> bool {
        // A clear to the library's own background can remove only a few
        // percent of pixels (text, artwork). Require distributed detail loss
        // and recovery so a blinking control on a flat surface doesn't trip it.
        self.restored(next)
            && self.flat
            && (self.black_or_white || !next.flat)
            && self.detail_fraction >= 0.02
            && next.detail_fraction >= 0.02
            && self.detail_coverage >= 0.25
            && next.detail_coverage >= 0.25
            && (self.delta.mean_diff - next.delta.mean_diff).abs()
                <= (self.delta.mean_diff * 0.2).max(1.0)
    }
}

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
#[cfg_attr(not(test), allow(dead_code))]
pub fn compare(a: &[u8], b: &[u8], width: usize, height: usize) -> Option<Delta> {
    measure(a, b, width, height).map(|m| m.delta)
}

fn measure(a: &[u8], b: &[u8], width: usize, height: usize) -> Option<Transition> {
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
    let mut signed_sum = 0i128;
    let mut directed = 0isize;
    let mut histogram = [0usize; 256];

    let mut region_changed = [0usize; GRID_COLS * GRID_ROWS];
    let mut region_detail = [0usize; GRID_COLS * GRID_ROWS];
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
            signed_sum += i128::from(curr) - i128::from(prev);
            if diff > 2 * SCALE {
                directed += if curr > prev { 1 } else { -1 };
                region_detail[region] += 1;
            }
            histogram[(curr / SCALE) as usize] += 1;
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

    let detail_regions = (0..region_count)
        .filter(|&i| region_detail[i] >= region_total[i].div_ceil(50))
        .count();
    // Permit a two-level range for rounding/dithering, at any clear color.
    let flat_count = pixels - pixels / 100;
    let flat = histogram
        .windows(3)
        .any(|bins| bins.iter().sum::<usize>() >= flat_count);

    Some(Transition {
        delta: Delta {
            changed: changed as f32 / pixels as f32,
            mean_diff: (diff_sum as f64 / pixels as f64 / SCALE as f64) as f32,
            near_black: near_black as f32 / pixels as f32,
            region_coverage: active_regions as f32 / region_count as f32,
        },
        luma_step: (signed_sum as f64 / pixels as f64 / SCALE as f64) as f32,
        directed_fraction: directed as f32 / pixels as f32,
        detail_fraction: region_detail.iter().sum::<usize>() as f32 / pixels as f32,
        detail_coverage: detail_regions as f32 / region_count as f32,
        flat,
        black_or_white: histogram[..3].iter().sum::<usize>() >= flat_count
            || histogram[253..].iter().sum::<usize>() >= flat_count,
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

    const SIZE: [usize; 2] = [320, 240];
    const PIXELS: usize = SIZE[0] * SIZE[1];

    fn playback(frames: &[&[u8]]) -> Probe {
        let mut probe = Probe::new(frames.len());
        for (i, frame) in frames.iter().enumerate() {
            let image = egui::ColorImage::from_rgba_unmultiplied(SIZE, frame);
            assert_eq!(probe.sample(&image), i + 1 == frames.len());
        }
        probe
    }

    #[test]
    fn invalid_readbacks_never_count_toward_a_snapshot() {
        let mut image = egui::ColorImage::from_rgba_unmultiplied([1, 1], &[0, 0, 0, 255]);
        let mut probe = Probe::new(1);
        for size in [[0, 0], [2, 1], [usize::MAX, 2]] {
            image.size = size;
            assert!(!probe.sample(&image));
            assert_eq!(probe.frames, 0);
        }
        image.size = [1, 1];
        assert!(probe.sample(&image));
        assert_eq!(probe.size(), [1, 1]);
    }

    #[test]
    fn detects_repeated_small_global_pulses_in_both_directions() {
        let normal = gray(48, PIXELS);
        let dim = gray(42, PIXELS);
        let bright = gray(52, PIXELS);
        let p = playback(&[&normal, &dim, &normal, &normal, &bright, &normal]);
        assert_eq!(p.max_changed, 0.0);
        assert_eq!(p.max_luma_step, 6.0);
        assert_eq!((p.flashes, p.brightness_pulses, p.blank_frames), (2, 2, 0));
        assert_eq!(p.first_transient, 2);
        assert!(p.stats().starts_with("frames=6 resizes=0 flashes=2 "));
        assert!(p.stats().contains("brightness_pulses=2 blank_frames=0"));
    }

    #[test]
    fn counts_short_holds_once_and_drops_a_sustained_level_change() {
        let a = gray(48, PIXELS);
        let b = gray(54, PIXELS);
        let short = playback(&[&a, &b, &b, &a, &b, &b, &b, &a]);
        assert_eq!((short.flashes, short.brightness_pulses), (2, 2));
        let long = playback(&[&a, &b, &b, &b, &b, &a]);
        assert_eq!((long.flashes, long.brightness_pulses), (0, 0));
    }

    #[test]
    fn detects_a_clear_to_the_library_background_between_sparse_text_frames() {
        let blank = gray(26, PIXELS);
        let mut library = blank.clone();
        // Five percent of samples carry detail across the window.
        for y in (0..SIZE[1]).step_by(20) {
            for x in (0..SIZE[0]).step_by(16) {
                let i = (y * SIZE[0] + x) * 4;
                library[i..i + 3].fill(220);
            }
        }
        let p = playback(&[&library, &blank, &library]);
        approx_eq(p.max_changed, 0.05);
        assert_eq!(p.max_coverage, 0.0);
        assert_eq!((p.flashes, p.brightness_pulses, p.blank_frames), (1, 0, 1));
    }

    #[test]
    fn blackout_keeps_the_two_legacy_edges_and_reports_one_blank_frame() {
        let normal = gray(245, PIXELS);
        let black = gray(0, PIXELS);
        let p = playback(&[&normal, &black, &normal]);
        assert_eq!((p.flashes, p.brightness_pulses, p.blank_frames), (2, 1, 1));
        let dark = gray(8, PIXELS);
        let p = playback(&[&dark, &black, &dark]);
        assert_eq!((p.flashes, p.brightness_pulses, p.blank_frames), (1, 1, 1));
        let p = playback(&[&dark, &black, &black, &dark]);
        assert_eq!((p.flashes, p.brightness_pulses, p.blank_frames), (1, 1, 0));
    }

    #[test]
    fn ignores_a_local_overlay_even_if_it_moves_the_mean_brightness() {
        let base = gray(12, PIXELS);
        let mut overlay = base.clone();
        for y in 0..40 {
            let start = y * SIZE[0] * 4;
            overlay[start..start + 80 * 4].fill(255);
        }
        let p = playback(&[&overlay, &base, &overlay]);
        assert!(p.max_luma_step > 9.0);
        assert_eq!((p.flashes, p.brightness_pulses, p.blank_frames), (0, 0, 0));
    }

    #[test]
    fn ignores_a_gradual_fade_a_persistent_step_and_small_rounding_noise() {
        let a = gray(70, PIXELS);
        let b = gray(76, PIXELS);
        let c = gray(82, PIXELS);
        let noisy = gray(80, PIXELS);
        let p = playback(&[&a, &b, &c, &c, &noisy, &c]);
        assert_eq!((p.flashes, p.brightness_pulses, p.blank_frames), (0, 0, 0));
    }

    #[test]
    fn a_resize_breaks_history_even_when_the_decimated_sizes_match() {
        let mut p = Probe::new(4);
        for (size, level) in [(SIZE, 20), (SIZE, 26), ([319, 239], 26), ([319, 239], 20)] {
            let pixels = gray(level, size[0] * size[1]);
            p.sample(&egui::ColorImage::from_rgba_unmultiplied(size, &pixels));
        }
        assert_eq!(p.resizes, 1);
        assert_eq!(p.flashes, 0);
        assert_eq!(p.first_transient, 0);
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
