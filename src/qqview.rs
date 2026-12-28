//! Public catalog, user-owned playlists and the optional personal music assistant.
#[path = "qq_collection.rs"]
mod collection;
#[path = "qq_personal.rs"]
mod personal;
use crate::design::*;
use crate::{
    library::Track,
    qqmeta::{self, Hit},
};
use crate::{
    library::{QqList, QqSong},
    qq_share::Share,
};
use egui::*;
use std::{
    collections::HashMap,
    path::PathBuf,
    sync::mpsc::{self, Receiver, TryRecvError},
    thread,
};

pub enum Action {
    Play(usize),
    Lyrics(Hit, Option<usize>),
    Import,
    Export(usize),
    Open(String),
    Search(String),
    Server(String, String),
    Refresh(i64),
    Save(QqList),
    Bind {
        list: usize,
        row: usize,
        choice: crate::library::QqBinding,
    },
    Remove(usize),
    Queue {
        slot: usize,
        tracks: Vec<usize>,
    },
    Local(crate::library::Playlist),
}

impl Action {
    // Convert the *row*, not just its track ID, to a position among playable
    // entries. Two copies of a recording may have different successors.
    fn in_queue(self, row: usize, matches: impl Iterator<Item = Option<usize>>) -> Self {
        let Self::Play(id) = self else {
            return self;
        };
        let mut slot = None;
        let mut tracks = Vec::new();
        for (pos, entry) in matches.enumerate() {
            if let Some(track) = entry {
                if pos == row && id == track {
                    slot = Some(tracks.len());
                }
                tracks.push(track);
            }
        }
        match slot {
            Some(slot) => Self::Queue { slot, tracks },
            None => Self::Play(id),
        }
    }
}

struct Request {
    query: String,
    result: Receiver<Result<qqmeta::Results, String>>,
}

// The worker can outlive the displayed search. Only Pending owns its reply.
#[derive(Default)]
enum SearchState {
    #[default]
    Idle,
    Pending,
    Invalid(&'static str),
    Failed(String),
    Ready,
    Link(Share),
}

#[derive(Clone)]
enum LocalMatch {
    Missing,
    Unique(usize, PathBuf),
    Ambiguous,
}

impl LocalMatch {
    fn index(&self) -> Option<usize> {
        match self {
            Self::Unique(i, _) => Some(*i),
            _ => None,
        }
    }
}

#[derive(Default)]
pub struct QqView {
    section: usize,
    collection: collection::Collection,
    personal: personal::Personal,
    query: String,
    focus_input: bool,
    state: SearchState,
    active: Option<Request>,
    queued: Option<String>,
    hits: qqmeta::Results,
    category: usize,
    local: Vec<LocalMatch>,
    share_list_count: usize,
    index_size: usize,
    reset_scroll: [bool; 3],
}

impl QqView {
    pub fn library_changed(&mut self) {
        self.collection.invalidate();
        self.personal.library_changed();
        self.local.clear();
        if matches!(self.state, SearchState::Link(_)) {
            self.hits[0].clear();
        }
    }
    pub fn dialog_open(&self) -> bool {
        self.section == 1 && self.collection.dialog_open()
    }
    pub fn focus_search(&mut self) {
        self.section = 0;
        self.focus_input = true;
    }
    pub fn select_list(&mut self, i: usize) {
        self.section = 1;
        self.collection.select(i);
    }
    pub fn select_section(&mut self, n: usize) {
        self.section = n.min(3);
    }
    pub fn stage_refresh(&mut self, id: i64) {
        self.personal.set_playlist(id);
        self.section = 2;
    }
    fn index_songs(&mut self, tracks: &[Track]) {
        if self.local.len() != self.hits[0].len()
            || self.index_size != tracks.len()
            || self.local.iter().any(|m| match m {
                LocalMatch::Unique(i, path) => tracks.get(*i).is_none_or(|t| &t.path != path),
                _ => false,
            })
        {
            self.local = match_songs(&self.hits[0], tracks);
            self.index_size = tracks.len();
        }
    }

    fn share_panel(
        &mut self,
        ui: &mut Ui,
        r: Rect,
        s: Share,
        tracks: &[Track],
        lists: &[QqList],
    ) -> Option<Action> {
        let kind = match &s {
            Share::Song(mid) => {
                if self.hits[0].is_empty() || self.share_list_count != lists.len() {
                    self.hits[0] = vec![shared_song(mid, lists)];
                    self.share_list_count = lists.len();
                    self.local.clear();
                }
                self.index_songs(tracks);
                "歌曲"
            }
            Share::Album(_) => "专辑",
            Share::Singer(_) => "歌手",
            Share::Playlist(_) => "歌单",
        };
        let x = r.left();
        let y = r.top();
        let item = self.hits[0].first();
        let name = item.filter(|h| !h.title.is_empty()).map(|h| {
            if h.artist.is_empty() {
                h.title.clone()
            } else {
                format!("{}  ·  {}", h.title, h.artist)
            }
        });
        let title = name.unwrap_or_else(|| format!("QQ 音乐{kind}链接"));
        let url = s.url();
        let compact = r.height() < 148.;
        let line = if compact { 26. } else { 32. };
        label(ui, x, y + 15., title, 19., 2, FG, r.width());
        label(ui, x, y + 15. + line, &url, 14., 0, DIM, r.width());
        let top = y + line * 2. + if compact { 6. } else { 12. };
        let width = ((r.width() - 16.) / 3.).clamp(90., 142.);
        let slot = |i: f32| rect(x + i * (width + 8.), top, width, 35.);
        if pill(
            ui,
            slot(0.),
            (width >= 120.).then_some(S::OpenWithOtherApp),
            "打开官网",
            false,
        ) {
            return Some(Action::Open(url));
        }
        let detail = match (s, item) {
            (Share::Song(_), Some(song)) => {
                let matched = self.local[0].index();
                if pill(ui, slot(1.), None, "找逐字歌词", true) {
                    return Some(Action::Lyrics(song.clone(), matched));
                }
                if let Some(i) = matched
                    && pill(
                        ui,
                        slot(2.),
                        (width >= 112.).then_some(S::Play),
                        "本地播放",
                        false,
                    )
                {
                    return Some(Action::Play(i));
                }
                if matches!(self.local[0], LocalMatch::Ambiguous) {
                    "本地有多个版本，请在关联歌词时选择文件。"
                } else {
                    "按歌曲编号查找逐字歌词，预览后可关联本地文件。"
                }
            }
            (Share::Playlist(id), _) => {
                if pill(ui, slot(1.), None, "转到个人助手", true) {
                    self.personal.set_playlist(id);
                    self.section = 2;
                    ui.ctx().request_repaint();
                }
                "在个人助手中确认查询歌单，需要个人授权。"
            }
            _ => "详情将在系统浏览器中打开。",
        };
        if r.bottom() - top >= 71. {
            label(ui, x, top + 60., detail, 14., 0, DIM, r.width());
        }
        None
    }

