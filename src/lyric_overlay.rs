//! Optional desktop lyrics. The child borrows the current frame from the
//! player, so a seek or a new song cannot leave a queued caption behind.
use crate::{
    design::{ACC, DIM, FG, S, brand, center, font, icon, txt},
    glass,
    karaoke::{Karaoke, LyricTiming, split_translation, sweep_at},
    library::{Line, Track},
};
use egui::{
    Align2, CentralPanel, Color32, Context, CursorIcon, Frame, Key, PointerButton, Pos2, Rect,
    Sense, Ui, Vec2, ViewportBuilder, ViewportClass, ViewportCommand, ViewportId, pos2, vec2,
};

const SIZE: Vec2 = vec2(640., 132.);
const UNSUNG: Color32 = Color32::from_rgb(144, 151, 165);

#[derive(Default)]
pub(crate) struct Overlay {
    open: bool,
    reduced: bool,
    start: Option<Pos2>,
    follower: Karaoke,
}

impl Overlay {
    pub(crate) fn is_open(&self) -> bool {
        self.open
    }

    pub(crate) fn toggle(&mut self) {
        self.open = !self.open;
        self.start = None;
        self.follower = Karaoke::default();
    }

    pub(crate) fn set_reduced(&mut self, reduced: bool) {
        self.reduced = reduced;
    }

    pub(crate) fn show(
        &mut self,
        ctx: &Context,
        track: &Track,
        lines: &[Line],
        position: f32,
        device_seconds: f32,
        playing: bool,
    ) {
        if !self.open || ctx.embed_viewports() {
            return;
        }
        // Only seed the position once. Re-centering when the main window
        // moves would undo the user's drag, especially across displays.
        if self.start.is_none() {
            self.start = ctx.input(|i| i.viewport().inner_rect.map(initial_position));
        }
        let caption = caption(
            &mut self.follower,
            track,
            lines,
            position,
            device_seconds,
            self.reduced,
        );
        let close = ctx.show_viewport_immediate(
            ViewportId::from_hash_of("luma-desktop-lyrics"),
            window(self.start),
            |child, class| {
                if class == ViewportClass::Embedded {
                    return false;
                }
                child.input(|i| i.viewport().close_requested() || i.key_pressed(Key::Escape))
                    || CentralPanel::default()
                        .frame(Frame::NONE)
                        .show(child, |ui| paint(ui, &caption, playing))
                        .inner
            },
        );
        if close {
            // Omitting the viewport on the next pass closes just this window.
            self.open = false;
            ctx.request_repaint();
        }
    }
}

fn initial_position(parent: Rect) -> Pos2 {
    pos2(
        parent.center().x - SIZE.x * 0.5,
        (parent.bottom() - SIZE.y - 116.).max(parent.top()),
    )
}

fn window(position: Option<Pos2>) -> ViewportBuilder {
    let mut builder = ViewportBuilder::default()
        .with_title("Luma Music · 桌面歌词")
        .with_inner_size(SIZE)
        .with_decorations(false)
        .with_resizable(false)
        .with_transparent(true)
        .with_active(false)
        .with_taskbar(false)
        .with_always_on_top();
    if let Some(pos) = position {
        builder = builder.with_position(pos);
    }
    builder
}

#[derive(Debug, Default, PartialEq)]
struct Caption<'a> {
    main: &'a str,
    note: &'a str,
    next: &'a str,
    sung: Option<f32>,
    note_sung: Option<f32>,
}

fn original(line: &Line) -> &str {
    split_translation(&line.text).0
}

