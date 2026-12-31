//! Shared QQ Music widgets.
//!
//! The public recommendations page that used to live here was retired in
//! favor of the mobile recommendations ("推荐"). Its song-row and playlist
//! helpers are still used by the recommendation, ranking and public-list
//! views, so they remain here without the old home feed.
use super::{Action, song_menu};
use crate::{design::*, library::QqSong, qq_discovery::Collection};
use egui::*;

fn plays(n: u64) -> String {
    let (unit, suffix) = match n {
        100_000_000.. => (100_000_000, "亿"),
        10_000.. => (10_000, "万"),
        _ => return n.to_string(),
    };
    let whole = n / unit;
    let tenth = n % unit / (unit / 10);
    if tenth == 0 {
        format!("{whole}{suffix}")
    } else {
        format!("{whole}.{tenth}{suffix}")
    }
}

pub(super) fn cover_art(ui: &Ui, art: Rect, texture: Option<TextureId>) {
    if let Some(id) = texture {
        let [w, h] = ui
            .ctx()
            .tex_manager()
            .read()
            .meta(id)
            .map_or([1, 1], |m| m.size);
        let side = w.min(h) as f32;
        let uv = Rect::from_center_size(
            pos2(0.5, 0.5),
            vec2(side / w.max(1) as f32, side / h.max(1) as f32),
        );
        Image::new((id, art.size()))
            .uv(uv)
            .corner_radius(11.)
            .paint_at(ui, art);
    } else {
        ui.painter().rect_filled(art, 11., PANEL);
        let c = art.center();
        draw(ui, c.x, c.y, 34., S::MusicNote, QUIET);
    }
}

pub(super) fn playlist(
    ui: &mut Ui,
    r: Rect,
    item: &Collection,
    index: usize,
    texture: Option<TextureId>,
) -> bool {
    let resp = hit(ui, r, ("playlist", index, item.id));
    let hovered = resp.hovered() || resp.has_focus();
    let art = Rect::from_min_size(r.min, Vec2::splat(r.width()));
    let c = art.center();
    cover_art(ui, art, texture);
    if hovered {
        ui.painter()
            .rect_filled(art, 11., Color32::from_black_alpha(64));
        ui.painter().circle_filled(c, 20., WHITE);
        draw(ui, c.x + 1., c.y, 22., S::PlayFill, BASE);
    }
    if item.plays > 0 {
        let count = plays(item.plays);
        let width = (count.chars().count() as f32 * 7.5 + 30.).min(art.width() - 12.);
        let badge = rect(art.right() - width - 6., art.bottom() - 26., width, 20.);
        ui.painter()
            .rect_filled(badge, 10., Color32::from_black_alpha(155));
        draw(
            ui,
            badge.left() + 11.,
            badge.center().y,
            11.,
            S::PlayFill,
            WHITE,
        );
        label(
            ui,
            badge.left() + 20.,
            badge.center().y,
            count,
            11.5,
            1,
            WHITE,
            width - 23.,
        );
    }
    let tint = if hovered { ACC } else { FG };
    if r.bottom() - art.bottom() >= 48. {
        let area = Rect::from_min_max(pos2(r.left(), art.bottom() + 7.), r.max);
        two_line_title(ui, area, &item.title, tint);
    } else {
        label(
            ui,
            r.left(),
            (r.bottom() + art.bottom()) * 0.5,
            item.title.replace(['\u{fe0e}', '\u{fe0f}'], ""),
            14.5,
            1,
            tint,
            r.width(),
        );
    }
    resp.on_hover_ui(|ui| {
        ui.label(&item.title);
        if !item.creator.is_empty() {
            ui.weak(&item.creator);
        }
        if item.count > 0 {
            ui.weak(format!("{} 首", item.count));
        }
        ui.label("查看歌单");
    })
    .clicked()
}

