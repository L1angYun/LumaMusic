//! Keep QQ metadata and the local playback queue separate so unresolved rows survive.
use super::*;
#[derive(Default)]
pub(super) struct Collection {
    index: usize,
    matches: Vec<Option<usize>>,
    ready: Vec<usize>,
    stamp: Option<(usize, usize, usize)>,
    confirm: bool,
    scroll: bool,
}
impl Collection {
    pub fn invalidate(&mut self) {
        self.stamp = None;
        self.matches.clear();
        self.ready.clear();
    }
    pub fn select(&mut self, i: usize) {
        self.index = i;
        self.stamp = None;
        self.confirm = false;
        self.scroll = true;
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
        self.index = self.index.min(lists.len() - 1);
        let x = r.left();
        let y = r.top();
        let mut selected = self.index;
        ui.scope_builder(
            UiBuilder::new().max_rect(rect(x, y, r.width() - 314., 38.)),
            |ui| {
                ui.spacing_mut().interact_size.y = 34.;
                ComboBox::from_id_salt("qq-lists")
                    .width((r.width() - 332.).clamp(168., 340.))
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
                                format!("{}   ·   {} 首", item.name, item.songs.len()),
                            );
                        }
                    });
            },
        );
        if selected != self.index {
            self.select(selected)
        }
        let list = &lists[self.index];
        let stamp = (self.index, list.songs.len(), tracks.len());
        if self.stamp != Some(stamp) {
            self.matches = crate::qq::resolve(&list.songs, tracks);
            self.ready = self.matches.iter().flatten().copied().collect();
            self.stamp = Some(stamp);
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
        label(
            ui,
            x,
            y + 60.,
            format!(
                "共 {} 首    ·    本地匹配 {n} 首    ·    待匹配 {} 首",
                list.songs.len(),
                list.songs.len() - n
            ),
            14.,
            0,
            DIM,
            r.width(),
        );
        let table = rect(x, y + 85., r.width(), r.height() - 85.);
        let reset = std::mem::take(&mut self.scroll);
        rows(
            ui,
            table,
            "qq-imported",
            list.songs.len(),
            reset,
            |ui, row, i| {
                let s = &list.songs[i];
                let h = Hit {
                    numeric_id: None,
                    mid: s.mid.clone(),
                    title: s.title.clone(),
                    artist: s.artist.clone(),
                    album: s.album.clone(),
                };
                result_row(ui, row, &h, i, self.matches[i], 0)
                    .map(|a| a.in_queue(i, self.matches.iter().copied()))
            },
        )
    }
}
