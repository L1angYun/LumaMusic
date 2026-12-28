use super::*;

#[path = "catalog_cache.rs"]
mod catalog_cache;
pub(super) use catalog_cache::Cache;

const SORT_LABELS: [&str; 6] = [
    "默认顺序",
    "最近添加",
    "歌曲名称",
    "歌手名称",
    "专辑名称",
    "时长优先",
];

// Keep the cover, time and action columns fixed. Only text columns absorb resizing.
struct Columns {
    number: f32,
    cover: f32,
    title: f32,
    artist: f32,
    album: f32,
    duration: f32,
    heart: f32,
    more: f32,
}

impl Columns {
    fn new(r: Rect) -> Self {
        let number = r.left() + 19.;
        let cover = number + 41.;
        let title = cover + 33.;
        let more = r.right() - 26.;
        let heart = more - 39.;
        let duration = heart - 38.;
        let text = duration - 56. - title;
        Self {
            number,
            cover,
            title,
            artist: title + text * 0.44,
            album: title + text * 0.70,
            duration,
            heart,
            more,
        }
    }

    fn headings(&self, ui: &mut Ui, r: Rect, sort: &mut u8) {
        let y = r.center().y;
        txt(
            ui,
            pos2(self.number, y),
            Align2::CENTER_CENTER,
            "#",
            13.,
            1,
            QUIET,
            30.,
        );
        for (kind, x, name) in [
            (2, self.cover - 20., "歌曲"),
            (3, self.artist, "歌手"),
            (4, self.album, "专辑"),
            (5, self.duration - 28., "时长"),
        ] {
            let button = hit(
                ui,
                rect(x - 4., y - 14., 52., 28.),
                ("catalog-column", kind),
            );
            if button.clicked() {
                *sort = if *sort == kind { 0 } else { kind };
            }
            let active = *sort == kind;
            let color = if active {
                ACC
            } else if button.hovered() {
                FG
            } else {
                QUIET
            };
            label(ui, x, y, name, 13., 0, color, 32.);
            if active {
                let d = if kind == 5 { 1. } else { -1. };
                ui.painter().add(Shape::line(
                    vec![
                        pos2(x + 33., y - d * 1.5),
                        pos2(x + 36., y + d * 1.5),
                        pos2(x + 39., y - d * 1.5),
                    ],
                    Stroke::new(1.4_f32, ACC),
                ));
            }
        }
        ui.painter().line_segment(
            [r.left_bottom(), r.right_bottom()],
            Stroke::new(1_f32, pale(14)),
        );
    }
}

fn sort_picker(ui: &mut Ui, r: Rect, sort: &mut u8) {
    let button = hit(ui, r, "catalog-sort");
    if button.hovered() || button.has_focus() {
        ui.painter().rect_filled(r, 9, pale(16));
    }
    let tint = if *sort == 0 { DIM } else { ACC };
    let y = r.center().y;
    draw(ui, r.left() + 16., y, 17., S::Sort1, tint);
    label(
        ui,
        r.left() + 31.,
        y,
        SORT_LABELS[usize::from(*sort)],
        14.,
        1,
        tint,
        63.,
    );
    let x = r.right() - 14.;
    ui.painter().add(Shape::line(
        vec![
            pos2(x - 3., y - 1.5),
            pos2(x, y + 1.5),
            pos2(x + 3., y - 1.5),
        ],
        Stroke::new(1.5_f32, tint),
    ));
    Popup::menu(&button).show(|ui| {
        ui.set_min_width(130.);
        for (i, name) in SORT_LABELS.iter().enumerate() {
            if ui.selectable_label(*sort == i as u8, *name).clicked() {
                *sort = i as u8;
                ui.close();
            }
        }
    });
}

fn position_marker(
    ui: &Ui,
    at: Pos2,
    position: usize,
    hovered: bool,
    active: bool,
    playback: Option<f32>,
) {
    if hovered || (active && playback.is_none()) {
        draw(
            ui,
            at.x,
            at.y,
            17.,
            S::PlayFill,
            if active { ACC } else { FG },
        );
    } else if active {
        let time = playback.unwrap_or_default();
        for (i, speed) in [7.1, 10.2, 8.4].into_iter().enumerate() {
            let h = 10. + 5. * (time * speed + i as f32).sin();
            ui.painter()
                .rect_filled(center(at.x + (i as f32 - 1.) * 5., at.y, 2.6, h), 2, ACC);
        }
    } else {
        let size = if position < 1000 { 13. } else { 11. };
        txt(
            ui,
            at,
            Align2::CENTER_CENTER,
            position.to_string(),
            size,
            0,
            QUIET,
            36.,
        );
    }
}