    /// Home-page and in-page submissions share one worker and one replaceable slot.
    pub fn submit(&mut self, ctx: &Context, query: String) {
        self.section = 0;
        self.discard_results();
        ctx.request_repaint();
        if contains_key(&query) {
            self.query.clear();
            self.state = SearchState::Invalid(KEY_WARNING);
            return;
        }
        if let Some(s) = Share::parse(&query) {
            self.query = s.url();
            self.state = SearchState::Link(s);
            return;
        }
        let keyword = query.trim();
        if let Err(reason) = validate_keyword(keyword) {
            self.query.clear();
            self.state = SearchState::Invalid(reason);
            return;
        }
        self.query = keyword.to_owned();
        self.state = SearchState::Pending;
        if let Some(request) = &self.active {
            if request.query != self.query {
                self.queued = Some(self.query.clone());
            }
        } else {
            self.launch(ctx, self.query.clone());
        }
    }

    fn discard_results(&mut self) {
        self.state = SearchState::Idle;
        self.queued = None;
        self.hits = Default::default();
        self.category = 0;
        self.local.clear();
    }

    fn launch(&mut self, ctx: &Context, query: String) {
        let (tx, result) = mpsc::channel();
        let repaint = ctx.clone();
        let keyword = query.clone();
        let started = thread::Builder::new()
            .name("Luma QQ search".into())
            .spawn(move || {
                let response = std::panic::catch_unwind(|| qqmeta::search(&keyword))
                    .unwrap_or_else(|_| Err("搜索失败，请稍后重试".into()));
                if tx.send(response).is_ok() {
                    repaint.request_repaint();
                }
            });
        if started.is_ok() {
            self.active = Some(Request { query, result });
        } else {
            self.state = SearchState::Failed("无法启动搜索，请稍后重试".into());
        }
    }

    fn poll(&mut self, ctx: &Context) {
        let Some(request) = &self.active else { return };
        let result = match request.result.try_recv() {
            Ok(result) => result,
            Err(TryRecvError::Empty) => return,
            Err(TryRecvError::Disconnected) => Err("搜索已中断，请重试".into()),
        };
        let current = request.query == self.query;
        self.active = None;
        if !matches!(self.state, SearchState::Pending) {
            return;
        }
        if let Some(next) = self.queued.take() {
            self.launch(ctx, next);
        } else if current {
            match result {
                Ok(hits) => {
                    self.state = SearchState::Ready;
                    self.reset_scroll = [true; 3];
                    self.category = hits.iter().position(|g| !g.is_empty()).unwrap_or(0);
                    self.hits = hits;
                }
                Err(message) => self.state = SearchState::Failed(message),
            }
        }
    }

    pub fn show(
        &mut self,
        ui: &mut Ui,
        r: Rect,
        tracks: &[Track],
        lists: &[QqList],
        glass: bool,
        reduced: bool,
    ) -> Option<Action> {
        self.poll(ui.ctx());
        ui.scope_builder(
            UiBuilder::new()
                .id_salt("qq-search-page")
                .max_rect(r)
                .layout(Layout::top_down(Align::Min)),
            |ui| {
                ui.set_clip_rect(ui.clip_rect().intersect(r));
                ui.painter().rect_filled(r, 0, BASE);
                let x = r.left();
                let y = r.top();
                let right = r.right();
                let compact = r.height() < 510.;
                let compact_width = r.width() < 405.;
                let action_width = if compact_width { 80. } else { 116. };
                let tabs_y = y + if compact { 40. } else { 52. };
                let tabs_height = if compact { 36. } else { 42. };
                label(
                    ui,
                    x,
                    y + 20.,
                    "QQ 音乐",
                    if compact { 26. } else { 30. },
                    2,
                    FG,
                    r.width() - 2. * action_width - 16.,
                );
                if pill(
                    ui,
                    rect(right - 2. * action_width - 9., y + 2., action_width, 36.),
                    (!compact_width).then_some(S::OpenWithOtherApp),
                    "打开官网",
                    false,
                ) {
                    return Some(Action::Open("https://y.qq.com/".into()));
                }
                if pill(
                    ui,
                    rect(right - action_width, y + 2., action_width, 36.),
                    (!compact_width).then_some(S::Import),
                    "导入歌单",
                    false,
                ) {
                    return Some(Action::Import);
                }
                let sections = ["搜索", "我的歌单", "个人助手", "听歌报告"];
                let mut left = x;
                let mut underline = None;
                for (i, name) in sections.iter().enumerate() {
                    let w = if i == 0 { 44. } else { 74. };
                    let area = rect(left, tabs_y, w, tabs_height);
                    let resp = hit(ui, area, ("qq-section", i));
                    if resp.clicked() {
                        self.section = i;
                    }
                    let on = i == self.section;
                    label(
                        ui,
                        left + 2.,
                        area.center().y,
                        *name,
                        16.,
                        if on { 2 } else { 1 },
                        if on {
                            FG
                        } else if resp.hovered() || resp.has_focus() {
                            ACC
                        } else {
                            DIM
                        },
                        w,
                    );
                    if on {
                        underline = Some((left + 2., w - 10.));
                    }
                    left += w + if compact_width { 9. } else { 18. };
                }
                ui.painter().hline(
                    r.x_range(),
                    tabs_y + tabs_height,
                    Stroke::new(1_f32, pale(18)),
                );
                if let Some((left, width)) = underline {
                    let slide = |id, value| {
                        if reduced {
                            value
                        } else {
                            ui.ctx()
                                .animate_value_with_time(ui.id().with(id), value, 0.18)
                        }
                    };
                    let x = slide("qq-tab-x", left - r.left()) + r.left();
                    let w = slide("qq-tab-width", width);
                    ui.painter()
                        .rect_filled(rect(x, tabs_y + tabs_height - 4., w, 3.), 1.5, ACC);
                }
                let gap = if compact { 10. } else { 16. };
                let top = tabs_y + tabs_height + gap;
                let content = rect(x, top, r.width(), r.bottom() - top);
                if self.section == 1 {
                    return self.collection.show(ui, content, tracks, lists);
                }
                if self.section >= 2 {
                    return self.personal.show(ui, content, tracks, self.section == 3);
                }
                let bar = rect(x, top, r.width(), if compact { 42. } else { 46. });
                self.search_bar(ui, bar, glass, reduced);
                let top = bar.bottom() + gap;
                let body = rect(x, top, r.width(), r.bottom() - top);
                if let SearchState::Link(share) = &self.state {
                    return self.share_panel(ui, body, share.clone(), tracks, lists);
                }
                if self.hits.iter().all(Vec::is_empty) {
                    return self.empty(ui, body, !lists.is_empty(), glass);
                }
                self.index_songs(tracks);
                self.results(ui, body, lists)
            },
        )
        .inner
    }

