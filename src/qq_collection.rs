//! Keep QQ metadata and the local playback queue separate so unresolved rows survive.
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
    Choose(usize),
    Bind(usize, QqBinding),
}

#[derive(Default)]
pub(super) struct Collection {
    index: usize,
    entries: Vec<Entry>,
    ready: Vec<usize>,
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
        self.pending.clear();
        self.dialog = None;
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
        self.entries = crate::qq::match_rows(&list.songs, tracks)
            .into_iter()
            .zip(list.binding_statuses(tracks))
            .map(|(automatic, binding)| Entry { automatic, binding })
            .collect();
        self.ready.clear();
        self.pending.clear();
        for (row, entry) in self.entries.iter().enumerate() {
            if let Some(track) = entry.track() {
                self.ready.push(track);
            } else if entry.binding != QqBindingStatus::Disabled {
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

    fn bind(&mut self, list: &QqList, row: usize, choice: QqBinding) -> Option<Action> {
        let source = list.songs.get(row)?;
        let previous = list.binding(row);
        // Re-check a formerly missing file even if the user chose the same path.
        self.stamp = None;
        if previous == choice {
            return None;
        }
        self.undo = Some(Undo {
            row,
            source: source.clone(),
            previous,
            applied: choice.clone(),
        });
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
    ) -> Option<Action> {
        if lists.is_empty() {
            let c = r.center();
            txt(
                ui,
                c - vec2(0., 41.),
                Align2::CENTER_CENTER,
                "还没有导入的歌单",
                21.,
                2,
                FG,
                r.width(),
            );
            txt(
                ui,
                c - vec2(0., 3.),
                Align2::CENTER_CENTER,
                "支持 JSON、CSV、TSV 和 TXT，没找到本地音频的歌曲也会保留。",
                14.,
                0,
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
        // ComboBox::width is a minimum. Bound its layout as well so a long title
        // cannot cover export, even beside the full set of playback controls.
        let export_width = if r.width() < 730. { 82. } else { 108. };
        let selector_width = (r.width() - 332. - export_width).clamp(120., 340.);
        let mut selected = self.index;
        ui.scope_builder(
            UiBuilder::new().max_rect(rect(x, y, selector_width, 38.)),
            |ui| {
                ui.spacing_mut().interact_size.y = 34.;
                ComboBox::from_id_salt("qq-lists")
                    .width(selector_width)
                    .truncate()
                    .selected_text(
                        RichText::new(&lists[self.index].name)
                            .font(font(17., 1))
                            .color(FG),
                    )
                    .show_ui(ui, |ui| {
                        for (i, item) in lists.iter().enumerate() {
                            ui.selectable_value(
                                &mut selected,
                                i,
                                format!(
                                    "{}   ·   {}{} 首",
                                    item.name,
                                    if item.partial { "部分歌单 " } else { "" },
                                    item.songs.len()
                                ),
                            );
                        }
                    });
            },
        );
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
        let n = self.ready.len();
        if self.confirm {
            label(ui, end - 300., y + 17., "移除此歌单？", 14., 1, FG, 115.);
            if pill(ui, rect(end - 176., y, 78., 34.), None, "取消", false) {
                self.confirm = false;
            }
            if pill(ui, rect(end - 90., y, 90., 34.), None, "确认移除", true) {
                let i = self.index;
                self.select(i.saturating_sub(1));
                return Some(Action::Remove(i));
            }
        } else {
            if !self.ready.is_empty() {
                if pill(
                    ui,
                    rect(end - 310., y, 112., 34.),
                    Some(S::PlayFill),
                    "播放匹配",
                    true,
                ) {
                    return Some(Action::Queue {
                        slot: 0,
                        tracks: self.ready.clone(),
                    });
                }
                if pill(
                    ui,
                    rect(end - 189., y, 110., 34.),
                    None,
                    "存本地歌单",
                    false,
                ) {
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
            .layout_no_wrap(summary.clone(), font(14., 0), DIM)
            .size()
            .x;
        if width <= available {
            label(ui, x, y + 60., summary, 14., 0, DIM, available);
        } else {
            // Keep all actions on the same line, even with a pending filter and an undo.
            label(
                ui,
                x,
                y + 49.,
                total,
                13.,
                1,
                if list.partial { ACC } else { FG },
                available,
            );
            let mut compact = format!("可播放 {n} · 待处理 {pending}");
            if disabled != 0 {
                compact.push_str(&format!(" · 已停用 {disabled}"));
            }
            label(ui, x, y + 69., compact, 13., 0, DIM, available);
        }
        let table = rect(x, y + 85., r.width(), r.height() - 85.);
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
                16.,
                1,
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
                let action = binding_menu(ui, row, menu, entry, tracks, i);
                let h = Hit {
                    numeric_id: None,
                    mid: s.mid.clone(),
                    title: s.title.clone(),
                    artist: s.artist.clone(),
                    album: s.album.clone(),
                };
                let forward = result_row(ui, body, &h, i, entry.track(), 0).map(|a| {
                    RowAction::Forward(a.in_queue(i, self.entries.iter().map(Entry::track)))
                });
                action.or(forward)
            },
        );
        if clicked.is_some() {
            self.confirm = false;
        }
        match clicked {
            Some(RowAction::Forward(action)) => return Some(action),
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
    let button = hit(ui, area, "qq-playlist-export").on_hover_text(format!(
        "{scope}JSON 文件不含音频、账号或本地文件路径。\n换设备后，手动绑定的录音需要重新选择。"
    ));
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
        14.,
        1,
        FG,
        area.width() - 36.,
    );
    button.clicked()
}

fn binding_menu(
    ui: &mut Ui,
    bounds: Rect,
    area: Rect,
    entry: &Entry,
    tracks: &[Track],
    row: usize,
) -> Option<RowAction> {
    let reason = entry.reason(tracks);
    let button = hit(ui, area, ("qq-version", row))
        .on_hover_text(format!("{} · {reason}\n点击更正版本", entry.status()));
    let popup = Popup::menu(&button);
    if ui.rect_contains_pointer(bounds) && ui.input(|i| i.pointer.secondary_clicked()) {
        Popup::open_id(ui.ctx(), popup.get_id());
    }
    let focus = button.hovered() || button.has_focus() || popup.is_open();
    let tint = match entry.binding {
        QqBindingStatus::Missing => HEART,
        QqBindingStatus::Manual(_) => ACC,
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
    let y = area.center().y;
    if area.width() > 50. {
        label(ui, area.left() + 10., y, entry.status(), 14., 1, tint, 64.);
        draw(ui, area.right() - 18., y, 13., S::ExpandList, tint);
    } else {
        draw(ui, area.center().x, y, 19., S::More, tint);
    }
    let mut result = None;
    popup.show(|ui| {
        ui.set_width(242.);
        ui.label(
            RichText::new(format!("第 {} 首 · {}", row + 1, entry.status()))
                .font(font(15., 1))
                .color(FG),
        );
        ui.add(Label::new(RichText::new(reason).font(font(13., 0)).color(DIM)).wrap());
        ui.separator();
        let manual = matches!(
            entry.binding,
            QqBindingStatus::Manual(_) | QqBindingStatus::Missing
        );
        let choose = if manual || entry.track().is_some() {
            "更换本地版本…"
        } else {
            "手动绑定本地版本…"
        };
        if ui.button(choose).clicked() {
            result = Some(RowAction::Choose(row));
            ui.close();
        }
        if entry.binding != QqBindingStatus::Auto
            && ui
                .button(if manual {
                    "解除绑定并恢复自动匹配"
                } else {
                    "恢复自动匹配"
                })
                .clicked()
        {
            result = Some(RowAction::Bind(row, QqBinding::Auto));
            ui.close();
        }
        if entry.binding != QqBindingStatus::Disabled
            && ui
                .button(if manual {
                    "解除绑定且不再自动匹配"
                } else {
                    "不再自动匹配这首歌"
                })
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
        list.songs[2].title = "新歌".into();
        assert!(view.undo(&list).is_none());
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
                            if let Some(a) =
                                view.show(ui, rect(196., 174., width, 310.), tracks, &lists)
                            {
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
                        if let Some(a) =
                            view.show(ui, rect(196., 174., 658., 310.), &tracks, &lists)
                        {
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
