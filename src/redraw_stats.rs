use std::time::{Duration, Instant};

#[derive(Debug, Default, Clone, Copy, PartialEq)]
pub struct Stats {
    pub frames: usize,
    pub p50: Option<Duration>,
    pub p95: Option<Duration>,
    pub max: Option<Duration>,
    pub duplicate_ratio: f64,
}

/// 仅在显式请求诊断时采样，关闭时不消费迭代器。
/// 首次 update 计为正常帧，距上次正常帧不足 min_gap 视为重复唤醒。
/// 重复比例 = 重复唤醒次数 / 全部 update 次数。
/// 分位数仅统计正常帧间隔，采用 nearest-rank 算法。
/// 时间逆序返回 None。只保留间隔，不记录用户内容或绝对时间。
pub fn summarize(
    requested: bool,
    min_gap: Duration,
    updates: impl IntoIterator<Item = Instant>,
) -> Option<Stats> {
    if !requested {
        return None;
    }

    let mut updates = updates.into_iter();
    let Some(mut last_frame) = updates.next() else {
        return Some(Stats::default());
    };

    let mut previous = last_frame;
    let mut gaps = Vec::new();
    let mut duplicates = 0usize;

    for now in updates {
        if now < previous {
            return None;
        }
        previous = now;

        let gap = now.duration_since(last_frame);
        if gap.is_zero() || gap < min_gap {
            duplicates += 1;
            continue;
        }

        gaps.push(gap);
        last_frame = now;
    }

    gaps.sort_unstable();

    let percentile = |p: u128| {
        let rank = (gaps.len() as u128 * p).div_ceil(100) as usize;
        rank.checked_sub(1).map(|i| gaps[i])
    };

    let frames = gaps.len() + 1;
    Some(Stats {
        frames,
        p50: percentile(50),
        p95: percentile(95),
        max: gaps.last().copied(),
        duplicate_ratio: duplicates as f64 / (frames + duplicates) as f64,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ms(n: u64) -> Duration {
        Duration::from_millis(n)
    }

    fn measure(times: &[u64]) -> Stats {
        let start = Instant::now();
        summarize(true, ms(2), times.iter().map(|&t| start + ms(t))).unwrap()
    }

    #[test]
    fn disabled_does_not_sample() {
        let updates = std::iter::from_fn(|| panic!("unexpected sampling"));
        assert_eq!(summarize(false, ms(2), updates), None);
    }

    #[test]
    fn empty_and_single_frame() {
        assert_eq!(measure(&[]), Stats::default());
        assert_eq!(
            measure(&[0]),
            Stats {
                frames: 1,
                ..Stats::default()
            }
        );
    }

    #[test]
    fn duplicates_and_threshold_boundary() {
        let s = measure(&[0, 0, 1, 2, 3, 12, 32, 62]);
        assert_eq!(s.frames, 5);
        assert_eq!(s.p50, Some(ms(10)));
        assert_eq!(s.p95, Some(ms(30)));
        assert_eq!(s.max, Some(ms(30)));
        assert_eq!(s.duplicate_ratio, 0.375);
    }

    #[test]
    fn percentile_excludes_largest_outlier() {
        let mut times = vec![0];
        for gap in (2..=21).rev() {
            times.push(times.last().copied().unwrap() + gap);
        }
        let s = measure(&times);
        assert_eq!(s.frames, 21);
        assert_eq!(s.p50, Some(ms(11)));
        assert_eq!(s.p95, Some(ms(20)));
        assert_eq!(s.max, Some(ms(21)));
        assert_eq!(s.duplicate_ratio, 0.0);
    }

    #[test]
    fn rejects_reversed_time() {
        let t = Instant::now();
        assert_eq!(summarize(true, ms(2), [t + ms(1), t]), None);
    }
}