impl App {
    fn empty_catalog(&mut self, ui: &mut Ui, r: Rect) {
        let search = !self.query.trim().is_empty();
        let import = self.lib.tracks.is_empty() && !search;
        let (symbol, title, hint) = if search {
            (
                S::Search,
                "没有找到匹配的歌曲",
                "换个关键词，或试试歌手名、专辑名。",
            )
        } else if import {
            (
                S::Music1,
                "曲库里还没有音乐",
                "选择本地音乐文件或文件夹，开始听歌。",
            )
        } else if matches!(self.page, Page::Fav) {
            (
                S::Favorites,
                "还没有喜欢的歌",
                "点亮歌曲旁的爱心，就能在这里找到它。",
            )
        } else if matches!(self.page, Page::Recent) {
            (
                S::Playlist,
                "还没有播放记录",
                "播放过的歌曲会按最近收听时间排列。",
            )
        } else {
            (
                S::Playlist,
                "歌单里还没有歌曲",
                "在歌曲右侧的更多菜单中，选择添加到歌单。",
            )
        };
        let x = r.center().x;
        let y = r.center().y + if r.height() >= 210. { 7. } else { -14. };
        if r.height() >= 210. {
            ui.painter().circle_filled(pos2(x, y - 54.), 27., pale(14));
            draw(ui, x, y - 54., 27., symbol, ACC);
        }
        txt(
            ui,
            pos2(x, y - 17.),
            Align2::CENTER_CENTER,
            title,
            18.,
            2,
            FG,
            r.width(),
        );
        txt(
            ui,
            pos2(x, y + 10.),
            Align2::CENTER_CENTER,
            hint,
            14.,
            0,
            DIM,
            r.width(),
        );
        if import {
            if pill(
                ui,
                center(x - 64., y + 55., 132., 36.),
                Some(S::AddFolder),
                "导入文件夹",
                true,
            ) {
                self.pick(true);
            }
            if pill(
                ui,
                center(x + 72., y + 55., 116., 36.),
                Some(S::Add),
                "添加歌曲",
                false,
            ) {
                self.pick(false);
            }
        } else if pill(
            ui,
            center(x, y + 55., 116., 36.),
            None,
            if search {
                "清除搜索"
            } else {
                "浏览曲库"
            },
            false,
        ) {
            if search {
                self.query.clear();
            } else {
                self.page = Page::Home;
            }
        }
    }

