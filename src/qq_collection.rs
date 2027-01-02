//! Keep QQ source rows separate from the playable local and server recordings.
use super::*;
use crate::library::{QqBinding, QqBindingStatus};
use crate::qq::{MatchKind, RowMatch};

#[path = "qq_match_dialog.rs"]
mod correction;

struct Entry {
    automatic: RowMatch,
    binding: QqBindingStatus,
}

impl Entry {
    fn track(&self) -> Option<usize> {
        match self.binding {
            QqBindingStatus::Auto if self.automatic.kind == MatchKind::Exact => {
                self.automatic.track
            }
            QqBindingStatus::Manual(track) => Some(track),
            // A missing manual file must never silently fall back to a different recording.
            _ => None,
        }
    }

    fn status(&self) -> &'static str {
        match self.binding {
            QqBindingStatus::Auto => self.automatic.kind.label(),
            QqBindingStatus::Manual(_) => "手动绑定",
            QqBindingStatus::Server => "服务器版",
            QqBindingStatus::Missing => "文件失效",
            QqBindingStatus::Disabled => "已停用",
        }
    }

    fn reason(&self, tracks: &[Track]) -> String {
        match self.binding {
            QqBindingStatus::Auto => self.automatic.reason.clone(),
            QqBindingStatus::Manual(i) => {
                let t = &tracks[i];
                format!("已绑定《{}》 · {} · {}", t.title, t.artist, t.album)
            }
            QqBindingStatus::Server => "已手选个人服务器版本，绑定本地文件会替换这次选择。".into(),
            QqBindingStatus::Missing => {
                "原来绑定的文件不在曲库中或无法读取，请重新选择版本。".into()
            }
            QqBindingStatus::Disabled => {
                "这一行已停止自动匹配，重新导入本地音乐也不会改变。".into()
            }
        }
    }
}

struct Undo {
    row: usize,
    source: QqSong,
    previous: QqBinding,
    applied: QqBinding,
}

impl Undo {
    fn applies_to(&self, list: &QqList) -> bool {
        list.songs.get(self.row) == Some(&self.source) && list.binding(self.row) == self.applied
    }
}

enum RowAction {
    Forward(Action),
    Play(usize),
    Choose(usize),
    ChooseServer(usize),
    RestoreServers,
    Bind(usize, QqBinding),
}

#[derive(Default)]
pub(super) struct Collection {
    index: usize,
    entries: Vec<Entry>,
    // Local-only order is also the order used to save a separate local playlist.
    ready: Vec<usize>,
    // Here None means a verified server recording. Unresolved rows are omitted.
    playable: Vec<(usize, Option<usize>)>,
    server_versions: Arc<HashSet<ServerBinding>>,
    waiting_servers: usize,
    pending: Vec<usize>,
    pending_only: bool,
    stamp: Option<(usize, usize, usize)>,
    undo: Option<Undo>,
    dialog: Option<correction::Dialog>,
    confirm: bool,
    scroll: bool,
}
impl Collection {
    pub fn dialog_open(&self) -> bool {
        self.dialog.is_some()
    }

    pub fn invalidate(&mut self) {
        self.stamp = None;
        self.entries.clear();
        self.ready.clear();
        self.playable.clear();
        self.waiting_servers = 0;
        self.pending.clear();
        self.dialog = None;
    }

    pub(super) fn server_ready(&mut self, versions: &Arc<HashSet<ServerBinding>>) {
        // The resolver publishes a new snapshot only when availability changes.
        if !Arc::ptr_eq(&self.server_versions, versions) {
            self.server_versions = Arc::clone(versions);
            self.invalidate();
        }
    }

