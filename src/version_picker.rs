//! A QQ playlist is a list of recordings, not an authorization to fetch
//! them. Audio is requested only after the listener picks the recording and
//! later starts playback. Account data never becomes part of the playlist.
use super::*;
use crate::{
    library::{QqBinding, QqSong},
    provider::Song,
};
use luma_core::library::ServerBinding;

#[cfg(test)]
#[path = "version_picker_tests.rs"]
mod tests;

#[derive(Default)]
pub(super) struct Versions {
    dialog: Option<Dialog>,
    // The connect page may be left open for any amount of time. Re-check the
    // originating entry before offering to return, and never auto-submit it.
    waiting: Option<Target>,
}

impl Versions {
    pub(super) fn open(&self) -> bool {
        self.dialog.is_some()
    }
}

#[derive(Clone)]
struct Target {
    list: usize,
    name: String,
    source_id: Option<i64>,
    requested: Option<(usize, QqSong, QqBinding)>,
    occurrence: Option<(usize, usize)>,
}

impl Target {
    fn occurrence(songs: &[QqSong], row: usize) -> Option<(usize, usize)> {
        let selected = songs.get(row)?;
        Some((
            songs[..row].iter().filter(|song| *song == selected).count(),
            songs[row..].iter().filter(|song| *song == selected).count(),
        ))
    }
    fn get(lib: &Library, list: usize, choice: Option<usize>) -> Option<Self> {
        let original = lib.qq_lists.get(list)?;
        let requested = if let Some(row) = choice {
            Some((row, original.songs.get(row)?.clone(), original.binding(row)))
        } else {
            None
        };
        Some(Self {
            list,
            name: original.name.clone(),
            source_id: original.source_id,
            requested,
            occurrence: choice.and_then(|row| Self::occurrence(&original.songs, row)),
        })
    }

    fn is_current(&self, lib: &Library) -> bool {
        let Some(item) = lib.qq_lists.get(self.list) else {
            return false;
        };
        item.name == self.name
            && item.source_id == self.source_id
            && self.requested.as_ref().is_none_or(|(row, song, choice)| {
                item.songs.get(*row) == Some(song)
                    && &item.binding(*row) == choice
                    && self.occurrence == Self::occurrence(&item.songs, *row)
            })
    }
}

#[derive(Default)]
enum Phase {
    #[default]
    Idle,
    Searching,
    Found(Vec<Candidate>),
    Failed(String),
    Checking(usize, usize, usize),
    Finished(usize, usize),
}

struct Candidate {
    song: Song,
    reason: String,
    exact: bool,
}

fn candidates(src: &QqSong, hits: Vec<Song>) -> Vec<Candidate> {
    let mut versions = hits
        .into_iter()
        .map(|song| {
            // This comparison uses metadata only; it cannot open a media path.
            let check = Track {
                title: song.title.clone(),
                artist: song.artist.clone(),
                album: song.album.clone(),
                duration: song.duration,
                ..Default::default()
            };
            let mut cmp = qq::match_rows(std::slice::from_ref(src), &[check])
                .pop()
                .unwrap_or_default();
            let exact = cmp.kind == qq::MatchKind::Exact;
            if cmp.candidates.is_empty() {
                cmp.reason = "歌名不同，请核对版本".into()
            }
            Candidate {
                song,
                reason: cmp.reason,
                exact,
            }
        })
        .collect::<Vec<_>>();
    // Keep endpoint order within a group, never select the top hit automatically.
    versions.sort_by_key(|s| !s.exact);
    versions
}

struct Dialog {
    target: Target,
    phase: Phase,
    query: String,
    selected: Option<usize>,
    checked: bool,
    origin: Option<String>,
    generation: u64,
    reset: bool,
}

enum Intent {
    Cancel,
    Connect,
    Search,
    Save(usize),
    Verify,
}

impl Dialog {
    fn new(target: Target, origin: Option<&str>, generation: u64) -> Self {
        let query = target
            .requested
            .as_ref()
            .map_or_else(String::new, |(_, song, _)| {
                format!("{} {}", song.title.trim(), song.artist.trim())
                    .trim()
                    .chars()
                    .take(240)
                    .collect()
            });
        Self {
            target,
            query,
            phase: Phase::Idle,
            selected: None,
            checked: false,
            origin: origin.map(str::to_owned),
            generation,
            reset: false,
        }
    }
    fn reset(&mut self) {
        self.selected = None;
        self.checked = false;
        self.phase = Phase::Idle;
        self.reset = true;
    }
}
impl App {
    fn open_version(&mut self, list: usize, row: Option<usize>) {
        let Some(target) = Target::get(&self.lib, list, row) else {
            return;
        };
        self.sources.cancel_versions();
        self.versions.waiting = None;
        self.versions.dialog = Some(Dialog::new(
            target,
            self.sources.server_id(),
            self.sources.connection_generation(),
        ));
        self.ctx.request_repaint();
    }