    fn results(&mut self, ui: &mut Ui, r: Rect, lists: &[QqList]) -> Option<Action> {
        let mut start = r.left();
        let tab_width = if r.width() < 400. { 66. } else { 80. };
        for (index, kind) in ["歌曲", "歌手", "专辑"].iter().enumerate() {
            let len = self.hits[index].len();
            if len == 0 {
                continue;
            }
            let tab = rect(start, r.top(), tab_width, 33.);
            let resp = hit(ui, tab, ("qq-type", index));
            if resp.clicked() {
                self.category = index;
            }
            let on = self.category == index;
            if on || resp.hovered() || resp.has_focus() {
                ui.painter().rect_filled(
                    tab,
                    12.,
                    if on {
                        Color32::from_rgb(43, 59, 85)
                    } else {
                        pale(13)
                    },
                );
            }
            txt(
                ui,
                tab.center(),
                Align2::CENTER_CENTER,
                format!("{kind}  {len}"),
                14.,
                1,
                if on { ACC } else { DIM },
                tab_width - 4.,
            );
            start += tab_width + 6.;
        }
        let index = self.category;
        let hits = &self.hits[index];
        if index == 0 {
            let save = rect(r.right() - 96., r.top(), 96., 33.);
            let matched = self.local.iter().filter(|m| m.index().is_some()).count();
            let duplicates = self
                .local
                .iter()
                .filter(|m| matches!(m, LocalMatch::Ambiguous))
                .count();
            let summary = if duplicates > 0 {
                format!("本地匹配 {matched} 首  ·  {duplicates} 首有多个版本")
            } else {
                format!("本地匹配 {matched} 首")
            };
            txt(
                ui,
                pos2(save.left() - 12., save.center().y),
                Align2::RIGHT_CENTER,
                summary,
                13.,
                0,
                DIM,
                save.left() - start - 16.,
            );
            let name = format!("搜索 · {}", self.query);
            let saved = existing_list(lists, &name, hits);
            if pill(
                ui,
                save,
                None,
                if saved.is_some() {
                    "查看歌单"
                } else {
                    "存为歌单"
                },
                false,
            ) {
                if let Some(i) = saved {
                    self.select_list(i);
                    ui.ctx().request_repaint();
                    return None;
                }
                return Some(Action::Save(search_list(name, hits)));
            }
        }
        let area = rect(r.left(), r.top() + 41., r.width(), r.height() - 41.);
        // A category keeps its own scroll offset until a new search completes.
        let id = [
            "qq-results-songs",
            "qq-results-singers",
            "qq-results-albums",
        ][index];
        let reset = std::mem::take(&mut self.reset_scroll[index]);
        rows(ui, area, id, hits.len(), reset, |ui, row, i| {
            let local = if index == 0 {
                &self.local[i]
            } else {
                &LocalMatch::Missing
            };
            draw_result_row(
                ui,
                row,
                &hits[i],
                i,
                local.index(),
                index,
                matches!(local, LocalMatch::Ambiguous),
            )
            .map(|a| a.in_queue(i, self.local.iter().map(LocalMatch::index)))
        })
    }

    fn search_bar(&mut self, ui: &mut Ui, r: Rect, glass: bool, reduced: bool) {
        let button_width = if r.width() < 420. { 74. } else { 100. };
        let field = rect(
            r.left(),
            r.top(),
            r.width() - button_width - 12.,
            r.height(),
        );
        let button = rect(r.right() - button_width, r.top(), button_width, r.height());
        let id = ui.make_persistent_id("qq-query");
        if std::mem::take(&mut self.focus_input) {
            use egui::text::{CCursor, CCursorRange};
            ui.memory_mut(|m| m.request_focus(id));
            let mut state = TextEdit::load_state(ui.ctx(), id).unwrap_or_default();
            state.cursor.set_char_range(Some(CCursorRange::two(
                CCursor::new(0),
                CCursor::new(self.query.chars().count()),
            )));
            TextEdit::store_state(ui.ctx(), id, state);
        }
        let mut rejected = reject_key_paste(ui, id);
        if rejected {
            self.discard_results();
            self.query.clear();
            TextEdit::store_state(ui.ctx(), id, Default::default());
            self.state = SearchState::Invalid(KEY_WARNING);
        }
        let cy = field.center().y;
        if glass {
            crate::glass::surface(ui, field, 23., PANEL, if reduced { 0. } else { 0.38 });
        } else {
            ui.painter().rect_filled(field, 23., PANEL);
        }
        draw(ui, field.left() + 24., cy, 21., S::Search, DIM);
        let edit = rect(
            field.left() + 44.,
            field.top(),
            field.width() - 84.,
            field.height(),
        );
        let input = ui.place(
            edit,
            TextEdit::singleline(&mut self.query)
                .id(id)
                .char_limit(2048)
                .font(font(16., 0))
                .frame(false)
                .margin(Margin::ZERO)
                .vertical_align(Align::Center)
                .text_color(FG)
                .hint_text(
                    RichText::new(if edit.width() < 312. {
                        "搜歌或粘贴链接"
                    } else {
                        "搜索歌曲、歌手或专辑，粘贴 QQ 音乐链接"
                    })
                    .color(QUIET),
                )
                .min_size(edit.size())
                .desired_width(edit.width()),
        );
        let border = if input.has_focus() { ACC } else { pale(20) };
        ui.painter()
            .rect_stroke(field, 23., Stroke::new(1_f32, border), StrokeKind::Inside);
        if input.changed() {
            self.discard_results();
            if contains_key(&self.query) {
                zeroize::Zeroize::zeroize(&mut self.query);
                input.surrender_focus();
                TextEdit::store_state(ui.ctx(), id, Default::default());
                self.state = SearchState::Invalid(KEY_WARNING);
                ui.ctx().request_repaint();
                rejected = true;
            }
        }
        if !self.query.is_empty()
            && icon(
                ui,
                field.right() - 22.,
                cy,
                18.,
                S::SearchBoxClear,
                DIM,
                "清空搜索",
            )
        {
            self.query.clear();
            self.discard_results();
            input.request_focus();
        }
        let busy = matches!(self.state, SearchState::Pending);
        let enabled = !busy && !self.query.trim().is_empty();
        let response = enabled.then(|| hit(ui, button, "search-qq"));
        let hover = response
            .as_ref()
            .is_some_and(|r| r.hovered() || r.has_focus());
        let fill = if hover {
            Color32::from_rgb(170, 202, 255)
        } else if enabled {
            ACC
        } else {
            Color32::from_rgb(44, 58, 80)
        };
        if glass {
            crate::glass::capsule(ui, button, fill);
        } else {
            ui.painter().rect_filled(button, 23., fill);
        }
        txt(
            ui,
            button.center(),
            Align2::CENTER_CENTER,
            if busy {
                if self.queued.is_some() {
                    "等待中"
                } else {
                    "搜索中"
                }
            } else if self.query.contains("://") {
                "识别链接"
            } else {
                "搜索"
            },
            15.,
            1,
            if enabled { BASE } else { ACC },
            button.width() - 8.,
        );
        let enter = input.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
        if !busy && !rejected && (response.is_some_and(|r| r.clicked()) || enter) {
            self.submit(ui.ctx(), self.query.clone());
            if matches!(self.state, SearchState::Invalid(_) | SearchState::Link(_)) {
                TextEdit::store_state(ui.ctx(), id, Default::default());
            }
        }
    }