fn caption<'a>(
    follower: &mut Karaoke,
    track: &'a Track,
    lines: &'a [Line],
    position: f32,
    device_seconds: f32,
    reduced: bool,
) -> Caption<'a> {
    let Some(first) = lines.first() else {
        return if track.title.is_empty() {
            Caption {
                main: "尚未选择歌曲",
                ..Default::default()
            }
        } else {
            Caption {
                main: &track.title,
                note: &track.artist,
                next: "暂无歌词",
                ..Default::default()
            }
        };
    };

    // Plain text has no temporal anchor. Never invent a sweep for it.
    let (current, companion, next, clock) = if first.time < 0. {
        (first, None, lines.get(1), None)
    } else {
        let time = LyricTiming::new(track.lyric_delay_ms, device_seconds).display(position);
        let cue = follower.cue(lines, time);
        let next = lines.get(cue.end);
        if cue.first == cue.end {
            return Caption {
                main: if cue.first == 0 { "前奏" } else { "间奏" },
                next: next.map_or("", original),
                ..Default::default()
            };
        }
        let group = &lines[cue.first..cue.end];
        (&group[0], group.get(1), next, Some((time, cue.until)))
    };
    let progress = |line: &Line| {
        let (time, until) = clock?;
        (!line.words.is_empty()).then(|| {
            sweep_at(line, time, until)
                .display_chars(reduced)
                .min(original(line).chars().count() as f32)
        })
    };
    let (main, legacy) = split_translation(&current.text);
    let annotation = [
        current.translation.as_str(),
        current.romanization.as_str(),
        legacy.unwrap_or_default(),
    ]
    .into_iter()
    .find(|s| !s.trim().is_empty());
    // A backing voice keeps its own timing, even if the lead is untimed.
    // Never apply its sweep to a translation that occupies the same slot.
    let (note, note_sung) = match (annotation, companion) {
        (Some(text), _) => (text, None),
        (None, Some(voice)) => (original(voice), progress(voice)),
        _ => ("", None),
    };
    Caption {
        main,
        note,
        next: next.map_or("", original),
        sung: progress(current),
        note_sung,
    }
}

fn paint(ui: &mut Ui, caption: &Caption<'_>, playing: bool) -> bool {
    let r = ui.max_rect().shrink(4.);
    glass::surface(
        ui,
        r,
        25.,
        Color32::from_rgba_unmultiplied(24, 28, 37, 237),
        0.48,
    );
    let mut handle = r;
    handle.max.x -= 48.;
    let drag = ui
        .interact(handle, ui.id().with("drag-lyrics"), Sense::click_and_drag())
        .on_hover_cursor(CursorIcon::Grab);
    if drag.drag_started_by(PointerButton::Primary) {
        ui.ctx().send_viewport_cmd(ViewportCommand::StartDrag);
    }

    let c = r.center();
    let mark = pos2(r.left() + 28., c.y);
    if playing {
        brand(ui, mark);
    } else {
        for dx in [-4., 4.] {
            ui.painter()
                .rect_filled(center(mark.x + dx, mark.y, 4., 16.), 2., DIM);
        }
    }
    let width = (r.width() - 104.).max(1.);
    let rows = usize::from(!caption.note.is_empty()) + usize::from(!caption.next.is_empty());
    let y = c.y - [0., 18., 32.][rows];
    paint_main(ui, pos2(c.x, y), width, caption);
    let note_at = pos2(c.x, y + 36.);
    if let Some(sung) = caption.note_sung {
        let (text, progress) = excerpt(caption.note, sung);
        let bounds = Rect::from_center_size(note_at, vec2(width, 26.));
        let painter = ui.painter_at(bounds);
        let line = painter.layout_no_wrap(text.to_owned(), font(17., 1), UNSUNG);
        paint_progress(&painter, bounds, line, progress);
    } else if !caption.note.is_empty() {
        txt(
            ui,
            note_at,
            Align2::CENTER_CENTER,
            excerpt(caption.note, 0.).0,
            17.,
            1,
            Color32::from_rgb(210, 219, 237),
            width,
        );
    }
    if !caption.next.is_empty() {
        txt(
            ui,
            pos2(c.x, c.y + if rows == 2 { 34. } else { 20. }),
            Align2::CENTER_CENTER,
            excerpt(caption.next, 0.).0,
            17.,
            1,
            DIM,
            width,
        );
    }
    icon(ui, r.right() - 27., c.y, 21., S::Close, DIM, "关闭桌面歌词")
}

// Some sidecars put a whole paragraph in one line. Keep text shaping bounded
// and move the window in chunks so the current syllable has context on both sides.
fn excerpt(text: &str, sung: f32) -> (&str, f32) {
    let skip = (sung as usize).saturating_sub(96) / 64 * 64;
    let start = text.char_indices().nth(skip).map_or(text.len(), |(i, _)| i);
    let text = &text[start..];
    let end = text.char_indices().nth(256).map_or(text.len(), |(i, _)| i);
    (&text[..end], sung - skip as f32)
}

