//! Compare an imported row with local recordings. Nothing changes until confirmation.
use super::*;

pub(super) enum Decision {
    Cancel,
    Bind(QqBinding),
}

pub(super) struct Dialog {
    pub row: usize,
    ranked: Vec<usize>,
    browse: bool,
    query: String,
    keys: Vec<String>,
    filtered: Vec<usize>,
    selected: Option<usize>,
    reset: bool,
    unavailable: bool,
}

impl Dialog {
    pub fn new(row: usize, entry: &Entry, tracks: usize) -> Self {
        let mut ranked = Vec::new();
        for i in entry
            .track()
            .into_iter()
            .chain(entry.automatic.candidates.iter().map(|c| c.track))
        {
            if i < tracks && !ranked.contains(&i) {
                ranked.push(i);
            }
        }
        Self {
            row,
            browse: ranked.is_empty(),
            ranked,
            query: String::new(),
            keys: Vec::new(),
            filtered: Vec::new(),
            selected: None,
            reset: true,
            unavailable: false,
        }
    }

    fn reset_selection(&mut self) {
        self.reset = true;
        self.selected = None;
        self.unavailable = false;
    }

    // Build the search index only if the user goes beyond the ranked candidates.
    // Keep filenames local and separate the fields so a query cannot straddle two tags.
    fn filter(&mut self, tracks: &[Track]) {
        self.reset_selection();
        self.filtered.clear();
        let terms: Vec<_> = self.query.split_whitespace().map(normalized).collect();
        if terms.is_empty() {
            return;
        }
        if self.keys.is_empty() {
            self.keys = tracks
                .iter()
                .map(|t| {
                    let file = t.path.file_name().unwrap_or_default().to_string_lossy();
                    normalized(&format!("{}|{}|{}|{file}", t.title, t.artist, t.album))
                })
                .collect();
        }
        self.filtered.extend(
            self.keys
                .iter()
                .enumerate()
                .filter_map(|(i, key)| terms.iter().all(|term| key.contains(term)).then_some(i)),
        );
    }

    pub fn show(
        &mut self,
        ctx: &Context,
        song: &QqSong,
        entry: &Entry,
        tracks: &[Track],
    ) -> Option<Decision> {
        let mut decision = None;
        let response = Modal::new(Id::new("qq-correct-version"))
            .backdrop_color(Color32::from_black_alpha(154))
            .frame(
                Frame::window(&ctx.style())
                    .fill(PANEL)
                    .stroke(Stroke::new(1_f32, pale(24)))
                    .corner_radius(20.)
                    .inner_margin(22.),
            )
            .show(ctx, |ui| {
                let size = (ctx.screen_rect().size() - vec2(88., 88.)).min(vec2(704., 608.));
                let (_, r) = ui.allocate_space(size);
                let x = r.left();
                let y = r.top();
                label(
                    ui,
                    x,
                    y + 14.,
                    "更正版本",
                    TYPE_SECTION,
                    WEIGHT_BOLD,
                    FG,
                    96.,
                );
                label(
                    ui,
                    x + 110.,
                    y + 15.,
                    format!("{}   ·   {}", entry.status(), entry.reason(tracks)),
                    TYPE_META,
                    WEIGHT_REGULAR,
                    DIM,
                    r.width() - 152.,
                );
                if icon(ui, r.right() - 15., y + 14., 18., S::Close, DIM, "关闭") {
                    decision = Some(Decision::Cancel);
                }
                label(
                    ui,
                    x,
                    y + 52.,
                    format!("第 {} 首   ·   {}", self.row + 1, song.title),
                    TYPE_ROW,
                    WEIGHT_MEDIUM,
                    FG,
                    r.width() - 80.,
                );
                txt(
                    ui,
                    pos2(r.right(), y + 52.),
                    Align2::RIGHT_CENTER,
                    duration(song.duration),
                    TYPE_ROW,
                    WEIGHT_MEDIUM,
                    DIM,
                    76.,
                );
                label(
                    ui,
                    x,
                    y + 77.,
                    metadata(&song.artist, &song.album),
                    TYPE_UI,
                    WEIGHT_REGULAR,
                    DIM,
                    r.width(),
                );
                if self.search_field(ui, rect(x, y + 101., r.width(), 40.)) {
                    self.filter(tracks);
                }
                self.results(
                    ui,
                    rect(x, y + 148., r.width(), r.height() - 204.),
                    song,
                    entry,
                    tracks,
                );
                if let Some(action) =
                    self.footer(ui, rect(x, r.bottom() - 38., r.width(), 38.), entry, tracks)
                {
                    decision = Some(action);
                }
            });
        if response.should_close() {
            Some(Decision::Cancel)
        } else {
            decision
        }
    }