    pub(super) fn choose_version(&mut self, list: usize, row: usize) {
        self.open_version(list, Some(row));
    }
    pub(super) fn restore_versions(&mut self, list: usize) {
        self.open_version(list, None)
    }

    pub(super) fn version_return(&mut self, ui: &mut Ui, area: Rect) {
        let Some(target) = self.versions.waiting.as_ref() else {
            return;
        };
        if !target.is_current(&self.lib) {
            self.versions.waiting = None;
            return;
        }
        let x = area.right() - 152.;
        if pill(
            ui,
            rect(x, area.top() + 2., 152., 35.),
            Some(S::SkipPreviousFill),
            "返回选版本",
            false,
        ) {
            let list = target.list;
            let row = target.requested.as_ref().map(|(row, _, _)| *row);
            self.page = Page::Qq;
            self.qq.select_list(list);
            self.open_version(list, row);
        }
    }

    pub(super) fn poll_versions(&mut self) {
        let Some(d) = self.versions.dialog.as_mut() else {
            return;
        };
        if d.generation != self.sources.connection_generation()
            || d.origin.as_deref() != self.sources.server_id()
            || !d.target.is_current(&self.lib)
        {
            self.sources.cancel_versions();
            self.versions.dialog = None;
            self.say("歌单或连接已变化，请重新选择版本");
            return;
        }
        if matches!(&d.phase, Phase::Searching)
            && let Some(result) = self.sources.version_result()
            && let Some((_, src, _)) = &d.target.requested
        {
            d.phase = match result {
                Ok(hits) => {
                    let empty = hits.is_empty();
                    let unique = crate::sources::Sources::unique_versions(
                        d.origin.as_deref().unwrap_or_default(),
                        hits,
                    );
                    if !empty && unique.is_empty() {
                        Phase::Failed("服务器返回的版本有冲突或信息不全，试试其他关键词。".into())
                    } else {
                        Phase::Found(candidates(src, unique))
                    }
                }
                Err(e) => Phase::Failed(e),
            };
            d.reset = true;
        }
        if matches!(&d.phase, Phase::Checking(..)) {
            d.phase = match self.sources.restore_status() {
                Some((done, total, confirmed)) if done < total => {
                    Phase::Checking(done, total, confirmed)
                }
                Some((_, total, confirmed)) => Phase::Finished(total, confirmed),
                None => Phase::Failed("核对已中断，已确认的歌曲仍可播放。".into()),
            };
        }
    }
    fn save_version(&mut self, d: &mut Dialog, index: usize) -> Result<(), String> {
        if d.generation != self.sources.connection_generation()
            || d.origin.as_deref() != self.sources.server_id()
            || !d.target.is_current(&self.lib)
        {
            return Err("歌单或连接已变化，请重新选择版本".into());
        }
        let Some((row, _, _)) = &d.target.requested else {
            return Err("请重新选择歌曲".into());
        };
        let Phase::Found(items) = &d.phase else {
            return Err("请重新查找版本".into());
        };
        let selected = items
            .get(index)
            .filter(|item| d.selected == Some(index) && (item.exact || d.checked))
            .ok_or("请先核对录音版本")?;
        let binding = self
            .sources
            .register_version(selected.song.clone())
            .ok_or("此版本的歌曲信息不完整，无法绑定")?;
        let list = &mut self.lib.qq_lists[d.target.list];
        let choice = QqBinding::Server(binding);
        if list.binding(*row) != choice {
            self.qq.remember_version(list, *row, choice.clone());
            if !list.set_binding(*row, choice) {
                return Err("未能保存选择，请重新核对歌曲".into());
            }
            self.dirty = true;
        }
        self.qq.library_changed();
        self.say("已选用个人服务器版本");
        Ok(())
    }
    pub(super) fn version_dialog(&mut self, ctx: &Context) {
        let Some(mut dialog) = self.versions.dialog.take() else {
            return;
        };
        match dialog.show(ctx) {
            Some(Intent::Cancel) => {
                self.sources.cancel_versions();
                return;
            }
            Some(Intent::Connect) => {
                self.sources.cancel_versions();
                self.versions.waiting = Some(dialog.target);
                self.page = Page::Server;
                return;
            }
            Some(Intent::Search) => {
                dialog.reset();
                dialog.phase = match self.sources.find_version(ctx, dialog.query.clone()) {
                    Ok(()) => Phase::Searching,
                    Err(e) => Phase::Failed(e),
                };
            }
            Some(Intent::Verify) => {
                let Some(list) = self.lib.qq_lists.get(dialog.target.list) else {
                    return;
                };
                let versions: Vec<ServerBinding> = (0..list.songs.len())
                    .filter_map(|row| list.server_binding(row).cloned())
                    .collect();
                dialog.phase = match self.sources.restore_versions(ctx, versions) {
                    Ok(()) => Phase::Checking(0, 0, 0),
                    Err(e) => Phase::Failed(e),
                };
            }
            Some(Intent::Save(i)) => match self.save_version(&mut dialog, i) {
                Ok(()) => {
                    self.sources.cancel_versions();
                    return;
                }
                Err(error) => {
                    dialog.reset();
                    dialog.phase = Phase::Failed(error);
                }
            },
            None => {}
        }
        self.versions.dialog = Some(dialog);
    }
}

