//! QQ Music's public recommendations. The feed owns all I/O and textures.
use super::{Action, song_menu};
use crate::{
    design::*,
    library::QqSong,
    qq_discovery::Collection,
    qq_feed::{Feed, SongSource},
};
use egui::*;
use std::time::Duration;

pub(super) fn show(
    ui: &mut Ui,
    r: Rect,
    feed: &mut Feed,
    now: Option<song_menu::Current>,
) -> Option<Action> {
    let home = Home {
        now,
        lists: feed.lists(),
        songs: feed.songs(),
        tabs: (feed.source == SongSource::Radio || crate::qq_catalog_port::enabled())
            .then_some(feed.source),
        loading: feed.loading(),
        wait: feed.refresh_wait(),
        error: feed.error(),
    };
    let (action, command) = home.render(ui, r, |id| feed.cover(id));
    match command {
        Some(Command::Refresh) => feed.begin(ui.ctx(), true),
        Some(Command::Select(source)) => {
            feed.source = source;
            ui.ctx().request_repaint();
        }
        None => {}
    }
    action
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Command {
    Refresh,
    Select(SongSource),
}

#[derive(Default)]
struct Home<'a> {
    lists: &'a [Collection],
    songs: &'a [QqSong],
    tabs: Option<SongSource>,
    now: Option<song_menu::Current>,
    loading: bool,
    wait: Option<Duration>,
    error: Option<&'a str>,
}

