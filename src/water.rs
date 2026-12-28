//! Project up to three simultaneous impacts into the lake plane used by
//! scenes/ripple.wgsl. Each impact keeps its shader slot for its whole life.
use egui::{Pos2, Rect};

pub const LIFE: f64 = 1.9;
const FADE: f64 = 0.6;
pub const WATERLINE: f32 = 0.265;

#[derive(Clone, Copy)]
struct Impact {
    u: f32,
    v: f32,
    born: f64,
}

#[derive(Default)]
pub struct Rain {
    impacts: [Option<Impact>; 3],
    next: usize,
    last_time: Option<f64>,
}

// The maximum horizontal projection occurs at either end of the waterline.
fn scale(view: Rect) -> Option<f32> {
    let (w, h) = (view.width(), view.height());
    if !(w.is_finite() && h.is_finite() && w > 0. && h > 0.) {
        return None;
    }
    let scale = w / w.min(h);
    (0.5 * scale * (0.45 / 0.085)).is_finite().then_some(scale)
}

impl Rain {
    fn advance(&mut self, now: f64) -> bool {
        if !now.is_finite()
            || now < 0.
            || now + LIFE <= now
            || self.last_time.is_some_and(|last| now < last)
        {
            *self = Self::default();
            return false;
        }
        self.last_time = Some(now);
        for slot in &mut self.impacts {
            if slot.is_some_and(|hit| now >= hit.born + LIFE) {
                *slot = None;
            }
        }
        if self.impacts.iter().all(Option::is_none) {
            self.next = 0;
        }
        true
    }

    /// Store viewport-relative coordinates, with v increasing downwards.
    pub fn strike(&mut self, view: Rect, point: Pos2, now: f64) -> bool {
        if !self.advance(now) || scale(view).is_none() || !view.contains(point) {
            return false;
        }
        let u = (point.x - view.left()) / view.width();
        let v = (point.y - view.top()) / view.height();
        if !(0.0..=1.0).contains(&u) || !(WATERLINE..=1.0).contains(&v) {
            return false;
        }
        self.impacts[self.next] = Some(Impact { u, v, born: now });
        // Insertion order breaks ties for several touches in the same frame.
        self.next = (self.next + 1) % self.impacts.len();
        true
    }

