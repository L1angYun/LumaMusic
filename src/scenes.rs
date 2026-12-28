//! Scene identifiers, material geometry in egui points, and the two shader sources.
//! Modes 0..3 retain their original saved values. The library banner is private.
use crate::audio::Analysis;
use egui::{Pos2, Rect, Ui};

pub const NAMES: [&str; 10] = [
    "流光", "弦潮", "星环", "远山", "极光", "琉璃", "音阶", "墨韵", "涟漪", "万花",
];
pub const HERO: usize = NAMES.len();
pub const WATER: usize = 8;

pub fn selected(raw: u64) -> usize {
    if raw < HERO as u64 { raw as usize } else { 0 }
}

pub fn strength(value: f32) -> f32 {
    if value.is_finite() {
        value.clamp(0., 1.5)
    } else {
        1.
    }
}

pub fn has_bands(mode: usize) -> bool {
    (1..HERO).contains(&mode)
}

pub fn has_wave(mode: usize) -> bool {
    matches!(mode, 1 | 6 | 7)
}

pub struct Frame<'a> {
    pub mode: usize,
    pub time: f32,
    pub opacity: f32,
    pub palette: [[f32; 3]; 4],
    pub analysis: Option<&'a Analysis>,
    pub lenses: Lenses,
}

// Keep displaying the last ready scene while a new pipeline compiles. At
// most two passes are live, even if the listener switches repeatedly.
#[derive(Default)]
pub struct Transition {
    shown: Option<usize>,
    from: Option<usize>,
    elapsed: f32,
}

pub struct Layers {
    pub previous: Option<usize>,
    pub mode: usize,
    pub opacity: f32,
}

impl Transition {
    pub fn tick(&mut self, target: usize, ready: bool, reduced: bool, dt: f32) -> Layers {
        const SECONDS: f32 = 0.32;
        let current = *self.shown.get_or_insert(if ready { target } else { 0 });
        if reduced {
            self.from = None;
            if ready {
                self.shown = Some(target);
            }
        } else {
            if ready && target != current {
                if self.from == Some(target) {
                    self.from = Some(current);
                    self.shown = Some(target);
                    self.elapsed = SECONDS - self.elapsed;
                } else if self.from.is_none() {
                    self.from = Some(current);
                    self.shown = Some(target);
                    self.elapsed = 0.;
                }
            }
            if self.from.is_some() {
                self.elapsed += dt.clamp(0., 1. / 30.);
                if self.elapsed >= SECONDS {
                    self.from = None;
                }
            }
        }
        let t = if self.from.is_some() {
            self.elapsed / SECONDS
        } else {
            1.
        };
        Layers {
            previous: self.from,
            mode: self.shown.unwrap_or(0),
            opacity: t * t * (3. - 2. * t),
        }
    }
}

// Slots are pairs of vec4 values to guarantee identical packing across drivers.
pub const MAX_PANES: usize = 6;

#[derive(Clone, Copy, Default)]
pub struct Lenses {
    pub screen: [f32; 4],
    pub panes: [[f32; 4]; MAX_PANES * 2],
    pub drops: [[f32; 4]; 3],
    pub count: usize,
    origin: Pos2,
    enabled: bool,
}

impl Lenses {
    pub fn new(ui: &Ui, view: Rect, enabled: bool, reduced: bool) -> Self {
        let pointer = ui
            .input(|i| i.pointer.hover_pos())
            .filter(|p| !reduced && enabled && view.contains(*p));
        Self::for_view(view, enabled, pointer)
    }

    fn for_view(view: Rect, enabled: bool, pointer: Option<Pos2>) -> Self {
        let cursor = pointer
            .map(|p| p - view.min)
            .unwrap_or(egui::Vec2::splat(-10_000.));
        Self {
            origin: view.min,
            screen: [view.width(), view.height(), cursor.x, cursor.y],
            enabled,
            ..Self::default()
        }
    }

    pub fn add(&mut self, r: Rect, radius: f32, shade: f32) {
        if !self.enabled
            || self.count >= MAX_PANES
            || !r.is_positive()
            || !r.is_finite()
            || !radius.is_finite()
            || !shade.is_finite()
        {
            return;
        }
        let half = r.size() * 0.5;
        let center = r.center() - self.origin;
        let offset = self.count * 2;
        self.panes[offset] = [center.x, center.y, half.x, half.y];
        self.panes[offset + 1] = [
            radius.clamp(0., half.x.min(half.y)),
            shade.clamp(0., 0.60),
            0.,
            0.,
        ];
        self.count += 1;
    }

    // Fade the material, its shadow, and the UV offset with the controls.
    // The interactive water surface stays active even without glass.
    pub fn visibility(&mut self, alpha: f32) {
        if alpha <= 0. {
            self.count = 0;
        } else if alpha < 1. {
            for i in 0..self.count {
                self.panes[i * 2 + 1][2] = 1. - alpha;
            }
        }
    }
}