impl Home<'_> {
    fn render(
        &self,
        ui: &mut Ui,
        r: Rect,
        cover: impl Fn(i64) -> Option<TextureId>,
    ) -> (Option<Action>, Option<Command>) {
        if self.lists.is_empty() && self.songs.is_empty() {
            // Keep the way back to cached releases during a radio request or failure.
            let mut command = None;
            if self.tabs.is_some() {
                command = self.song_heading(ui, rect(r.left(), r.top(), r.width(), 34.));
            }
            let c = r.center();
            if self.loading {
                Spinner::new()
                    .size(22.)
                    .color(ACC)
                    .paint_at(ui, center(c.x, c.y - 20., 24., 24.));
                txt(
                    ui,
                    c + vec2(0., 17.),
                    Align2::CENTER_CENTER,
                    "正在加载 QQ 音乐推荐…",
                    15.,
                    1,
                    DIM,
                    r.width() - 24.,
                );
                return (None, command);
            }
            draw(ui, c.x, c.y - 46., 32., S::MusicNote, QUIET);
            txt(
                ui,
                c - vec2(0., 3.),
                Align2::CENTER_CENTER,
                self.error.unwrap_or("暂时没有可用的推荐"),
                15.,
                1,
                DIM,
                r.width() - 24.,
            );
            if self.reload(ui, center(c.x, c.y + 41., 118., 34.), "重新加载") {
                command = Some(Command::Refresh);
            }
            return (None, command);
        }

        let compact = r.height() < 380. || r.width() < 740.;
        let mut action = None;
        let mut command = None;
        // One scroll area keeps the songs accessible even when the window is
        // too short for a separate list viewport below the covers.
        ui.scope_builder(
            UiBuilder::new()
                .id_salt("qq-home")
                .max_rect(r)
                .layout(Layout::top_down(Align::Min)),
            |ui| {
                ui.set_clip_rect(ui.clip_rect().intersect(r));
                ui.spacing_mut().item_spacing.y = 0.;
                ScrollArea::vertical()
                    .id_salt("feed")
                    .auto_shrink([false; 2])
                    .show(ui, |ui| {
                        let width = ui.available_width() - 10.;
                        let gap = if compact { 12. } else { 18. };
                        let target = if compact { 169. } else { 205. };
                        let columns = ((width + gap) / target).ceil().clamp(4., 6.) as usize;
                        let side = (width + gap) / columns as f32 - gap;
                        let heading = band(ui, width, if compact { 32. } else { 38. });
                        let (start, request) = self.header(ui, heading, columns);
                        command = request;

                        if !self.lists.is_empty() {
                            ui.add_space(if compact { 5. } else { 10. });
                            let strip = band(ui, width, side + if compact { 29. } else { 51. });
                            if ui.is_rect_visible(strip) {
                                for (i, item) in
                                    self.lists.iter().skip(start).take(columns).enumerate()
                                {
                                    let card = rect(
                                        strip.left() + i as f32 * (side + gap),
                                        strip.top(),
                                        side,
                                        strip.height(),
                                    );
                                    if playlist(ui, card, item, start + i, cover(item.id)) {
                                        action = Some(Action::OnlineList(item.id));
                                    }
                                }
                            }
                            ui.add_space(if compact { 2. } else { 12. });
                            let songs = band(ui, width, if compact { 35. } else { 42. });
                            command = self.song_heading(ui, songs).or(command);
                            if self.songs.is_empty() {
                                let status = if self.loading {
                                    "正在加载…"
                                } else if self.tabs == Some(SongSource::Radio) {
                                    "暂时无法获取随心听"
                                } else {
                                    "暂时无法获取新歌"
                                };
                                let offset = self.song_heading_width();
                                label(
                                    ui,
                                    songs.left() + offset,
                                    songs.center().y,
                                    status,
                                    14.,
                                    0,
                                    DIM,
                                    width - offset,
                                );
                            }
                        }

                        let row = if compact { 43. } else { 50. };
                        let body = band(ui, width, row * self.songs.len() as f32);
                        let first = ((ui.clip_rect().top() - body.top()) / row).floor() as usize;
                        let end = ((ui.clip_rect().bottom() - body.top()) / row).ceil() as usize;
                        for i in first..end.min(self.songs.len()) {
                            let r = rect(body.left(), body.top() + i as f32 * row, width, row);
                            if let Some(chosen) = new_song(ui, r, i, self.songs, self.now) {
                                action = Some(chosen);
                            }
                        }
                    });
            },
        );
        (action, command)
    }

    fn song_heading_width(&self) -> f32 {
        if self.tabs.is_some() { 174. } else { 96. }
    }

    fn song_heading(&self, ui: &mut Ui, r: Rect) -> Option<Command> {
        let y = r.center().y;
        let Some(selected) = self.tabs else {
            label(ui, r.left(), y, "新歌首发", 19., 2, FG, 96.);
            return None;
        };
        let mut command = None;
        for (source, title, offset, width) in [
            (SongSource::Releases, "新歌首发", 0., 76.),
            (SongSource::Radio, "随心听", 96., 57.),
        ] {
            let x = r.left() + offset;
            let area = rect(x, r.top(), width + 8., r.height());
            let response = hit(ui, area, ("qq-home-source", source));
            let response = if source == SongSource::Radio {
                response.on_hover_text("从公开推荐歌单中随机选一张，刷新可换歌单")
            } else {
                response
            };
            let color = if source == selected {
                ui.painter()
                    .rect_filled(rect(x, r.bottom() - 3., width, 2.5), 1.25, ACC);
                FG
            } else if response.hovered() || response.has_focus() {
                ACC
            } else {
                DIM
            };
            label(ui, x, y, title, 19., 2, color, area.width());
            if response.clicked() && selected != source {
                command = Some(Command::Select(source));
            }
        }
        if selected == SongSource::Radio
            && !self.songs.is_empty()
            && !self.lists.is_empty()
            && r.width() > 365.
        {
            label(
                ui,
                r.left() + 177.,
                y,
                "来自公开推荐歌单",
                13.,
                0,
                DIM,
                r.width() - 185.,
            );
        }
        command
    }

    fn header(&self, ui: &mut Ui, r: Rect, columns: usize) -> (usize, Option<Command>) {
        let y = r.center().y;
        let mut command = None;
        let title_width = if self.lists.is_empty() {
            command = self.song_heading(ui, r);
            self.song_heading_width()
        } else {
            label(ui, r.left(), y, "推荐歌单", 19., 2, FG, 96.);
            96.
        };
        let mut right = r.right();
        let pages = self.lists.len().div_ceil(columns);
        let mut page = 0;
        if pages > 1 {
            let id = ui.make_persistent_id(("page", self.lists[0].id, columns));
            page = ui
                .data(|data| data.get_temp::<usize>(id))
                .unwrap_or(0)
                .min(pages - 1);
            if icon(
                ui,
                right - 50.,
                y,
                17.,
                S::ChevronBackward,
                DIM,
                "上一页歌单",
            ) {
                page = (page + pages - 1) % pages;
            }
            if icon(
                ui,
                right - 15.,
                y,
                17.,
                S::ChevronForward,
                DIM,
                "下一页歌单",
            ) {
                page = (page + 1) % pages;
            }
            ui.data_mut(|data| data.insert_temp(id, page));
            txt(
                ui,
                pos2(right - 76., y),
                Align2::RIGHT_CENTER,
                format!("{} / {pages}", page + 1),
                13.,
                1,
                DIM,
                60.,
            );
            right -= 138.;
        }
        let reload = center(right - 44., y, 88., 30.);
        if self.reload(ui, reload, "刷新") {
            command = Some(Command::Refresh);
        }
        if let Some(reason) = self.error.filter(|_| !self.loading) {
            let status = rect(
                r.left() + title_width + 2.,
                r.top(),
                reload.left() - r.left() - title_width - 20.,
                r.height(),
            );
            label(ui, status.left(), y, reason, 13., 0, DIM, status.width());
            ui.interact(status, ui.id().with("error"), Sense::hover())
                .on_hover_text(reason);
        }
        (page * columns, command)
    }

    fn reload(&self, ui: &mut Ui, r: Rect, text: &str) -> bool {
        if self.loading {
            let y = r.center().y;
            Spinner::new()
                .size(15.)
                .color(ACC)
                .paint_at(ui, center(r.left() + 13., y, 16., 16.));
            let status = if self.lists.is_empty() || self.songs.is_empty() {
                "加载中"
            } else {
                "刷新中"
            };
            label(ui, r.left() + 28., y, status, 14., 1, DIM, 56.);
            return false;
        }
        if let Some(wait) = self.wait.filter(|d| !d.is_zero()) {
            let seconds = wait.as_secs_f64().ceil() as u64;
            ui.ctx()
                .request_repaint_after(wait.saturating_sub(Duration::from_secs(seconds - 1)));
            let caption = if self.error.is_some() {
                "重试"
            } else {
                "刷新"
            };
            txt(
                ui,
                r.center(),
                Align2::CENTER_CENTER,
                format!("{seconds} 秒后{caption}"),
                13.,
                1,
                DIM,
                r.width(),
            );
            return false;
        }
        pill(ui, r, Some(S::Refresh), text, false)
    }
}

