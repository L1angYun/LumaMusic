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
    "时长降序",
];

// The Miuix thumb accepts touch over the outer 24 points, even though the
// visible indicator and the mouse target are narrower.
const SCROLL_GUTTER: f32 = 24.;

// Keep time and actions in place when metadata moves below the title.
struct Columns {
    number: f32,
    cover: f32,
    cover_size: f32,
    title: f32,
    metadata_columns: Option<(f32, f32)>,
    duration: f32,
    heart: f32,
    more: f32,
}

impl Columns {
    fn new(r: Rect, compact: bool) -> Self {
        let number = r.left() + 19.;
        let cover_size = if compact { 36. } else { 38. };
        let cover_left = r.left() + 38.;
        let cover = cover_left + cover_size * 0.5;
        // Changing only the window height must not switch the text layout.
        let title = cover_left + 49.;
        let more = r.right() - SCROLL_GUTTER - 18.;
        let heart = more - 37.;
        let duration = heart - 36.;
        let text = duration - 56. - title;
        // In a narrow list the artist and album share the second line.
        // Their sort options remain available through the menu.
        let metadata_columns = (text >= 570.).then_some((title + text * 0.46, title + text * 0.69));
        Self {
            number,
            cover,
            cover_size,
            title,
            metadata_columns,
            duration,
            heart,
            more,
        }
    }

    fn title_width(&self) -> f32 {
        let end = self
            .metadata_columns
            .map_or(self.duration - 56., |(artist, _)| artist - 16.);
        end - self.title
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
        let mut heading = |kind: u8, anchor: f32, name: &str| {
            let width = 13. * name.chars().count() as f32 + 4.;
            let (left, align) = if kind == 5 {
                (anchor - width, Align2::RIGHT_CENTER)
            } else {
                (anchor, Align2::LEFT_CENTER)
            };
            let bounds = rect(left - 7., y - 13., width + 24., 26.);
            let button = hit(ui, bounds, ("catalog-column", kind));
            let focused = button.has_focus();
            let hot = button.hovered() || focused;
            if hot {
                let alpha = if button.is_pointer_button_down_on() {
                    24
                } else {
                    13
                };
                ui.painter().rect_filled(button.rect, 7, pale(alpha));
            }
            if focused {
                focus_ring(ui, button.rect, 7);
            }
            if button.clicked() {
                *sort = if *sort == kind { 0 } else { kind };
            }
            let active = *sort == kind;
            button.widget_info(|| {
                WidgetInfo::selected(
                    WidgetType::Button,
                    button.enabled(),
                    active,
                    if kind == 2 {
                        "按歌曲名称排序".to_owned()
                    } else {
                        format!("按{name}排序")
                    },
                )
            });
            let color = if active {
                ACC
            } else if hot {
                FG
            } else {
                QUIET
            };
            txt(ui, pos2(anchor, y), align, name, 13., 1, color, width);
            if active || hot {
                let x = left + width + 8.;
                let d = if kind == 5 { 1. } else { -1. };
                ui.painter().add(Shape::line(
                    vec![
                        pos2(x - 3., y - d * 1.5),
                        pos2(x, y + d * 1.5),
                        pos2(x + 3., y - d * 1.5),
                    ],
                    Stroke::new(1.4_f32, if active { ACC } else { DIM }),
                ));
            }
            if active {
                button.on_hover_text("恢复默认顺序");
            }
        };
        if let Some((artist, album)) = self.metadata_columns {
            heading(2, self.title, "歌曲");
            heading(3, artist, "歌手");
            heading(4, album, "专辑");
        } else {
            heading(2, self.title, "歌曲信息");
        }
        heading(5, self.duration, "时长");
        ui.painter().line_segment(
            [r.left_bottom(), r.right_bottom()],
            Stroke::new(1_f32, pale(14)),
        );
    }
}