macro_rules! scene_source {
    ($ext:literal) => {
        include_str!(concat!("visuals.", $ext)).replace(
            "// LUMA_SCENES",
            concat!(
                include_str!(concat!("scenes/lens.", $ext)),
                "\n",
                include_str!(concat!("scenes/aurora.", $ext)),
                "\n",
                include_str!(concat!("scenes/prism.", $ext)),
                "\n",
                include_str!(concat!("scenes/spectrum_city.", $ext)),
                "\n",
                include_str!(concat!("scenes/ink.", $ext)),
                "\n",
                include_str!(concat!("scenes/ripple.", $ext)),
                "\n",
                include_str!(concat!("scenes/kaleido.", $ext)),
                "\n",
                include_str!(concat!("scenes/cover_field.", $ext)),
                "\n",
            ),
        )
    };
}

pub fn wgsl() -> String {
    scene_source!("wgsl")
}
pub fn glsl() -> String {
    scene_source!("glsl")
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{pos2, vec2};
    use egui_wgpu::wgpu::naga;

    #[test]
    fn transition_waits_for_ready_and_reverses_without_a_cut() {
        let mut fx = Transition::default();
        let direct = fx.tick(2, true, false, 0.01);
        assert_eq!(
            (direct.mode, direct.previous, direct.opacity),
            (2, None, 1.)
        );
        assert_eq!(fx.tick(7, false, false, 0.5).mode, 2);
        let start = fx.tick(7, true, false, 0.5);
        assert_eq!(start.previous, Some(2));
        assert!(start.opacity > 0. && start.opacity < 0.05);
        let reverse = fx.tick(2, true, false, 0.);
        assert!((start.opacity + reverse.opacity - 1.).abs() < 0.00001);
        assert_eq!(reverse.previous, Some(7));
        let instant = fx.tick(9, true, true, 0.);
        assert_eq!(
            (instant.mode, instant.previous, instant.opacity),
            (9, None, 1.)
        );
    }

    #[test]
    fn rapid_choices_bound_the_render_passes_and_settle_on_the_last_request() {
        let mut fx = Transition::default();
        fx.tick(1, true, false, 0.);
        for i in 2..10 {
            let mix = fx.tick(i, true, false, 0.016);
            assert_eq!(mix.previous, Some(1));
            assert_eq!(mix.mode, 2);
        }
        for _ in 0..64 {
            fx.tick(9, true, false, 0.016);
        }
        let done = fx.tick(9, true, false, 0.016);
        assert_eq!((done.mode, done.previous, done.opacity), (9, None, 1.));
    }

    #[test]
    fn wgsl_validates_after_assembly() {
        let shader = wgsl();
        let module = naga::front::wgsl::parse_str(&shader)
            .unwrap_or_else(|err| panic!("{}", err.emit_to_string(&shader)));
        naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::empty(),
        )
        .validate(&module)
        .unwrap_or_else(|err| panic!("{}", err.emit_to_string(&shader)));
    }

    #[test]
    fn scene_slots_and_library_banner_stay_distinct() {
        let (dx, gl) = (wgsl(), glsl());
        for i in 1..=HERO {
            assert!(dx.contains(&format!("case {i}u:")));
            assert!(gl.contains(&format!("mode == {i})")));
            assert_eq!(selected(i as u64), i % HERO);
        }
        assert_eq!(selected(u64::MAX), 0);
        assert_eq!(strength(f32::NAN), 1.);
        assert_eq!(strength(2.), 1.5);
        assert_eq!(strength(-2.), 0.);
        assert!(!has_bands(0) && !has_bands(HERO) && !has_wave(HERO));
    }

    #[test]
    fn glass_uses_logical_local_coordinates_and_bounded_slots() {
        let view = Rect::from_min_size(pos2(120., 80.), vec2(600., 208.));
        let button = Rect::from_center_size(pos2(260., 130.), vec2(120., 40.));
        let mut glass = Lenses::for_view(view, true, Some(pos2(279., 95.)));
        glass.add(Rect::NOTHING, 3., 0.);
        glass.add(button, 2., f32::NAN);
        assert_eq!(glass.count, 0);
        for _ in 0..MAX_PANES + 2 {
            glass.add(button, 50., 1.);
        }
        assert_eq!(glass.screen, [600., 208., 159., 15.]);
        assert_eq!(glass.count, MAX_PANES);
        assert_eq!(glass.panes[0], [140., 50., 60., 20.]);
        assert_eq!(glass.panes[1], [20., 0.6, 0., 0.]);
        glass.drops[0] = [0.1, 0.2, 0.3, 0.4];
        glass.visibility(0.75);
        assert_eq!(glass.panes[1], [20., 0.6, 0.25, 0.]);
        glass.visibility(0.);
        assert_eq!(glass.count, 0);
        assert_eq!(glass.drops[0][3], 0.4);
        let mut flat = Lenses::for_view(view, false, None);
        flat.add(button, 5., 0.4);
        assert_eq!(flat.count, 0);
        assert_eq!(flat.screen, [600., 208., -10000., -10000.]);
    }
}
