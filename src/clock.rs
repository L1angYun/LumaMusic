#[derive(Default)]
pub struct Ledger {
    high: Option<f32>,
    wait: f32,
}

impl Ledger {
    pub fn reset(&mut self, position: f32) {
        self.high = (position.is_finite() && position >= 0.0).then_some(position);
        self.wait = 0.0;
    }

    pub fn delta(&mut self, position: f32, elapsed: f32) -> f32 {
        let Some(high) = self.high else {
            self.reset(position);
            return 0.0;
        };
        let d = position - high;
        if !elapsed.is_finite()
            || elapsed <= 0.0
            || !position.is_finite()
            || position < 0.0
            || d < -0.25
            || d > self.wait + elapsed + 0.25
        {
            self.reset(position);
            return 0.0;
        }
        // 保留进度高水位，允许缓冲回退和延迟批量更新。
        if d <= 0.0 {
            self.wait = (self.wait + elapsed).min(1.0);
            return 0.0;
        }
        self.reset(position);
        d
    }
}

#[cfg(test)]
mod tests {
    use super::Ledger;

    #[test]
    fn buffered_progress() {
        let mut l = Ledger::default();
        assert_eq!(l.delta(5.0, 0.01), 0.0);
        assert_eq!(l.delta(5.0, 0.5), 0.0);
        assert_eq!(l.delta(5.5, 0.01), 0.5);
        assert_eq!(l.delta(5.375, 0.01), 0.0);
        assert_eq!(l.delta(5.625, 0.01), 0.125);
    }

    #[test]
    fn background_decoder_counts_only_frames_that_advanced() {
        let mut l = Ledger::default();
        l.reset(10.);
        assert_eq!(l.delta(26., 30.), 16.);
        assert_eq!(l.delta(26., 7200.), 0.);
        assert_eq!(l.delta(26.25, 0.25), 0.25);
        l.reset(200.); // Application explicitly seeks.
        assert_eq!(l.delta(200., 0.5), 0.);
        assert_eq!(l.delta(202., 2.), 2.);
        assert_eq!(l.delta(500., 10.), 0.);
    }

    #[test]
    fn sleep_and_seek() {
        let mut l = Ledger::default();
        l.reset(1.0);
        assert_eq!(l.delta(1.0, 60.0), 0.0);
        assert_eq!(l.delta(90.0, 0.1), 0.0);
        assert_eq!(l.delta(9.0, 0.1), 0.0);
        assert_eq!(l.delta(9.125, 0.1), 0.125);
        l.reset(0.0);
        assert_eq!(l.delta(0.125, 0.1), 0.125);
    }
}