    fn search_field(&mut self, ui: &mut Ui, r: Rect) -> bool {
        let y = r.center().y;
        ui.painter().rect_filled(r, 20., BASE);
        draw(ui, r.left() + 21., y, 19., S::Search, DIM);
        let edit = rect(r.left() + 40., r.top(), r.width() - 80., r.height());
        let input = ui.place(
            edit,
            TextEdit::singleline(&mut self.query)
                .id(ui.make_persistent_id(("qq-version-query", self.row)))
                .font(font(TYPE_ROW, WEIGHT_REGULAR))
                .frame(false)
                .char_limit(160)
                .hint_text(RichText::new("在本地曲库搜索歌名、歌手、专辑或文件名").color(QUIET))
                .text_color(FG)
                .margin(Margin::ZERO)
                .vertical_align(Align::Center)
                .min_size(edit.size())
                .desired_width(edit.width()),
        );
        let border = if input.has_focus() { ACC } else { pale(20) };
        ui.painter()
            .rect_stroke(r, 20., Stroke::new(1_f32, border), StrokeKind::Inside);
        if input.has_focus() {
            crate::design::focus_ring(ui, r, 20.);
        }
        if !self.query.is_empty()
            && icon(
                ui,
                r.right() - 20.,
                y,
                17.,
                S::SearchBoxClear,
                DIM,
                "清空本地搜索",
            )
        {
            self.query.clear();
            input.request_focus();
            return true;
        }
        input.changed()
    }

    fn results(&mut self, ui: &mut Ui, r: Rect, song: &QqSong, entry: &Entry, tracks: &[Track]) {
        let searching = !self.query.trim().is_empty();
        let heading = if searching {
            format!("搜索结果  ·  {} 首", self.filtered.len())
        } else if self.browse {
            format!("本地曲库  ·  {} 首", tracks.len())
        } else {
            format!("候选版本  ·  {} 首", self.ranked.len())
        };
        label(
            ui,
            r.left(),
            r.top() + 16.,
            heading,
            TYPE_UI,
            WEIGHT_MEDIUM,
            FG,
            r.width() - 134.,
        );
        if !searching
            && !self.ranked.is_empty()
            && pill(
                ui,
                rect(r.right() - 120., r.top() + 1., 120., 30.),
                None,
                if self.browse {
                    "返回候选版本"
                } else {
                    "浏览全部本地"
                },
                false,
            )
        {
            self.browse = !self.browse;
            self.reset_selection();
        }
        let area = rect(r.left(), r.top() + 40., r.width(), r.height() - 40.);
        let indices = if searching {
            Some(self.filtered.as_slice())
        } else if self.browse {
            None
        } else {
            Some(self.ranked.as_slice())
        };
        let count = indices.map_or(tracks.len(), <[usize]>::len);
        if count == 0 {
            let hint = if tracks.is_empty() {
                "曲库里还没有音乐，请先导入本地文件。"
            } else {
                "没有符合条件的本地歌曲，试试更短的关键词。"
            };
            txt(
                ui,
                area.center(),
                Align2::CENTER_CENTER,
                hint,
                TYPE_ROW,
                WEIGHT_REGULAR,
                DIM,
                area.width(),
            );
            return;
        }
        ui.scope_builder(
            UiBuilder::new()
                .id_salt("qq-local-candidates")
                .max_rect(area)
                .layout(Layout::top_down(Align::Min)),
            |ui| {
                ui.set_clip_rect(ui.clip_rect().intersect(area));
                ui.spacing_mut().item_spacing.y = 2.;
                let mut scroll = ScrollArea::vertical()
                    .id_salt("versions")
                    .auto_shrink([false; 2]);
                if std::mem::take(&mut self.reset) {
                    scroll = scroll.vertical_scroll_offset(0.);
                }
                scroll.show_rows(ui, 80., count, |ui, visible| {
                    for slot in visible {
                        let i = indices.map_or(slot, |ids| ids[slot]);
                        let (_, row) = ui.allocate_space(vec2(ui.available_width(), 80.));
                        let reason = entry
                            .automatic
                            .candidates
                            .iter()
                            .find(|c| c.track == i)
                            .map(|c| c.reason.clone())
                            .unwrap_or_else(|| crate::qq::candidate_reason(song, &tracks[i]));
                        if candidate(
                            ui,
                            row,
                            i,
                            &tracks[i],
                            &reason,
                            entry.track() == Some(i),
                            self.selected == Some(i),
                        ) {
                            self.selected = Some(i);
                            self.unavailable = false;
                        }
                    }
                });
            },
        );
    }

