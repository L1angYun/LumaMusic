//! Display-only envelopes. Process one audio snapshot per visible frame and
//! share the result with the scene and its previews.
use crate::audio::Analysis;

struct Reference {
    bass: f32,
    mid: f32,
    high: f32,
    energy: f32,
    bands: [f32; 64],
}

#[derive(Default)]
pub struct Response {
    reference: Option<Reference>,
    gain: f32,
    frame: Analysis,
    frame_id: Option<u64>,
}

fn unit(x: f32) -> f32 {
    if x.is_finite() { x.clamp(0., 1.) } else { 0. }
}

fn coefficient(dt: f32, seconds: f32) -> f32 {
    -(-dt / seconds).exp_m1()
}

fn follow(value: &mut f32, target: f32, attack: f32, release: f32) {
    let target = target.clamp(0., 1.);
    let k = if target > *value { attack } else { release };
    *value += (target - *value) * k;
    if target == 0. && *value < 0.00001 {
        *value = 0.;
    }
}

impl Response {
    /// The desktop and immersive page briefly share a frame during navigation.
    pub fn for_frame(
        &mut self,
        id: u64,
        intensity: f32,
        dt: f32,
        sample: impl FnOnce() -> Analysis,
    ) -> Analysis {
        if self.frame_id == Some(id) {
            return self.frame.clone();
        }
        let result = self.process(&sample(), intensity, dt);
        self.frame_id = Some(id);
        result
    }
    /// Clear the previous track's levels and transient history on pause or stop.
    pub fn clear(&mut self) {
        *self = Self::default();
    }