    fn empty(&mut self, ui: &mut Ui, r: Rect, has_lists: bool, glass: bool) -> Option<Action> {
        use Shortcut::*;
        let loading = matches!(self.state, SearchState::Pending);
        let (heading, detail, actions): (&str, &str, &[Shortcut]) = match &self.state {
            SearchState::Pending if self.queued.is_some() => (
                "已排队，等待上一次搜索结束",
                "再次提交可替换等待中的关键词。",
                &[Cancel],
            ),
            SearchState::Pending => ("正在搜索 QQ 音乐", "正在获取公开搜索建议…", &[Cancel]),
            SearchState::Invalid(KEY_WARNING) => {
                ("请在个人助手中授权", KEY_WARNING, &[Authorize, Edit])
            }
            SearchState::Invalid(reason) => ("请检查搜索内容", reason, &[Edit]),
            SearchState::Failed(error) => ("未能完成搜索", error, &[Retry, Edit]),
            SearchState::Ready => (
                "没有找到相关结果",
                "公开搜索只提供部分建议，试试缩短歌名或换用歌手名。",
                &[Edit, Lyrics],
            ),
            SearchState::Idle if self.query.contains("://") => (
                "按回车识别分享链接",
                "支持 QQ 音乐的歌曲、歌单、歌手和专辑直达链接。",
                &[],
            ),
            SearchState::Idle => (
                "搜索 QQ 音乐",
                "无需登录即可搜歌、查歌词。匹配到本地文件后可直接播放。",
                if has_lists {
                    &[Lyrics, Lists, Authorize]
                } else {
                    &[Lyrics, Authorize]
                },
            ),
            SearchState::Link(_) => return None,
        };
        let x = r.center().x;
        let art = r.height() >= 226.;
        let show_actions = !actions.is_empty();
        let block = 54. + if show_actions { 53. } else { 0. } + if art { 94. } else { 0. };
        let top = r.top() + (r.height() - block).max(0.) * 0.43;
        if art {
            let c = pos2(x - 4., top + 38.);
            let p = ui.painter();
            if glass {
                crate::vinyl::draw_disc(
                    ui,
                    c,
                    40.,
                    0.,
                    [
                        [0.13, 0.75, 0.48],
                        [0.10, 0.62, 0.74],
                        [0.17, 0.28, 0.46],
                        [0.10, 0.26, 0.41],
                    ],
                );
                p.circle_stroke(c, 40., Stroke::new(1_f32, pale(25)));
            } else {
                p.circle_filled(c, 38., PANEL);
                for radius in [24., 29., 34.] {
                    p.circle_stroke(c, radius, Stroke::new(1_f32, pale(18)));
                }
                p.circle_filled(c, 18., Color32::from_rgb(48, 68, 100));
                draw(ui, c.x, c.y, 21., S::Music2, ACC);
            }
            let lens = c + vec2(25., 22.);
            if glass {
                crate::glass::capsule(
                    ui,
                    Rect::from_center_size(lens, Vec2::splat(38.)),
                    Color32::from_rgba_unmultiplied(43, 57, 76, 222),
                );
            } else {
                p.circle_filled(lens, 19., BASE);
            }
            if loading {
                ui.place(
                    Rect::from_center_size(lens, Vec2::splat(26.)),
                    Spinner::new().size(24.).color(ACC),
                );
            } else {
                draw(ui, lens.x, lens.y, 26., S::Search, ACC);
            }
        }
        let y = top + if art { 107. } else { 13. };
        txt(
            ui,
            pos2(x, y),
            Align2::CENTER_CENTER,
            heading,
            18.,
            1,
            FG,
            r.width(),
        );
        txt(
            ui,
            pos2(x, y + 30.),
            Align2::CENTER_CENTER,
            detail,
            14.,
            0,
            DIM,
            r.width(),
        );
        if !show_actions {
            return None;
        }
        let n = actions.len() as f32;
        let gap = 10.;
        let width = ((r.width() + gap) / n - gap).min(124.);
        let left = x - (n * (width + gap) - gap) * 0.5;
        for (i, action) in actions.iter().enumerate() {
            let (title, symbol) = match action {
                Lyrics => ("查找歌词", S::Music1),
                Lists => ("我的歌单", S::Playlist),
                Authorize => ("个人授权", S::Key),
                Retry => ("重新搜索", S::Refresh),
                Edit => ("修改搜索", S::Search),
                Cancel => ("停止等待", S::Close1),
            };
            let button = rect(left + i as f32 * (width + gap), y + 58., width, 36.);
            if !pill(ui, button, (width >= 108.).then_some(symbol), title, false) {
                continue;
            }
            ui.ctx().request_repaint();
            match action {
                Lyrics => {
                    let keyword = self.query.trim();
                    let title = if validate_keyword(keyword).is_ok() {
                        keyword
                    } else {
                        ""
                    };
                    return Some(Action::Lyrics(
                        Hit {
                            numeric_id: None,
                            mid: String::new(),
                            title: title.into(),
                            artist: String::new(),
                            album: String::new(),
                        },
                        None,
                    ));
                }
                Lists => self.section = 1,
                Authorize => {
                    self.personal.open_authorization();
                    self.section = 2;
                }
                Retry => self.submit(ui.ctx(), self.query.clone()),
                Edit => self.focus_search(),
                Cancel => {
                    self.discard_results();
                    self.focus_search();
                }
            }
        }
        None
    }
}

enum Shortcut {
    Lyrics,
    Lists,
    Authorize,
    Retry,
    Edit,
    Cancel,
}

pub(crate) const KEY_WARNING: &str = "请在个人授权中填写 Key，搜索框里的内容已清除。";

pub(crate) fn contains_key(s: &str) -> bool {
    s.as_bytes()
        .windows(4)
        .any(|word| word.eq_ignore_ascii_case(b"qmk-"))
}

// Block a mistaken paste before TextEdit can draw it or add it to undo history.
pub(crate) fn reject_key_paste(ui: &mut Ui, id: Id) -> bool {
    if !ui.memory(|m| m.has_focus(id)) {
        return false;
    }
    ui.input_mut(|i| {
        let count = i.events.len();
        i.events
            .retain(|event| !matches!(event, Event::Paste(s) | Event::Text(s) if contains_key(s)));
        i.events.len() != count
    })
}

fn validate_keyword(s: &str) -> Result<(), &'static str> {
    if s.is_empty() {
        Err("请输入歌名、歌手或专辑，也可以粘贴 QQ 音乐分享链接。")
    } else if contains_key(s) {
        Err(KEY_WARNING)
    } else if s.matches("://").nth(1).is_some() {
        Err("一次请只粘贴一个 QQ 音乐分享链接。")
    } else if s.contains("://") || s.starts_with("//") {
        Err("只支持 QQ 音乐的歌曲、专辑、歌手或歌单直达链接。")
    } else if s.chars().any(char::is_control) || s.chars().count() > 120 {
        Err("关键词限 120 个字符，请使用单行文字。")
    } else {
        Ok(())
    }
}