fn sort_picker(ui: &mut Ui, r: Rect, sort: &mut u8) {
    let button = hit(ui, r, "catalog-sort");
    let popup = Popup::menu(&button);
    let open = popup.is_open();
    let hot = button.hovered() || button.has_focus() || open;
    if hot {
        let pressed = button.is_pointer_button_down_on() || open;
        ui.painter()
            .rect_filled(r, 9, pale(if pressed { 25 } else { 15 }));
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
    let tint = if *sort != 0 {
        ACC
    } else if hot {
        FG
    } else {
        DIM
    };
    let y = r.center().y;
    draw(ui, r.left() + 16., y, 17., S::Sort, tint);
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
    let dy = if open { -1.5 } else { 1.5 };
    ui.painter().add(Shape::line(
        vec![pos2(x - 3., y - dy), pos2(x, y + dy), pos2(x + 3., y - dy)],
        Stroke::new(1.5_f32, tint),
    ));
    popup.show(|ui| {
        ui.set_min_width(130.);
        ui.spacing_mut().item_spacing.y = 2.;
        for (i, name) in SORT_LABELS.iter().enumerate() {
            let selected = *sort == i as u8;
            let text = RichText::new(*name)
                .font(font(14., u8::from(selected)))
                .color(if selected { ACC } else { FG });
            if ui.selectable_label(selected, text).clicked() {
                *sort = i as u8;
                ui.close();
            }
        }
    });
}

fn focus_ring(ui: &Ui, bounds: Rect, radius: u8) {
    crate::design::focus_ring(ui, bounds, radius as f32);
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

fn row_action(ui: &Ui, response: Response, symbol: S, tip: &str, title: &str) -> bool {
    let focused = response.has_focus();
    let held = response.is_pointer_button_down_on();
    let hot = response.hovered() || focused || held;
    let favorite = matches!(symbol, S::Favorites | S::FavoritesFill);
    if hot {
        let fill = if favorite {
            HEART.gamma_multiply(if held { 0.22 } else { 0.12 })
        } else {
            pale(if held { 35 } else { 20 })
        };
        ui.painter()
            .circle_filled(response.rect.center(), 15., fill);
    }
    if focused {
        focus_ring(ui, response.rect, 16);
    }
    let at = response.rect.center();
    let tint = if symbol == S::FavoritesFill || (favorite && hot) {
        HEART
    } else if hot {
        FG
    } else {
        DIM
    };
    draw(ui, at.x, at.y, if held { 16. } else { 18. }, symbol, tint);
    response.widget_info(|| {
        let name = format!("{tip}，{title}");
        if favorite {
            WidgetInfo::selected(
                WidgetType::Button,
                response.enabled(),
                symbol == S::FavoritesFill,
                name,
            )
        } else {
            WidgetInfo::labeled(WidgetType::Button, response.enabled(), name)
        }
    });
    response.on_hover_text(tip).clicked()
}

// Measure once with the same MiSans advances used for drawing. Only an
// elided field can open a tooltip; the whole row remains a play target.
fn row_tooltip(ui: &Ui, row: &Response, at: Pos2, text: &str, size: f32, used: f32) {
    let bounds = Align2::LEFT_CENTER.anchor_size(at, vec2(used, size + 4.));
    if row.hover_pos().is_some_and(|p| bounds.contains(p)) {
        Tooltip::for_enabled(row)
            .at_pointer()
            .width((ui.ctx().screen_rect().width() - 24.).clamp(1., 560.))
            .show(|ui| {
                ui.add(Label::new(text).wrap().show_tooltip_when_elided(false));
            });
    }
}

impl Columns {
    fn track_fields(
        &self,
        ui: &Ui,
        row: &Response,
        y: f32,
        track: &Track,
        title_color: Color32,
        metadata: Color32,
    ) {
        let stacked =
            self.metadata_columns.is_none() && !(track.artist.is_empty() && track.album.is_empty());
        let width = self.title_width();
        let at = pos2(self.title, if stacked { y - 9.5 } else { y });
        let (used, elided) = recording_title(ui, at, &track.title, 15., 1, title_color, width);
        if elided {
            row_tooltip(ui, row, at, &track.title, 15., used);
        }
        let field = |x, y, text: &str, width| {
            if width < 3. || text.is_empty() {
                return 0.;
            }
            let at = pos2(x, y);
            let size = if stacked { 12.5 } else { 14. };
            let line = LabelLayout::single_line(ui, text, size, 0, metadata, width);
            let used = line.width();
            if line.elided() {
                row_tooltip(ui, row, at, text, size, used);
            }
            line.paint(ui, at, Align2::LEFT_CENTER, metadata);
            used
        };
        if let Some((artist, album)) = self.metadata_columns {
            field(artist, y, &track.artist, album - artist - 14.);
            field(album, y, &track.album, self.duration - album - 56.);
        } else {
            let y = y + 10.5;
            let artist_max = if track.album.is_empty() {
                width
            } else {
                width * 0.48
            };
            let used = field(self.title, y, &track.artist, artist_max);
            let mut x = self.title + used;
            if used > 0. && !track.album.is_empty() {
                ui.painter().circle_filled(pos2(x + 8., y), 1.1, QUIET);
                x += 16.;
            }
            field(x, y, &track.album, self.title + width - x);
        }
    }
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
        let dropping = import && ui.input(|i| !i.raw.hovered_files.is_empty());
        let (symbol, title, hint) = if search {
            (
                S::Search,
                "没有找到匹配的歌曲",
                "试试更短的歌名，或搜索歌手和专辑。",
            )
        } else if import {
            (
                S::Music,
                if dropping {
                    "松开以添加音乐"
                } else {
                    "曲库里还没有音乐"
                },
                "把音乐文件、文件夹或 M3U 歌单拖到这里。",
            )
        } else if matches!(self.page, Page::Fav) {
            (
                S::Favorites,
                "还没有喜欢的歌",
                "点亮歌曲右侧的爱心，就能在这里找到它。",
            )
        } else if matches!(self.page, Page::Recent) {
            (S::ClockFill, "还没有播放记录", "最近听过的歌会出现在这里。")
        } else {
            (
                S::Playlist,
                "歌单里还没有歌曲",
                "在歌曲的更多菜单中选择「添加到歌单」。",
            )
        };
        let x = r.center().x;
        let y = r.center().y + if r.height() >= 210. { 0. } else { -25. };
        if r.height() >= 210. {
            let c = pos2(x, y - 66.);
            let alpha = if dropping { 0.19 } else { 0.09 };
            ui.painter()
                .circle_filled(c, 28., ACC.gamma_multiply(alpha));
            draw(ui, x, c.y, 28., symbol, ACC);
        }
        if dropping {
            ui.painter().rect_stroke(
                r.shrink(2.),
                18,
                Stroke::new(1.5_f32, ACC.gamma_multiply(0.60)),
                StrokeKind::Inside,
            );
        }
        txt(
            ui,
            pos2(x, y - 10.),
            Align2::CENTER_CENTER,
            title,
            19.,
            2,
            FG,
            r.width(),
        );
        txt(
            ui,
            pos2(x, y + 18.),
            Align2::CENTER_CENTER,
            hint,
            14.,
            0,
            DIM,
            r.width(),
        );
        let actions_y = y + 64.;
        if import {
            if pill(
                ui,
                center(x - 64., actions_y, 132., 36.),
                Some(S::AddFolder),
                "导入文件夹",
                true,
            ) {
                self.pick(true);
            }
            if pill(
                ui,
                center(x + 72., actions_y, 116., 36.),
                Some(S::Add),
                "添加歌曲",
                false,
            ) {
                self.pick(false);
            }
        } else if pill(
            ui,
            center(x, actions_y, 116., 36.),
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
                ui.memory_mut(|m| m.request_focus(Id::new("search")));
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
        } else if !self.query.trim().is_empty() {
            (0, "搜索结果")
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
        let y = r.top() + if compact { 18. } else { 20. };
        let play_rect = center(r.right() - 55., y, 110., 34.);
        let sort_rect = center(play_rect.left() - 68., y, 112., 34.);
        let cols = Columns::new(r, compact);
        let header = rect(
            r.left(),
            y + if compact { 20. } else { 23. },
            r.width(),
            if compact { 28. } else { 32. },
        );
        // The immutable snapshot stays valid while a row action invalidates the cache.
        let old_sort = self.sort;
        let mut rows = self
            .catalog_cache
            .rows(&self.lib, self.page, self.sort, &self.query);
        if rows.is_empty() && self.page == Page::Home && self.query.trim().is_empty() {
            self.empty_catalog(ui, r);
            return;
        }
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
        let title_x = r.left() + 2.;
        let count = (!rows.is_empty()).then(|| {
            LabelLayout::single_line(ui, &format!("{} 首", rows.len()), 13., 0, DIM, 160.)
        });
        let count_w = count.as_ref().map_or(0., LabelLayout::width);
        let reserve = if list_id.is_some() { 62. } else { 22. };
        let max_title = (controls - title_x - count_w - reserve).max(24.);
        let title = LabelLayout::single_line(ui, heading, 20., 2, FG, max_title);
        let title_w = title.width();
        if title.elided() {
            ui.interact(
                rect(title_x, y - 13., title_w, 26.),
                ui.id().with("catalog-title"),
                Sense::hover(),
            )
            .on_hover_text(heading);
        }
        title.paint(ui, pos2(title_x, y), Align2::LEFT_CENTER, FG);
        if let Some(count) = count {
            count.paint(
                ui,
                pos2(title_x + title_w + 10., y + 1.),
                Align2::LEFT_CENTER,
                DIM,
            );
        }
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
        let body = Rect::from_min_max(pos2(r.left(), header.bottom() + 2.), r.max);
        let row_height = if compact { 50. } else { 54. };
        let mut list = ui.new_child(
            UiBuilder::new()
                .max_rect(body)
                .layout(Layout::top_down(Align::Min)),
        );
        list.set_clip_rect(ui.clip_rect().intersect(body));
        list.spacing_mut().item_spacing.y = 0.;
        if self.reduced {
            list.style_mut().animation_time = 0.;
        }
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
            .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysHidden)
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
        let pad = (crate::design::DOCK_CLEARANCE / row_height).ceil() as usize;
        let mut area = scroll.show_rows(&mut list, row_height, rows.len() + pad, |ui, range| {
            for pos in range {
                let (_, slot) = ui.allocate_space(vec2(ui.available_width(), row_height));
                if pos >= rows.len() || !ui.is_rect_visible(slot) {
                    continue;
                }
                let index = rows[pos];
                let y = slot.center().y;
                let row = rect(r.left(), slot.top() + 2., r.width() - 16., row_height - 4.);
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
                        (true, true, _) => ACC.gamma_multiply(0.18),
                        (true, false, true) => ACC.gamma_multiply(0.14),
                        (true, false, false) => ACC.gamma_multiply(0.095),
                        (false, true, _) => pale(24),
                        _ => pale(13),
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
                    if self.glass {
                        // The floating dock records this list in its backdrop.
                        // Animating these bars would invalidate the software
                        // glass cache on every frame and stall playback.
                        STILL_BARS
                    } else {
                        *meter.get_or_insert_with(|| {
                            meter_heights(self.reduced, self.intensity, || self.engine.analysis())
                        })
                    }
                });
                position_marker(ui, pos2(cols.number, y), pos + 1, hover, active, bars);
                let cover = center(cols.cover, y, cols.cover_size, cols.cover_size);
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
                cols.track_fields(ui, &response, y, track, title_color, metadata);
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
                let (heart, tip) = if track.favorite {
                    (S::FavoritesFill, "取消喜欢")
                } else {
                    (S::Favorites, "喜欢")
                };
                let like = row_action(ui, favorite, heart, tip, &track.title);
                let menu = row_action(ui, more, S::More, "更多操作", &track.title);
                if like {
                    self.like(index);
                }
                if menu {
                    self.menu = Some(index);
                }
            }
        });
        miuix::VerticalScrollBar::new().attach(&mut list, &mut area);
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
    fn catalog_keeps_actions_clear_and_text_stable_on_height_changes() {
        for width in [658., 760., 827., 828., 944., 1220.] {
            let bounds = rect(200., 120., width, 240.);
            let short = Columns::new(bounds, true);
            let tall = Columns::new(bounds, false);
            assert_eq!(short.metadata_columns, tall.metadata_columns);
            assert_eq!(short.metadata_columns.is_some(), width >= 828.);
            assert_eq!(short.title_width(), tall.title_width());
            assert!(short.cover + short.cover_size * 0.5 + 10. <= short.title);
            assert!(short.title + short.title_width() <= short.duration - 56.);
            assert!(short.duration + 16. < short.heart - 16.);
            assert!(short.heart + 16. < short.more - 16.);
            assert!(short.more + 16. < bounds.right() - SCROLL_GUTTER);
            if let Some((artist, album)) = short.metadata_columns {
                assert!(short.title_width() >= 240.);
                assert!(album - artist >= 120.);
                assert!(short.duration - 56. - album >= 160.);
            } else {
                assert!(short.title_width() >= 400.);
            }
        }
    }

    #[test]
    fn visible_headings_align_with_their_fields_and_toggle_sort_in_both_layouts() {
        let ctx = Context::default();
        crate::design::setup(&ctx);
        for (width, compact) in [(944., false), (658., true)] {
            let header = rect(10., 10., width, 28.);
            let cols = Columns::new(header, compact);
            let frame = |sort: &mut u8, events| {
                let input = RawInput {
                    events,
                    ..Default::default()
                };
                ctx.run(input, |ctx| {
                    CentralPanel::default().frame(Frame::NONE).show(ctx, |ui| {
                        cols.headings(ui, header, sort);
                    });
                })
            };
            let mut sort = 0;
            let output = frame(&mut sort, vec![]);
            let label = |name: &str| {
                output.shapes.iter().find_map(|s| match &s.shape {
                    Shape::Text(t) if t.galley.text() == name => {
                        Some(Rect::from_min_size(t.pos, t.galley.size()))
                    }
                    _ => None,
                })
            };
            let click = |sort: &mut u8, pos| {
                let button = |pressed| Event::PointerButton {
                    pos,
                    button: PointerButton::Primary,
                    pressed,
                    modifiers: Modifiers::NONE,
                };
                let _ = frame(
                    sort,
                    vec![Event::PointerMoved(pos), button(true), button(false)],
                );
            };
            let song = if compact { "歌曲信息" } else { "歌曲" };
            assert_eq!(label("歌曲信息").is_some(), compact);
            assert_eq!(label("歌曲").is_some(), !compact);
            assert_eq!(label("歌手").is_some(), !compact);
            assert_eq!(label("专辑").is_some(), !compact);
            assert!((label(song).unwrap().left() - cols.title).abs() < 1.);
            assert!((label("时长").unwrap().right() - cols.duration).abs() < 1.);
            click(&mut sort, label(song).unwrap().center());
            assert_eq!(sort, 2);
            if let Some((artist, album)) = cols.metadata_columns {
                for (name, x, expected) in [("歌手", artist, 3), ("专辑", album, 4)] {
                    let bounds = label(name).unwrap();
                    assert!((bounds.left() - x).abs() < 1.);
                    click(&mut sort, bounds.center());
                    assert_eq!(sort, expected);
                }
            } else {
                // No invisible album target beside the combined heading.
                click(&mut sort, pos2(cols.title + 84., header.center().y));
                assert_eq!(sort, 2);
            }
            click(&mut sort, label("时长").unwrap().center());
            assert_eq!(sort, 5);
            click(&mut sort, label("时长").unwrap().center());
            assert_eq!(sort, 0);
        }
    }

    #[test]
    fn small_window_keeps_the_recording_suffix_and_clips_only_long_metadata() {
        let ctx = Context::default();
        crate::design::setup(&ctx);
        let bounds = rect(0., 0., 658., 50.);
        let cols = Columns::new(bounds, true);
        let track = Track {
            title: "第七站 Morning Beyond the Valley (合唱版)".into(),
            artist: "Luma".into(),
            album: "漫长的旅程 Long journey ".repeat(16),
            ..Default::default()
        };
        let output = ctx.run(RawInput::default(), |ctx| {
            CentralPanel::default().frame(Frame::NONE).show(ctx, |ui| {
                let row = row_button(ui, bounds, Id::new("row"), true);
                cols.track_fields(ui, &row, bounds.center().y, &track, FG, DIM);
            });
        });
        let field = |text: &str| {
            output
                .shapes
                .iter()
                .find_map(|s| match &s.shape {
                    Shape::Text(t) if t.galley.text() == text => {
                        Some((t.visual_bounding_rect(), t.galley.elided, s.clip_rect))
                    }
                    _ => None,
                })
                .unwrap()
        };
        let (title, title_cut, _) = field(&track.title);
        let (artist, artist_cut, _) = field(&track.artist);
        let (album, album_cut, clip) = field(&track.album);
        assert!(!title_cut && !artist_cut && album_cut);
        assert!(title.center().y + 14. < artist.center().y);
        assert!(artist.right() < album.left());
        assert!(clip.right() <= cols.duration - 55.);
    }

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
            row_height: 54.,
        };
        assert!(anchor.restore(&rows, 400., 54.).is_none());
        let (compact, offset) = anchor.restore(&rows, 162., 50.).unwrap();
        let top = compact.pos as f32 * 50. - offset;
        assert!(top >= 0. && top + 50. <= 162.);
        let mut remaining = rows;
        remaining.remove(34);
        let (next, _) = compact.restore(&remaining, 162., 50.).unwrap();
        assert_eq!((next.pos, next.index, next.part), (34, 35, 1));
        let (last, _) = next.restore(&remaining[..34], 162., 50.).unwrap();
        assert_eq!((last.pos, last.index, last.part), (33, 33, 1));
        assert!(last.restore(&[], 162., 50.).is_none());
    }
}