    pub(super) fn catalog(&mut self, ui: &mut Ui, r: Rect) {
        if !r.is_positive() {
            return;
        }
        self.sort %= SORT_LABELS.len() as u8;
        let list_id = if let Page::List(i) = &self.page {
            Some(*i)
        } else {
            None
        };
        let (page_id, heading) = if let Some(i) = list_id {
            (
                3 + i,
                self.lib
                    .playlists
                    .get(i)
                    .map_or("歌单", |list| list.name.as_str()),
            )
        } else if matches!(self.page, Page::Fav) {
            (1, "我喜欢的音乐")
        } else if matches!(self.page, Page::Recent) {
            (2, "最近播放")
        } else {
            (0, "歌曲列表")
        };
        let mut section = ui.new_child(
            UiBuilder::new()
                .id_salt("catalog")
                .max_rect(r)
                .layout(Layout::top_down(Align::Min)),
        );
        section.set_clip_rect(r.intersect(ui.clip_rect()));
        let ui = &mut section;
        let compact = r.height() < 260.;
        let y = r.top() + if compact { 18. } else { 22. };
        let play_rect = center(r.right() - 58., y, 116., 36.);
        let sort_rect = center(play_rect.left() - 68., y, 112., 34.);
        let cols = Columns::new(r);
        let header = rect(
            r.left(),
            y + if compact { 20. } else { 26. },
            r.width(),
            34.,
        );
        // The immutable snapshot stays valid while a row action invalidates the cache.
        let old_sort = self.sort;
        let mut rows = self
            .catalog_cache
            .rows(&self.lib, self.page, self.sort, &self.query);
        if !rows.is_empty() {
            sort_picker(ui, sort_rect, &mut self.sort);
            cols.headings(ui, header, &mut self.sort);
            if self.sort != old_sort {
                rows = self
                    .catalog_cache
                    .rows(&self.lib, self.page, self.sort, &self.query);
            }
        }
        let controls = if rows.is_empty() {
            r.right()
        } else {
            sort_rect.left()
        };
        let title_x = r.left() + 4.;
        let count = format!("{} 首", rows.len());
        let count_w = ui
            .painter()
            .layout_no_wrap(count.clone(), font(13., 0), DIM)
            .size()
            .x;
        let reserve = if list_id.is_some() { 62. } else { 22. };
        let max_title = (controls - title_x - count_w - reserve).max(24.);
        let title_w = ui
            .painter()
            .layout_no_wrap(heading.to_owned(), font(20., 2), FG)
            .size()
            .x
            .min(max_title);
        label(ui, title_x, y, heading, 20., 2, FG, max_title);
        label(
            ui,
            title_x + title_w + 12.,
            y + 2.,
            count,
            13.,
            0,
            DIM,
            count_w + 4.,
        );
        if let Some(i) = list_id
            && i < self.lib.playlists.len()
            && icon(ui, controls - 24., y, 17., S::Delete, DIM, "删除歌单")
        {
            self.delete_list = Some(i);
        }
        if rows.is_empty() {
            self.empty_catalog(ui, Rect::from_min_max(pos2(r.left(), y + 20.), r.max));
            return;
        }
        let mut play = if pill(ui, play_rect, Some(S::PlayFill), "播放全部", true) {
            Some(0)
        } else {
            None
        };
        let body = Rect::from_min_max(pos2(r.left(), header.bottom() + 3.), r.max);
        let row_height = if compact { 54. } else { 58. };
        let mut list = ui.new_child(
            UiBuilder::new()
                .max_rect(body)
                .layout(Layout::top_down(Align::Min)),
        );
        list.set_clip_rect(ui.clip_rect().intersect(body));
        list.spacing_mut().item_spacing.y = 0.;
        let key = list.make_persistent_id(("catalog-filter", page_id));
        let filter = Id::new((&self.query, self.sort));
        let reset = list.data_mut(|data| {
            let changed = data.get_temp::<Id>(key) != Some(filter);
            if changed {
                data.insert_temp(key, filter);
            }
            changed
        });
        let mut scroll = ScrollArea::vertical()
            .id_salt(("catalog-scroll", page_id))
            .max_height(body.height())
            .auto_shrink([false, false]);
        let diagnostic = self
            .capture
            .as_ref()
            .and_then(|c| c.scroll_request(ui.ctx()));
        if let Some((_, offset)) = diagnostic {
            scroll = scroll.vertical_scroll_offset(offset);
        } else if reset {
            scroll = scroll.vertical_scroll_offset(0.);
        }
        let playback = self.engine.is_playing().then(|| {
            if self.reduced {
                0.
            } else {
                ui.input(|i| i.time as f32)
            }
        });
        let active_slot = self.back.slot.filter(|&n| {
            matches!(self.page, Page::List(_)) && rows.get(n).copied() == self.current
        });
        let area = scroll.show_rows(&mut list, row_height, rows.len(), |ui, range| {
            for pos in range {
                let index = rows[pos];
                let (_, slot) = ui.allocate_space(vec2(ui.available_width(), row_height));
                if !ui.is_rect_visible(slot) {
                    continue;
                }
                let y = slot.center().y;
                let row = rect(r.left(), slot.top() + 2., r.width() - 9., row_height - 4.);
                let hitbox = Rect::from_min_max(row.min, pos2(cols.heart - 18., row.bottom()));
                let response = hit(ui, hitbox, ("catalog-track", pos, index));
                let active = self.remote.is_none()
                    && self.current == Some(index)
                    && active_slot.is_none_or(|n| n == pos);
                let hover = response.hovered() || response.has_focus();
                if hover || ui.rect_contains_pointer(row) || active {
                    let tint = if hover {
                        pale(19)
                    } else if active {
                        Color32::from_rgba_unmultiplied(143, 186, 255, 18)
                    } else {
                        pale(13)
                    };
                    ui.painter().rect_filled(row, 10, tint);
                }
                if response.clicked() {
                    play = Some(pos);
                }
                if response.secondary_clicked() {
                    self.menu = Some(index);
                }
                position_marker(ui, pos2(cols.number, y), pos + 1, hover, active, playback);
                let size = if compact { 38. } else { 42. };
                self.thumb(ui, center(cols.cover, y, size, size), index);
                let track = &self.lib.tracks[index];
                let title_color = if active { ACC } else { FG };
                label(
                    ui,
                    cols.title,
                    y,
                    &track.title,
                    15.,
                    1,
                    title_color,
                    cols.artist - cols.title - 16.,
                );
                label(
                    ui,
                    cols.artist,
                    y,
                    &track.artist,
                    14.,
                    0,
                    DIM,
                    cols.album - cols.artist - 14.,
                );
                label(
                    ui,
                    cols.album,
                    y,
                    &track.album,
                    14.,
                    0,
                    DIM,
                    cols.duration - cols.album - 60.,
                );
                let time = if track.duration > 0. {
                    clock_text(track.duration)
                } else {
                    "–:–".into()
                };
                txt(
                    ui,
                    pos2(cols.duration, y),
                    Align2::RIGHT_CENTER,
                    time,
                    13.,
                    0,
                    DIM,
                    56.,
                );
                if hover {
                    response.on_hover_text(format!(
                        "{}  ·  {}\n{}",
                        track.title, track.artist, track.album
                    ));
                }
                let (heart, color, tip) = if track.favorite {
                    (S::FavoritesFill, HEART, "取消喜欢")
                } else {
                    (S::Favorites, DIM, "喜欢")
                };
                if icon(ui, cols.heart, y, 18., heart, color, tip) {
                    self.like(index);
                }
                if icon(ui, cols.more, y, 18., S::More, DIM, "更多操作") {
                    self.menu = Some(index);
                }
            }
        });
        if let Some((frame, _)) = diagnostic
            && let Some(capture) = &mut self.capture
        {
            let range = (area.content_size.y - area.inner_rect.height()).max(0.);
            capture.scroll_applied(frame, area.state.offset.y, range);
        }
        if let Some(slot) = play {
            // Playback owns its queue independently of later filtering or sorting.
            self.start_at(slot, rows.as_ref().clone());
        }
    }
}
