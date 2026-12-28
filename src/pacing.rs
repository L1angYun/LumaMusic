//! Select one recurring repaint source per frame. Input events, worker replies,
//! autosave and sleep timers can still wake an otherwise idle window.
use std::time::Duration;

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
        let millis = if self.minimized {
            200
        } else if !self.focused || self.reduced {
            100
        } else if self.immersive {
            16
        } else {
            33
        };
        Cadence::After(Duration::from_millis(millis))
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
        let cases = [(false, false, 33), (true, true, 16), (false, true, 16)];
        for (steady, immersive, millis) in cases {
            let mut window = State {
                steady,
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
