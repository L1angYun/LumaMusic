use std::time::{Duration, Instant};
#[derive(Default, Clone, Copy, PartialEq, Eq)]
pub enum Sleep {
    #[default]
    Off,
    AfterTrack,
    At(Instant),
}
impl Sleep {
    pub fn after(now: Instant, minutes: u16) -> Self {
        Self::At(now + Duration::from_secs(60 * u64::from(minutes)))
    }
    pub fn remaining(self, now: Instant) -> Option<Duration> {
        match self {
            Self::At(t) => Some(t.saturating_duration_since(now)),
            _ => None,
        }
    }
    pub fn take_if_due(&mut self, now: Instant, ended: bool) -> bool {
        let due = match *self {
            Self::Off => false,
            Self::AfterTrack => ended,
            Self::At(at) => now >= at,
        };
        if due {
            *self = Self::Off;
        }
        due
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn fires_once_even_if_repaint_is_delayed() {
        let now = Instant::now();
        let mut t = Sleep::after(now, 15);
        assert!(!t.take_if_due(now + Duration::from_secs(899), true));
        assert!(t.take_if_due(now + Duration::from_secs(935), false));
        assert!(!t.take_if_due(now + Duration::from_secs(938), true));
    }
    #[test]
    fn after_track_waits_for_real_end_and_can_be_cancelled() {
        let now = Instant::now();
        let mut t = Sleep::AfterTrack;
        assert!(!t.take_if_due(now, false));
        assert!(t.take_if_due(now, true));
        t = Sleep::Off;
        assert!(!t.take_if_due(now, true));
    }
}