    /// Each row contains lake x, lake y, elapsed seconds and amplitude.
    /// Reproject on every sample so a resize keeps hits under the same UV.
    pub fn sample(&mut self, view: Rect, now: f64) -> [[f32; 4]; 3] {
        let mut rows = [[0.; 4]; 3];
        if !self.advance(now) {
            return rows;
        }
        let Some(scale) = scale(view) else {
            return rows;
        };
        for (row, hit) in rows.iter_mut().zip(&self.impacts) {
            let Some(hit) = hit else { continue };
            // The shader's vertical origin is at the bottom of the viewport.
            let d = 0.735 - (1. - hit.v);
            let k = 0.45 / (d + 0.085);
            let x = (hit.u - 0.5) * scale;
            let age = now - hit.born;
            let t = ((LIFE - age) / FADE).clamp(0., 1.);
            let strength = t * t * (3. - 2. * t);
            *row = [x * k, 1.38 * (k - 1.), age as f32, strength as f32];
        }
        rows
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{pos2, vec2};

    const EMPTY: [[f32; 4]; 3] = [[0.; 4]; 3];

    fn lake() -> Rect {
        Rect::from_min_size(pos2(40., 30.), vec2(2000., 1000.))
    }

    fn close(actual: f32, expected: f32) {
        assert!(
            (actual - expected).abs() < 0.00001,
            "{actual} != {expected}"
        );
    }

    #[test]
    fn admits_the_waterline_and_near_bank_but_rejects_sky_and_misses() {
        let mut rain = Rain::default();
        let view = lake();
        for point in [
            pos2(1040., 294.99),
            pos2(39., 660.),
            pos2(2041., 660.),
            pos2(1040., 1031.),
            pos2(f32::NAN, 660.),
            pos2(1040., f32::INFINITY),
        ] {
            assert!(!rain.strike(view, point, 0.));
        }
        assert_eq!(rain.sample(view, 0.), EMPTY);
        assert!(rain.strike(view, pos2(40., 295.), 0.));
        assert!(rain.strike(view, view.max, 0.));
        let [far, near, empty] = rain.sample(view, 0.);
        close(far[0], -0.45 / 0.085);
        close(far[1], 1.38 * (0.45 / 0.085 - 1.));
        close(near[0], 0.45 / 0.82);
        close(near[1], 1.38 * (0.45 / 0.82 - 1.));
        assert_eq!(empty, [0.; 4]);
    }

    #[test]
    fn projection_tracks_relative_position_through_resize_and_translation() {
        let mut rain = Rain::default();
        let view = lake();
        // u = 0.75, v = 0.63 is the row where perspective scale k = 1.
        assert!(rain.strike(view, pos2(1540., 660.), 7.));
        let wide = rain.sample(view, 7.)[0];
        close(wide[0], 0.5);
        close(wide[1], 0.);
        let tall = Rect::from_min_size(pos2(-82., 160.), vec2(500., 900.));
        let portrait = rain.sample(tall, 7.25)[0];
        close(portrait[0], 0.25);
        close(portrait[1], 0.);
        close(portrait[2], 0.25);
        assert_eq!(portrait[3], 1.);
    }

    #[test]
    fn fourth_touch_overwrites_the_oldest_even_when_timestamps_match() {
        let mut rain = Rain::default();
        let view = lake();
        for x in [240., 640., 1440., 1840.] {
            assert!(rain.strike(view, pos2(x, 660.), 1.));
        }
        let rows = rain.sample(view, 1.);
        for (row, x) in rows.iter().zip([0.8, -0.4, 0.4]) {
            close(row[0], x);
            assert_eq!([row[2], row[3]], [0., 1.]);
        }
        assert!(rain.strike(view, pos2(1040., 660.), 1.5));
        let rows = rain.sample(view, 1. + LIFE);
        assert_eq!(rows[0], [0.; 4]);
        assert_eq!(rows[2], [0.; 4]);
        close(rows[1][2], 1.4);
        assert!(rows[1][3] > 0.);
    }

    #[test]
    fn smooth_fade_occupies_only_the_last_six_tenths_then_clears_all_channels() {
        let mut rain = Rain::default();
        let view = lake();
        let start = 20.;
        assert!(rain.strike(view, view.center(), start));
        for (age, weight) in [
            (0., 1.),
            (1.3, 1.),
            (1.45, 0.84375),
            (1.6, 0.5),
            (1.75, 0.15625),
        ] {
            let row = rain.sample(view, start + age)[0];
            close(row[2], age as f32);
            close(row[3], weight);
        }
        assert_eq!(rain.sample(view, start + LIFE), EMPTY);
        assert_eq!(rain.sample(view, start + 10.), EMPTY);
    }

    #[test]
    fn invalid_rectangles_never_emit_coordinates_or_displace_valid_impacts() {
        let view = lake();
        let mut rain = Rain::default();
        assert!(rain.strike(view, view.center(), 0.));
        for bad in [
            Rect::from_min_size(view.min, vec2(0., 80.)),
            Rect::from_min_size(view.min, vec2(80., 0.)),
            Rect::from_min_max(view.max, view.min),
            Rect::from_min_size(view.min, vec2(80., f32::NAN)),
            Rect::from_min_size(view.min, vec2(f32::INFINITY, 10.)),
        ] {
            assert!(!rain.strike(bad, view.center(), 0.));
            assert_eq!(rain.sample(bad, 0.), EMPTY);
        }
        let rows = rain.sample(view, 0.5);
        assert_eq!(rows[0][3], 1.);
        assert_eq!(rows[1..], EMPTY[1..]);
    }

    #[test]
    fn invalid_or_rewound_clocks_cannot_resurrect_old_impacts() {
        let view = lake();
        for invalid in [f64::NAN, f64::INFINITY, -1., 4.25] {
            let mut rain = Rain::default();
            assert!(rain.strike(view, view.center(), 4.));
            assert_ne!(rain.sample(view, 4.5), EMPTY);
            assert_eq!(rain.sample(view, invalid), EMPTY);
            assert_eq!(rain.sample(view, 4.6), EMPTY);
            assert!(!rain.strike(view, view.center(), invalid));
            assert!(rain.strike(view, view.center(), 0.));
            assert_eq!(rain.sample(view, 0.)[0][3], 1.);
        }
    }
}