fn paint_main(ui: &Ui, at: Pos2, width: f32, caption: &Caption<'_>) {
    let (text, progress) = excerpt(caption.main, caption.sung.unwrap_or_default());
    let bounds = Rect::from_center_size(at, vec2(width, 46.));
    let painter = ui.painter_at(bounds);
    let layout = |size| painter.layout_no_wrap(text.to_owned(), font(size, 2), UNSUNG);
    // Fit an ordinary long sentence as a whole before following a moving
    // syllable. Keep a readable lower bound even on paragraph-length rows.
    let mut line = layout(28.);
    let size = (28. * (width - 2.) / line.size().x.max(1.))
        .floor()
        .clamp(20., 28.);
    if caption.sung.is_none() {
        txt(ui, at, Align2::CENTER_CENTER, text, size, 2, FG, width);
        return;
    }
    if size < 28. {
        line = layout(size);
    }
    paint_progress(&painter, bounds, line, progress);
}

fn paint_progress(
    painter: &egui::Painter,
    bounds: Rect,
    line: std::sync::Arc<egui::Galley>,
    progress: f32,
) {
    let Some(row) = line.rows.first() else { return };
    let at = bounds.center();
    let width = bounds.width();
    // Phase is a Unicode character count. A proportional font needs actual
    // glyph advances here, particularly for mixed Latin and CJK lines.
    let edge = row
        .glyphs
        .get(progress as usize)
        .map_or(line.size().x, |glyph| {
            glyph.pos.x + glyph.advance_width * progress.fract()
        });
    let left = if line.size().x <= width {
        at.x - line.size().x * 0.5
    } else {
        bounds.left() - (edge - width * 0.5).clamp(0., line.size().x - width)
    };
    let origin = pos2(left, at.y - line.size().y * 0.5);
    painter.galley(origin, line.clone(), UNSUNG);
    let mut sung = bounds;
    sung.max.x = left + edge;
    if sung.is_positive() {
        let highlight = ACC.lerp_to_gamma(FG, 0.3);
        painter
            .with_clip_rect(sung)
            .galley_with_override_text_color(origin, line, highlight);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(time: f32, text: &str) -> Line {
        Line {
            time,
            text: text.into(),
            ..Default::default()
        }
    }

    #[test]
    fn optional_window_does_not_activate_or_cover_the_compact_transport() {
        let mut overlay = Overlay::default();
        assert!(!overlay.is_open());
        overlay.set_reduced(true);
        overlay.toggle();
        assert!(overlay.is_open() && overlay.reduced);
        let parent = Rect::from_min_size(pos2(-1200., 90.), vec2(884., 600.));
        let pos = initial_position(parent);
        let bounds = Rect::from_min_size(pos, SIZE);
        assert!(parent.contains_rect(bounds));
        assert!(bounds.bottom() <= parent.bottom() - 100.);
        let config = window(Some(pos));
        assert_eq!(config.active, Some(false));
        assert_eq!(config.taskbar, Some(false));
        assert_eq!(config.window_level, Some(egui::WindowLevel::AlwaysOnTop));
        overlay.toggle();
        assert!(!overlay.is_open());
    }

    #[test]
    fn combined_offsets_seek_and_reduced_syllables_use_the_player_clock() {
        let track = Track {
            lyric_delay_ms: 150,
            ..Default::default()
        };
        let lines = [
            Line {
                words: vec![(2., "甲".into()), (3., "A".into())],
                translation: "译文".into(),
                romanization: "注音".into(),
                ..row(2., "甲A / 旧译")
            },
            row(4., "乙\n下行译文"),
        ];
        let mut follower = Karaoke::default();
        let mut at = |t, reduced| caption(&mut follower, &track, &lines, t, 0.1, reduced);
        let intro = at(2.249, false);
        assert_eq!((intro.main, intro.next, intro.sung), ("前奏", "甲A", None));
        assert_eq!(
            at(2.75, false),
            Caption {
                main: "甲A",
                note: "译文",
                next: "乙",
                sung: Some(0.5),
                note_sung: None,
            }
        );
        assert_eq!(at(2.75, true).sung, Some(1.));
        let next = at(4.25, false);
        assert_eq!((next.main, next.note, next.next), ("乙", "下行译文", ""));
        assert_eq!(at(3.75, false).sung, Some(1.5));
    }

    #[test]
    fn untimed_and_instrumental_material_never_fakes_a_sweep() {
        let mut follower = Karaoke::default();
        let track = Track {
            title: "测试曲".into(),
            artist: "演奏者".into(),
            ..Default::default()
        };
        let empty = caption(&mut follower, &track, &[], 9., 0., false);
        assert_eq!(
            (empty.main, empty.note, empty.next),
            ("测试曲", "演奏者", "暂无歌词")
        );
        let plain = [row(-1., "甲 / 译文"), row(-1., "乙")];
        assert_eq!(
            caption(&mut follower, &track, &plain, 38., 0., false),
            Caption {
                main: "甲",
                note: "译文",
                next: "乙",
                sung: None,
                note_sung: None,
            }
        );
    }

    #[test]
    fn simultaneous_parts_and_long_break_keep_the_next_distinct_cue() {
        let mut follower = Karaoke::default();
        let track = Track::default();
        let lines = [row(0., "甲"), row(0., "伴唱"), row(20., "乙")];
        let now = caption(&mut follower, &track, &lines, 1., 0., false);
        assert_eq!((now.main, now.note, now.next), ("甲", "伴唱", "乙"));
        let gap = caption(&mut follower, &track, &lines, 10., 0., false);
        assert_eq!((gap.main, gap.next, gap.sung), ("间奏", "乙", None));
    }

    #[test]
    fn simultaneous_backing_has_a_visible_sweep_without_retiming_the_lead() {
        let lines = crate::ttml::parse(
            r#"<tt><p begin="2" end="5">主唱<span role="x-bg" begin="2" end="4">
                <span begin="2" end="3">A</span><span begin="3" end="4">B</span>
            </span></p><p begin="6">下句</p></tt>"#,
        );
        let mut follower = Karaoke::default();
        let track = Track::default();
        let mut at = |t, reduced| caption(&mut follower, &track, &lines, t, 0., reduced);
        let now = at(2.5, false);
        assert_eq!((now.main, now.note, now.next), ("主唱", "AB", "下句"));
        assert_eq!((now.sung, now.note_sung), (None, Some(0.5)));
        assert_eq!(at(2.5, true).note_sung, Some(1.));
        assert_eq!(at(3.5, false).note_sung, Some(1.5));
        assert_eq!(at(6., false).note_sung, None);

        let ctx = Context::default();
        let mut fonts = egui::FontDefinitions::default();
        let fallback = fonts.families[&egui::FontFamily::Proportional].clone();
        for name in ["Medium", "Bold"] {
            fonts
                .families
                .insert(egui::FontFamily::Name(name.into()), fallback.clone());
        }
        ctx.set_fonts(fonts);
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, SIZE)),
            ..Default::default()
        };
        let output = ctx.run(input, |ctx| {
            CentralPanel::default().frame(Frame::NONE).show(ctx, |ui| {
                paint(ui, &now, true);
            });
        });
        assert!(output.shapes.iter().any(|shape| {
            let egui::Shape::Text(text) = &shape.shape else {
                return false;
            };
            text.galley.text() == "AB"
                && text.override_text_color.is_some()
                && shape.clip_rect.right() > text.pos.x
                && shape.clip_rect.right() < text.pos.x + text.galley.size().x
        }));
    }

    #[test]
    fn duet_clocks_are_independent_and_never_color_annotations() {
        let mut lines = [
            Line {
                words: vec![(2., "甲".into()), (4., "乙".into())],
                ..row(2., "甲乙")
            },
            Line {
                words: vec![(2., "丙".into()), (3., "丁".into())],
                ..row(2., "丙丁")
            },
            row(6., "下句"),
        ];
        let track = Track::default();
        let mut follower = Karaoke::default();
        let duet = caption(&mut follower, &track, &lines, 2.5, 0., false);
        assert_eq!((duet.sung, duet.note_sung), (Some(0.25), Some(0.5)));
        lines[0].translation = "译文".into();
        let annotated = caption(&mut follower, &track, &lines, 2.5, 0., false);
        assert_eq!((annotated.note, annotated.note_sung), ("译文", None));
        assert_eq!((annotated.sung, annotated.next), (Some(0.25), "下句"));
    }

    #[test]
    fn long_lines_keep_multibyte_boundaries_and_fractional_progress() {
        let text = "甲a乙".repeat(500);
        let (visible, progress) = excerpt(&text, 701.5);
        assert_eq!(visible.chars().count(), 256);
        assert_eq!(
            visible.chars().nth(progress as usize),
            text.chars().nth(701)
        );
        assert_eq!(progress.fract(), 0.5);
        let (end, progress) = excerpt(&text, 1500.);
        assert_eq!(end.chars().count() as f32, progress);
    }
}
