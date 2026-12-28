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
            button.widget_info(|| {
                WidgetInfo::selected(
                    WidgetType::Button,
                    button.enabled(),
                    *sort == kind,
                    format!("按{name}排序"),
                )
            });
            if button.has_focus() {
                focus_ring(ui, button.rect, 7);
            }
            if button.clicked() {
                *sort = if *sort == kind { 0 } else { kind };
            }
            let active = *sort == kind;
            let color = if active {
                ACC
            } else if button.hovered() || button.has_focus() {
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
    if button.has_focus() {
        focus_ring(ui, r, 9);
    }
    button.widget_info(|| {
        WidgetInfo::labeled(
            WidgetType::Button,
            button.enabled(),
            format!("排序，{}", SORT_LABELS[usize::from(*sort)]),
        )
    });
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

fn focus_ring(ui: &Ui, bounds: Rect, radius: u8) {
    ui.painter().rect_stroke(
        bounds,
        radius,
        Stroke::new(1.25_f32, ACC.gamma_multiply(0.85)),
        StrokeKind::Inside,
    );
}

const STILL_BARS: [f32; 3] = [8., 14., 10.];

fn meter_heights(
    reduced: bool,
    intensity: f32,
    sample: impl FnOnce() -> audio::Analysis,
) -> [f32; 3] {
    if reduced || !intensity.is_finite() || intensity <= 0. {
        return STILL_BARS;
    }
    // The analyzer already smooths attack and release in audio time. The
    // catalog samples those envelopes on its normal frames, with no UI timer.
    let a = sample();
    let levels = [0.8 * a.bass + 0.2 * a.beat, a.mid, a.high];
    std::array::from_fn(|i| {
        let rest = STILL_BARS[i];
        if !levels[i].is_finite() {
            return rest;
        }
        let target = [4., 5., 3.][i] + 12. * levels[i].clamp(0., 1.);
        (rest + (target - rest) * intensity.min(1.5)).clamp(3., 17.)
    })
}

fn position_marker(
    ui: &Ui,
    at: Pos2,
    position: usize,
    hovered: bool,
    active: bool,
    bars: Option<[f32; 3]>,
) {
    if let Some(bars) = bars {
        for (i, height) in bars.into_iter().enumerate() {
            let x = at.x + (i as f32 - 1.) * 5.;
            let y = at.y + 7.5 - height / 2.;
            ui.painter().rect_filled(center(x, y, 3., height), 2, ACC);
        }
    } else if hovered || active {
        draw(
            ui,
            at.x,
            at.y,
            17.,
            S::PlayFill,
            if active { ACC } else { FG },
        );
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

fn row_button(ui: &Ui, bounds: Rect, id: Id, keyboard: bool) -> Response {
    // Without FOCUSABLE, the row still accepts pointer clicks but cannot
    // synthesize a click from Enter/Space intended for an open panel.
    let sense = if keyboard {
        Sense::click()
    } else {
        Sense::CLICK
    };
    ui.interact(bounds, id, sense)
        .on_hover_cursor(CursorIcon::PointingHand)
}

fn row_action(
    ui: &Ui,
    response: Response,
    symbol: S,
    tint: Color32,
    tip: &str,
    title: &str,
) -> bool {
    let focused = response.has_focus();
    let hot = response.hovered() || focused;
    let held = response.is_pointer_button_down_on();
    if hot || held {
        ui.painter()
            .rect_filled(response.rect, 16, pale(if held { 35 } else { 20 }));
    }
    if focused {
        focus_ring(ui, response.rect, 16);
    }
    let at = response.rect.center();
    draw(
        ui,
        at.x,
        at.y,
        18.,
        symbol,
        if hot && tint == DIM { FG } else { tint },
    );
    response.widget_info(|| {
        WidgetInfo::labeled(
            WidgetType::Button,
            response.enabled(),
            format!("{tip}，{title}"),
        )
    });
    response.on_hover_text(tip).clicked()
}

// Match design::label's single-line layout. Only the elided glyphs' own
// bounds can open a tooltip; the rest of the row remains a play target.
fn row_field(
    ui: &Ui,
    row: &Response,
    at: Pos2,
    text: &str,
    font: FontId,
    color: Color32,
    width: f32,
) {
    if width < 3. || text.is_empty() {
        return;
    }
    let mut job =
        egui::text::LayoutJob::simple_singleline(text.replace(['\n', '\r'], " "), font, color);
    job.wrap = egui::text::TextWrapping::truncate_at_width(width);
    let galley = ui.painter().layout_job(job);
    let bounds = Align2::LEFT_CENTER.anchor_size(at, galley.size());
    if galley.elided && row.hover_pos().is_some_and(|p| bounds.contains(p)) {
        Tooltip::for_enabled(row)
            .at_pointer()
            .width((ui.ctx().screen_rect().width() - 24.).clamp(1., 560.))
            .show(|ui| {
                ui.add(
                    Label::new(galley.text())
                        .truncate()
                        .show_tooltip_when_elided(false),
                );
            });
    }
    ui.painter().galley(bounds.min, galley, color);
}

fn jump_row(key: Key, pos: usize, len: usize, visible: usize) -> Option<usize> {
    let last = len.checked_sub(1)?;
    let step = visible.saturating_sub(1).max(1);
    match key {
        Key::Home => Some(0),
        Key::End => Some(last),
        Key::PageUp => Some(pos.saturating_sub(step)),
        Key::PageDown => Some(pos.saturating_add(step).min(last)),
        _ => None,
    }
}

// consume_key also matches extra Shift/Alt modifiers. Leave those events for
// their actual owner, including when two shortcuts arrive in the same frame.
fn consume_exact(input: &mut InputState, modifiers: Modifiers, key: Key) -> bool {
    let before = input.events.len();
    input.events.retain(|event| {
        !matches!(event, Event::Key { key: k, pressed: true, modifiers: m, .. }
            if *k == key && *m == modifiers)
    });
    input.events.len() != before
}

#[derive(Clone, Copy)]
struct RowFocus {
    pos: usize,
    index: usize,
    part: usize,
    top: f32,
    height: f32,
    row_height: f32,
}

impl RowFocus {
    fn id(self, root: Id) -> Id {
        root.with((self.pos, self.index, self.part))
    }

    // Re-anchor before show_rows decides which controls exist. Leave ordinary
    // scrolling alone. A removed favorite hands its button to the next row.
    fn restore(self, rows: &[usize], height: f32, row_height: f32) -> Option<(Self, f32)> {
        let last = rows.len().checked_sub(1)?;
        let pos = if rows.get(self.pos) == Some(&self.index) {
            if (self.height - height).abs() < 0.5 && (self.row_height - row_height).abs() < 0.5 {
                return None;
            }
            self.pos
        } else {
            rows.iter()
                .position(|&i| i == self.index)
                .unwrap_or(self.pos.min(last))
        };
        let margin = ((height - row_height) / 2.).clamp(0., row_height * 0.8);
        let top = self
            .top
            .clamp(margin, (height - row_height - margin).max(margin));
        let end = (rows.len() as f32 * row_height - height).max(0.);
        let offset = (pos as f32 * row_height - top).clamp(0., end);
        let next = Self {
            pos,
            index: rows[pos],
            top,
            height,
            row_height,
            ..self
        };
        Some((next, offset))
    }
}

// Native Tab, arrows, Enter and Space continue to operate on the three buttons.
// Keep a neighboring row in view so arrow navigation can cross virtual pages.
fn row_keyboard(
    ui: &Ui,
    root: Id,
    rows: &[usize],
    pos: usize,
    slot: Rect,
    actions: [&Response; 3],
) -> bool {
    let Some(id) = ui.memory(|m| m.focused()) else {
        return false;
    };
    let Some(part) = actions.iter().position(|r| r.id == id) else {
        return false;
    };
    let focus = actions[part];
    let height = ui.clip_rect().height();
    let visible = (height / slot.height()) as usize;
    let jump = ui.input_mut(|i| {
        [Key::Home, Key::End, Key::PageUp, Key::PageDown]
            .into_iter()
            .find(|&key| consume_exact(i, Modifiers::NONE, key))
            .and_then(|key| jump_row(key, pos, rows.len(), visible))
    });
    let target = jump.unwrap_or(pos);
    let anchor = RowFocus {
        pos: target,
        index: rows[target],
        part,
        top: slot.top() - ui.clip_rect().top(),
        height,
        row_height: slot.height(),
    };
    let changed = ui.data_mut(|data| {
        let key = root.with("focus");
        let previous = data.get_temp::<RowFocus>(key);
        data.insert_temp(key, anchor);
        previous.is_none_or(|old| old.id(root) != focus.id)
    });
    if jump.is_some() {
        ui.memory_mut(|m| m.request_focus(anchor.id(root)));
    }
    if changed || focus.gained_focus() || jump.is_some() {
        let dy = (target as f32 - pos as f32) * slot.height();
        let margin = ((height - slot.height()) / 2.).clamp(0., slot.height() * 0.8);
        let mut reveal = slot.translate(vec2(0., dy));
        if target > 0 {
            reveal.min.y -= margin;
        }
        if target + 1 < rows.len() {
            reveal.max.y += margin;
        }
        ui.scroll_to_rect(reveal, None);
    }
    ui.input_mut(|i| consume_exact(i, Modifiers::SHIFT, Key::F10))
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
            .animated(false)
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
        let row_focusable = !self.dialog_open()
            && self.lyric_editor.is_none()
            && self.finder.is_none()
            && !self.queue_open
            && !Popup::is_any_open(ui.ctx());
        let keys_enabled =
            row_focusable && diagnostic.is_none() && !reset && ui.input(|i| i.focused);
        let row_id = list.make_persistent_id(("catalog-row", page_id));
        if keys_enabled
            && let Some(anchor) = list.data(|d| d.get_temp::<RowFocus>(row_id.with("focus")))
            && list.memory(|m| m.has_focus(anchor.id(row_id)))
            && let Some((next, offset)) =
                anchor.restore(&rows, list.clip_rect().height(), row_height)
        {
            list.memory_mut(|m| m.request_focus(next.id(row_id)));
            scroll = scroll.vertical_scroll_offset(offset);
        }
        let mut meter = None;
        let active_slot = if list_id.is_some() && self.remote.is_none() {
            self.current.and_then(|track| {
                self.catalog_cache
                    .playing_row(&rows, track, &self.queue, self.back.slot)
            })
        } else {
            None
        };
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
                // Keep keyboard focus on this occurrence while the list scrolls.
                let button = |part: usize, bounds| {
                    row_button(ui, bounds, row_id.with((pos, index, part)), row_focusable)
                };
                let response = button(0, hitbox);
                let favorite = button(1, center(cols.heart, y, 32., 32.));
                let more = button(2, center(cols.more, y, 32., 32.));
                let open_menu = keys_enabled
                    && row_keyboard(ui, row_id, &rows, pos, slot, [&response, &favorite, &more]);
                let active = self.remote.is_none()
                    && self.current == Some(index)
                    && active_slot.is_none_or(|n| n == pos);
                let focused = response.has_focus();
                let hover = response.hovered() || focused;
                let hot = hover
                    || favorite.has_focus()
                    || more.has_focus()
                    || ui.rect_contains_pointer(row);
                let pressed = response.is_pointer_button_down_on();
                if hot || pressed || active {
                    let tint = match (active, pressed, hot) {
                        (true, true, _) => ACC.gamma_multiply(0.17),
                        (true, false, true) => ACC.gamma_multiply(0.12),
                        (true, false, false) => ACC.gamma_multiply(0.075),
                        (false, true, _) => pale(25),
                        _ => pale(15),
                    };
                    ui.painter().rect_filled(row, 10, tint);
                }
                if focused {
                    focus_ring(ui, row, 10);
                }
                if response.clicked() {
                    play = Some(pos);
                }
                if response.secondary_clicked() || open_menu {
                    self.menu = Some(index);
                }
                let bars = (active && self.engine.is_playing()).then(|| {
                    *meter.get_or_insert_with(|| {
                        meter_heights(self.reduced, self.intensity, || self.engine.analysis())
                    })
                });
                position_marker(ui, pos2(cols.number, y), pos + 1, hover, active, bars);
                let size = if compact { 38. } else { 42. };
                let cover = center(cols.cover, y, size, size);
                self.thumb(ui, cover, index);
                if hover && bars.is_some() {
                    ui.painter()
                        .rect_filled(cover, 6, Color32::from_black_alpha(106));
                    draw(ui, cols.cover, y, 18., S::PlayFill, WHITE);
                }
                let track = &self.lib.tracks[index];
                response.widget_info(|| {
                    WidgetInfo::selected(
                        WidgetType::Button,
                        response.enabled(),
                        active,
                        format!("播放 {}，{}", track.title, track.artist),
                    )
                });
                let title_color = if active { ACC } else { FG };
                let metadata = if hot { pale(207) } else { DIM };
                row_field(
                    ui,
                    &response,
                    pos2(cols.title, y),
                    &track.title,
                    font(15., 1),
                    title_color,
                    cols.artist - cols.title - 16.,
                );
                row_field(
                    ui,
                    &response,
                    pos2(cols.artist, y),
                    &track.artist,
                    font(14., 0),
                    metadata,
                    cols.album - cols.artist - 14.,
                );
                row_field(
                    ui,
                    &response,
                    pos2(cols.album, y),
                    &track.album,
                    font(14., 0),
                    metadata,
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
                    metadata,
                    56.,
                );
                let (heart, color, tip) = if track.favorite {
                    (S::FavoritesFill, HEART, "取消喜欢")
                } else {
                    (S::Favorites, DIM, "喜欢")
                };
                let like = row_action(ui, favorite, heart, color, tip, &track.title);
                let menu = row_action(ui, more, S::More, DIM, "更多操作", &track.title);
                if like {
                    self.like(index);
                }
                if menu {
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
            self.catalog_cache.queue_replaced();
            self.start_at(slot, rows.as_ref().clone());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn static_marker_never_samples_the_engine() {
        for (reduced, intensity) in [(true, 1.5), (false, 0.), (false, -1.), (false, f32::NAN)] {
            assert_eq!(meter_heights(reduced, intensity, || panic!()), STILL_BARS);
        }
    }

    #[test]
    fn marker_tracks_three_audio_ranges_and_stays_within_its_column() {
        let sample = || audio::Analysis {
            bass: 1.,
            beat: 1.,
            mid: 0.5,
            high: 0.,
            ..Default::default()
        };
        assert_eq!(meter_heights(false, 1., sample), [16., 11., 3.]);
        assert_eq!(meter_heights(false, 1.5, sample), [17., 9.5, 3.]);
        assert_eq!(meter_heights(false, 5., sample), [17., 9.5, 3.]);
    }

    #[test]
    fn keyboard_pages_overlap_and_respect_the_filtered_bounds() {
        assert_eq!(jump_row(Key::PageUp, 0, 0, 0), None);
        assert_eq!(jump_row(Key::PageDown, 3, 10, 1), Some(4));
        assert_eq!(jump_row(Key::PageDown, 3, 10, 5), Some(7));
        assert_eq!(jump_row(Key::PageDown, 7, 10, 5), Some(9));
        assert_eq!(jump_row(Key::PageUp, 2, 10, 5), Some(0));
        assert_eq!(jump_row(Key::Home, 2, 10, 5), Some(0));
        assert_eq!(jump_row(Key::End, 2, 10, 5), Some(9));
        assert_eq!(jump_row(Key::ArrowUp, 2, 10, 5), None);
    }

    fn press(key: Key, modifiers: Modifiers) -> Event {
        Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers,
        }
    }

    #[test]
    fn panel_blocks_background_keyboard_activation_but_not_pointer_clicks() {
        for key in [Key::Enter, Key::Space] {
            let ctx = Context::default();
            let id = Id::new("catalog-button");
            let input = RawInput {
                events: vec![press(key, Modifiers::NONE)],
                ..Default::default()
            };
            let _ = ctx.run(input, |ctx| {
                CentralPanel::default().show(ctx, |ui| {
                    ui.memory_mut(|m| m.request_focus(id));
                    let button = row_button(ui, ui.max_rect(), id, false);
                    assert!(button.sense.senses_click());
                    assert!(!button.clicked() && !button.has_focus());
                });
            });
        }
    }

    #[test]
    fn only_exact_catalog_shortcuts_are_consumed() {
        let mut input = InputState::default();
        input.events = vec![
            press(Key::Home, Modifiers::ALT),
            press(Key::Home, Modifiers::NONE),
            press(Key::PageDown, Modifiers::SHIFT),
            press(Key::F10, Modifiers::SHIFT | Modifiers::ALT),
            press(Key::F10, Modifiers::SHIFT),
        ];
        assert!(consume_exact(&mut input, Modifiers::NONE, Key::Home));
        assert!(!consume_exact(&mut input, Modifiers::NONE, Key::PageDown));
        assert!(consume_exact(&mut input, Modifiers::SHIFT, Key::F10));
        assert_eq!(input.events.len(), 3);
    }

    #[test]
    fn focus_survives_compact_layout_and_removing_a_favorite() {
        let rows: Vec<_> = (0..50).collect();
        let anchor = RowFocus {
            pos: 34,
            index: 34,
            part: 1,
            top: 290.,
            height: 400.,
            row_height: 58.,
        };
        assert!(anchor.restore(&rows, 400., 58.).is_none());
        let (compact, offset) = anchor.restore(&rows, 148., 54.).unwrap();
        let top = compact.pos as f32 * 54. - offset;
        assert!(top >= 0. && top + 54. <= 148.);
        let mut remaining = rows;
        remaining.remove(34);
        let (next, _) = compact.restore(&remaining, 148., 54.).unwrap();
        assert_eq!((next.pos, next.index, next.part), (34, 35, 1));
        let (last, _) = next.restore(&remaining[..34], 148., 54.).unwrap();
        assert_eq!((last.pos, last.index, last.part), (33, 33, 1));
        assert!(last.restore(&[], 148., 54.).is_none());
    }
}
