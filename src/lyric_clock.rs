//! Stored offsets change the presentation clock, never the underlying tags.
pub fn display(position: f32, delay_ms: i32) -> f32 {
    ((position * 1000.).round() - delay_ms.clamp(-30_000, 30_000) as f32) / 1000.
}
pub fn audio(cue: f32, delay_ms: i32) -> f32 {
    ((cue * 1000.).round() + delay_ms.clamp(-30_000, 30_000) as f32).max(0.) / 1000.
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn offset_round_trips_and_never_advances_first_line_on_delay() {
        assert_eq!(display(0., 500), -0.5);
        assert_eq!(display(9.5, -500), 10.);
        assert_eq!(audio(0.4, -900), 0.);
        for d in [-30000, -100, 0, 100, 30_000] {
            assert_eq!(display(audio(45.586, d), d), 45.586);
        }
        assert_eq!(audio(4., i32::MAX), 34.);
    }
}