    fn server_row<'a>(&self, list: &'a QqList, row: usize) -> Option<ServerRow<'a>> {
        let binding = list.server_binding(row)?;
        Some(ServerRow {
            binding,
            online: self.server_versions.contains(binding),
        })
    }

    fn has_servers(&self) -> bool {
        self.waiting_servers > 0 || self.playable.len() > self.ready.len()
    }

    fn queue(&self, row: Option<usize>) -> Option<Action> {
        let slot = match row {
            Some(row) => self.playable.binary_search_by_key(&row, |&(i, _)| i).ok()?,
            None if self.playable.is_empty() => return None,
            None => 0,
        };
        if self.has_servers() {
            Some(Action::MixedQueue {
                list: self.index,
                row,
                playable: self.playable.clone(),
            })
        } else {
            Some(Action::Queue {
                slot,
                tracks: self.ready.clone(),
            })
        }
    }
    pub fn select(&mut self, i: usize) {
        self.invalidate();
        self.index = i;
        self.undo = None;
        self.pending_only = false;
        self.confirm = false;
        self.scroll = true;
    }

    fn refresh(&mut self, list: &QqList, tracks: &[Track]) {
        let stamp = (self.index, list.songs.len(), tracks.len());
        if self.stamp == Some(stamp) {
            return;
        }
        self.dialog = None;
        // A stale local index can outlive a moved file. Keep the original
        // match for correction, but do not enqueue it or substitute a cover.
        let mut available = std::collections::HashMap::new();
        self.entries = crate::qq::match_rows(&list.songs, tracks)
            .into_iter()
            .zip(list.binding_statuses(tracks))
            .map(|(automatic, mut binding)| {
                if binding == QqBindingStatus::Auto
                    && let Some(index) = automatic.track
                    && !*available
                        .entry(index)
                        .or_insert_with(|| tracks[index].path.is_file())
                {
                    binding = QqBindingStatus::Missing;
                }
                Entry { automatic, binding }
            })
            .collect();
        self.ready.clear();
        self.playable.clear();
        self.waiting_servers = 0;
        self.pending.clear();
        for (row, entry) in self.entries.iter().enumerate() {
            if let Some(track) = entry.track() {
                self.ready.push(track);
                self.playable.push((row, Some(track)));
                continue;
            }
            if entry.binding == QqBindingStatus::Server {
                if self
                    .server_row(list, row)
                    .is_some_and(|server| server.online)
                {
                    self.playable.push((row, None));
                    continue;
                }
                self.waiting_servers += 1;
            }
            if entry.binding != QqBindingStatus::Disabled {
                self.pending.push(row);
            }
        }
        if self
            .undo
            .as_ref()
            .is_some_and(|undo| !undo.applies_to(list))
        {
            self.undo = None;
        }
        self.stamp = Some(stamp);
    }

    /// Called with the original row before the app applies a server selection.
    pub(super) fn remember_binding(&mut self, list: &QqList, row: usize, applied: QqBinding) {
        let Some(source) = list.songs.get(row) else {
            return;
        };
        let previous = list.binding(row);
        // Re-check a formerly missing file even if the user chose the same path.
        self.stamp = None;
        if previous != applied {
            self.undo = Some(Undo {
                row,
                source: source.clone(),
                previous,
                applied,
            });
        }
    }

    fn bind(&mut self, list: &QqList, row: usize, choice: QqBinding) -> Option<Action> {
        self.remember_binding(list, row, choice.clone());
        if row >= list.songs.len() || list.binding(row) == choice {
            return None;
        }
        Some(Action::Bind {
            list: self.index,
            row,
            choice,
        })
    }

    fn undo(&mut self, list: &QqList) -> Option<Action> {
        let undo = self.undo.take()?;
        if !undo.applies_to(list) {
            return None;
        }
        self.stamp = None;
        Some(Action::Bind {
            list: self.index,
            row: undo.row,
            choice: undo.previous,
        })
    }

    pub fn show(
        &mut self,
        ui: &mut Ui,
        r: Rect,
        tracks: &[Track],
        lists: &[QqList],
        albums: &mut crate::qq_feed::Albums,
    ) -> Option<Action> {
        if lists.is_empty() {
            let c = r.center();
            txt(
                ui,
                c - vec2(0., 41.),
                Align2::CENTER_CENTER,
                "还没有导入的歌单",
                TYPE_SECTION,
                WEIGHT_BOLD,
                FG,
                r.width(),
            );
            txt(
                ui,
                c - vec2(0., 3.),
                Align2::CENTER_CENTER,
                "支持 JSON、CSV、TSV 和 TXT，没找到本地音频的歌曲也会保留。",
                TYPE_UI,
                WEIGHT_REGULAR,
                DIM,
                r.width(),
            );
            return pill(
                ui,
                center(c.x, c.y + 56., 142., 38.),
                Some(S::Import),
                "导入歌单",
                true,
            )
            .then_some(Action::Import);
        }
        if self.index >= lists.len() {
            self.select(lists.len() - 1);
        }
        let x = r.left();
        let y = r.top();
        let export_width = if r.width() < 730. { 82. } else { 108. };
        let selector_width = (r.width() - 332. - export_width).clamp(120., 340.);
        let mut selected = self.index;
        let selector = rect(x, y, selector_width, CONTROL_HEIGHT_COMPACT);
        let button = hit(ui, selector, "qq-lists");
        let popup = Popup::menu(&button);
        let open = popup.is_open();
        let hot = button.hovered() || button.has_focus() || open;
        if hot {
            let pressed = button.is_pointer_button_down_on() || open;
            ui.painter()
                .rect_filled(selector, RADIUS_ROW, pale(if pressed { 25 } else { 15 }));
        }
        if button.has_focus() {
            focus_ring(ui, selector, RADIUS_ROW);
        }
        let tint = if open {
            ACC
        } else if hot {
            FG
        } else {
            DIM
        };
        button.widget_info(|| {
            WidgetInfo::labeled(
                WidgetType::Button,
                button.enabled(),
                format!("选择歌单：{}", lists[self.index].name),
            )
        });
        let mid_y = selector.center().y;
        label(
            ui,
            x + SPACE_12,
            mid_y,
            &lists[self.index].name,
            TYPE_ROW,
            WEIGHT_MEDIUM,
            if open { ACC } else { FG },
            selector_width - 44.,
        );
        let cx = selector.right() - SPACE_12 - 6.;
        let dy = if open { -1.5 } else { 1.5 };
        ui.painter().add(Shape::line(
            vec![
                pos2(cx - 3., mid_y - dy),
                pos2(cx, mid_y + dy),
                pos2(cx + 3., mid_y - dy),
            ],
            Stroke::new(1.5_f32, tint),
        ));
        popup.show(|ui| {
            ui.set_min_width(240.);
            ui.spacing_mut().item_spacing.y = 2.;
            for (i, item) in lists.iter().enumerate() {
                let is_selected = selected == i;
                let text = RichText::new(format!(
                    "{}   ·   {}{} 首",
                    item.name,
                    if item.partial { "部分歌单 " } else { "" },
                    item.songs.len()
                ))
                .font(font(TYPE_UI, u8::from(is_selected)))
                .color(if is_selected { ACC } else { FG });
                if ui.selectable_label(is_selected, text).clicked() {
                    selected = i;
                    ui.close();
                }
            }
        });
        if selected != self.index {
            self.select(selected)
        }
        let list = &lists[self.index];
        self.refresh(list, tracks);
        let export = rect(x + selector_width + 10., y, export_width, 34.);
        if !list.songs.is_empty() && export_button(ui, export, list.partial) {
            self.confirm = false;
            return Some(Action::Export(self.index));
        }
        let end = r.right();
        let n = self.playable.len();
        if self.confirm {
            label(
                ui,
                end - 300.,
                y + 17.,
                "移除此歌单？",
                TYPE_UI,
                WEIGHT_MEDIUM,
                FG,
                115.,
            );
            if pill(ui, rect(end - 176., y, 78., 34.), None, "取消", false) {
                self.confirm = false;
            }
            if pill(ui, rect(end - 90., y, 90., 34.), None, "确认移除", true) {
                let i = self.index;
                self.select(i.saturating_sub(1));
                return Some(Action::Remove(i));
            }
        } else {
            let play_x = end - if self.ready.is_empty() { 191. } else { 310. };
            if n > 0
                && pill(
                    ui,
                    rect(play_x, y, 112., 34.),
                    Some(S::PlayFill),
                    "播放匹配",
                    true,
                )
            {
                return self.queue(None);
            }
            if !self.ready.is_empty()
                && pill(
                    ui,
                    rect(end - 189., y, 110., 34.),
                    None,
                    if self.has_servers() {
                        "仅存本地版"
                    } else {
                        "存本地歌单"
                    },
                    false,
                )
            {
                let paths = self
                    .ready
                    .iter()
                    .filter_map(|&i| tracks.get(i))
                    .map(|t| t.path.clone())
                    .collect();
                return Some(Action::Local(crate::library::Playlist {
                    name: list.name.clone(),
                    paths,
                }));
            }
            if pill(ui, rect(end - 70., y, 70., 34.), None, "移除", false) {
                self.confirm = true;
            }
        }
        let pending = self.pending.len();
        let disabled = list.songs.len() - n - pending;
        let mut controls = end;
        if self.undo.is_some() {
            controls -= 108.;
            if pill(
                ui,
                rect(controls, y + 45., 108., 30.),
                Some(S::Undo),
                "撤销更正",
                false,
            ) {
                return self.undo(list);
            }
            controls -= 10.;
        }
        if self.pending_only || pending > 0 {
            controls -= 112.;
            if pill(
                ui,
                rect(controls, y + 45., 112., 30.),
                None,
                if self.pending_only {
                    "显示全部"
                } else {
                    "仅看待处理"
                },
                self.pending_only,
            ) {
                self.pending_only = !self.pending_only;
                self.scroll = true;
            }
            controls -= 10.;
        }
        if let Some(id) = list.source_id.filter(|&id| id > 0) {
            controls -= 96.;
            if pill(
                ui,
                rect(controls, y + 45., 96., 30.),
                Some(S::Refresh),
                "查新版",
                false,
            ) {
                self.confirm = false;
                return Some(Action::Refresh(id));
            }
            controls -= 10.;
        }
        let total = if list.partial {
            format!("部分歌单 · 已载入 {} 首", list.songs.len())
        } else {
            format!("共 {} 首", list.songs.len())
        };
        let mut counts = format!("可播放 {n} 首   ·   待处理 {pending} 首");
        if disabled != 0 {
            counts.push_str(&format!("   ·   已停用 {disabled} 首"));
        }
        let summary = format!("{total}   ·   {counts}");
        let available = controls - x;
        let width = ui
            .painter()
            .layout_no_wrap(summary.clone(), font(TYPE_UI, WEIGHT_REGULAR), DIM)
            .size()
            .x;
        if width <= available {
            label(
                ui,
                x,
                y + 60.,
                summary,
                TYPE_UI,
                WEIGHT_REGULAR,
                DIM,
                available,
            );
        } else {
            // Keep all actions on the same line, even with a pending filter and an undo.
            label(
                ui,
                x,
                y + 49.,
                total,
                TYPE_META,
                WEIGHT_MEDIUM,
                if list.partial { ACC } else { FG },
                available,
            );
            let mut compact = format!("可播放 {n} · 待处理 {pending}");
            if disabled != 0 {
                compact.push_str(&format!(" · 已停用 {disabled}"));
            }
            label(
                ui,
                x,
                y + 69.,
                compact,
                TYPE_META,
                WEIGHT_REGULAR,
                DIM,
                available,
            );
        }
        let mut table_top = y + 85.;
        if self.waiting_servers > 0 {
            let line = table_top + 12.;
            draw(ui, x + 11., line, 18., S::Cloud, ACC);
            label(
                ui,
                x + 29.,
                line,
                format!(
                    "{} 首手选版本尚未重连，请连接原服务器后复核。",
                    self.waiting_servers
                ),
                TYPE_META,
                WEIGHT_REGULAR,
                DIM,
                r.width() - 184.,
            );
            if pill(
                ui,
                rect(end - 144., line - 15., 144., 30.),
                Some(S::Refresh),
                "找回服务器版本",
                n == 0,
            ) {
                self.confirm = false;
                return Some(Action::RestoreServers(self.index));
            }
            table_top += 37.;
        }
        let table = rect(x, table_top, r.width(), r.bottom() - table_top);
        let reset = std::mem::take(&mut self.scroll);
        let count = if self.pending_only {
            pending
        } else {
            self.entries.len()
        };
        if self.pending_only && count == 0 {
            txt(
                ui,
                table.center(),
                Align2::CENTER_CENTER,
                "没有待处理的歌曲",
                TYPE_ROW,
                WEIGHT_MEDIUM,
                DIM,
                table.width(),
            );
        }
        let clicked = rows(
            ui,
            table,
            "qq-imported",
            count,
            reset,
            |ui, row, visible| {
                let i = if self.pending_only {
                    self.pending[visible]
                } else {
                    visible
                };
                let s = &list.songs[i];
                let entry = &self.entries[i];
                let menu_width = if row.width() < 462. { 40. } else { 106. };
                let menu = rect(
                    row.right() - menu_width,
                    row.center().y - 18.,
                    menu_width,
                    36.,
                );
                let body = Rect::from_min_max(row.min, pos2(menu.left() - 2., row.bottom()));
                let server = self.server_row(list, i);
                let action = binding_menu(ui, row, menu, entry, tracks, i, server);
                let source = song_menu::Item::Song(s);
                let forward = if let Some(server) = server {
                    server.show(ui, body, source, i, &list.songs)
                } else {
                    let cover = albums.show(ui.ctx(), &s.album_mid);
                    result_row(
                        ui,
                        body,
                        source,
                        i,
                        entry.track(),
                        ResultKind::Song(cover),
                        || list.songs.clone(),
                    )
                    .map(|a| match a {
                        Action::Play(_) => RowAction::Play(i),
                        other => RowAction::Forward(other),
                    })
                };
                action.or(forward)
            },
        );
        if clicked.is_some() {
            self.confirm = false;
        }
        match clicked {
            Some(RowAction::Forward(action)) => return Some(action),
            Some(RowAction::Play(row)) => return self.queue(Some(row)),
            Some(RowAction::ChooseServer(row)) => {
                return Some(Action::ChooseServer {
                    list: self.index,
                    row,
                });
            }
            Some(RowAction::RestoreServers) => return Some(Action::RestoreServers(self.index)),
            Some(RowAction::Bind(row, choice)) => return self.bind(list, row, choice),
            Some(RowAction::Choose(row)) => {
                self.dialog = Some(correction::Dialog::new(
                    row,
                    &self.entries[row],
                    tracks.len(),
                ));
            }
            None => {}
        }
        let dialog = self.dialog.as_mut()?;
        let row = dialog.row;
        let decision = dialog.show(ui.ctx(), &list.songs[row], &self.entries[row], tracks)?;
        self.dialog = None;
        match decision {
            correction::Decision::Cancel => None,
            correction::Decision::Bind(choice) => self.bind(list, row, choice),
        }
    }
}

