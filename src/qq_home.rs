//! Shared QQ Music widgets.
//!
//! The public recommendations page that used to live here was retired in
//! favor of the mobile recommendations ("推荐"). Its song-row and playlist
//! helpers are still used by the recommendation, ranking and public-list
//! views, so they remain here without the old home feed.
use super::{Action, song_menu};
use crate::{design::*, library::QqSong, qq_discovery::Collection, qq_feed::Albums};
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
        let uv = square_uv(ui, id);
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

fn square_uv(ui: &Ui, id: TextureId) -> Rect {
    let [w, h] = ui
        .ctx()
        .tex_manager()
        .read()
        .meta(id)
        .map_or([1, 1], |m| m.size);
    let side = w.min(h) as f32;
    Rect::from_center_size(
        pos2(0.5, 0.5),
        vec2(side / w.max(1) as f32, side / h.max(1) as f32),
    )
}

/// Cover image for a 38pt song row tile, square-cropped and rounded like the
/// local library thumbnails.
pub(super) fn row_cover(ui: &Ui, art: Rect, texture: TextureId) {
    Image::new((texture, art.size()))
        .uv(square_uv(ui, texture))
        .corner_radius(RADIUS_SMALL)
        .paint_at(ui, art);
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
            TYPE_TINY,
            WEIGHT_MEDIUM,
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
            TYPE_CARD,
            WEIGHT_MEDIUM,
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
    albums: &mut Albums,
) -> Option<Action> {
    // The caller has already reserved the row. A clipped row must not occupy
    // a slot in the bounded album queue ahead of the on-screen recordings.
    if !super::row_visible(ui, r) {
        return None;
    }
    let song = &songs[index];
    let cover = albums.show(ui.ctx(), &song.album_mid);
    ui.push_id(("qq-song-row", index), |ui| {
        let metrics = RowMetrics::new(r, r.height() < 52., RowTrailing::MenuOnly);
        if let Some(action) = song_menu::show_at(
            ui,
            r,
            index,
            now.is_some(),
            song_menu::Item::Song(song),
            metrics.menu_x,
        ) {
            return Some(action);
        }
        // Same geometry as the local library rows: a numbered marker, cover
        // tile, title and metadata on shared baselines, duration on the right.
        let row = metrics.row(r, r);
        let more = metrics.menu_x;
        let duration = metrics.duration_x;
        let title = metrics.title_x;
        let metadata_columns = metrics.metadata_columns;
        let title_width = metrics.title_width();
        let hitbox = Rect::from_min_max(row.min, pos2(more - 18., row.bottom()));
        let resp = hit(ui, hitbox, ("song", index, &song.mid));
        let active = now.and_then(|state| state.status(&song.mid));
        let hot = resp.hovered() || resp.has_focus();
        let pressed = resp.is_pointer_button_down_on();
        if let Some(tint) = row_highlight(active.is_some(), pressed, hot) {
            ui.painter().rect_filled(row, RADIUS_ROW, tint);
        }
        if resp.has_focus() {
            focus_ring(ui, row, RADIUS_ROW);
        }
        let y = row.center().y;
        let number = metrics.number_x;
        if active.is_some() || hot {
            draw(
                ui,
                number,
                y,
                ICON_SMALL,
                S::PlayFill,
                if active.is_some() { ACC } else { FG },
            );
        } else {
            txt(
                ui,
                pos2(number, y),
                Align2::CENTER_CENTER,
                format!("{}", index + 1),
                if index >= 999 { TYPE_NOTE } else { TYPE_META },
                WEIGHT_REGULAR,
                QUIET,
                30.,
            );
        }
        let side = metrics.cover_size;
        let cover_rect = metrics.cover(y);
        if let Some(texture) = cover {
            row_cover(ui, cover_rect, texture);
        } else {
            let hue = index % 5;
            ui.painter().rect_filled(
                cover_rect,
                RADIUS_SMALL,
                Color32::from_rgb(44 + hue as u8 * 6, 55, 78 + hue as u8 * 4),
            );
            draw(
                ui,
                cover_rect.center().x,
                cover_rect.center().y,
                side * 0.51,
                S::Music,
                pale(168),
            );
        }
        if hot && active.is_some() {
            ui.painter()
                .rect_filled(cover_rect, RADIUS_SMALL, Color32::from_black_alpha(106));
            draw(
                ui,
                cover_rect.center().x,
                cover_rect.center().y,
                ICON_BUTTON,
                S::PlayFill,
                WHITE,
            );
        }
        let title_color = if active.is_some() { ACC } else { FG };
        let metadata = if hot { pale(207) } else { DIM };
        let stacked =
            metadata_columns.is_none() && !(song.artist.is_empty() && song.album.is_empty());
        let at = pos2(title, if stacked { y - 9.5 } else { y });
        let (used, elided) = recording_title(
            ui,
            at,
            &song.title,
            TYPE_ROW,
            WEIGHT_MEDIUM,
            title_color,
            title_width,
        );
        if elided {
            row_tooltip(ui, &resp, at, &song.title, TYPE_ROW, used);
        }
        let field = |x: f32, y: f32, text: &str, width: f32| -> f32 {
            if width < 3. || text.is_empty() {
                return 0.;
            }
            let at = pos2(x, y);
            let size = if stacked { TYPE_CAPTION } else { TYPE_UI };
            let line = LabelLayout::single_line(ui, text, size, WEIGHT_REGULAR, metadata, width);
            let used = line.width();
            if line.elided() {
                row_tooltip(ui, &resp, at, text, size, used);
            }
            line.paint(ui, at, Align2::LEFT_CENTER, metadata);
            used
        };
        if let Some((artist, album)) = metadata_columns {
            field(artist, y, &song.artist, album - artist - 14.);
            field(
                album,
                y,
                &song.album,
                duration - album - RowMetrics::DURATION_WIDTH,
            );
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
            TYPE_META,
            WEIGHT_REGULAR,
            metadata,
            RowMetrics::DURATION_WIDTH,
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
        let mut albums = Albums::default();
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
                        if let Some(action) = new_song(ui, row, index, songs, None, &mut albums) {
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
            album_mid: String::new(),
        };
        let songs = vec![first.clone(), QqSong::default(), first];
        let (_, labels) = frame(&ctx, &songs, None);
        let (play, _) = frame(&ctx, &songs, Some(labels["3"]));
        assert!(
            matches!(play, Some(Action::OnlineSong { songs: queued, slot: 2 }) if queued == songs)
        );
    }
}
