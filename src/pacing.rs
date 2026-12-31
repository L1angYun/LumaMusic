//! Select one recurring repaint source per frame. Input events, worker replies,
//! autosave and sleep timers can still wake an otherwise idle window.
use std::time::Duration;

/// A zero value follows display sync, which is also the default when no
/// preference was stored or the stored value is not one of the fixed steps.
pub(crate) fn scene_rate(value: Option<u64>) -> u16 {
    match value {
        Some(rate @ (0 | 30 | 60 | 120)) => rate as u16,
        _ => 0,
    }
}

fn delayed(interval: Duration, prediction: f32) -> Duration {
    // egui 0.32 subtracts predicted_dt before scheduling a delayed repaint.
    // Without compensation a 16 ms timer becomes an immediate repaint on
    // 144/240 Hz displays, even though predicted_dt defaults to 1/60.
    interval.saturating_add(Duration::try_from_secs_f32(prediction).unwrap_or_default())
}

pub(crate) fn after(ctx: &egui::Context, interval: Duration) {
    let delay = ctx.input(|i| delayed(interval, i.predicted_dt));
    ctx.request_repaint_after(delay);
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Cadence {
    Idle,
    After(Duration),
    /// Let the renderer's FIFO presentation or GL swap interval set the pace.
    Vsync,
}

#[derive(Clone, Copy)]
pub(crate) struct State {
    pub focused: bool,
    pub minimized: bool,
    pub playing: bool,
    pub immersive: bool,
    pub scene_fps: u16,
    pub reduced: bool,
    pub steady: bool,
}

impl State {
    pub fn cadence(self) -> Cadence {
        // Keep a single cadence through pause, playback and navigation across
        // the desktop. Window dimensions and page content never drive timing.
        if self.focused && !self.minimized && self.steady && !self.reduced && !self.immersive {
            return Cadence::Vsync;
        }
        if !self.playing {
            return Cadence::Idle;
        }

        // Playback still needs end-of-track and error checks out of view.
        if self.minimized {
            return Cadence::After(Duration::from_millis(200));
        }
        if !self.focused || self.reduced {
            return Cadence::After(Duration::from_millis(100));
        }
        if self.immersive {
            return match self.scene_fps {
                0 => Cadence::Vsync,
                rate => Cadence::After(Duration::from_secs_f64(1. / f64::from(rate))),
            };
        }
        Cadence::After(Duration::from_millis(33))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DESKTOP: State = State {
        focused: true,
        minimized: false,
        playing: false,
        immersive: false,
        scene_fps: 0,
        reduced: false,
        steady: true,
    };

    #[test]
    fn foreground_play_pause_and_restore_keep_the_same_pace() {
        let mut window = DESKTOP;
        for playing in [false, true, false] {
            window.playing = playing;
            assert_eq!(window.cadence(), Cadence::Vsync);
            window.focused = false;
            assert_ne!(window.cadence(), Cadence::Vsync);
            window.focused = true;
            assert_eq!(window.cadence(), Cadence::Vsync);
        }
    }

    #[test]
    fn background_minimized_and_reduced_motion_override_continuous_repaint() {
        // A minimize event can arrive before focus loss.
        for (focused, minimized, reduced, millis) in [
            (true, true, false, 200),
            (false, true, true, 200),
            (false, false, false, 100),
            (true, false, true, 100),
        ] {
            for immersive in [false, true] {
                let mut window = State {
                    focused,
                    minimized,
                    reduced,
                    immersive,
                    ..DESKTOP
                };
                assert_eq!(window.cadence(), Cadence::Idle);
                window.playing = true;
                let expected = Cadence::After(Duration::from_millis(millis));
                assert_eq!(window.cadence(), expected);
            }
        }
    }

    #[test]
    fn opt_out_and_immersive_views_only_tick_during_playback() {
        let cases = [(false, false), (true, true), (false, true)];
        for (steady, immersive) in cases {
            let mut window = State {
                steady,
                immersive,
                ..DESKTOP
            };
            assert_eq!(window.cadence(), Cadence::Idle);
            window.playing = true;
            let expected = if immersive {
                Cadence::Vsync
            } else {
                Cadence::After(Duration::from_millis(33))
            };
            assert_eq!(window.cadence(), expected);
        }
    }

    #[test]
    fn display_sync_and_animation_timers_never_override_pause_or_background() {
        for rate in [0, 30, 60, 120] {
            let mut state = State {
                immersive: true,
                scene_fps: rate,
                playing: true,
                ..DESKTOP
            };
            if rate == 0 {
                assert_eq!(state.cadence(), Cadence::Vsync);
            } else {
                let tick = Duration::from_secs_f64(1. / f64::from(rate));
                assert_eq!(state.cadence(), Cadence::After(tick));
                for predict in [1. / 24., 1. / 60., 1. / 240.] {
                    assert_eq!(
                        delayed(tick, predict) - Duration::from_secs_f32(predict),
                        tick
                    );
                }
            }
            state.focused = false;
            assert_eq!(state.cadence(), Cadence::After(Duration::from_millis(100)));
            state.playing = false;
            state.focused = true;
            assert_eq!(state.cadence(), Cadence::Idle);
            state.immersive = false;
            assert_eq!(state.cadence(), Cadence::Vsync);
        }
    }
}