    fn footer(
        &mut self,
        ui: &mut Ui,
        r: Rect,
        entry: &Entry,
        tracks: &[Track],
    ) -> Option<Decision> {
        let confirm = rect(r.right() - 118., r.top(), 118., r.height());
        let cancel = rect(confirm.left() - 98., r.top(), 88., r.height());
        let info = rect(
            r.left(),
            r.top(),
            cancel.left() - r.left() - 14.,
            r.height(),
        );
        let selected = self.selected.and_then(|i| tracks.get(i));
        let unchanged = self
            .selected
            .is_some_and(|i| entry.binding == QqBindingStatus::Manual(i));
        let hint = if self.unavailable {
            "文件不可用，请重新选择或检查文件位置。".into()
        } else if let Some(track) = selected {
            track.path.display().to_string()
        } else {
            "选择一个本地版本，只更改这行的播放来源。".into()
        };
        label(
            ui,
            info.left(),
            info.center().y,
            &hint,
            TYPE_META,
            WEIGHT_REGULAR,
            if self.unavailable { HEART } else { DIM },
            info.width(),
        );
        ui.interact(
            info,
            ui.make_persistent_id("qq-version-path"),
            Sense::hover(),
        )
        .on_hover_text(hint);
        if pill(ui, cancel, None, "取消", false) {
            return Some(Decision::Cancel);
        }
        if let Some(track) = selected.filter(|_| !unchanged) {
            if pill(ui, confirm, None, "绑定此版本", true) {
                if track.path.is_file() {
                    return Some(Decision::Bind(QqBinding::Manual(track.path.clone())));
                }
                self.unavailable = true;
            }
        } else {
            ui.painter().rect_filled(confirm, 19., pale(12));
            txt(
                ui,
                confirm.center(),
                Align2::CENTER_CENTER,
                if unchanged {
                    "当前已绑定"
                } else {
                    "绑定此版本"
                },
                TYPE_UI,
                WEIGHT_MEDIUM,
                QUIET,
                confirm.width(),
            );
        }
        None
    }
}

fn duration(seconds: f32) -> String {
    if seconds.is_finite() && seconds > 0. {
        clock_text(seconds)
    } else {
        "–:––".into()
    }
}

fn metadata(artist: &str, album: &str) -> String {
    let artist = if artist.trim().is_empty() {
        "未知歌手"
    } else {
        artist
    };
    let album = if album.trim().is_empty() {
        "未知专辑"
    } else {
        album
    };
    format!("{artist}   ·   {album}")
}

fn candidate(
    ui: &mut Ui,
    r: Rect,
    i: usize,
    t: &Track,
    reason: &str,
    current: bool,
    selected: bool,
) -> bool {
    let button = hit(ui, r, ("qq-version-candidate", i)).on_hover_text(format!(
        "{}\n{}\n{reason}\n{}",
        t.title,
        metadata(&t.artist, &t.album),
        t.path.display()
    ));
    if selected || button.hovered() || button.has_focus() {
        ui.painter()
            .rect_filled(r, 12., if selected { OPTION_SELECTED } else { pale(12) });
    }
    let y = r.center().y;
    let mark = pos2(r.left() + 19., y);
    ui.painter().circle_stroke(
        mark,
        8.,
        Stroke::new(1.5_f32, if selected { ACC } else { QUIET }),
    );
    if selected {
        ui.painter().circle_filled(mark, 4.5, ACC);
    }
    let start = r.left() + 40.;
    let end = r.right() - 12.;
    label(
        ui,
        start,
        y - 22.,
        &t.title,
        TYPE_ROW,
        WEIGHT_MEDIUM,
        FG,
        end - start - if current { 149. } else { 78. },
    );
    if current {
        txt(
            ui,
            pos2(end - 79., y - 22.),
            Align2::RIGHT_CENTER,
            "当前版本",
            TYPE_META,
            WEIGHT_MEDIUM,
            ACC,
            66.,
        );
    }
    txt(
        ui,
        pos2(end, y - 22.),
        Align2::RIGHT_CENTER,
        duration(t.duration),
        TYPE_UI,
        WEIGHT_MEDIUM,
        DIM,
        70.,
    );
    let file = t.path.file_name().unwrap_or_default().to_string_lossy();
    label(
        ui,
        start,
        y + 1.,
        format!("{}   ·   {file}", metadata(&t.artist, &t.album)),
        TYPE_META,
        WEIGHT_REGULAR,
        DIM,
        end - start,
    );
    label(
        ui,
        start,
        y + 22.,
        reason,
        TYPE_META,
        WEIGHT_REGULAR,
        if selected { ACC } else { DIM },
        end - start,
    );
    button.clicked()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_search_includes_other_versions_and_clears_an_old_selection() {
        let tracks = [
            Track {
                title: "Night Sky".into(),
                artist: "甲".into(),
                album: "原版".into(),
                path: "studio.flac".into(),
                ..Default::default()
            },
            Track {
                title: "Night Sky (Live)".into(),
                artist: "甲".into(),
                album: "现场".into(),
                path: "concert.wav".into(),
                ..Default::default()
            },
        ];
        let entry = Entry {
            binding: QqBindingStatus::Manual(0),
            automatic: RowMatch::default(),
        };
        let mut picker = Dialog::new(2, &entry, tracks.len());
        assert_eq!(picker.ranked, [0]);
        picker.selected = Some(0);
        picker.query = "ＮＩＧＨＴ 现场 甲 Concert".into();
        picker.filter(&tracks);
        assert_eq!(picker.filtered, [1]);
        assert!(picker.selected.is_none());
        picker.selected = Some(1);
        picker.query.clear();
        picker.filter(&tracks);
        assert!(picker.filtered.is_empty() && picker.selected.is_none());
        assert_eq!(picker.ranked, [0]);
    }
}