fn search_list(name: String, hits: &[Hit]) -> QqList {
    QqList::new(
        name,
        hits.iter()
            .map(|hit| QqSong {
                mid: hit.mid.clone(),
                title: hit.title.clone(),
                artist: hit.artist.clone(),
                album: hit.album.clone(),
                ..Default::default()
            })
            .collect(),
    )
}

// Only an identical ordered snapshot is a duplicate. A changed version,
// different track order or new search result is allowed its own list.
fn existing_list(lists: &[QqList], name: &str, hits: &[Hit]) -> Option<usize> {
    lists.iter().position(|list| {
        list.name == name
            && list.songs.len() == hits.len()
            && list.songs.iter().zip(hits).all(|(song, hit)| {
                song.mid == hit.mid
                    && song.title == hit.title
                    && song.artist == hit.artist
                    && song.album == hit.album
            })
    })
}

fn rows<T>(
    ui: &mut Ui,
    area: Rect,
    id: &'static str,
    n: usize,
    reset: bool,
    mut paint: impl FnMut(&mut Ui, Rect, usize) -> Option<T>,
) -> Option<T> {
    if area.height() < 2. || area.width() < 2. {
        return None;
    }
    let mut selected = None;
    ui.painter()
        .hline(area.x_range(), area.top(), Stroke::new(1_f32, pale(18)));
    ui.scope_builder(
        UiBuilder::new()
            .id_salt(id)
            .max_rect(area)
            .layout(Layout::top_down(Align::Min)),
        |ui| {
            ui.set_clip_rect(ui.clip_rect().intersect(area));
            ui.spacing_mut().item_spacing.y = 2.;
            let mut scroll = ScrollArea::vertical().id_salt(id).auto_shrink([false; 2]);
            if reset {
                scroll = scroll.vertical_scroll_offset(0.);
            }
            scroll.show_rows(ui, 64., n, |ui, visible| {
                for i in visible {
                    let (_, slot) = ui.allocate_space(vec2(ui.available_width(), 64.));
                    if let Some(a) = paint(ui, slot, i) {
                        selected = Some(a)
                    }
                }
            });
        },
    );
    selected
}

fn result_row(
    ui: &mut Ui,
    r: Rect,
    item: &Hit,
    index: usize,
    local: Option<usize>,
    category: usize,
) -> Option<Action> {
    draw_result_row(ui, r, item, index, local, category, false)
}