fn tags(title: &str, artist: &str, album: &str) -> String {
    [title, artist, album]
        .iter()
        .copied()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join("   ·   ")
}

impl Dialog {
    fn show(&mut self, ctx: &Context) -> Option<Intent> {
        let select = self.target.requested.is_some();
        let online = self.origin.is_some();
        let compact = !select || !online;
        let response = Modal::new(Id::new("server-recording-choice"))
            .backdrop_color(Color32::from_black_alpha(164))
            .frame(
                Frame::window(&ctx.style())
                    .fill(PANEL)
                    .stroke(Stroke::new(1_f32, pale(24)))
                    .corner_radius(20.)
                    .inner_margin(23.),
            )
            .show(ctx, |ui| {
                let limit = if compact {
                    vec2(490., 222.)
                } else {
                    vec2(700., 560.)
                };
                let size = (ctx.screen_rect().size() - vec2(84., 84.)).min(limit);
                let (_, r) = ui.allocate_space(size);
                let x = r.left();
                let y = r.top();
                let title = if !online {
                    "连接个人服务器"
                } else if select {
                    "选择服务器版本"
                } else {
                    "找回服务器版本"
                };
                label(
                    ui,
                    x,
                    y + 15.,
                    title,
                    TYPE_SECTION,
                    WEIGHT_BOLD,
                    FG,
                    r.width() - 60.,
                );
                if icon(ui, r.right() - 13., y + 15., 17., S::Close, DIM, "关闭") {
                    return Some(Intent::Cancel);
                }
                if !online {
                    label(
                        ui,
                        x,
                        y + 65.,
                        "先连接自己的 OpenSubsonic 曲库，再回来核对录音。",
                        TYPE_ROW,
                        WEIGHT_MEDIUM,
                        FG,
                        r.width(),
                    );
                    label(
                        ui,
                        x,
                        y + 99.,
                        "连接后点右上角的「返回选版本」，继续处理这份歌单。",
                        TYPE_UI,
                        WEIGHT_REGULAR,
                        DIM,
                        r.width(),
                    );
                    label(
                        ui,
                        x,
                        y + 130.,
                        "服务器地址和授权不会保存到歌单。",
                        TYPE_UI,
                        WEIGHT_REGULAR,
                        DIM,
                        r.width(),
                    );
                    if pill(
                        ui,
                        rect(r.right() - 232., r.bottom() - 37., 92., 36.),
                        None,
                        "取消",
                        false,
                    ) {
                        return Some(Intent::Cancel);
                    }
                    return pill(
                        ui,
                        rect(r.right() - 130., r.bottom() - 37., 130., 36.),
                        None,
                        "前往连接",
                        true,
                    )
                    .then_some(Intent::Connect);
                }
                if !select {
                    return self.batch(ui, r);
                }
                self.picker(ui, r)
            });
        if response.should_close() {
            Some(Intent::Cancel)
        } else {
            response.inner
        }
    }
    fn batch(&self, ui: &mut Ui, r: Rect) -> Option<Intent> {
        let (x, y) = (r.left(), r.top());
        label(
            ui,
            x,
            y + 58.,
            &self.target.name,
            TYPE_ROW,
            WEIGHT_MEDIUM,
            FG,
            r.width(),
        );
        let (line, hint, submit) = match &self.phase {
            Phase::Checking(done, total, ok) => (
                format!("已核对 {done} / {total} 首，找回 {ok} 首"),
                "停止后保留已确认的版本。",
                None,
            ),
            Phase::Finished(0, _) => (
                "没有待核对的新版本".into(),
                "仍不可用时，请重新选择服务器版本。",
                None,
            ),
            Phase::Finished(total, ok) => (
                format!("本批核对 {total} 首，找回 {ok} 首"),
                "未确认的录音保留原选择，可以继续核对或手动更改。",
                (*ok < *total || *total >= 100).then_some("继续核对"),
            ),
            Phase::Failed(e) => (
                e.clone(),
                "可用版本会保留，断开连接后需重新核对。",
                Some("重新核对"),
            ),
            _ => (
                "用歌名和歌手在当前连接的服务器中查找已选版本。".into(),
                "每次最多核对 100 首。只恢复同一条目且录音信息一致的歌曲。",
                Some("开始核对"),
            ),
        };
        label(
            ui,
            x,
            y + 96.,
            line,
            TYPE_ROW,
            WEIGHT_MEDIUM,
            if matches!(&self.phase, Phase::Failed(_)) {
                HEART
            } else {
                FG
            },
            r.width(),
        );
        label(
            ui,
            x,
            y + 128.,
            hint,
            TYPE_UI,
            WEIGHT_REGULAR,
            DIM,
            r.width(),
        );
        let close = if matches!(&self.phase, Phase::Checking(..)) {
            "停止核对"
        } else if matches!(&self.phase, Phase::Finished(..)) {
            "完成"
        } else {
            "取消"
        };
        let left = if submit.is_some() { 244. } else { 108. };
        if pill(
            ui,
            rect(r.right() - left, r.bottom() - 37., 108., 36.),
            None,
            close,
            submit.is_none(),
        ) {
            return Some(Intent::Cancel);
        }
        if let Some(name) = submit
            && pill(
                ui,
                rect(r.right() - 124., r.bottom() - 37., 124., 36.),
                None,
                name,
                true,
            )
        {
            return Some(Intent::Verify);
        }
        None
    }