fn band(ui: &mut Ui, width: f32, height: f32) -> Rect {
    ui.allocate_space(vec2(width, height)).1
}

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

pub(super) fn new_song(
    ui: &mut Ui,
    mut r: Rect,
    index: usize,
    songs: &[QqSong],
    now: Option<song_menu::Current>,
) -> Option<Action> {
    let song = &songs[index];
    if let Some(action) = song_menu::show(ui, r, index, now.is_some(), song_menu::Item::Song(song))
    {
        return Some(action);
    }
    let active = now.and_then(|state| state.status(&song.mid));
    r.max.x -= 37.;
    let resp = hit(ui, r, ("song", index, &song.mid));
    let hovered = resp.hovered() || resp.has_focus();
    if hovered {
        ui.painter().rect_filled(r, 10., pale(16));
    }
    let y = r.center().y;
    let title = r.left() + 44.;
    let duration = r.right() - 125.;
    let artist = title + (duration - title - 70.) * 0.57;
    txt(
        ui,
        pos2(title - 12., y),
        Align2::RIGHT_CENTER,
        format!("{:02}", index + 1),
        if index >= 999 { 12. } else { 13. },
        1,
        QUIET,
        32.,
    );
    label(
        ui,
        title,
        y,
        &song.title,
        15.,
        1,
        if active.is_some() { ACC } else { FG },
        artist - title - 20.,
    );
    label(
        ui,
        artist,
        y,
        &song.artist,
        14.,
        0,
        DIM,
        duration - artist - 68.,
    );
    let time = if song.duration > 0. {
        clock_text(song.duration)
    } else {
        "—".into()
    };
    txt(
        ui,
        pos2(duration, y),
        Align2::RIGHT_CENTER,
        time,
        13.,
        0,
        DIM,
        52.,
    );
    let tint = if hovered { FG } else { ACC };
    draw(
        ui,
        r.right() - 86.,
        y,
        16.,
        if active == Some(true) {
            S::SoundWave
        } else {
            S::PlayFill
        },
        tint,
    );
    label(ui, r.right() - 71., y, "播放", 14., 1, tint, 67.);
    resp.on_hover_ui(|ui| {
        ui.label(&song.title);
        if !song.artist.is_empty() {
            ui.weak(&song.artist);
        }
        ui.label("从这首歌开始播放 QQ 音乐");
    })
    .clicked()
    .then(|| Action::OnlineSong {
        songs: songs.to_vec(),
        slot: index,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn frame(
        ctx: &Context,
        home: &Home<'_>,
        click: Option<Pos2>,
    ) -> (Option<Action>, Option<Command>, HashMap<String, Pos2>) {
        let events = click.map_or_else(Vec::new, |pos| {
            let button = |pressed| Event::PointerButton {
                pos,
                button: PointerButton::Primary,
                pressed,
                modifiers: Modifiers::NONE,
            };
            vec![Event::PointerMoved(pos), button(true), button(false)]
        });
        let mut result = (None, None);
        let area = rect(196., 174., 658., 302.);
        let out = ctx.run(
            RawInput {
                screen_rect: Some(rect(0., 0., 884., 600.)),
                events,
                ..Default::default()
            },
            |ctx| {
                CentralPanel::default().frame(Frame::NONE).show(ctx, |ui| {
                    result = home.render(ui, area, |_| None);
                });
            },
        );
        let mut labels = HashMap::new();
        for shape in out.shapes {
            let Shape::Text(t) = shape.shape else {
                continue;
            };
            let bounds = t.visual_bounding_rect();
            if !t.galley.elided
                && shape
                    .clip_rect
                    .intersect(area)
                    .expand(2.)
                    .contains_rect(bounds)
            {
                labels.insert(t.galley.text().to_owned(), bounds.center());
            }
        }
        (result.0, result.1, labels)
    }

    #[test]
    fn compact_feed_pages_and_dispatches_original_identifiers() {
        let ctx = Context::default();
        crate::design::setup(&ctx);
        let lists: Vec<_> = (1..=12)
            .map(|i| Collection {
                id: 9000 + i,
                title: format!("歌单{i}"),
                creator: String::new(),
                plays: 12_345,
                count: 30,
                cover: None,
            })
            .collect();
        let songs = vec![
            QqSong {
                title: "首发".into(),
                artist: "歌手".into(),
                duration: 231.,
                mid: "M03ABC".into(),
                ..Default::default()
            };
            20
        ];
        let home = Home {
            lists: &lists,
            songs: &songs,
            ..Default::default()
        };
        let (_, _, visible) = frame(&ctx, &home, None);
        for label in [
            "推荐歌单",
            "1 / 3",
            "歌单4",
            "1.2万",
            "新歌首发",
            "首发",
            "歌手",
            "3:51",
            "播放",
        ] {
            assert!(
                visible.contains_key(label),
                "missing {label} in {visible:?}"
            );
        }
        assert!(!visible.contains_key("歌单5"));
        assert!(!visible.contains_key("随心听"));
        assert!(matches!(
            frame(&ctx, &home, Some(visible["歌单1"])).0,
            Some(Action::OnlineList(9001))
        ));
        let (play, _, _) = frame(&ctx, &home, Some(visible["播放"]));
        assert!(
            matches!(play, Some(Action::OnlineSong { songs: queue, slot: 0 }) if queue == songs)
        );
        let (_, _, page) = frame(&ctx, &home, Some(pos2(824., 190.)));
        assert!(page.contains_key("歌单5") && !page.contains_key("歌单1"));
        assert!(matches!(
            frame(&ctx, &home, Some(page["歌单5"])).0,
            Some(Action::OnlineList(9005))
        ));
        assert_eq!(
            frame(&ctx, &home, Some(page["刷新"])).1,
            Some(Command::Refresh)
        );
    }

    #[test]
    fn compact_radio_tabs_preserve_the_selected_queue_and_a_way_back_on_error() {
        let ctx = Context::default();
        crate::design::setup(&ctx);
        let lists = [Collection {
            id: 901,
            title: "合成歌单".into(),
            creator: String::new(),
            plays: 0,
            count: 2,
            cover: None,
        }];
        let songs = ["甲", "乙"].map(|title| QqSong {
            title: title.into(),
            mid: format!("M{title}"),
            ..Default::default()
        });
        let mut home = Home {
            lists: &lists,
            tabs: Some(SongSource::Releases),
            ..Default::default()
        };
        let (_, _, labels) = frame(&ctx, &home, None);
        assert!(labels["新歌首发"].x < labels["随心听"].x);
        assert_eq!(
            frame(&ctx, &home, Some(labels["随心听"])).1,
            Some(Command::Select(SongSource::Radio))
        );
        home.tabs = Some(SongSource::Radio);
        home.songs = &songs;
        let (_, _, labels) = frame(&ctx, &home, None);
        let (play, _, _) = frame(&ctx, &home, Some(labels["甲"]));
        assert!(
            matches!(play, Some(Action::OnlineSong { songs: queue, slot: 0 }) if queue == songs)
        );

        home.songs = &[];
        home.lists = &[];
        home.loading = true;
        let (_, _, pending) = frame(&ctx, &home, None);
        assert_eq!(
            frame(&ctx, &home, Some(pending["新歌首发"])).1,
            Some(Command::Select(SongSource::Releases))
        );
        home.loading = false;
        home.error = Some("随心听暂时不可用");
        let (_, _, failed) = frame(&ctx, &home, None);
        assert_eq!(
            frame(&ctx, &home, Some(failed["重新加载"])).1,
            Some(Command::Refresh)
        );
        assert_eq!(
            frame(&ctx, &home, Some(failed["新歌首发"])).1,
            Some(Command::Select(SongSource::Releases))
        );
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
        let home = Home {
            songs: &songs,
            ..Default::default()
        };
        let (_, _, labels) = frame(&ctx, &home, None);
        let (play, _, _) = frame(&ctx, &home, Some(labels["03"]));
        assert!(
            matches!(play, Some(Action::OnlineSong { songs: queued, slot: 2 }) if queued == songs)
        );
    }

    #[test]
    fn partial_results_remain_available_during_refresh_and_cooldown() {
        let ctx = Context::default();
        crate::design::setup(&ctx);
        let songs = [QqSong {
            title: "单曲".into(),
            mid: "M01".into(),
            ..Default::default()
        }];
        let mut home = Home {
            songs: &songs,
            loading: true,
            ..Default::default()
        };
        let (_, _, busy) = frame(&ctx, &home, None);
        assert!(busy.contains_key("加载中") && busy.contains_key("单曲"));
        home.loading = false;
        home.error = Some("歌单加载失败");
        home.wait = Some(Duration::from_millis(1200));
        let (_, _, partial) = frame(&ctx, &home, None);
        assert!(partial.contains_key("歌单加载失败") && partial.contains_key("单曲"));
        assert_eq!(frame(&ctx, &home, Some(partial["2 秒后重试"])).1, None);
        home.songs = &[];
        home.wait = None;
        let (_, _, failed) = frame(&ctx, &home, None);
        assert!(!failed.contains_key("单曲"));
        assert_eq!(
            frame(&ctx, &home, Some(failed["重新加载"])).1,
            Some(Command::Refresh)
        );
    }
}