fn draw_result_row(
    ui: &mut Ui,
    r: Rect,
    item: &Hit,
    index: usize,
    local: Option<usize>,
    category: usize,
    ambiguous: bool,
) -> Option<Action> {
    let y = r.center().y;
    let compact = r.width() < 480.;
    let narrow_actions = r.width() < 700. && category == 0;
    let icon_link = narrow_actions || compact;
    let external = rect(
        r.right() - if icon_link { 44. } else { 110. },
        y - 18.,
        if icon_link { 38. } else { 102. },
        36.,
    );
    let play = rect(external.left() - 100., y - 18., 96., 36.);
    let lyrics_width = if narrow_actions { 36. } else { 64. };
    let lyric = rect(play.left() - lyrics_width - 6., y - 18., lyrics_width, 36.);
    let content = rect(
        r.left(),
        r.top(),
        if category == 0 {
            lyric.left()
        } else {
            external.left()
        } - r.left(),
        r.height(),
    );
    let row_action = if ambiguous {
        "多个本地文件符合条件。存为歌单后可选择版本，点击此处打开官网。"
    } else if local.is_some() {
        "播放本地文件"
    } else if item.mid.is_empty() {
        "查询 QQ 音乐"
    } else {
        "打开 QQ 音乐官方页面"
    };
    let row = hit(ui, content, ("qq-title", index))
        .on_hover_text(format!("{}\n{}\n{}", item.title, item.artist, row_action));
    let link = hit(ui, external, ("qq-link", index)).on_hover_text(if item.mid.is_empty() {
        "在 QQ 音乐搜索"
    } else {
        "播放权限和歌词由 QQ 音乐官网提供"
    });
    if category == 0 {
        let response = hit(ui, lyric, ("qq-find-lyrics", index))
            .on_hover_text("按 QQ 歌曲标识查逐字歌词或按曲名查 LRC");
        let color = if response.hovered() || response.has_focus() {
            ACC
        } else {
            DIM
        };
        if narrow_actions {
            draw(ui, lyric.center().x, y, 18., S::QuotationMarks, color);
        } else {
            txt(
                ui,
                lyric.center(),
                Align2::CENTER_CENTER,
                "找歌词",
                14.,
                0,
                color,
                60.,
            );
        }
        if response.clicked() {
            return Some(Action::Lyrics(item.clone(), local));
        }
    }
    let button = (category == 0).then(|| hit(ui, play, ("qq-play", index)));
    let play_hover = button
        .as_ref()
        .is_some_and(|b| b.hovered() || b.has_focus());
    let focused =
        row.hovered() || row.has_focus() || link.hovered() || link.has_focus() || play_hover;
    if focused {
        ui.painter().rect_filled(r, 12., pale(12));
    }
    let start = r.left() + if compact { 10. } else { 52. };
    if !compact {
        txt(
            ui,
            pos2(r.left() + 22., y),
            Align2::CENTER_CENTER,
            format!("{:02}", index + 1),
            13.,
            0,
            QUIET,
            36.,
        );
    }
    let album = r.width() >= 772. && !item.album.is_empty();
    let end = if album {
        r.left() + r.width() * 0.46
    } else {
        content.right()
    };
    label(
        ui,
        start,
        y - 11.,
        &item.title,
        16.,
        1,
        FG,
        end - start - 12.,
    );
    let artist_x = if ambiguous {
        label(
            ui,
            start,
            y + 12.,
            "本地有多个版本",
            13.,
            1,
            ACC,
            end - start - 12.,
        );
        start + 102.
    } else {
        start
    };
    label(
        ui,
        artist_x,
        y + 12.,
        if category == 1 {
            "歌手"
        } else if item.artist.is_empty() {
            "未知歌手"
        } else {
            &item.artist
        },
        13.,
        0,
        DIM,
        end - artist_x - 12.,
    );
    if album {
        label(
            ui,
            end + 4.,
            y,
            &item.album,
            14.,
            0,
            DIM,
            content.right() - end - 18.,
        );
    }
    if let Some(i) = local {
        if play_hover {
            ui.painter()
                .rect_filled(play, 18., Color32::from_rgb(43, 59, 85));
        }
        draw(ui, play.left() + 16., y, 16., S::PlayFill, ACC);
        label(ui, play.left() + 30., y, "本地播放", 14., 1, ACC, 64.);
        if row.clicked() || button.is_some_and(|b| b.clicked()) {
            return Some(Action::Play(i));
        }
    } else if category == 0 {
        let b = button.unwrap();
        label(
            ui,
            play.left() + 9.,
            y,
            "个人曲库",
            14.,
            0,
            if play_hover { ACC } else { DIM },
            82.,
        );
        if b.on_hover_text("在个人服务器上按歌名和歌手查找").clicked() {
            return Some(Action::Server(item.title.clone(), item.artist.clone()));
        }
    }
    let tint = if link.hovered() || link.has_focus() {
        ACC
    } else {
        DIM
    };
    if !icon_link {
        label(
            ui,
            external.left() + 6.,
            y,
            if item.mid.is_empty() {
                "搜索歌曲"
            } else if category == 0 {
                "官方页面"
            } else {
                "官方详情"
            },
            14.,
            0,
            tint,
            64.,
        );
    }
    draw(
        ui,
        external.right() - 18.,
        y,
        18.,
        if item.mid.is_empty() {
            S::Search
        } else {
            S::OpenWithOtherApp
        },
        tint,
    );
    if link.clicked() || (local.is_none() && row.clicked()) {
        let target = match category {
            1 => Share::Singer(item.mid.clone()),
            2 => Share::Album(item.mid.clone()),
            _ => Share::Song(item.mid.clone()),
        }
        .url();
        return Some(if target.is_empty() {
            Action::Search(format!("{} {}", item.title, item.artist))
        } else {
            Action::Open(target)
        });
    }
    None
}

fn normalized(s: &str) -> String {
    s.chars()
        .filter(|c| !c.is_whitespace())
        .map(|c| match c {
            '！'..='～' => char::from_u32(c as u32 - 0xfee0).unwrap_or(c),
            _ => c,
        })
        .flat_map(char::to_lowercase)
        .collect()
}

fn artists(s: &str) -> Vec<String> {
    let mut names: Vec<_> = normalized(s)
        .split(['/', '、', ',', '&', ';', '|'])
        .filter(|v| !v.is_empty())
        .map(str::to_owned)
        .collect();
    names.sort_unstable();
    names
}

fn shared_song(mid: &str, lists: &[QqList]) -> Hit {
    // Resolve metadata from a user's own imports without forwarding a share URL.
    let song = lists
        .iter()
        .flat_map(|list| &list.songs)
        .find(|song| song.mid == mid && !song.title.is_empty());
    Hit {
        mid: mid.into(),
        numeric_id: mid.parse().ok().filter(|&i| i > 0),
        title: song.map(|s| s.title.clone()).unwrap_or_default(),
        artist: song.map(|s| s.artist.clone()).unwrap_or_default(),
        album: song.map(|s| s.album.clone()).unwrap_or_default(),
    }
}

#[cfg(test)]
fn local_matches(hits: &[Hit], tracks: &[Track]) -> Vec<Option<(usize, PathBuf)>> {
    match_songs(hits, tracks)
        .into_iter()
        .map(|m| match m {
            LocalMatch::Unique(i, path) => Some((i, path)),
            _ => None,
        })
        .collect()
}