fn export_button(ui: &mut Ui, area: Rect, partial: bool) -> bool {
    let scope = if partial {
        "这是部分歌单，仅导出已载入的歌曲信息。"
    } else {
        "仅导出歌单中的歌曲信息。"
    };
    let button = hover_text(hit(ui, area, "qq-playlist-export"), || {
        format!(
            "{scope}JSON 文件不含音频、账号或本地文件路径。\n换设备后，手动绑定的录音需要重新选择。"
        )
    });
    let hover = button.hovered() || button.has_focus();
    ui.painter()
        .rect_filled(area, 17., pale(if hover { 43 } else { 23 }));
    draw(ui, area.left() + 22., area.center().y, 17., S::Download, FG);
    txt(
        ui,
        area.center() + vec2(11., 0.),
        Align2::CENTER_CENTER,
        if area.width() < 100. {
            "导出"
        } else {
            "导出歌单"
        },
        TYPE_UI,
        WEIGHT_MEDIUM,
        FG,
        area.width() - 36.,
    );
    button.clicked()
}

#[derive(Clone, Copy)]
struct ServerRow<'a> {
    binding: &'a ServerBinding,
    online: bool,
}

impl ServerRow<'_> {
    fn reason(self) -> String {
        let b = self.binding;
        let mut text = if self.online {
            String::new()
        } else {
            "本次连接还未核实这首录音。请连接原服务器后找回，不会自动改用同名文件。\n".into()
        };
        text.push_str(&format!("已手选个人服务器版本《{}》", b.title));
        for tag in [&b.artist, &b.album] {
            if !tag.trim().is_empty() {
                text.push_str(" · ");
                text.push_str(tag);
            }
        }
        if b.duration_ms != 0 {
            text.push_str(" · ");
            text.push_str(&clock_text(b.duration_ms as f32 / 1000.));
        }
        text
    }

    // A server recording has no local index. Keep its play and lyric targets
    // separate so an exact local namesake cannot receive a server row's actions.
    fn show(
        self,
        ui: &mut Ui,
        r: Rect,
        source: song_menu::Item<'_>,
        row: usize,
        songs: &[QqSong],
    ) -> Option<RowAction> {
        let item = source.fields();
        let y = r.center().y;
        let narrow = r.width() < 700.;
        let compact = r.width() < 480.;
        let link_width = if narrow { 44. } else { 110. };
        let link = rect(r.right() - link_width, y - 18., link_width - 6., 36.);
        let play = rect(link.left() - 106., y - 18., 102., 36.);
        let lyric_width = if narrow { 36. } else { 64. };
        let lyric = rect(play.left() - lyric_width - 6., y - 18., lyric_width, 36.);
        let title = Rect::from_min_max(r.min, pos2(lyric.left(), r.bottom()));
        let content = if self.online {
            hit(ui, title, ("qq-server-title", row))
        } else {
            ui.interact(
                title,
                ui.make_persistent_id(("qq-server-title", row)),
                Sense::hover(),
            )
        };
        let content = hover_text(content, || {
            format!("{} · {}\n{}", item.title, item.artist, self.reason())
        });
        let button = hit(ui, play, ("qq-server-play", row)).on_hover_text(if self.online {
            "从这首歌开始播放匹配的本地和服务器版本"
        } else {
            "复核歌单里尚未重连的服务器版本"
        });
        if content.hovered() || content.has_focus() || button.hovered() || button.has_focus() {
            ui.painter().rect_filled(r, 12., pale(12));
        }
        if !compact {
            txt(
                ui,
                pos2(r.left() + 22., y),
                Align2::CENTER_CENTER,
                format!("{:02}", row + 1),
                TYPE_META,
                WEIGHT_REGULAR,
                QUIET,
                36.,
            );
        }
        let x = r.left() + if compact { 10. } else { 52. };
        let album = r.width() >= 772. && !self.binding.album.is_empty();
        let end = if album {
            r.left() + r.width() * 0.46
        } else {
            title.right()
        };
        label(
            ui,
            x,
            y - 11.,
            item.title,
            TYPE_ROW,
            WEIGHT_MEDIUM,
            FG,
            end - x - 12.,
        );
        let b = self.binding;
        let subtitle = if b.artist.is_empty() {
            format!("手选 · {}", b.title)
        } else {
            format!("手选 · {} · {}", b.artist, b.title)
        };
        label(
            ui,
            x,
            y + 12.,
            subtitle,
            TYPE_META,
            WEIGHT_REGULAR,
            DIM,
            end - x - 12.,
        );
        if album {
            label(
                ui,
                end + 4.,
                y,
                &b.album,
                TYPE_UI,
                WEIGHT_REGULAR,
                DIM,
                title.right() - end - 18.,
            );
        }
        draw(
            ui,
            play.left() + 13.,
            y,
            16.,
            if self.online { S::PlayFill } else { S::Refresh },
            ACC,
        );
        label(
            ui,
            play.left() + 26.,
            y,
            if self.online {
                "服务器播放"
            } else {
                "找回版本"
            },
            TYPE_UI,
            WEIGHT_MEDIUM,
            ACC,
            74.,
        );
        if self.online && (content.clicked() || button.clicked()) {
            return Some(RowAction::Play(row));
        }
        if !self.online && button.clicked() {
            return Some(RowAction::RestoreServers);
        }
        let lyrics =
            hit(ui, lyric, ("qq-server-lyrics", row)).on_hover_text("按原歌单中的歌曲信息查找歌词");
        let tint = if lyrics.hovered() || lyrics.has_focus() {
            ACC
        } else {
            DIM
        };
        if narrow {
            draw(ui, lyric.center().x, y, 18., S::QuotationMarks, tint);
        } else {
            txt(
                ui,
                lyric.center(),
                Align2::CENTER_CENTER,
                "找歌词",
                TYPE_UI,
                WEIGHT_REGULAR,
                tint,
                lyric.width(),
            );
        }
        if lyrics.clicked() {
            return Some(RowAction::Forward(Action::Lyrics(
                source.lyrics_hit(),
                None,
            )));
        }
        let search = item.mid.is_empty();
        let qq = hit(ui, link, ("qq-server-online", row)).on_hover_text(if search {
            "在 QQ 音乐搜索"
        } else {
            "从这首歌开始播放 QQ 音乐"
        });
        let tint = if qq.hovered() || qq.has_focus() {
            ACC
        } else {
            DIM
        };
        if !narrow {
            label(
                ui,
                link.left() + 6.,
                y,
                if search { "搜索歌曲" } else { "播放" },
                TYPE_UI,
                WEIGHT_REGULAR,
                tint,
                64.,
            );
        }
        draw(
            ui,
            link.right() - 18.,
            y,
            18.,
            if search { S::Search } else { S::PlayFill },
            tint,
        );
        qq.clicked()
            .then(|| RowAction::Forward(online_song(item, row, || songs.to_vec())))
    }
}