    fn picker(&mut self, ui: &mut Ui, r: Rect) -> Option<Intent> {
        let (x, y, w) = (r.left(), r.top(), r.width());
        let (row, src, _) = self.target.requested.as_ref()?;
        let source = format!(
            "QQ 歌单   #{}    {}",
            row + 1,
            tags(&src.title, &src.artist, &src.album)
        );
        label(ui, x, y + 59., source, TYPE_ROW, WEIGHT_MEDIUM, FG, w - 78.);
        if src.duration > 0. {
            txt(
                ui,
                pos2(r.right(), y + 59.),
                Align2::RIGHT_CENTER,
                clock_text(src.duration),
                TYPE_UI,
                WEIGHT_REGULAR,
                DIM,
                74.,
            );
        }
        let field = rect(x, y + 86., w - 218., 40.);
        ui.painter().rect_filled(field, 20., BASE);
        draw(ui, x + 21., field.center().y, 17., S::Search, DIM);
        let edit = Rect::from_min_max(field.min + vec2(40., 0.), field.max - vec2(16., 0.));
        let input = ui.place(
            edit,
            TextEdit::singleline(&mut self.query)
                .id_salt("server-version-input")
                .font(font(TYPE_ROW, WEIGHT_REGULAR))
                .frame(false)
                .margin(Margin::ZERO)
                .vertical_align(Align::Center)
                .min_size(edit.size())
                .char_limit(240)
                .desired_width(edit.width())
                .hint_text("搜索个人服务器曲库"),
        );
        ui.painter().rect_stroke(
            field,
            20.,
            Stroke::new(1_f32, if input.has_focus() { ACC } else { pale(18) }),
            StrokeKind::Inside,
        );
        if input.has_focus() {
            crate::design::focus_ring(ui, field, 20.);
        }
        if pill(
            ui,
            rect(r.right() - 207., y + 88., 108., 36.),
            None,
            "仅搜歌名",
            false,
        ) {
            self.query = src.title.trim().chars().take(240).collect();
            return Some(Intent::Search);
        }
        if input.changed() {
            // The outstanding response is no longer associated with this text.
            self.reset();
        }
        if pill(
            ui,
            rect(r.right() - 90., y + 88., 90., 36.),
            None,
            "查找",
            true,
        ) || input.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter))
        {
            return Some(Intent::Search);
        }
        let area = rect(x, y + 142., w, r.height() - 204.);
        let empty = match &self.phase {
            Phase::Searching => Some("正在查找服务器曲库…"),
            Phase::Failed(error) => Some(error.as_str()),
            Phase::Found(items) if items.is_empty() => Some("没有找到歌曲，试试只搜歌名。"),
            Phase::Found(_) => None,
            _ => Some("点「查找」把上面的关键词发给已连接的个人服务器。"),
        };
        if let Some(hint) = empty {
            txt(
                ui,
                area.center(),
                Align2::CENTER_CENTER,
                hint,
                TYPE_ROW,
                WEIGHT_REGULAR,
                DIM,
                area.width() - 30.,
            );
        } else if let Phase::Found(items) = &self.phase {
            ui.scope_builder(UiBuilder::new().max_rect(area), |ui| {
                ui.set_clip_rect(ui.clip_rect().intersect(area));
                ui.spacing_mut().item_spacing.y = 3.;
                let mut scroll = ScrollArea::vertical()
                    .id_salt("server-version-options")
                    .auto_shrink([false; 2]);
                if std::mem::take(&mut self.reset) {
                    scroll = scroll.vertical_scroll_offset(0.)
                }
                scroll.show_rows(ui, 76., items.len(), |ui, range| {
                    for i in range {
                        let (_, cell) = ui.allocate_space(vec2(ui.available_width(), 76.));
                        let item = &items[i];
                        let ctrl = hit(ui, cell, ("server-version", i)).on_hover_text(tags(
                            &item.song.title,
                            &item.song.artist,
                            &item.song.album,
                        ));
                        if ctrl.clicked() {
                            self.selected = Some(i);
                            self.checked = false;
                        }
                        let selected = self.selected == Some(i);
                        let hover = ctrl.hovered() || ctrl.has_focus();
                        let bg = if selected {
                            ACC.gamma_multiply(0.15)
                        } else if hover {
                            pale(25)
                        } else {
                            pale(10)
                        };
                        ui.painter().rect_filled(cell, 12., bg);
                        let top = cell.top();
                        let mid = pos2(cell.left() + 23., cell.center().y);
                        ui.painter().circle_stroke(
                            mid,
                            8.,
                            Stroke::new(1.5_f32, if selected { ACC } else { QUIET }),
                        );
                        if selected {
                            ui.painter().circle_filled(mid, 4.5, ACC);
                        }
                        let left = cell.left() + 46.;
                        let limit = cell.width() - 132.;
                        label(
                            ui,
                            left,
                            top + 17.,
                            &item.song.title,
                            TYPE_ROW,
                            WEIGHT_MEDIUM,
                            if selected { ACC } else { FG },
                            limit,
                        );
                        label(
                            ui,
                            left,
                            top + 39.,
                            tags("", &item.song.artist, &item.song.album),
                            TYPE_META,
                            WEIGHT_REGULAR,
                            DIM,
                            limit,
                        );
                        label(
                            ui,
                            left,
                            top + 59.,
                            &item.reason,
                            TYPE_NOTE,
                            WEIGHT_REGULAR,
                            if item.exact { ACC } else { DIM },
                            limit,
                        );
                        if item.song.duration > 0. {
                            txt(
                                ui,
                                pos2(cell.right() - 16., top + 26.),
                                Align2::RIGHT_CENTER,
                                clock_text(item.song.duration),
                                TYPE_UI,
                                WEIGHT_REGULAR,
                                DIM,
                                66.,
                            );
                        }
                    }
                });
            });
        }
        let b = r.bottom() - 38.;
        if pill(ui, rect(r.right() - 224., b, 88., 36.), None, "取消", false) {
            return Some(Intent::Cancel);
        }
        if let Some(i) = self.selected
            && let Phase::Found(items) = &self.phase
            && let Some(item) = items.get(i)
        {
            let confirm = !item.exact && !self.checked;
            let hint = if !item.exact && self.checked {
                "信息有差异。确认是想听的录音再继续。"
            } else {
                "仅修改这一行，保留原歌单顺序。"
            };
            label(
                ui,
                x,
                b + 18.,
                hint,
                TYPE_UI,
                WEIGHT_REGULAR,
                if !item.exact && self.checked {
                    HEART
                } else {
                    DIM
                },
                w - 240.,
            );
            if pill(
                ui,
                rect(r.right() - 126., b, 126., 36.),
                None,
                if confirm {
                    "核对差异"
                } else if !item.exact {
                    "确认绑定"
                } else {
                    "绑定此版本"
                },
                true,
            ) {
                if confirm {
                    self.checked = true;
                } else {
                    return Some(Intent::Save(i));
                }
            }
        } else {
            label(
                ui,
                x,
                b + 18.,
                "先选录音，再绑定到这一行。",
                TYPE_UI,
                WEIGHT_REGULAR,
                DIM,
                w - 236.,
            );
        }
        None
    }
}