fn match_songs(hits: &[Hit], tracks: &[Track]) -> Vec<LocalMatch> {
    let mut wanted: HashMap<String, Vec<_>> = HashMap::new();
    for (i, song) in hits.iter().enumerate() {
        let names = artists(&song.artist);
        if !names.is_empty() && !song.title.trim().is_empty() {
            wanted.entry(normalized(&song.title)).or_default().push((
                i,
                names,
                normalized(&song.album),
            ));
        }
    }
    let mut matches = vec![LocalMatch::Missing; hits.len()];
    if wanted.is_empty() {
        return matches;
    }
    for (index, track) in tracks.iter().enumerate() {
        let Some(candidates) = wanted.get(&normalized(&track.title)) else {
            continue;
        };
        let names = artists(&track.artist);
        let local_album = normalized(&track.album);
        for (i, artist, album) in candidates {
            if *artist != names || (!album.is_empty() && *album != local_album) {
                continue;
            }
            // All surviving tracks meet the same criteria for this hit. Never
            // let a third copy turn an ambiguous result back into a single match.
            matches[*i] = match matches[*i] {
                LocalMatch::Missing => LocalMatch::Unique(index, track.path.clone()),
                _ => LocalMatch::Ambiguous,
            };
        }
    }
    matches
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Hit {
        Hit {
            numeric_id: None,
            mid: "sample".into(),
            title: "测试歌曲".into(),
            artist: "甲 / 乙".into(),
            album: "原版".into(),
        }
    }

    #[test]
    fn matching_prefers_the_same_album_and_skips_ties() {
        let track = Track {
            title: "测试歌曲".into(),
            artist: "乙、甲".into(),
            album: "原版".into(),
            ..Track::default()
        };
        let other = Track {
            album: "合集".into(),
            ..track.clone()
        };
        let tracks = [other, track.clone(), track];
        assert_eq!(
            local_matches(&[sample()], &tracks[..2])[0]
                .as_ref()
                .map(|p| p.0),
            Some(1)
        );
        assert!(local_matches(&[sample()], &tracks)[0].is_none());
    }

    #[test]
    fn rejects_other_version_even_if_only_match() {
        for album in ["现场", "重制版", "未知专辑", ""] {
            let track = Track {
                title: "测试歌曲".into(),
                artist: "甲 / 乙".into(),
                album: album.into(),
                ..Default::default()
            };
            assert!(local_matches(&[sample()], &[track])[0].is_none());
        }
    }
    #[test]
    fn shared_links_never_become_search_requests() {
        let mut page = QqView::default();
        for text in [
            "https://y.qq.com/n/ryqq/songDetail/abc1?from=test",
            "https://other.invalid/test",
        ] {
            page.submit(&Context::default(), text.into());
            assert!(page.active.is_none());
        }
    }

    #[test]
    fn late_reply_after_input_change_is_ignored() {
        let (tx, result) = mpsc::channel();
        let mut page = QqView {
            active: Some(Request {
                query: "原查询".into(),
                result,
            }),
            query: "新查询".into(),
            ..Default::default()
        };
        tx.send(Ok([vec![sample()], vec![], vec![]])).unwrap();
        page.poll(&Context::default());
        assert!(page.hits.iter().all(Vec::is_empty) && page.active.is_none());
        assert!(matches!(page.state, SearchState::Idle));
    }

    #[test]
    fn replacing_waiting_query_and_switching_to_link_never_dispatches_stale_work() {
        let ctx = Context::default();
        let (tx, result) = mpsc::channel();
        let mut page = QqView {
            active: Some(Request {
                query: "甲".into(),
                result,
            }),
            ..Default::default()
        };
        for keyword in ["乙", "丙"] {
            page.submit(&ctx, keyword.into());
            assert_eq!(page.queued.as_deref(), Some(keyword));
        }
        page.submit(&ctx, "甲".into());
        assert!(page.queued.is_none() && matches!(page.state, SearchState::Pending));
        page.submit(&ctx, "丁".into());
        page.submit(
            &ctx,
            "https://i2.y.qq.com/a/playlist/37?from=example".into(),
        );
        assert!(page.queued.is_none());
        tx.send(Err("旧请求失败".into())).unwrap();
        page.poll(&ctx);
        assert!(page.active.is_none());
        assert!(matches!(page.state, SearchState::Link(Share::Playlist(37))));
        assert_eq!(page.query, "https://y.qq.com/n/ryqq/playlist/37");
    }

    #[test]
    fn stopped_waiting_and_resubmission_are_distinct_even_for_same_keyword() {
        let ctx = Context::default();
        for stopped in [true, false] {
            let (tx, result) = mpsc::channel();
            let mut page = QqView {
                active: Some(Request {
                    query: "歌手".into(),
                    result,
                }),
                ..Default::default()
            };
            page.submit(&ctx, "歌手".into());
            if stopped {
                page.discard_results();
            }
            tx.send(Ok([vec![], vec![sample()], vec![]])).unwrap();
            page.poll(&ctx);
            assert!(page.active.is_none());
            assert_eq!(page.query, "歌手");
            if stopped {
                assert!(matches!(page.state, SearchState::Idle));
                assert!(page.hits.iter().all(Vec::is_empty));
            } else {
                assert!(matches!(page.state, SearchState::Ready));
                assert_eq!(page.category, 1);
                assert_eq!(page.reset_scroll, [true; 3]);
            }
        }
    }

    #[test]
    fn invalid_public_queries_never_reach_the_worker() {
        for s in [
            "",
            "  ",
            "QmK-example",
            "a\nb",
            "//other.invalid/a",
            &"甲".repeat(121),
        ] {
            assert!(validate_keyword(s.trim()).is_err());
        }
        assert!(validate_keyword(&"甲".repeat(120)).is_ok());
        let mut page = QqView::default();
        page.submit(&Context::default(), "QmK-example".into());
        assert!(page.active.is_none() && page.query.is_empty());
        assert!(matches!(page.state, SearchState::Invalid(KEY_WARNING)));
    }

    #[test]
    fn saved_search_preserves_versions_and_repeated_rows() {
        let mut hits = [
            sample(),
            Hit {
                mid: "b".into(),
                ..sample()
            },
            sample(),
        ];
        let lists = [search_list("已存搜索".into(), &hits)];
        assert_eq!(lists[0].songs.len(), 3);
        assert_eq!(lists[0].songs[0].album, "原版");
        assert_eq!(existing_list(&lists, "已存搜索", &hits), Some(0));
        hits.swap(0, 1);
        assert!(existing_list(&lists, "已存搜索", &hits).is_none());
        hits.swap(0, 1);
        hits[0].album = "新版".into();
        assert!(existing_list(&lists, "已存搜索", &hits).is_none());
    }

    // Drive the same egui interactions as the desktop. Restrict keyboard
    // submissions to a local share parser; never spin up a network worker.
    fn frame(
        ctx: &Context,
        page: &mut QqView,
        events: Vec<Event>,
        tracks: &[Track],
        lists: &[QqList],
    ) -> (Option<Action>, HashMap<String, Pos2>) {
        let area = rect(0., 0., 658., 308.);
        let mut action = None;
        let out = ctx.run(
            RawInput {
                screen_rect: Some(area),
                events,
                ..Default::default()
            },
            |ctx| {
                CentralPanel::default().frame(Frame::NONE).show(ctx, |ui| {
                    if let Some(value) = page.show(ui, area, tracks, lists, true, false) {
                        action = Some(value);
                    }
                });
            },
        );
        let mut labels = HashMap::new();
        for shape in out.shapes {
            if let Shape::Text(t) = shape.shape {
                let bounds = t.visual_bounding_rect();
                if shape.clip_rect.expand(3.).contains_rect(bounds) {
                    labels.insert(t.galley.text().to_owned(), bounds.center());
                }
            }
        }
        (action, labels)
    }

    fn click(pos: Pos2) -> Vec<Event> {
        let press = |pressed| Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        };
        vec![Event::PointerMoved(pos), press(true), press(false)]
    }

    #[test]
    fn first_use_shortcuts_and_rejected_paste_are_local_actions() {
        let ctx = Context::default();
        crate::design::setup(&ctx);
        let mut page = QqView::default();
        let (_, labels) = frame(&ctx, &mut page, vec![], &[], &[]);
        let (action, _) = frame(&ctx, &mut page, click(labels["查找歌词"]), &[], &[]);
        assert!(matches!(action, Some(Action::Lyrics(item, None)) if item.title.is_empty()));
        page.focus_search();
        let _ = frame(&ctx, &mut page, vec![], &[], &[]);
        let (_, labels) = frame(
            &ctx,
            &mut page,
            vec![Event::Paste("QmK-example".into())],
            &[],
            &[],
        );
        assert!(page.query.is_empty() && matches!(page.state, SearchState::Invalid(KEY_WARNING)));
        assert!(labels.keys().all(|text| !contains_key(text)));
        let (action, _) = frame(&ctx, &mut page, click(labels["个人授权"]), &[], &[]);
        assert!(action.is_none() && page.active.is_none() && page.section == 2);
    }

    #[test]
    fn empty_reply_and_interrupted_search_have_distinct_recovery_actions() {
        let ctx = Context::default();
        crate::design::setup(&ctx);
        for interrupted in [true, false] {
            let (tx, result) = mpsc::channel();
            let mut page = QqView {
                active: Some(Request {
                    query: "甲".into(),
                    result,
                }),
                query: "甲".into(),
                state: SearchState::Pending,
                ..Default::default()
            };
            if !interrupted {
                tx.send(Ok(Default::default())).unwrap();
            }
            drop(tx);
            let (_, labels) = frame(&ctx, &mut page, vec![], &[], &[]);
            assert!(labels.contains_key("修改搜索"));
            assert_eq!(labels.contains_key("重新搜索"), interrupted);
            assert_eq!(labels.contains_key("没有找到相关结果"), !interrupted);
            assert!(page.active.is_none());
        }
    }

    #[test]
    fn enter_identifies_share_and_the_lyrics_action_keeps_its_song_id() {
        let ctx = Context::default();
        crate::design::setup(&ctx);
        let mut page = QqView::default();
        page.select_section(3);
        page.focus_search();
        let (_, controls) = frame(&ctx, &mut page, vec![], &[], &[]);
        for label in ["导入歌单", "个人授权", "查找歌词", "听歌报告"] {
            assert!(
                controls.contains_key(label),
                "missing {label} in {controls:?}"
            );
        }
        let events = vec![
            Event::Paste("https://i2.y.qq.com/a/song/Ab7?ref=example".into()),
            Event::Key {
                key: Key::Enter,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: Modifiers::NONE,
            },
        ];
        let (_, controls) = frame(&ctx, &mut page, events, &[], &[]);
        assert!(page.active.is_none());
        assert_eq!(page.query, "https://y.qq.com/n/ryqq/songDetail/Ab7");
        let events = click(controls["找逐字歌词"]);
        let (action, _) = frame(&ctx, &mut page, events, &[], &[]);
        assert!(matches!(action, Some(Action::Lyrics(song, None)) if song.mid == "Ab7"));
    }

    #[test]
    fn ambiguous_results_offer_save_and_open_the_existing_list_without_resaving() {
        let ctx = Context::default();
        crate::design::setup(&ctx);
        let mut page = QqView {
            query: "测试歌曲".into(),
            state: SearchState::Ready,
            hits: [vec![sample()], vec![sample()], vec![sample()]],
            ..Default::default()
        };
        let tracks = ["一", "二", "三"].map(|path| Track {
            path: path.into(),
            title: sample().title,
            artist: sample().artist,
            album: sample().album,
            ..Default::default()
        });
        let (_, labels) = frame(&ctx, &mut page, vec![], &tracks, &[]);
        assert!(labels.contains_key("本地有多个版本") && !labels.contains_key("本地播放"));
        let (action, _) = frame(&ctx, &mut page, click(labels["存为歌单"]), &tracks, &[]);
        let Some(Action::Save(list)) = action else {
            panic!("save did not produce a list")
        };
        let lists = [list];
        let (_, labels) = frame(&ctx, &mut page, vec![], &tracks, &lists);
        let (action, _) = frame(&ctx, &mut page, click(labels["查看歌单"]), &tracks, &lists);
        assert!(action.is_none() && page.section == 1);
    }

    #[test]
    fn shared_song_uses_only_exact_user_imports_and_can_keep_a_bare_mid() {
        let list = [QqList::new(
            "收藏".into(),
            vec![QqSong {
                mid: "a9".into(),
                title: "示例".into(),
                artist: "歌手甲".into(),
                ..Default::default()
            }],
        )];
        assert_eq!(shared_song("a9", &list).title, "示例");
        let unknown = shared_song("A9", &list);
        assert!(unknown.title.is_empty());
        assert_eq!(unknown.mid, "A9");
        assert_eq!(shared_song("232", &[]).numeric_id, Some(232));
    }

    #[test]
    fn queue_maps_selected_row_after_unmatched_and_repeated_entries() {
        let source = [Some(4), None, Some(9), Some(4), Some(6)];
        let action = Action::Play(4).in_queue(3, source.into_iter());
        let Action::Queue { slot, tracks } = action else {
            panic!("no playlist")
        };
        assert_eq!(slot, 2);
        assert_eq!(tracks, [4, 9, 4, 6]);
    }
}