fn binding_menu(
    ui: &mut Ui,
    bounds: Rect,
    area: Rect,
    entry: &Entry,
    tracks: &[Track],
    row: usize,
    server: Option<ServerRow<'_>>,
) -> Option<RowAction> {
    let waiting = server.is_some_and(|s| !s.online);
    let status = if waiting { "待重连" } else { entry.status() };
    let reason = || server.map_or_else(|| entry.reason(tracks), ServerRow::reason);
    let button = hover_text(hit(ui, area, ("qq-version", row)), || {
        format!("{status} · {}\n点击更正版本", reason())
    });
    let popup = Popup::menu(&button);
    if ui.rect_contains_pointer(bounds) && ui.input(|i| i.pointer.secondary_clicked()) {
        Popup::open_id(ui.ctx(), popup.get_id());
    }
    let focus = button.hovered() || button.has_focus() || popup.is_open();
    let tint = match entry.binding {
        QqBindingStatus::Missing => HEART,
        QqBindingStatus::Manual(_) | QqBindingStatus::Server => ACC,
        QqBindingStatus::Auto
            if matches!(
                entry.automatic.kind,
                MatchKind::Likely | MatchKind::Ambiguous
            ) =>
        {
            ACC
        }
        _ if focus => FG,
        _ => DIM,
    };
    if focus {
        ui.painter().rect_filled(area, 18., pale(20));
    }
    if button.has_focus() {
        focus_ring(ui, area, 18.);
    }
    let y = area.center().y;
    if area.width() > 50. {
        label(
            ui,
            area.left() + 10.,
            y,
            status,
            TYPE_UI,
            WEIGHT_MEDIUM,
            tint,
            64.,
        );
        draw(ui, area.right() - 18., y, 13., S::ExpandList, tint);
    } else {
        draw(ui, area.center().x, y, 19., S::More, tint);
    }
    let mut result = None;
    popup.show(|ui| {
        let w = 242.;
        ui.set_width(w);
        ui.spacing_mut().item_spacing.y = 2.;
        ui.label(
            RichText::new(format!("第 {} 首 · {status}", row + 1))
                .font(font(TYPE_ROW, WEIGHT_MEDIUM))
                .color(FG),
        );
        let reason = reason();
        let short = if reason.chars().count() > 96 {
            format!("{}…", reason.chars().take(94).collect::<String>())
        } else {
            reason
        };
        ui.add(
            Label::new(
                RichText::new(short)
                    .font(font(TYPE_META, WEIGHT_REGULAR))
                    .color(DIM),
            )
            .wrap(),
        );
        ui.add_space(4.);
        ui.separator();
        ui.add_space(2.);
        let manual = matches!(
            entry.binding,
            QqBindingStatus::Manual(_) | QqBindingStatus::Missing | QqBindingStatus::Server
        );
        if waiting && menu_item(ui, w, Some(S::Refresh), "找回服务器版本", false, false).clicked()
        {
            result = Some(RowAction::RestoreServers);
            ui.close();
        }
        if menu_item(
            ui,
            w,
            Some(S::Cloud),
            if server.is_some() {
                "更换个人服务器版本…"
            } else {
                "绑定个人服务器版本…"
            },
            false,
            false,
        )
        .clicked()
        {
            result = Some(RowAction::ChooseServer(row));
            ui.close();
        }
        let choose = if server.is_some() {
            "改用本地版本…"
        } else if manual || entry.track().is_some() {
            "更换本地版本…"
        } else {
            "手动绑定本地版本…"
        };
        if menu_item(ui, w, Some(S::Music), choose, false, false).clicked() {
            result = Some(RowAction::Choose(row));
            ui.close();
        }
        if entry.binding != QqBindingStatus::Auto
            && menu_item(
                ui,
                w,
                Some(S::Refresh),
                if manual {
                    "解除绑定并恢复自动匹配"
                } else {
                    "恢复自动匹配"
                },
                false,
                false,
            )
            .clicked()
        {
            result = Some(RowAction::Bind(row, QqBinding::Auto));
            ui.close();
        }
        if entry.binding != QqBindingStatus::Disabled
            && menu_item(
                ui,
                w,
                Some(S::Close),
                if manual {
                    "解除绑定且不再自动匹配"
                } else {
                    "不再自动匹配这首歌"
                },
                false,
                true,
            )
            .clicked()
        {
            result = Some(RowAction::Bind(row, QqBinding::Disabled));
            ui.close();
        }
    });
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    fn song() -> QqSong {
        QqSong {
            title: "原曲".into(),
            artist: "甲".into(),
            album: "录音室".into(),
            duration: 181.,
            ..Default::default()
        }
    }

    fn track(file: &tempfile::NamedTempFile) -> Track {
        let s = song();
        Track {
            title: s.title,
            artist: s.artist,
            album: s.album,
            duration: s.duration,
            path: file.path().to_owned(),
            ..Default::default()
        }
    }

    fn server(key: &str) -> QqBinding {
        QqBinding::Server(edition(key))
    }

    fn edition(key: &str) -> ServerBinding {
        ServerBinding {
            key: key.repeat(64),
            title: "原曲（现场）".into(),
            artist: "甲".into(),
            album: "巡演".into(),
            duration_ms: 185_000,
        }
    }

    fn available(key: &str) -> Arc<HashSet<ServerBinding>> {
        Arc::new(HashSet::from([edition(key)]))
    }

    fn apply(list: &mut QqList, action: Option<Action>) {
        let Some(Action::Bind {
            list: 0,
            row,
            choice,
        }) = action
        else {
            panic!("expected a row edit")
        };
        assert!(list.set_binding(row, choice));
    }

    #[test]
    fn deleted_automatic_recordings_and_duplicates_stay_out_of_the_queue() {
        let local = tempfile::NamedTempFile::new().unwrap();
        let tracks = [track(&local)];
        let list = QqList::new("失效".into(), vec![song(); 4]);
        let mut view = Collection::default();
        view.refresh(&list, &tracks);
        assert_eq!(view.ready, [0, 0, 0, 0]);
        local.close().unwrap();
        view.invalidate();
        view.refresh(&list, &tracks);
        assert!(view.ready.is_empty() && view.playable.is_empty());
        assert!(view.queue(None).is_none());
        assert_eq!(view.pending, [0, 1, 2, 3]);
        assert!(
            view.entries
                .iter()
                .all(|e| e.binding == QqBindingStatus::Missing)
        );
    }

    #[test]
    fn duplicate_rows_keep_independent_bindings_and_missing_files_never_fall_back() {
        let first = tempfile::NamedTempFile::new().unwrap();
        let second = tempfile::NamedTempFile::new().unwrap();
        let original = track(&first);
        let alternate = Track {
            title: "另一个版本".into(),
            ..track(&second)
        };
        let choice = QqBinding::Manual(alternate.path.clone());
        let mut tracks = [original, alternate];
        let mut list = QqList::new(
            String::new(),
            vec![song(), QqSong::default(), song(), song()],
        );
        assert!(list.set_binding(2, choice.clone()));
        assert!(list.set_binding(3, QqBinding::Disabled));
        let mut view = Collection::default();
        view.refresh(&list, &tracks);
        assert_eq!(view.ready, [0, 1]);
        assert_eq!(view.pending, [1]);
        tracks.swap(0, 1);
        view.invalidate();
        view.refresh(&list, &tracks);
        assert_eq!(view.ready, [1, 0]);
        let action = view.bind(&list, 2, QqBinding::Disabled);
        apply(&mut list, action);
        view.invalidate();
        view.refresh(&list, &tracks);
        assert_eq!(view.ready, [1]);
        let action = view.undo(&list);
        apply(&mut list, action);
        assert_eq!(list.binding(2), choice);
        view.refresh(&list, &tracks[1..]);
        assert_eq!(view.entries[2].binding, QqBindingStatus::Missing);
        assert_eq!(view.ready, [0]);
        assert_eq!(view.pending, [1, 2]);
        let action = view.bind(&list, 2, QqBinding::Auto);
        apply(&mut list, action);
        view.refresh(&list, &tracks[1..]);
        assert_eq!(view.ready, [0, 0]);
        assert_eq!(view.pending, [1]);
        assert!(
            matches!(view.queue(Some(2)), Some(Action::Queue { slot: 1, tracks }) if tracks == [0, 0])
        );
        list.songs[2].title = "新歌".into();
        assert!(view.undo(&list).is_none());
    }

    #[test]
    fn mixed_queue_uses_source_positions_and_never_substitutes_a_local_namesake() {
        let file = tempfile::NamedTempFile::new().unwrap();
        let tracks = [track(&file)];
        let mut list = QqList::new("混合".into(), vec![song(); 6]);
        list.songs.push(QqSong::default());
        for row in [1, 3] {
            assert!(list.set_binding(row, server("a")));
        }
        assert!(list.set_binding(4, server("b")));
        assert!(list.set_binding(5, QqBinding::Disabled));
        let mut view = Collection::default();
        view.select(2);
        view.refresh(&list, &tracks);
        assert_eq!(view.ready, [0, 0]);
        assert_eq!(view.pending, [1, 3, 4, 6]);
        assert_eq!(view.waiting_servers, 3);
        assert!(view.queue(Some(3)).is_none());
        let versions = available("a");
        view.server_ready(&versions);
        view.refresh(&list, &tracks);
        view.server_ready(&versions);
        assert!(view.stamp.is_some());
        assert_eq!(view.pending, [4, 6]);
        assert_eq!(view.waiting_servers, 1);
        view.pending_only = true;
        for row in [None, Some(2), Some(3)] {
            let Some(Action::MixedQueue {
                list: 2,
                row: selected,
                playable,
            }) = view.queue(row)
            else {
                panic!("expected mixed playback")
            };
            assert_eq!(selected, row);
            assert_eq!(playable, [(0, Some(0)), (1, None), (2, Some(0)), (3, None)]);
        }
        view.server_ready(&available("b"));
        view.refresh(&list, &tracks);
        assert_eq!(view.playable, [(0, Some(0)), (2, Some(0)), (4, None)]);
        assert_eq!(view.pending, [1, 3, 6]);
        view.server_ready(&Arc::default());
        view.refresh(&list, &tracks);
        assert_eq!(view.playable, [(0, Some(0)), (2, Some(0))]);
        assert!(matches!(
            view.queue(None),
            Some(Action::MixedQueue { row: None, .. })
        ));
        assert_eq!(list.binding(3), server("a"));
    }

    #[test]
    fn reused_id_only_queues_rows_matching_the_verified_recording() {
        let file = tempfile::NamedTempFile::new().unwrap();
        let tracks = [track(&file)];
        let mut list = QqList::new("混合版本".into(), vec![song(); 7]);
        let current = edition("a");
        let mut old = current.clone();
        old.album = "旧版".into();
        for (row, item) in [
            current.clone(),
            old.clone(),
            ServerBinding {
                title: "同名新录".into(),
                ..current.clone()
            },
            ServerBinding {
                artist: "乙".into(),
                ..current.clone()
            },
            ServerBinding {
                duration_ms: current.duration_ms + 1,
                ..current.clone()
            },
            current.clone(),
        ]
        .into_iter()
        .enumerate()
        {
            assert!(list.set_binding(row + 1, QqBinding::Server(item)));
        }
        let mut view = Collection::default();
        let versions = Arc::new(HashSet::from([current]));
        view.server_ready(&versions);
        view.refresh(&list, &tracks);
        assert_eq!(view.pending, [2, 3, 4, 5]);
        assert_eq!(view.waiting_servers, 4);
        assert!(view.queue(Some(2)).is_none());
        assert!(
            matches!(view.queue(None), Some(Action::MixedQueue { playable, .. })
            if playable == [(0, Some(0)), (1, None), (6, None)])
        );
        view.server_ready(&Arc::clone(&versions));
        assert!(view.stamp.is_some());
        view.server_ready(&Arc::new(HashSet::from([old])));
        assert!(view.stamp.is_none());
        view.refresh(&list, &tracks);
        assert_eq!(view.playable, [(0, Some(0)), (2, None)]);
        assert_eq!(view.pending, [1, 3, 4, 5, 6]);
    }

    #[test]
    fn external_server_binding_and_undo_keep_the_previous_recording() {
        let mut view = Collection::default();
        let mut list = QqList::new("服务器".into(), vec![song(), song()]);
        assert!(list.set_binding(0, server("a")));
        assert!(list.set_binding(1, server("a")));
        view.remember_binding(&list, 1, server("b"));
        assert!(list.set_binding(1, server("b")));
        view.invalidate();
        view.server_ready(&available("a"));
        view.refresh(&list, &[]);
        assert_eq!(view.playable, [(0, None)]);
        let undo = view.undo(&list);
        apply(&mut list, undo);
        assert_eq!(list.binding(1), server("a"));
        view.refresh(&list, &[]);
        assert!(view.ready.is_empty());
        assert!(matches!(view.queue(Some(1)), Some(Action::MixedQueue {
            row: Some(1), playable, ..
        }) if playable == [(0, None), (1, None)]));
        view.server_ready(&Arc::default());
        view.refresh(&list, &[]);
        assert!(view.queue(None).is_none());
    }

    #[test]
    fn server_rows_skip_thumbnail_requests_and_keep_the_original_lyrics_target() {
        let mut list = QqList::new("混合歌单".into(), vec![song(); 2]);
        list.songs[0].album_mid = "A0000000000001".into();
        list.songs[1].album_mid = "A0000000000002".into();
        assert!(list.set_binding(0, server("a")));
        let mut view = Collection::default();
        let mut albums = crate::qq_feed::Albums::default();
        for row in 0..2 {
            let action = crate::qqview::tests::click_label("找歌词", row, |ui, area| {
                view.show(ui, area, &[], std::slice::from_ref(&list), &mut albums)
            });
            assert!(matches!(action, Action::Lyrics(hit, None)
                if hit.album_mid == list.songs[row].album_mid && hit.title == list.songs[row].title));
            assert_eq!(
                albums.queued_albums(),
                [crate::qq_cover::AlbumMid::parse(&list.songs[1].album_mid).unwrap()]
            );
        }
    }

    #[test]
    fn qq_play_uses_source_metadata_and_original_slot_even_in_filtered_server_rows() {
        let source = QqSong {
            mid: "A1".into(),
            ..song()
        };
        let mut list = QqList::new("歌单".into(), vec![source.clone(), song(), source]);
        assert!(list.set_binding(0, QqBinding::Disabled));
        assert!(list.set_binding(2, server("a")));
        let lists = [list];
        let mut view = Collection::default();
        view.server_ready(&available("a"));
        let mut albums = crate::qq_feed::Albums::default();
        for (occurrence, slot) in [(0, 0), (1, 2)] {
            let action = crate::qqview::tests::click_label("播放", occurrence, |ui, r| {
                view.show(ui, r, &[], &lists, &mut albums)
            });
            assert!(matches!(action, Action::OnlineSong { songs, slot: i }
                if i == slot && songs == lists[0].songs));
        }
        view.server_ready(&Arc::default());
        view.pending_only = true;
        let action = crate::qqview::tests::click_label("播放", 0, |ui, r| {
            view.show(ui, r, &[], &lists, &mut albums)
        });
        assert_eq!(view.pending, [1, 2]);
        assert!(matches!(action, Action::OnlineSong { songs, slot: 2 } if songs == lists[0].songs));
    }

    #[test]
    fn compact_mixed_playlist_keeps_server_actions_and_local_save_separate() {
        let ctx = Context::default();
        crate::design::setup(&ctx);
        let file = tempfile::NamedTempFile::new().unwrap();
        let tracks = [track(&file)];
        let mut view = Collection::default();
        view.select(1);
        let mut list = QqList::new("混合歌单".into(), vec![song(); 3]);
        list.partial = true;
        list.source_id = Some(73);
        assert!(list.set_binding(0, server("a")));
        view.remember_binding(&list, 2, server("b"));
        assert!(list.set_binding(2, server("b")));
        view.server_ready(&available("a"));
        let lists = [QqList::default(), list];
        let mut albums = crate::qq_feed::Albums::default();
        let mut render = |events| {
            let mut action = None;
            let out = ctx.run(
                RawInput {
                    screen_rect: Some(rect(0., 0., 884., 600.)),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    CentralPanel::default().frame(Frame::NONE).show(ctx, |ui| {
                        if let Some(a) = view.show(
                            ui,
                            rect(196., 174., 658., 310.),
                            &tracks,
                            &lists,
                            &mut albums,
                        ) {
                            action = Some(a);
                        }
                    });
                },
            );
            let mut labels = HashMap::new();
            for shape in out.shapes {
                let Shape::Text(t) = shape.shape else {
                    continue;
                };
                let text = t.galley.text();
                assert!(!text.contains(&"a".repeat(64)) && !text.contains(&"b".repeat(64)));
                if !t.galley.elided
                    && shape
                        .clip_rect
                        .expand(2.)
                        .contains_rect(t.visual_bounding_rect())
                {
                    labels.insert(text.to_owned(), t.visual_bounding_rect().center());
                }
            }
            (action, labels)
        };
        let mut click = |label: &str| {
            let (idle, labels) = render(vec![]);
            assert!(idle.is_none());
            let pos = *labels
                .get(label)
                .unwrap_or_else(|| panic!("missing {label}: {labels:?}"));
            let button = |pressed| Event::PointerButton {
                pos,
                button: PointerButton::Primary,
                pressed,
                modifiers: Modifiers::NONE,
            };
            render(vec![Event::PointerMoved(pos), button(true), button(false)]).0
        };
        for (label, expected) in [
            ("播放匹配", None),
            ("服务器播放", Some(0)),
            ("本地播放", Some(1)),
        ] {
            assert!(
                matches!(click(label), Some(Action::MixedQueue {list: 1, row, playable})
                if row == expected && playable == [(0, None), (1, Some(0))])
            );
        }
        assert!(
            matches!(click("仅存本地版"), Some(Action::Local(saved)) if saved.paths == [file.path()])
        );
        assert!(matches!(
            click("找回服务器版本"),
            Some(Action::RestoreServers(1))
        ));
        assert!(click("待重连").is_none());
        assert!(matches!(
            click("更换个人服务器版本…"),
            Some(Action::ChooseServer { list: 1, row: 2 })
        ));
        assert!(click(MatchKind::Exact.label()).is_none());
        assert!(matches!(
            click("绑定个人服务器版本…"),
            Some(Action::ChooseServer { list: 1, row: 1 })
        ));
    }

    #[test]
    fn export_targets_the_selected_nonempty_list_even_with_no_playable_tracks() {
        let ctx = Context::default();
        crate::design::setup(&ctx);
        let file = tempfile::NamedTempFile::new().unwrap();
        let library = [track(&file)];
        for (width, selected, partial, playable) in [
            (658., 1, true, false),
            (658., 1, false, true),
            (944., 1, true, true),
            (944., 1, false, false),
            (658., 0, false, false),
        ] {
            let tracks = if playable { &library[..] } else { &[] };
            let mut lists = [
                QqList::new("空歌单".into(), vec![]),
                QqList::new("很长的歌单名称".repeat(12), vec![song(), song()]),
            ];
            lists[1].partial = partial;
            let mut view = Collection::default();
            view.select(selected);
            let mut albums = crate::qq_feed::Albums::default();
            let mut render = |events| {
                let mut action = None;
                let out = ctx.run(
                    RawInput {
                        screen_rect: Some(rect(0., 0., width + 226., 600.)),
                        events,
                        ..Default::default()
                    },
                    |ctx| {
                        CentralPanel::default().frame(Frame::NONE).show(ctx, |ui| {
                            if let Some(a) = view.show(
                                ui,
                                rect(196., 174., width, 310.),
                                tracks,
                                &lists,
                                &mut albums,
                            ) {
                                action = Some(a);
                            }
                        });
                    },
                );
                (action, out)
            };
            let (action, out) = render(vec![]);
            assert!(action.is_none());
            let mut export = None;
            let mut title = None;
            let mut play = None;
            for shape in out.shapes {
                let Shape::Text(t) = shape.shape else {
                    continue;
                };
                let bounds = t.visual_bounding_rect();
                match t.galley.text() {
                    "导出" | "导出歌单" => {
                        assert!(!t.galley.elided);
                        export = Some(bounds);
                    }
                    "播放匹配" => play = Some(bounds),
                    text if text.starts_with("很长的歌单名称") => title = Some(bounds),
                    _ => {}
                }
            }
            if selected == 0 {
                assert!(export.is_none());
                continue;
            }
            let export = export.expect("missing export button");
            assert!(title.unwrap().right() < export.left());
            assert_eq!(play.is_some(), playable);
            assert!(play.is_none_or(|bounds| export.right() < bounds.left()));
            let pos = export.center();
            let button = |pressed| Event::PointerButton {
                pos,
                button: PointerButton::Primary,
                pressed,
                modifiers: Modifiers::NONE,
            };
            let (action, _) = render(vec![Event::PointerMoved(pos), button(true), button(false)]);
            assert!(matches!(action, Some(Action::Export(1))));
        }
    }

    #[test]
    fn version_check_is_explicit_and_only_available_for_valid_playlist_ids() {
        let ctx = Context::default();
        crate::design::setup(&ctx);
        let file = tempfile::NamedTempFile::new().unwrap();
        let tracks = [track(&file)];
        for (width, source_id, partial) in [
            (658., Some(42), true),
            (944., Some(77), false),
            (658., None, false),
            (658., Some(0), false),
            (944., Some(-1), true),
        ] {
            let mut list = QqList::new("合成歌单".into(), vec![song(), song(), QqSong::default()]);
            list.source_id = source_id;
            list.partial = partial;
            let mut view = Collection::default();
            let edit = view.bind(&list, 0, QqBinding::Disabled);
            apply(&mut list, edit);
            let mut albums = crate::qq_feed::Albums::default();
            let mut render = |events| {
                let mut action = None;
                let out = ctx.run(
                    RawInput {
                        screen_rect: Some(rect(0., 0., width + 226., 600.)),
                        events,
                        ..Default::default()
                    },
                    |ctx| {
                        CentralPanel::default().frame(Frame::NONE).show(ctx, |ui| {
                            action = view.show(
                                ui,
                                rect(196., 174., width, 310.),
                                &tracks,
                                std::slice::from_ref(&list),
                                &mut albums,
                            );
                        });
                    },
                );
                (action, out)
            };
            let (action, out) = render(vec![]);
            assert!(action.is_none());
            let mut labels = Vec::new();
            let mut refresh = None;
            for shape in out.shapes {
                let Shape::Text(t) = shape.shape else {
                    continue;
                };
                let text = t.galley.text();
                if text == "查新版" {
                    refresh = Some(t.visual_bounding_rect().center());
                }
                if text.contains("部分歌单")
                    || text.contains("待处理")
                    || text == "撤销更正"
                    || text == "查新版"
                {
                    assert!(!t.galley.elided, "{width}: {text}");
                }
                labels.push(text.to_owned());
            }
            assert_eq!(labels.iter().any(|s| s.contains("部分歌单")), partial);
            for text in ["仅看待处理", "撤销更正", "可播放 1", "待处理 1", "已停用 1"]
            {
                assert!(labels.iter().any(|s| s.contains(text)), "{labels:?}");
            }
            let Some(id) = source_id.filter(|&id| id > 0) else {
                assert!(refresh.is_none());
                continue;
            };
            let pos = refresh.expect("missing refresh button");
            let button = |pressed| Event::PointerButton {
                pos,
                button: PointerButton::Primary,
                pressed,
                modifiers: Modifiers::NONE,
            };
            let (action, _) = render(vec![Event::PointerMoved(pos), button(true), button(false)]);
            assert!(matches!(action, Some(Action::Refresh(source)) if source == id));
        }
    }

    #[test]
    fn compact_menu_opens_local_picker_and_requires_explicit_confirmation() {
        let file = tempfile::NamedTempFile::new().unwrap();
        let tracks = [track(&file)];
        let lists = [QqList::new("合成歌单".into(), vec![song()])];
        let ctx = Context::default();
        crate::design::setup(&ctx);
        let mut view = Collection::default();
        let mut albums = crate::qq_feed::Albums::default();
        let mut render = |events| {
            let mut action = None;
            let out = ctx.run(
                RawInput {
                    screen_rect: Some(rect(0., 0., 884., 600.)),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    CentralPanel::default().frame(Frame::NONE).show(ctx, |ui| {
                        if let Some(a) = view.show(
                            ui,
                            rect(196., 174., 658., 310.),
                            &tracks,
                            &lists,
                            &mut albums,
                        ) {
                            action = Some(a);
                        }
                    });
                },
            );
            let labels: Vec<_> = out
                .shapes
                .into_iter()
                .filter_map(|shape| {
                    let Shape::Text(t) = shape.shape else {
                        return None;
                    };
                    Some((
                        t.galley.text().to_owned(),
                        t.visual_bounding_rect().center(),
                    ))
                })
                .collect();
            (action, labels)
        };
        let click = |labels: &[(String, Pos2)], text: &str| {
            let pos = labels
                .iter()
                .rev()
                .find(|(s, _)| s == text)
                .unwrap_or_else(|| panic!("missing {text} in {labels:?}"))
                .1;
            let button = |pressed| Event::PointerButton {
                pos,
                button: PointerButton::Primary,
                pressed,
                modifiers: Modifiers::NONE,
            };
            vec![Event::PointerMoved(pos), button(true), button(false)]
        };
        let (_, labels) = render(vec![]);
        assert!(render(click(&labels, MatchKind::Exact.label())).0.is_none());
        let (_, labels) = render(vec![]);
        assert!(render(click(&labels, "更换本地版本…")).0.is_none());
        let (_, labels) = render(vec![]);
        assert!(labels.iter().any(|(s, _)| s == "更正版本"));
        assert!(labels.iter().any(|(s, _)| s == "3:01"));
        assert!(render(click(&labels, "当前版本")).0.is_none());
        let (_, labels) = render(vec![]);
        let (action, _) = render(click(&labels, "绑定此版本"));
        assert!(
            matches!(action, Some(Action::Bind { list: 0, row: 0, choice: QqBinding::Manual(path) }) if path == file.path())
        );
    }
}