    /// `dt` is elapsed display time in seconds. Zero intensity disables all
    /// motion immediately. Values above unity add up to 16% extra gain.
    pub fn process(&mut self, input: &Analysis, intensity: f32, dt: f32) -> Analysis {
        if !intensity.is_finite() || intensity <= 0. {
            self.clear();
            return Analysis::default();
        }
        if !dt.is_finite() || dt <= 0. {
            return self.frame.clone();
        }
        // A frame arriving after minimization must not apply the entire gap
        // as a single jump in brightness or animation amplitude.
        let dt = dt.min(1. / 30.);
        let gain = intensity.min(1.) + 0.32 * (intensity - 1.).clamp(0., 0.5);
        self.gain += (gain - self.gain) * coefficient(dt, 0.075);
        let gain = self.gain;

        let bass = unit(input.bass);
        let mid = unit(input.mid);
        let high = unit(input.high);
        let energy = unit(input.energy);
        let beat = unit(input.beat);
        // Prime with the actual spectrum so entering a loud track doesn't
        // look like a simultaneous onset in all 64 bands.
        let reference = self.reference.get_or_insert_with(|| Reference {
            bass,
            mid,
            high,
            energy,
            bands: input.bands.map(unit),
        });
        let slow = coefficient(dt, 0.52);
        let rise = |x: f32, average: &mut f32| {
            let delta = (x - *average - 0.012).max(0.);
            *average += (x - *average) * slow;
            // Absolute weighting keeps a quiet noise floor quiet.
            x * delta / (0.12 + delta)
        };
        let low_rise = rise(bass, &mut reference.bass);
        let mid_rise = rise(mid, &mut reference.mid);
        let high_rise = rise(high, &mut reference.high);
        let energy_rise = rise(energy, &mut reference.energy);

        // The analyzer already uses fourth-root compression. Squaring opens
        // room for short accents even in heavily limited recordings.
        let frame = &mut self.frame;
        let attack = coefficient(dt, 0.038);
        let release = coefficient(dt, 0.145);
        follow(
            &mut frame.bass,
            gain * (0.55 * bass * bass + 0.31 * low_rise + 0.18 * bass * beat),
            attack,
            release,
        );
        follow(
            &mut frame.beat,
            gain * (0.80 * beat + 0.23 * low_rise),
            coefficient(dt, 0.026),
            coefficient(dt, 0.092),
        );
        let soft_attack = coefficient(dt, 0.075);
        follow(
            &mut frame.mid,
            gain * (0.61 * mid * mid + 0.20 * mid_rise),
            soft_attack,
            release,
        );
        follow(
            &mut frame.high,
            gain * (0.58 * high * high + 0.18 * high_rise),
            soft_attack,
            release,
        );

        for ((out, average), &raw) in frame
            .bands
            .iter_mut()
            .zip(&mut reference.bands)
            .zip(&input.bands)
        {
            let x = unit(raw);
            let level = ((x - 0.08) / 0.92).max(0.);
            follow(
                out,
                gain * (0.68 * level * level + 0.21 * rise(x, average)),
                attack,
                release,
            );
        }

        // Keep the scene's overall exposure slower than its moving geometry.
        // A beat affects the shape directly, never the brightness of every pixel.
        let detail = 0.45 * bass * bass + 0.35 * mid * mid + 0.20 * high * high;
        let exposure = gain * (0.50 * energy * energy + 0.09 * detail + 0.08 * energy_rise);
        let limit = frame.energy + 1.5 * dt;
        follow(
            &mut frame.energy,
            exposure,
            coefficient(dt, 0.19),
            coefficient(dt, 0.28),
        );
        frame.energy = frame.energy.min(limit);

        // Successive snapshots have unrelated sample phases. Smooth only
        // the gain so a phase reversal cannot cancel the waveform.
        let knee = (gain - 1.).max(0.);
        for (out, &raw) in frame.wave.iter_mut().zip(&input.wave) {
            let x = if raw.is_finite() {
                raw.clamp(-1., 1.)
            } else {
                0.
            };
            *out = gain * x / (1. + knee * x.abs());
        }
        frame.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn opening_the_player_does_not_advance_the_spectrum_twice() {
        let mut response = Response::default();
        let first = response.for_frame(7, 1., 0.01, || Analysis {
            energy: 0.8,
            ..Default::default()
        });
        let second = response.for_frame(7, 1., 0.01, || panic!("read twice"));
        assert_eq!(first.energy, second.energy);
        response.clear();
        let silent = response.for_frame(7, 1., 0.01, Analysis::default);
        assert_eq!(silent.energy, 0.);
    }

    const DT: f32 = 1. / 60.;

    fn loud() -> Analysis {
        Analysis {
            energy: 0.95,
            bass: 0.84,
            mid: 0.75,
            high: 0.62,
            bands: [0.65; 64],
            ..Analysis::default()
        }
    }

    fn advance(fx: &mut Response, input: &Analysis, gain: f32, fps: usize, n: usize) -> Analysis {
        let mut frame = Analysis::default();
        for _ in 0..n {
            frame = fx.process(input, gain, 1. / fps as f32);
        }
        frame
    }

    fn assert_silent(frame: &Analysis) {
        assert_eq!(
            [frame.bass, frame.mid, frame.high, frame.beat, frame.energy],
            [0.; 5]
        );
        assert_eq!(frame.bands, [0.; 64]);
        assert_eq!(frame.wave, [0.; 256]);
    }

    #[test]
    fn a_kick_in_a_loud_passage_moves_geometry_without_flashing_the_scene() {
        let mut fx = Response::default();
        let bed = loud();
        let steady = advance(&mut fx, &bed, 1., 60, 180);
        assert!((0.4..0.65).contains(&steady.energy));
        assert_eq!(steady.beat, 0.);
        let mut kick = bed.clone();
        kick.bass = 1.;
        kick.beat = 1.;
        kick.bands[7] = 0.95;
        let first = fx.process(&kick, 1., DT);
        let peak = advance(&mut fx, &kick, 1., 60, 3);
        assert!(steady.bass < first.bass && first.bass < peak.bass);
        assert!(peak.bass > steady.bass + 0.25 && peak.beat > 0.6);
        assert!(peak.bands[7] > steady.bands[7] + 0.25);
        assert!((peak.bands[8] - steady.bands[8]).abs() < 0.001);
        assert!((peak.energy - steady.energy).abs() < 0.02);
        let release = fx.process(&bed, 1., DT);
        assert!(release.bass < peak.bass && release.bass > steady.bass);
        assert!(release.beat < peak.beat && release.beat > 0.3);
        assert_silent(&advance(&mut fx, &Analysis::default(), 1., 60, 240));
    }

    #[test]
    fn zero_and_clear_reset_history_and_waveform_preserves_polarity() {
        let mut fx = Response::default();
        let mut input = loud();
        input.wave[..3].copy_from_slice(&[-0.75, 0., 0.75]);
        let frame = advance(&mut fx, &input, 1., 60, 120);
        assert!(frame.wave[0] < -0.74 && frame.wave[2] > 0.74);
        assert_eq!(frame.wave[1], 0.);
        input.wave.swap(0, 2);
        let reversed = fx.process(&input, 1., DT);
        assert!(reversed.wave[0] > 0.74 && reversed.wave[2] < -0.74);
        assert_silent(&fx.process(&input, 0., DT));
        let fresh = Response::default().process(&input, 1., DT);
        assert_eq!(fx.process(&input, 1., DT).wave, fresh.wave);
        advance(&mut fx, &Analysis::default(), 1., 60, 180);
        fx.clear();
        let restarted = fx.process(&input, 1., DT);
        assert_eq!(restarted.bands, fresh.bands);
        assert_eq!(restarted.beat, 0.);
    }

    #[test]
    fn extra_intensity_is_subtle_and_a_long_frame_cannot_jump_to_full_brightness() {
        let mut fx = Response::default();
        let input = loud();
        let normal = advance(&mut fx, &input, 1., 60, 180);
        let next = fx.process(&input, 1.5, DT);
        assert!(next.energy > normal.energy && next.energy - normal.energy < 0.01);
        let strong = advance(&mut fx, &input, 1.5, 60, 180);
        assert!((1.1..1.2).contains(&(strong.energy / normal.energy)));
        assert!((1.1..1.2).contains(&(strong.bass / normal.bass)));
        advance(&mut fx, &Analysis::default(), 1.5, 60, 240);
        let wake = fx.process(&input, 1.5, 30.);
        assert!(wake.energy > 0. && wake.energy <= 0.051);
        assert_eq!(fx.process(&input, 1.5, 0.).energy, wake.energy);
    }

    #[test]
    fn envelope_timing_is_consistent_across_refresh_rates() {
        let sample = |fps: usize| {
            let mut fx = Response::default();
            let mut input = loud();
            advance(&mut fx, &input, 1., fps, fps / 2);
            input.bass = 1.;
            input.beat = 1.;
            input.bands[7] = 0.95;
            advance(&mut fx, &input, 1., fps, fps / 10)
        };
        let reference = sample(60);
        for other in [sample(30), sample(120)] {
            assert!((other.bass - reference.bass).abs() < 0.01);
            assert!((other.beat - reference.beat).abs() < 0.01);
            assert!((other.bands[7] - reference.bands[7]).abs() < 0.01);
            assert!((other.energy - reference.energy).abs() < 0.01);
        }
    }

    #[test]
    fn invalid_inputs_do_not_poison_following_frames() {
        let mut fx = Response::default();
        let input = Analysis {
            bass: f32::NAN,
            mid: -1.,
            high: f32::INFINITY,
            beat: f32::NEG_INFINITY,
            energy: f32::NAN,
            wave: [f32::NAN; 256],
            bands: [f32::INFINITY; 64],
        };
        assert_silent(&fx.process(&input, 1., DT));
        assert_silent(&fx.process(&loud(), 1., f32::NAN));
        assert!(fx.process(&loud(), 1., DT).energy > 0.);
        assert_silent(&fx.process(&loud(), f32::NAN, DT));
    }
}