// Measure once with the same MiSans advances used for drawing. Only an
// elided field can open a tooltip; the whole row remains a play target.
fn row_tooltip(ui: &Ui, row: &Response, at: Pos2, text: &str, size: f32, used: f32) {
    let bounds = Align2::LEFT_CENTER.anchor_size(at, vec2(used, size + 4.));
    if row.hover_pos().is_some_and(|p| bounds.contains(p)) {
        egui::Tooltip::for_enabled(row)
            .at_pointer()
            .width((ui.ctx().screen_rect().width() - 24.).clamp(1., 560.))
            .show(|ui| {
                ui.add(Label::new(text).wrap().show_tooltip_when_elided(false));
            });
    }
}

pub(super) fn new_song(
    ui: &mut Ui,
    r: Rect,
    index: usize,
    songs: &[QqSong],
    now: Option<song_menu::Current>,
) -> Option<Action> {
    let song = &songs[index];
    ui.push_id(("qq-song-row", index), |ui| {
        if let Some(action) =
            song_menu::show(ui, r, index, now.is_some(), song_menu::Item::Song(song))
        {
            return Some(action);
        }
        // Same geometry as the local library rows: a numbered marker, cover
        // tile, title and metadata on shared baselines, duration on the right.
        let row = rect(r.left(), r.top() + 2., r.width() - 16., r.height() - 4.);
        let more = r.right() - 20.;
        let duration = more - 44.;
        let title = r.left() + 87.;
        let text = duration - 56. - title;
        let metadata_columns = (text >= 570.).then_some((title + text * 0.46, title + text * 0.69));
        let title_width =
            metadata_columns.map_or(duration - 56., |(artist, _)| artist - 16.) - title;
        let hitbox = Rect::from_min_max(row.min, pos2(more - 18., row.bottom()));
        let resp = hit(ui, hitbox, ("song", index, &song.mid));
        let active = now.and_then(|state| state.status(&song.mid));
        let hot = resp.hovered() || resp.has_focus();
        let pressed = resp.is_pointer_button_down_on();
        if hot || pressed || active.is_some() {
            let tint = match (active.is_some(), pressed, hot) {
                (true, true, _) => ACC.gamma_multiply(0.18),
                (true, false, true) => ACC.gamma_multiply(0.14),
                (true, false, _) => ACC.gamma_multiply(0.095),
                (false, true, _) => pale(24),
                _ => pale(13),
            };
            ui.painter().rect_filled(row, 10., tint);
        }
        if resp.has_focus() {
            focus_ring(ui, row, 10.);
        }
        let y = row.center().y;
        let number = r.left() + 19.;
        if active.is_some() || hot {
            draw(
                ui,
                number,
                y,
                16.,
                S::PlayFill,
                if active.is_some() { ACC } else { FG },
            );
        } else {
            txt(
                ui,
                pos2(number, y),
                Align2::CENTER_CENTER,
                format!("{}", index + 1),
                if index >= 999 { 12. } else { 13. },
                0,
                QUIET,
                30.,
            );
        }
        let side = if row.height() < 46. { 36. } else { 38. };
        let cover = center(r.left() + 38. + side * 0.5, y, side, side);
        let hue = index % 5;
        ui.painter().rect_filled(
            cover,
            6.,
            Color32::from_rgb(44 + hue as u8 * 6, 55, 78 + hue as u8 * 4),
        );
        draw(
            ui,
            cover.center().x,
            cover.center().y,
            side * 0.51,
            S::Music,
            pale(168),
        );
        if hot && active.is_some() {
            ui.painter()
                .rect_filled(cover, 6., Color32::from_black_alpha(106));
            draw(
                ui,
                cover.center().x,
                cover.center().y,
                18.,
                S::PlayFill,
                WHITE,
            );
        }
        let title_color = if active.is_some() { ACC } else { FG };
        let metadata = if hot { pale(207) } else { DIM };
        let stacked =
            metadata_columns.is_none() && !(song.artist.is_empty() && song.album.is_empty());
        let at = pos2(title, if stacked { y - 9.5 } else { y });
        let (used, elided) = recording_title(ui, at, &song.title, 15., 1, title_color, title_width);
        if elided {
            row_tooltip(ui, &resp, at, &song.title, 15., used);
        }
        let field = |x: f32, y: f32, text: &str, width: f32| -> f32 {
            if width < 3. || text.is_empty() {
                return 0.;
            }
            let at = pos2(x, y);
            let size = if stacked { 12.5 } else { 14. };
            let line = LabelLayout::single_line(ui, text, size, 0, metadata, width);
            let used = line.width();
            if line.elided() {
                row_tooltip(ui, &resp, at, text, size, used);
            }
            line.paint(ui, at, Align2::LEFT_CENTER, metadata);
            used
        };
        if let Some((artist, album)) = metadata_columns {
            field(artist, y, &song.artist, album - artist - 14.);
            field(album, y, &song.album, duration - album - 56.);
        } else if stacked {
            let y = y + 10.5;
            let artist_max = if song.album.is_empty() {
                title_width
            } else {
                title_width * 0.48
            };
            let used = field(title, y, &song.artist, artist_max);
            let mut x = title + used;
            if used > 0. && !song.album.is_empty() {
                ui.painter().circle_filled(pos2(x + 8., y), 1.1, QUIET);
                x += 16.;
            }
            field(x, y, &song.album, title + title_width - x);
        }
        let time = if song.duration > 0. {
            clock_text(song.duration)
        } else {
            "–:–".into()
        };
        txt(
            ui,
            pos2(duration, y),
            Align2::RIGHT_CENTER,
            time,
            13.,
            0,
            metadata,
            56.,
        );
        resp.clicked().then(|| Action::OnlineSong {
            songs: songs.to_vec(),
            slot: index,
        })
    })
    .inner
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn frame(
        ctx: &Context,
        songs: &[QqSong],
        click: Option<Pos2>,
    ) -> (Option<Action>, HashMap<String, Pos2>) {
        let events = click.map_or_else(Vec::new, |pos| {
            let button = |pressed| Event::PointerButton {
                pos,
                button: PointerButton::Primary,
                pressed,
                modifiers: Modifiers::NONE,
            };
            vec![Event::PointerMoved(pos), button(true), button(false)]
        });
        let mut result = None;
        let area = rect(0., 0., 658., 200.);
        let out = ctx.run(
            RawInput {
                screen_rect: Some(area),
                events,
                ..Default::default()
            },
            |ctx| {
                CentralPanel::default().frame(Frame::NONE).show(ctx, |ui| {
                    for (index, _) in songs.iter().enumerate().take(3) {
                        let row = rect(0., index as f32 * 60., area.width(), 56.);
                        if let Some(action) = new_song(ui, row, index, songs, None) {
                            result = Some(action);
                        }
                    }
                });
            },
        );
        let mut labels = HashMap::new();
        for shape in out.shapes {
            let Shape::Text(t) = shape.shape else {
                continue;
            };
            let bounds = t.visual_bounding_rect();
            if !t.galley.elided && shape.clip_rect.expand(2.).contains_rect(bounds) {
                labels.insert(t.galley.text().to_owned(), bounds.center());
            }
        }
        (result, labels)
    }

    #[test]
    fn play_counts_use_compact_units() {
        assert_eq!(plays(0), "0");
        assert_eq!(plays(9_999), "9999");
        assert_eq!(plays(12_345), "1.2万");
        assert_eq!(plays(12_000), "1.2万");
        assert_eq!(plays(10_000), "1万");
        assert_eq!(plays(230_000_000), "2.3亿");
    }

    #[test]
    fn new_song_row_keeps_the_second_occurrence_after_an_unavailable_song() {
        let ctx = Context::default();
        crate::design::setup(&ctx);
        let first = QqSong {
            mid: "M03ABC".into(),
            title: "首发".into(),
            album: "新专辑".into(),
            artist: "歌手".into(),
            duration: 197.,
        };
        let songs = vec![first.clone(), QqSong::default(), first];
        let (_, labels) = frame(&ctx, &songs, None);
        let (play, _) = frame(&ctx, &songs, Some(labels["3"]));
        assert!(
            matches!(play, Some(Action::OnlineSong { songs: queued, slot: 2 }) if queued == songs)
        );
    }
}
