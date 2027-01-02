//! Public catalog and user-owned QQ Music playlists.
#[path = "qq_collection.rs"]
mod collection;
#[path = "qq_home.rs"]
mod home;
#[path = "qq_phone.rs"]
mod phone;
#[path = "qq_public_list.rs"]
mod public_list;
#[path = "qq_ranks.rs"]
mod ranks;
#[cfg(test)]
#[path = "qq_search_tests.rs"]
mod search_tests;
#[path = "qq_song_menu.rs"]
mod song_menu;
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
use luma_core::library::ServerBinding;
use std::{
    collections::{HashMap, HashSet},
    path::PathBuf,
    sync::{
        Arc,
        mpsc::{self, Receiver, TryRecvError},
    },
    thread,
};

pub enum Action {
    Account,
    AddToQueue {
        song: QqSong,
        next: bool,
    },
    Favorite(QqSong),
    MyPlaylists,
    Daily,
    Browse(Share, String),
    Quality,
    Play(usize),
    OnlineList(i64),
    OnlineSong {
        songs: Vec<QqSong>,
        slot: usize,
    },
    Lyrics(Hit, Option<usize>),
    Import,
    Export(usize),
    Search(String),
    Server(String, String),
    Refresh(i64),
    ChooseServer {
        list: usize,
        row: usize,
    },
    RestoreServers(usize),
    MixedQueue {
        list: usize,
        row: Option<usize>,
        playable: Vec<(usize, Option<usize>)>,
    },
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
    result: Receiver<qqmeta::Batch<qqmeta::Results>>,
}

#[derive(Default)]
struct MoreSongs {
    page: i64,
    answer: Option<Receiver<qqmeta::Batch<Vec<Hit>>>>,
    boundaries: Vec<usize>,
    failed: Option<String>,
}
impl MoreSongs {
    fn first(n: usize, more: bool) -> Self {
        Self {
            page: if more && n > 0 { 2 } else { 0 },
            boundaries: vec![0, n],
            ..Self::default()
        }
    }
    fn request(&mut self, ctx: &Context, query: &str) {
        if self.answer.is_some()
            || self.page < 2
            || self.page > 50
            || validate_keyword(query).is_err()
            || contains_key(query)
        {
            return;
        }
        let (tx, rx) = mpsc::channel();
        let key = query.to_owned();
        let wake = ctx.clone();
        let page = self.page;
        self.failed = None;
        if thread::Builder::new()
            .name("Luma QQ search page".into())
            .spawn(move || {
                let result = crate::qq_native::song_search(&key, page);
                if tx.send(result).is_ok() {
                    wake.request_repaint();
                }
            })
            .is_ok()
        {
            self.answer = Some(rx);
        } else {
            self.failed = Some("暂时无法继续加载".into());
        }
    }
    fn poll(&mut self, rows: &mut Vec<Hit>) {
        let Some(rx) = &self.answer else { return };
        let reply = match rx.try_recv() {
            Ok(v) => v,
            Err(TryRecvError::Empty) => return,
            Err(_) => Err("加载已中断，请重试".to_string()),
        };
        self.answer = None;
        match reply {
            Ok((items, more)) => {
                let len = items.len();
                self.failed = None;
                let duplicate = (more || len == 30)
                    && self.boundaries.windows(2).any(|pair| {
                        rows.get(pair[0]..pair[1]).is_some_and(|prior| {
                            prior
                                .iter()
                                .map(|s| &s.mid)
                                .eq(items.iter().map(|s| &s.mid))
                        })
                    });
                if len == 0 || duplicate {
                    self.page = 0;
                    return;
                }
                rows.extend(items);
                self.boundaries.push(rows.len());
                self.page = if !more || self.page >= 50 {
                    0
                } else {
                    self.page + 1
                };
            }
            Err(reason) => self.failed = Some(reason),
        }
    }
    fn control(&self, ui: &mut Ui, row: Rect) -> bool {
        let rect = center(row.center().x, row.center().y, 150., 34.);
        if self.answer.is_some() {
            Spinner::new().size(18.).paint_at(ui, rect);
            false
        } else {
            if let Some(error) = &self.failed {
                label(
                    ui,
                    row.left(),
                    row.center().y,
                    error,
                    TYPE_META,
                    WEIGHT_REGULAR,
                    DIM,
                    rect.left() - row.left() - 8.,
                );
            }
            pill(
                ui,
                rect,
                None,
                if self.failed.is_some() {
                    "重试"
                } else {
                    "加载更多歌曲"
                },
                false,
            )
        }
    }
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
    playing: Option<song_menu::Current>,
    account: Option<String>,
    detail: Option<public_list::Detail>,
    feed: crate::qq_feed::Feed,
    phone: phone::Phone,
    albums: crate::qq_feed::Albums,
    ranks: ranks::Ranks,
    collection: collection::Collection,
    query: String,
    focus_input: bool,
    state: SearchState,
    active: Option<Request>,
    more: MoreSongs,
    queued: Option<String>,
    hits: qqmeta::Results,
    category: usize,
    local: Vec<LocalMatch>,
    share_list_count: usize,
    index_size: usize,
    reset_scroll: [bool; 3],
    hero_rect: Option<Rect>,
}

/// Reserve the same now-playing banner used by the local library above the
/// QQ 音乐 recommendation feed. It stays proportional so compact windows
/// still show the first recommendation rows below it.
fn hero_regions(content: Rect) -> (Rect, Rect) {
    let height = (content.height() * 0.28 + 24.).clamp(136., 214.);
    let banner = rect(
        content.left(),
        content.top(),
        content.width(),
        height.min(content.width() * 0.31).round(),
    );
    let mut feed = content;
    feed.min.y = banner.bottom() + (banner.height() * 0.10).clamp(14., 22.);
    (banner, feed)
}

/// The QQ page keeps its controls and feed in one bounded column. Without a
/// cap, a 4K window stretches four recommendation tiles into posters and the
/// now-playing strip into a banner with almost no content.
const PAGE_MAX_WIDTH: f32 = 1840.;

fn page_rect(r: Rect) -> Rect {
    if r.width() <= PAGE_MAX_WIDTH {
        return r;
    }
    rect(
        r.center().x - PAGE_MAX_WIDTH * 0.5,
        r.top(),
        PAGE_MAX_WIDTH,
        r.height(),
    )
}

impl QqView {
    pub(crate) fn sample_radio(&mut self) {
        if crate::qq_catalog_port::enabled() {
            self.feed.source = crate::qq_feed::SongSource::Radio;
        }
    }
    pub(crate) fn sample_counts(&self) -> (usize, usize, usize) {
        (
            self.feed.lists().len(),
            self.feed.songs().len(),
            self.hits[0].len(),
        )
    }
    pub fn landing() -> Self {
        Self {
            section: 4,
            ..Default::default()
        }
    }
    /// The banner rect reserved by the last `show` call, if the recommendation
    /// feed is visible and a song is in focus. The shell paints the shared
    /// now-playing hero there.
    pub fn take_hero(&mut self) -> Option<Rect> {
        self.hero_rect.take()
    }
    pub fn set_playback(&mut self, mid: Option<&str>, playing: bool) {
        self.playing = mid.map(|v| song_menu::Current {
            mid: Id::new(v),
            playing,
        });
    }
    pub fn set_account(&mut self, name: Option<String>) {
        if self.account != name {
            self.detail = None;
            self.account = name;
        }
    }
    pub fn open_daily(&mut self, list: QqList) {
        self.detail = Some(public_list::Detail::daily(list));
    }
    pub fn open_works(&mut self, share: Share, title: String) {
        if matches!(share, Share::Album(_) | Share::Singer(_)) {
            self.detail = Some(public_list::Detail::works(share, title));
        }
    }
    pub fn open_personal(&mut self, id: i64, title: String) {
        if id > 0 {
            self.detail = Some(public_list::Detail::personal(id, title));
        }
    }
    pub fn open_list(&mut self, id: i64) {
        if id > 0 {
            // Keep the originating tab and its scroll offset for Back.
            self.detail = Some(public_list::Detail::new(id));
        }
    }
    pub fn server_ready(&mut self, ready: &Arc<HashSet<ServerBinding>>) {
        self.collection.server_ready(ready);
    }
    pub fn remember_version(
        &mut self,
        list: &QqList,
        row: usize,
        choice: crate::library::QqBinding,
    ) {
        self.collection.remember_binding(list, row, choice);
    }
    pub fn library_changed(&mut self) {
        self.collection.invalidate();
        self.local.clear();
        if matches!(self.state, SearchState::Link(_)) {
            self.hits[0].clear();
        }
    }
    pub fn dialog_open(&self) -> bool {
        self.detail.is_none() && self.section == 1 && self.collection.dialog_open()
    }
    pub fn focus_search(&mut self) {
        self.select_section(0);
        self.focus_input = true;
    }
    pub fn select_list(&mut self, i: usize) {
        self.select_section(1);
        self.collection.select(i);
    }
    pub fn select_section(&mut self, n: usize) {
        self.detail = None;
        self.section = match n {
            0 | 1 | 3 | 4 => n,
            _ => 4,
        };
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
        let identifier = match &s {
            Share::Song(mid) | Share::Album(mid) | Share::Singer(mid) => mid.clone(),
            Share::Playlist(id) => id.to_string(),
        };
        let compact = r.height() < 148.;
        let line = if compact { 26. } else { 32. };
        label(
            ui,
            x,
            y + 15.,
            title,
            TYPE_EMPTY_TITLE,
            WEIGHT_BOLD,
            FG,
            r.width(),
        );
        label(
            ui,
            x,
            y + 15. + line,
            format!("{kind}编号  {identifier}"),
            TYPE_UI,
            WEIGHT_REGULAR,
            DIM,
            r.width(),
        );
        let top = y + line * 2. + if compact { 6. } else { 12. };
        let width = ((r.width() - 24.) / 4.).clamp(70., 142.);
        let slot = |i: f32| rect(x + i * (width + 8.), top, width, 35.);
        let detail = match (&s, item) {
            (Share::Song(mid), Some(song)) => {
                let matched = self.local[0].index();
                if pill(
                    ui,
                    slot(0.),
                    (width >= 104.).then_some(S::PlayFill),
                    "播放",
                    true,
                ) {
                    let recording = imported_song(mid, lists)
                        .cloned()
                        .unwrap_or_else(|| QqSong {
                            mid: mid.clone(),
                            ..Default::default()
                        });
                    return Some(Action::OnlineSong {
                        songs: vec![recording],
                        slot: 0,
                    });
                }
                if pill(ui, slot(1.), None, "找逐字歌词", false) {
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
                share_button(ui, slot(if matched.is_some() { 3. } else { 2. }), &s);
                if matches!(self.local[0], LocalMatch::Ambiguous) {
                    "本地有多个版本，请在关联歌词时选择文件。"
                } else {
                    "按歌曲编号查找逐字歌词，预览后可关联本地文件。"
                }
            }
            (Share::Playlist(id), _) => {
                if pill(
                    ui,
                    slot(0.),
                    (width >= 104.).then_some(S::Playlist),
                    "查看歌单",
                    true,
                ) {
                    return Some(Action::OnlineList(*id));
                }
                share_button(ui, slot(1.), &s);
                "打开后可逐首播放或保存到本机歌单。"
            }
            _ => {
                let label = if matches!(s, Share::Album(_)) {
                    "查看专辑"
                } else {
                    "歌手作品"
                };
                if pill(ui, slot(0.), None, label, true) {
                    return Some(Action::Browse(s.clone(), String::new()));
                }
                share_button(ui, slot(1.), &s);
                "进入歌曲列表可直接播放或保存到本机歌单。"
            }
        };
        if r.bottom() - top >= 71. {
            label(
                ui,
                x,
                top + 60.,
                detail,
                TYPE_UI,
                WEIGHT_REGULAR,
                DIM,
                r.width(),
            );
        }
        None
    }

    /// Home-page and in-page submissions share one worker and one replaceable slot.
    pub fn submit(&mut self, ctx: &Context, query: String) {
        self.select_section(0);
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
        self.more = Default::default();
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
                let response = std::panic::catch_unwind(|| qqmeta::first_page(&keyword))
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
                Ok((hits, more)) => {
                    self.state = SearchState::Ready;
                    self.reset_scroll = [true; 3];
                    self.category = hits.iter().position(|g| !g.is_empty()).unwrap_or(0);
                    self.more = MoreSongs::first(hits[0].len(), more);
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
        background: bool,
        current: bool,
    ) -> Option<Action> {
        self.poll(ui.ctx());
        self.more.poll(&mut self.hits[0]);
        self.albums.poll(ui.ctx());
        self.hero_rect = None;
        ui.scope_builder(
            UiBuilder::new()
                .id_salt("qq-search-page")
                .max_rect(r)
                .layout(Layout::top_down(Align::Min)),
            |ui| {
                ui.set_clip_rect(ui.clip_rect().intersect(r));
                // A custom background image already supplies the page surface;
                // painting BASE here would hide it behind the QQ view.
                if !background {
                    ui.painter().rect_filled(r, 0, BASE);
                }
                let page = page_rect(r);
                let x = page.left();
                let y = page.top();
                let right = page.right();
                let compact = r.height() < 510.;
                let compact_width = r.width() < 405.;
                let action_width = if compact_width { 80. } else { 116. };
                let account_width = if compact_width {
                    114.
                } else if self.account.is_some() {
                    170.
                } else {
                    148.
                };
                let import_x = right - account_width - 8. - action_width;
                let quality_x = import_x - 8. - 94.;
                let title_right = if r.width() >= 530. {
                    quality_x
                } else {
                    import_x
                };
                let tabs_y = y + if compact { 40. } else { 52. };
                let tabs_height = if compact { 36. } else { 38. };
                page_title(ui, x, y, "QQ 音乐", (title_right - 22. - x).max(0.));
                let pill_y = y + 1.;
                if pill(
                    ui,
                    rect(right - account_width, pill_y, account_width, CONTROL_HEIGHT),
                    (!compact_width).then_some(S::ContactsCircleFill),
                    match self.account.as_deref() {
                        None => "登录 QQ 音乐",
                        Some(name) if name.trim().is_empty() => "QQ 音乐账号",
                        Some(name) => name,
                    },
                    false,
                ) {
                    return Some(Action::Account);
                }
                if pill(
                    ui,
                    rect(import_x, pill_y, action_width, CONTROL_HEIGHT),
                    (!compact_width).then_some(S::Import),
                    "导入歌单",
                    false,
                ) {
                    return Some(Action::Import);
                }
                if r.width() >= 530.
                    && pill(
                        ui,
                        rect(quality_x, pill_y, 94., CONTROL_HEIGHT),
                        Some(S::SoundWave),
                        "音质",
                        false,
                    )
                {
                    return Some(Action::Quality);
                }
                // The page sections share the segmented glass track used by
                // the settings page instead of growing a second tab style.
                let order = [4usize, 0, 3, 1];
                let names = ["推荐", "搜索", "排行榜", "本机歌单"];
                let mut picked = order
                    .iter()
                    .position(|value| *value == self.section)
                    .unwrap_or(0);
                // Wide enough for the four-character label on every tab; a
                // narrower page shrinks the track instead of truncating labels.
                let tab_width = page.width().min(384.);
                let tab_rect = rect(x, tabs_y, tab_width, tabs_height);
                if glass {
                    crate::glass::segmented_track(ui, "qq-section-tabs", tab_rect, reduced);
                } else {
                    ui.painter().rect(
                        tab_rect,
                        tabs_height * 0.5,
                        PANEL.blend(pale(8)),
                        Stroke::new(1_f32, pale(18)),
                        StrokeKind::Inside,
                    );
                }
                let mut tab_ui = ui.new_child(
                    UiBuilder::new()
                        .id_salt("qq-section-tabs")
                        .max_rect(tab_rect)
                        .layout(Layout::left_to_right(Align::Center)),
                );
                let tabs = miuix::GlassTabRow::new(&mut picked, &names)
                    .segmented(true)
                    .width(tab_rect.width())
                    .height(tabs_height)
                    .tab_gap(0.)
                    .track_color(Color32::TRANSPARENT)
                    .indicator_color(ACC.gamma_multiply(0.24))
                    .stroke(false)
                    .surface_alpha(0.)
                    .dynamic_color(true)
                    .shadow(false);
                if tab_ui.add(tabs).changed() {
                    self.select_section(order[picked]);
                }
                if self.section == 4
                    && self.account.is_some()
                    && self.detail.is_none()
                    && right - tab_rect.right() >= 192.
                {
                    let y = tabs_y + (tabs_height - CONTROL_HEIGHT_COMPACT) * 0.5;
                    if pill(
                        ui,
                        rect(right - 190., y, 91., CONTROL_HEIGHT_COMPACT),
                        None,
                        "每日推荐",
                        false,
                    ) {
                        return Some(Action::Daily);
                    }
                    if pill(
                        ui,
                        rect(right - 91., y, 91., CONTROL_HEIGHT_COMPACT),
                        None,
                        "我的歌单",
                        false,
                    ) {
                        return Some(Action::MyPlaylists);
                    }
                }
                let gap = if compact { SPACE_12 } else { SPACE_16 };
                let top = tabs_y + tabs_height + gap;
                let content = rect(x, top, page.width(), page.bottom() - top);
                if let Some(detail) = &mut self.detail {
                    self.feed.poll(ui.ctx());
                    return match detail.show(
                        ui,
                        content,
                        &self.feed,
                        self.playing,
                        &mut self.albums,
                    ) {
                        Some(public_list::Event::Back) => {
                            self.detail = None;
                            ui.ctx().request_repaint();
                            None
                        }
                        Some(public_list::Event::Send(action)) => Some(action),
                        None => None,
                    };
                }
                if self.section == 4 {
                    if current {
                        let (banner, feed) = hero_regions(content);
                        self.hero_rect = Some(banner);
                        return phone::show(
                            ui,
                            feed,
                            &mut self.phone,
                            self.playing,
                            &mut self.albums,
                        );
                    }
                    return phone::show(
                        ui,
                        content,
                        &mut self.phone,
                        self.playing,
                        &mut self.albums,
                    );
                }
                if self.section == 3 {
                    if let Some((id, title)) = self.ranks.show(ui, content) {
                        self.detail = Some(public_list::Detail::chart(id, title));
                        ui.ctx().request_repaint();
                    }
                    return None;
                }
                if self.section == 1 {
                    return self
                        .collection
                        .show(ui, content, tracks, lists, &mut self.albums);
                }
                let bar = rect(
                    x,
                    top,
                    page.width(),
                    if compact {
                        INPUT_HEIGHT_COMPACT
                    } else {
                        INPUT_HEIGHT
                    },
                );
                self.search_bar(ui, bar, glass, reduced);
                let top = bar.bottom() + gap;
                let body = rect(x, top, page.width(), page.bottom() - top);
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
            let tab = rect(start, r.top(), tab_width, CONTROL_HEIGHT_SMALL);
            let resp = hit(ui, tab, ("qq-type", index));
            if resp.clicked() {
                self.category = index;
            }
            let on = self.category == index;
            if on || resp.hovered() || resp.has_focus() {
                ui.painter().rect_filled(
                    tab,
                    RADIUS_CARD,
                    if on { OPTION_SELECTED } else { pale(13) },
                );
            }
            if resp.has_focus() {
                focus_ring(ui, tab, RADIUS_CARD);
            }
            txt(
                ui,
                tab.center(),
                Align2::CENTER_CENTER,
                format!("{kind}  {len}"),
                TYPE_UI,
                WEIGHT_MEDIUM,
                if on { ACC } else { DIM },
                tab_width - 4.,
            );
            start += tab_width + SPACE_8;
        }
        let index = self.category;
        let hits = &self.hits[index];
        if index == 0 {
            let save = rect(r.right() - 96., r.top(), 96., CONTROL_HEIGHT_SMALL);
            let matched = self.local.iter().filter(|m| m.index().is_some()).count();
            let duplicates = self
                .local
                .iter()
                .filter(|m| matches!(m, LocalMatch::Ambiguous))
                .count();
            let mut summary_right = save.left() - SPACE_8;
            if summary_right - start >= 132.
                && let Some(slot) = hits.iter().position(|row| valid_mid(&row.mid))
            {
                let play = rect(summary_right - 111., r.top(), 111., CONTROL_HEIGHT_SMALL);
                if pill(ui, play, Some(S::PlayFill), "播放全部", true) {
                    return Some(Action::OnlineSong {
                        songs: search_songs(hits),
                        slot,
                    });
                }
                summary_right = play.left() - SPACE_8;
            }
            if (matched > 0 || duplicates > 0) && summary_right - start >= 92. {
                let summary = if duplicates > 0 && summary_right - start >= 219. {
                    format!("本地匹配 {matched} 首  ·  {duplicates} 首有多个版本")
                } else if matched == 0 {
                    format!("{duplicates} 首有多个版本")
                } else {
                    format!("本地匹配 {matched} 首")
                };
                txt(
                    ui,
                    pos2(summary_right - 4., save.center().y),
                    Align2::RIGHT_CENTER,
                    summary,
                    TYPE_META,
                    WEIGHT_REGULAR,
                    DIM,
                    summary_right - start - 8.,
                );
            }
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
        let top = r.top() + CONTROL_HEIGHT_SMALL + SPACE_8;
        let area = rect(r.left(), top, r.width(), r.height() - (top - r.top()));
        // A category keeps its own scroll offset until a new search completes.
        let id = [
            "qq-results-songs",
            "qq-results-singers",
            "qq-results-albums",
        ][index];
        let reset = std::mem::take(&mut self.reset_scroll[index]);
        let count = hits.len() + usize::from(index == 0 && self.more.page > 0);
        let mut fetch = false;
        let result = rows(ui, area, id, count, reset, |ui, row, i| {
            if i == hits.len() {
                fetch = self.more.control(ui, row);
                return None;
            }
            let local = if index == 0 {
                &self.local[i]
            } else {
                &LocalMatch::Missing
            };
            let cover = if index != 1 {
                self.albums.show(ui.ctx(), &hits[i].album_mid)
            } else {
                None
            };
            let kind = match index {
                1 => ResultKind::Singer,
                2 => ResultKind::Album(cover),
                _ => {
                    ResultKind::Catalog(cover, matches!(local, LocalMatch::Ambiguous), self.playing)
                }
            };
            result_row(
                ui,
                row,
                song_menu::Item::Search(&hits[i]),
                i,
                local.index(),
                kind,
                || search_songs(hits),
            )
            .map(|a| a.in_queue(i, self.local.iter().map(LocalMatch::index)))
        });
        if fetch {
            self.more.request(ui.ctx(), &self.query);
        }
        result
    }

    fn search_bar(&mut self, ui: &mut Ui, r: Rect, glass: bool, reduced: bool) {
        let button_width = if r.width() < 420. { 74. } else { 100. };
        let field = rect(
            r.left(),
            r.top(),
            r.width() - button_width - SPACE_12,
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
        let field_hot = ui.rect_contains_pointer(field);
        if glass {
            crate::glass::surface(
                ui,
                "qq-search",
                field,
                RADIUS_CAPSULE,
                if field_hot {
                    PANEL.blend(pale(10))
                } else {
                    PANEL
                },
                if reduced { 0. } else { 0.36 },
            );
        } else {
            ui.painter().rect(
                field,
                RADIUS_CAPSULE,
                PANEL,
                Stroke::new(1_f32, pale(20)),
                StrokeKind::Inside,
            );
        }
        let surface_hit = ui
            .interact(field, id.with("surface"), Sense::CLICK)
            .on_hover_cursor(CursorIcon::Text);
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
                .font(font(TYPE_INPUT, WEIGHT_REGULAR))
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
        if surface_hit.clicked() {
            input.request_focus();
        }
        let icon_tint = if input.has_focus() {
            crate::design::focus_ring(ui, field, RADIUS_CAPSULE);
            ACC
        } else if field_hot {
            FG
        } else {
            DIM
        };
        draw(
            ui,
            field.left() + 24.,
            cy,
            ICON_MEDIUM,
            S::Search,
            icon_tint,
        );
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
                ICON_BUTTON,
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
            ACC.lerp_to_gamma(FG, 0.3)
        } else if enabled {
            ACC
        } else {
            OPTION_SELECTED
        };
        if glass {
            crate::glass::capsule(ui, button, fill);
        } else {
            ui.painter().rect_filled(button, RADIUS_CAPSULE, fill);
        }
        if response.as_ref().is_some_and(Response::has_focus) {
            focus_ring(ui, button, RADIUS_CAPSULE);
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
            TYPE_ROW,
            WEIGHT_MEDIUM,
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
            SearchState::Invalid(KEY_WARNING) => ("这段内容无法搜索", KEY_WARNING, &[Edit]),
            SearchState::Invalid(reason) => ("请检查搜索内容", reason, &[Edit]),
            SearchState::Failed(error) => ("未能完成搜索", error, &[Retry, Edit]),
            SearchState::Ready => (
                "没有找到相关结果",
                "没找到相关歌曲，试试缩短歌名或换用歌手名。",
                &[Edit, Lyrics],
            ),
            SearchState::Idle if self.query.contains("://") => (
                "按回车识别分享链接",
                "支持 QQ 音乐的歌曲、歌单、歌手和专辑直达链接。",
                &[],
            ),
            SearchState::Idle => (
                "搜索 QQ 音乐",
                "输入歌名、歌手或专辑，也可以直接粘贴 QQ 音乐分享链接。",
                if has_lists {
                    &[Lyrics, Lists]
                } else {
                    &[Lyrics]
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
                p.circle_filled(c, 18., OPTION_SELECTED);
                draw(ui, c.x, c.y, 21., S::MusicNote, ACC);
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
            TYPE_EMPTY_TITLE,
            WEIGHT_MEDIUM,
            FG,
            r.width(),
        );
        txt(
            ui,
            pos2(x, y + 30.),
            Align2::CENTER_CENTER,
            detail,
            TYPE_UI,
            WEIGHT_REGULAR,
            DIM,
            r.width(),
        );
        if !show_actions {
            return None;
        }
        let n = actions.len() as f32;
        let gap = SPACE_12;
        let width = ((r.width() + gap) / n - gap).min(124.);
        let left = x - (n * (width + gap) - gap) * 0.5;
        for (i, action) in actions.iter().enumerate() {
            let (title, symbol) = match action {
                Lyrics => ("查找歌词", S::Music),
                Lists => ("本机歌单", S::Playlist),
                Retry => ("重新搜索", S::Refresh),
                Edit => ("修改搜索", S::Search),
                Cancel => ("停止等待", S::Close),
            };
            let button = rect(
                left + i as f32 * (width + gap),
                y + 58.,
                width,
                CONTROL_HEIGHT,
            );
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
                            album_mid: String::new(),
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
    Retry,
    Edit,
    Cancel,
}

pub(crate) const KEY_WARNING: &str =
    "搜索框不支持授权 Key，内容已清除。请粘贴歌名、歌手或 QQ 音乐链接。";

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
    QqList::new(name, search_songs(hits))
}

fn search_song(hit: &Hit) -> QqSong {
    QqSong {
        mid: hit.mid.clone(),
        title: hit.title.clone(),
        artist: hit.artist.clone(),
        album: hit.album.clone(),
        album_mid: crate::qq_cover::clean_album_mid(&hit.album_mid),
        ..Default::default()
    }
}

fn search_songs(hits: &[Hit]) -> Vec<QqSong> {
    hits.iter().map(search_song).collect()
}

// A QQ MID is playable only when the queue can accept it (see qq_lineup).
pub(super) fn valid_mid(mid: &str) -> bool {
    (1..=64).contains(&mid.len()) && mid.bytes().all(|b| b.is_ascii_alphanumeric())
}

// Slot indices address the unfiltered list the caller plays, so the first
// playable song is not necessarily slot zero.
pub(super) fn first_playable_slot(songs: &[QqSong]) -> Option<usize> {
    songs.iter().position(|song| valid_mid(&song.mid))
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

// Rect::intersects includes a shared edge, even when no pixels can be painted.
fn row_visible(ui: &Ui, row: Rect) -> bool {
    ui.is_visible() && row.intersect(ui.clip_rect()).is_positive()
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
            let row_height = 54.;
            let pad = (crate::design::DOCK_CLEARANCE / row_height).ceil() as usize;
            scroll.show_rows(ui, row_height, n + pad, |ui, visible| {
                for i in visible {
                    let (_, slot) = ui.allocate_space(vec2(ui.available_width(), row_height));
                    if i >= n || !row_visible(ui, slot) {
                        continue;
                    }
                    // allocate_space already advanced by the show_rows stride.
                    // A push_id scope would add item_spacing a second time.
                    let mut row_ui = ui.new_child(
                        UiBuilder::new()
                            .id_salt(("qq-result-row", i))
                            .max_rect(slot),
                    );
                    if let Some(a) = paint(&mut row_ui, slot, i) {
                        selected = Some(a)
                    }
                }
            });
        },
    );
    selected
}

fn copied(ui: &Ui, id: Id) -> bool {
    let now = ui.input(|i| i.time);
    ui.data(|data| data.get_temp::<f64>(id))
        .is_some_and(|until| until > now)
}

fn copy_share(ui: &Ui, id: Id, share: &Share) {
    let url = share.url();
    if !url.is_empty() {
        ui.ctx().copy_text(url);
        let until = ui.input(|i| i.time) + 1.6;
        ui.data_mut(|data| data.insert_temp(id, until));
        ui.ctx().request_repaint();
        ui.ctx()
            .request_repaint_after(std::time::Duration::from_millis(1610));
    }
}

fn share_button(ui: &mut Ui, r: Rect, share: &Share) {
    let id = ui.make_persistent_id(("copied", share));
    let caption = if copied(ui, id) {
        "已复制"
    } else {
        "复制分享"
    };
    if pill(
        ui,
        r,
        (r.width() >= 104.).then_some(S::Copy),
        caption,
        false,
    ) {
        copy_share(ui, id, share);
    }
}

enum ResultKind {
    /// Saved lists can explicitly prefer a matched file.
    Song(Option<TextureId>),
    /// A catalog row plays the selected platform's version on the title.
    Catalog(Option<TextureId>, bool, Option<song_menu::Current>),
    Singer,
    Album(Option<TextureId>),
}

// Build a snapshot only for a QQ play click. The original position identifies
// an occurrence even when another row has the same MID or no MID at all.
fn online_song(
    item: song_menu::Fields<'_>,
    slot: usize,
    songs: impl FnOnce() -> Vec<QqSong>,
) -> Action {
    if item.mid.is_empty() {
        Action::Search(format!("{} {}", item.title, item.artist))
    } else {
        Action::OnlineSong {
            songs: songs(),
            slot,
        }
    }
}

// Match egui's on_hover_text layout while formatting only open tooltips.
fn hover_text(response: Response, text: impl FnOnce() -> String) -> Response {
    response.on_hover_ui(|ui| {
        ui.set_max_width(ui.spacing().tooltip_width);
        ui.add(Label::new(text()));
    })
}

fn result_row(
    ui: &mut Ui,
    r: Rect,
    source: song_menu::Item<'_>,
    index: usize,
    local: Option<usize>,
    kind: ResultKind,
    songs: impl FnOnce() -> Vec<QqSong>,
) -> Option<Action> {
    let item = source.fields();
    let song = matches!(kind, ResultKind::Song(_) | ResultKind::Catalog(..));
    let ambiguous = matches!(kind, ResultKind::Catalog(_, true, _));
    let compact = r.width() < 480.;
    let metrics = RowMetrics::new(r, compact, RowTrailing::MenuOnly);
    let y = r.center().y;
    let row = metrics.row(r, r);
    let mut current = None;
    let menu = if let ResultKind::Catalog(_, _, now) = kind
        && !item.mid.is_empty()
    {
        if let Some(action) =
            song_menu::show_at(ui, r, index, now.is_some(), source, metrics.menu_x)
        {
            return Some(action);
        }
        current = now.and_then(|playing| playing.status(item.mid));
        true
    } else {
        false
    };
    let primary_online = matches!(kind, ResultKind::Catalog(..)) && !item.mid.is_empty();
    let art = match kind {
        ResultKind::Catalog(cover, _, _) | ResultKind::Album(cover) => cover,
        ResultKind::Song(cover) => cover,
        _ => None,
    };
    let right = if menu {
        metrics.menu_x - SPACE_24
    } else {
        row.right() - SPACE_12
    };
    let external_width = if compact { 36. } else { 104. };
    let external = rect(
        right - external_width,
        y - CONTROL_HEIGHT_SMALL * 0.5,
        external_width,
        CONTROL_HEIGHT_SMALL,
    );
    let cloud = song && local.is_none();
    let play_width = if !song {
        0.
    } else if cloud {
        36.
    } else {
        104.
    };
    let play = rect(
        external.left() - if song { SPACE_4 } else { 0. } - play_width,
        y - CONTROL_HEIGHT_SMALL * 0.5,
        play_width,
        CONTROL_HEIGHT_SMALL,
    );
    let lyric_width = if song {
        if compact { 36. } else { 92. }
    } else {
        0.
    };
    let lyric = rect(
        if song {
            play.left() - SPACE_4 - lyric_width
        } else {
            external.left()
        },
        y - CONTROL_HEIGHT_SMALL * 0.5,
        lyric_width,
        CONTROL_HEIGHT_SMALL,
    );
    let content_right = if song { lyric.left() } else { external.left() };
    let content = rect(
        row.left(),
        row.top(),
        (content_right - row.left()).max(0.),
        row.height(),
    );
    if let Some(tint) = row_highlight(false, false, ui.rect_contains_pointer(row)) {
        ui.painter().rect_filled(row, RADIUS_ROW, tint);
    }
    let row_action = if local.is_some() && !primary_online {
        "播放本地文件"
    } else if item.mid.is_empty() {
        "查询 QQ 音乐"
    } else if ambiguous {
        "播放 QQ 音乐版本。存为歌单后可选择本地版本。"
    } else if song {
        "从这首歌开始播放 QQ 音乐"
    } else {
        "查看歌曲列表"
    };
    let row_hit = hover_text(hit(ui, content, ("qq-title", index)), || {
        format!("{}\n{}\n{}", item.title, item.artist, row_action)
    });
    txt(
        ui,
        pos2(metrics.number_x, y),
        Align2::CENTER_CENTER,
        format!("{:02}", index + 1),
        TYPE_META,
        WEIGHT_REGULAR,
        QUIET,
        34.,
    );
    let cover = metrics.cover(y);
    if let Some(art) = art {
        home::row_cover(ui, cover, art);
    } else {
        let hue = item.mid.bytes().fold(0usize, |a, b| a + b as usize) % 5;
        ui.painter().rect_filled(
            cover,
            RADIUS_SMALL,
            Color32::from_rgb(44 + hue as u8 * 6, 55, 78 + hue as u8 * 4),
        );
        draw(
            ui,
            cover.center().x,
            y,
            metrics.cover_size * 0.51,
            S::Music,
            pale(168),
        );
    }
    let text_right = content.right() - SPACE_12;
    let text_w = (text_right - metrics.title_x).max(1.);
    let album = text_w >= 420. && !item.album.is_empty();
    let title_end = if album {
        metrics.title_x + text_w * 0.44
    } else {
        text_right
    };
    label(
        ui,
        metrics.title_x,
        y - 9.,
        item.title,
        TYPE_ROW,
        WEIGHT_MEDIUM,
        if current.is_some() { ACC } else { FG },
        (title_end - metrics.title_x - SPACE_12).max(1.),
    );
    let artist_x = if ambiguous {
        label(
            ui,
            metrics.title_x,
            y + 10.,
            "本地有多个版本",
            TYPE_CAPTION,
            WEIGHT_MEDIUM,
            ACC,
            (title_end - metrics.title_x - SPACE_12).max(1.),
        );
        metrics.title_x + 104.
    } else {
        metrics.title_x
    };
    label(
        ui,
        artist_x,
        y + 10.,
        if matches!(kind, ResultKind::Singer) {
            "歌手"
        } else if item.artist.is_empty() {
            "未知歌手"
        } else {
            item.artist
        },
        TYPE_CAPTION,
        WEIGHT_REGULAR,
        DIM,
        (title_end - artist_x - SPACE_8).max(1.),
    );
    if album {
        label(
            ui,
            title_end + SPACE_8,
            y,
            item.album,
            TYPE_UI,
            WEIGHT_REGULAR,
            DIM,
            (text_right - title_end - SPACE_8).max(1.),
        );
    }
    if song {
        let response = if compact {
            let r = hit(ui, lyric, ("qq-find-lyrics", index))
                .on_hover_text("按 QQ 歌曲标识查逐字歌词或按曲名查 LRC");
            let color = if r.hovered() || r.has_focus() {
                ACC
            } else {
                DIM
            };
            if r.hovered() || r.has_focus() {
                ui.painter()
                    .rect_filled(lyric, lyric.height() * 0.5, pale(43));
            }
            draw(
                ui,
                lyric.center().x,
                y,
                ICON_BUTTON,
                S::QuotationMarks,
                color,
            );
            r
        } else {
            pill_response(ui, lyric, Some(S::QuotationMarks), "找歌词", false)
                .on_hover_text("按 QQ 歌曲标识查逐字歌词或按曲名查 LRC")
        };
        if response.clicked() {
            return Some(Action::Lyrics(source.lyrics_hit(), local));
        }
    }
    if let Some(i) = local {
        let play_hit = pill_response(ui, play, Some(S::PlayFill), "本地播放", false)
            .on_hover_text("播放本地文件");
        if (!primary_online && row_hit.clicked()) || play_hit.clicked() {
            return Some(Action::Play(i));
        }
    } else if song {
        let play_hit =
            hit(ui, play, ("qq-play", index)).on_hover_text("在个人服务器上按歌名和歌手查找");
        let hot = play_hit.hovered() || play_hit.has_focus();
        if hot {
            ui.painter()
                .rect_filled(play, play.height() * 0.5, pale(43));
        }
        draw(
            ui,
            play.center().x,
            y,
            ICON_BUTTON,
            S::Cloud,
            if hot { ACC } else { DIM },
        );
        if play_hit.clicked() {
            return Some(Action::Server(
                item.title.to_owned(),
                item.artist.to_owned(),
            ));
        }
    }
    let copied_id = ui.make_persistent_id(("copied-result", index, item.mid));
    let external_text = if item.mid.is_empty() {
        "搜索歌曲"
    } else if song {
        "播放"
    } else if copied(ui, copied_id) {
        "已复制"
    } else {
        "复制分享"
    };
    let external_icon = if item.mid.is_empty() {
        S::Search
    } else if current == Some(true) {
        S::SoundWave
    } else if song {
        S::PlayFill
    } else {
        S::Copy
    };
    let external_hint = if item.mid.is_empty() {
        "在 QQ 音乐搜索"
    } else if song {
        "从这首歌开始播放 QQ 音乐"
    } else {
        "复制分享链接"
    };
    let external_clicked = if compact {
        let r = hit(ui, external, ("qq-link", index)).on_hover_text(external_hint);
        let hot = r.hovered() || r.has_focus();
        let tint = if hot || primary_online { ACC } else { DIM };
        if hot {
            ui.painter()
                .rect_filled(external, external.height() * 0.5, pale(43));
        }
        draw(ui, external.center().x, y, ICON_BUTTON, external_icon, tint);
        r.clicked()
    } else {
        pill_response(ui, external, Some(external_icon), external_text, false)
            .on_hover_text(external_hint)
            .clicked()
    };
    if row_hit.has_focus() {
        focus_ring(ui, row, RADIUS_ROW);
    }
    if external_clicked || ((local.is_none() || primary_online) && row_hit.clicked()) {
        if !song && item.mid.is_empty() {
            return Some(Action::Search(item.title.to_owned()));
        }
        let target = match kind {
            ResultKind::Singer => Share::Singer(item.mid.to_owned()),
            ResultKind::Album(_) => Share::Album(item.mid.to_owned()),
            ResultKind::Song(_) | ResultKind::Catalog(..) => {
                return Some(online_song(item, index, songs));
            }
        };
        if row_hit.clicked() {
            return Some(Action::Browse(target, item.title.to_owned()));
        }
        copy_share(ui, copied_id, &target);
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

fn imported_song<'a>(mid: &str, lists: &'a [QqList]) -> Option<&'a QqSong> {
    lists
        .iter()
        .flat_map(|list| &list.songs)
        .find(|song| song.mid == mid && !song.title.is_empty())
}

fn shared_song(mid: &str, lists: &[QqList]) -> Hit {
    // Resolve metadata from a user's own imports without forwarding a share URL.
    let song = imported_song(mid, lists);
    Hit {
        mid: mid.into(),
        album_mid: String::new(),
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
            album_mid: String::new(),
            numeric_id: None,
            mid: "sample".into(),
            title: "测试歌曲".into(),
            artist: "甲 / 乙".into(),
            album: "原版".into(),
        }
    }

    #[test]
    fn result_rows_move_one_point_across_a_virtual_row_boundary() {
        let ctx = Context::default();
        let area = rect(0., 0., 750., 168.);
        let positions = [54., 55., 56.].map(|offset| {
            let mut painted = Vec::new();
            let _ = ctx.run(
                RawInput {
                    screen_rect: Some(area),
                    ..Default::default()
                },
                |ctx| {
                    CentralPanel::default().frame(Frame::NONE).show(ctx, |ui| {
                        let salt = Id::new("scroll-results");
                        let mut state = scroll_area::State::default();
                        state.offset.y = offset;
                        state.store(ctx, ui.id().with(salt).with(salt));
                        painted.clear();
                        rows(ui, area, "scroll-results", 1000, false, |_, slot, i| {
                            painted.push((i, slot.top()));
                            None::<()>
                        });
                    });
                },
            );
            painted
        });
        // Row 0 touches the top at 54, row 4 touches the bottom at 56.
        // Neither should submit any work without visible pixels.
        assert_eq!(
            positions,
            [
                vec![(1, 2.), (2, 58.), (3, 114.)],
                vec![(1, 1.), (2, 57.), (3, 113.)],
                vec![(1, 0.), (2, 56.), (3, 112.)],
            ]
        );
    }

    #[test]
    fn result_rows_keep_original_indices_when_parent_clips_the_scroll_area() {
        let ctx = Context::default();
        let area = rect(0., 0., 750., 640.);
        let mut painted = Vec::new();
        let _ = ctx.run(
            RawInput {
                screen_rect: Some(area),
                ..Default::default()
            },
            |ctx| {
                CentralPanel::default().frame(Frame::NONE).show(ctx, |ui| {
                    ui.set_clip_rect(rect(0., 144., 750., 46.));
                    painted.clear();
                    rows(ui, area, "clipped-results", 1000, false, |_, _, i| {
                        painted.push(i);
                        None::<()>
                    });
                });
            },
        );
        assert_eq!(painted, [2, 3]);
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
        tx.send(Ok(([vec![sample()], vec![], vec![]], false)))
            .unwrap();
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
            tx.send(Ok(([vec![], vec![sample()], vec![]], false)))
                .unwrap();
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
    pub(super) fn frame(
        ctx: &Context,
        page: &mut QqView,
        events: Vec<Event>,
        tracks: &[Track],
        lists: &[QqList],
    ) -> (Option<Action>, HashMap<String, Pos2>) {
        frame_with(ctx, page, events, tracks, lists, false)
    }

    fn frame_with(
        ctx: &Context,
        page: &mut QqView,
        events: Vec<Event>,
        tracks: &[Track],
        lists: &[QqList],
        current: bool,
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
                    if let Some(value) =
                        page.show(ui, area, tracks, lists, true, false, false, current)
                    {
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

    pub(super) fn click(pos: Pos2) -> Vec<Event> {
        let press = |pressed| Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        };
        vec![Event::PointerMoved(pos), press(true), press(false)]
    }

    // Exercise real row hit targets. Multiple rows can have the same caption.
    pub(super) fn click_label(
        label: &str,
        occurrence: usize,
        mut show: impl FnMut(&mut Ui, Rect) -> Option<Action>,
    ) -> Action {
        let ctx = Context::default();
        crate::design::setup(&ctx);
        let area = rect(0., 0., 980., 580.);
        let mut render = |events| {
            let mut action = None;
            let output = ctx.run(
                RawInput {
                    screen_rect: Some(area),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    CentralPanel::default().frame(Frame::NONE).show(ctx, |ui| {
                        if let Some(a) = show(ui, area) {
                            action = Some(a);
                        }
                    });
                },
            );
            (action, output.shapes)
        };
        let (idle, shapes) = render(Vec::new());
        assert!(idle.is_none());
        let pos = shapes
            .into_iter()
            .filter_map(|shape| {
                let Shape::Text(t) = shape.shape else {
                    return None;
                };
                let bounds = t.visual_bounding_rect();
                (t.galley.text() == label && shape.clip_rect.contains(bounds.center()))
                    .then_some(bounds.center())
            })
            .nth(occurrence)
            .unwrap_or_else(|| panic!("missing {label} #{occurrence}"));
        render(click(pos)).0.expect("no row action")
    }

    #[test]
    fn online_search_keeps_missing_and_repeated_rows_separate_from_local_play() {
        let hits = vec![
            sample(),
            Hit {
                mid: String::new(),
                title: "无编号".into(),
                ..sample()
            },
            sample(),
        ];
        let expected = search_songs(&hits);
        let mut page = QqView {
            hits: [hits, vec![sample()], vec![sample()]],
            local: vec![
                LocalMatch::Unique(8, "a".into()),
                LocalMatch::Missing,
                LocalMatch::Unique(8, "a".into()),
            ],
            ..Default::default()
        };
        let mut select = |label, n| click_label(label, n, |ui, r| page.results(ui, r, &[]));
        assert!(matches!(select("播放全部", 0),
            Action::OnlineSong { slot: 0, songs } if songs == expected));
        assert!(matches!(select("播放", 1),
            Action::OnlineSong { slot: 2, songs } if songs == expected));
        assert!(matches!(select("测试歌曲", 1),
            Action::OnlineSong { slot: 2, songs } if songs == expected));
        assert!(matches!(select("本地播放", 1),
            Action::Queue { slot: 1, tracks } if tracks == [8, 8]));
        assert!(matches!(select("找歌词", 1), Action::Lyrics(hit, None) if hit.mid.is_empty()));
        assert!(matches!(select("搜索歌曲", 0), Action::Search(query) if query.contains("无编号")));
        for category in [1, 2] {
            page.category = category;
            let action = click_label("测试歌曲", 0, |ui, r| page.results(ui, r, &[]));
            assert!(
                matches!(action, Action::Browse(dest,name) if name == sample().title && matches!(dest,Share::Album(_)|Share::Singer(_)))
            );
        }
    }

    #[test]
    fn play_all_skips_invalid_mids_and_reports_the_unfiltered_slot() {
        let hits = vec![
            Hit {
                mid: "bad mid".into(),
                title: "坏标识".into(),
                ..sample()
            },
            Hit {
                mid: "M02".into(),
                title: "有效".into(),
                ..sample()
            },
            sample(),
        ];
        let expected = search_songs(&hits);
        let mut page = QqView {
            hits: [hits, vec![sample()], vec![sample()]],
            local: vec![LocalMatch::Missing; 3],
            ..Default::default()
        };
        let action = click_label("播放全部", 0, |ui, r| page.results(ui, r, &[]));
        let Action::OnlineSong { songs, slot } = action else {
            panic!("expected the online queue")
        };
        assert_eq!(songs, expected);
        assert_eq!(slot, 1);
        assert_eq!(songs[slot].mid, "M02");
        let mut lineup = crate::qq_lineup::Lineup::default();
        assert!(lineup.replace(songs, slot));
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
        assert!(!labels.contains_key("个人授权") && labels.contains_key("修改搜索"));
        let (action, _) = frame(&ctx, &mut page, click(labels["修改搜索"]), &[], &[]);
        assert!(action.is_none() && page.active.is_none() && page.section == 0);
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
    fn account_action_does_not_require_the_removed_personal_assistant() {
        let ctx = Context::default();
        crate::design::setup(&ctx);
        let mut page = QqView::default();
        let (_, labels) = frame(&ctx, &mut page, vec![], &[], &[]);
        for label in ["登录 QQ 音乐", "推荐", "搜索", "本机歌单"] {
            assert!(labels.contains_key(label), "missing {label}");
        }
        for removed in ["音乐馆", "听歌报告", "收听核对", "个人助手", "个人授权"]
        {
            assert!(!labels.contains_key(removed));
        }
        let (action, _) = frame(&ctx, &mut page, click(labels["登录 QQ 音乐"]), &[], &[]);
        assert!(matches!(action, Some(Action::Account)));
        page.set_account(Some("示例昵称".into()));
        let (_, labels) = frame(&ctx, &mut page, vec![], &[], &[]);
        let (action, _) = frame(&ctx, &mut page, click(labels["示例昵称"]), &[], &[]);
        assert!(matches!(action, Some(Action::Account)));
        assert!(page.active.is_none() && !labels.contains_key("登录 QQ 音乐"));
    }

    #[test]
    fn recommend_tab_is_the_mobile_page_and_retires_the_old_feed() {
        let ctx = Context::default();
        crate::design::setup(&ctx);
        let home = crate::qq_catalog_port::PhoneHome {
            modules: vec![crate::qq_catalog_port::PhoneModule::Songs {
                key: "daily".into(),
                title: "手机模块".into(),
                subtitle: "副标题".into(),
                songs: vec![QqSong {
                    mid: "M01".into(),
                    title: "手机歌曲".into(),
                    artist: "歌手".into(),
                    ..Default::default()
                }],
            }],
        };
        // Both startup and the shell re-selecting section 4 land on 推荐.
        let mut page = QqView::landing();
        page.phone = phone::Phone::loaded(home);
        assert_eq!(page.section, 4);
        let (_, labels) = frame(&ctx, &mut page, vec![], &[], &[]);
        for tab in ["推荐", "搜索", "排行榜", "本机歌单"] {
            assert!(labels.contains_key(tab), "missing tab {tab}: {labels:?}");
        }
        assert!(
            labels["推荐"].x < labels["搜索"].x
                && labels["搜索"].x < labels["排行榜"].x
                && labels["排行榜"].x < labels["本机歌单"].x,
            "tab order changed: {labels:?}"
        );
        for retired in ["手机推荐", "手机"] {
            assert!(!labels.contains_key(retired), "retired tab {retired}");
        }
        for shown in ["为你推荐", "手机模块", "手机歌曲", "播放全部"] {
            assert!(labels.contains_key(shown), "missing {shown}: {labels:?}");
        }
        for retired in ["推荐歌单", "新歌首发", "随心听", "正在加载 QQ 音乐推荐…"]
        {
            assert!(
                !labels.contains_key(retired),
                "retired home content {retired}"
            );
        }

        // Search stays reachable and the renamed tab returns to 推荐.
        page.select_section(0);
        let (_, labels) = frame(&ctx, &mut page, vec![], &[], &[]);
        assert!(!labels.contains_key("为你推荐"));
        let (_, labels) = frame(&ctx, &mut page, click(labels["推荐"]), &[], &[]);
        assert_eq!(page.section, 4);
        assert!(labels.contains_key("为你推荐") && labels.contains_key("手机模块"));

        // The retired mobile-tab id and unknown ids fold back into 推荐.
        for legacy in [5, 4, 2, 99] {
            page.select_section(0);
            page.select_section(legacy);
            assert_eq!(page.section, 4, "legacy section {legacy}");
        }
    }

    #[test]
    fn qq_recommendation_banner_reserves_space_only_with_a_current_song() {
        let ctx = Context::default();
        crate::design::setup(&ctx);
        let mut page = QqView::landing();
        page.phone = phone::Phone::loaded(crate::qq_catalog_port::PhoneHome { modules: vec![] });
        let (_, labels) = frame_with(&ctx, &mut page, vec![], &[], &[], true);
        let banner = page.hero_rect.take().expect("hero banner");
        assert!(banner.height() >= 136., "banner = {banner:?}");
        assert!(banner.width() > banner.height());
        let heading = labels["为你推荐"];
        assert!(heading.y > banner.bottom(), "feed overlaps banner");
        let (_, labels) = frame(&ctx, &mut page, vec![], &[], &[]);
        assert!(page.hero_rect.is_none());
        assert!(labels["为你推荐"].y < heading.y);
    }

    #[test]
    fn album_only_copies_a_canonical_share_when_the_copy_control_is_clicked() {
        let ctx = Context::default();
        crate::design::setup(&ctx);
        let album = sample();
        let render = |events| {
            let area = rect(0., 0., 800., 64.);
            ctx.run(
                RawInput {
                    screen_rect: Some(area),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    CentralPanel::default().frame(Frame::NONE).show(ctx, |ui| {
                        let action = result_row(
                            ui,
                            area,
                            song_menu::Item::Search(&album),
                            0,
                            None,
                            ResultKind::Album(None),
                            || panic!("copy must not build a song queue"),
                        );
                        assert!(action.is_none());
                    });
                },
            )
            .platform_output
            .commands
        };
        assert!(render(vec![]).is_empty());
        let commands = render(click(pos2(740., 32.)));
        let expected = Share::Album(album.mid.clone()).url();
        assert!(
            matches!(commands.as_slice(), [OutputCommand::CopyText(value)] if value == &expected)
        );
    }

    #[test]
    fn shared_song_and_playlist_have_native_actions() {
        let ctx = Context::default();
        crate::design::setup(&ctx);
        let mut page = QqView::default();
        let source = QqSong {
            mid: "Ab7".into(),
            title: "示例".into(),
            duration: 212.,
            ..Default::default()
        };
        let lists = [QqList::new("示例歌单".into(), vec![source.clone()])];
        page.submit(&ctx, Share::Song("Ab7".into()).url());
        let (_, controls) = frame(&ctx, &mut page, vec![], &[], &lists);
        assert!(controls.contains_key("复制分享") && !controls.contains_key("打开官网"));
        let (action, _) = frame(&ctx, &mut page, click(controls["播放"]), &[], &lists);
        assert!(matches!(action, Some(Action::OnlineSong { songs, slot: 0 }) if songs == [source]));
        page.submit(&ctx, Share::Playlist(4242).url());
        let (_, controls) = frame(&ctx, &mut page, vec![], &[], &lists);
        let (action, _) = frame(&ctx, &mut page, click(controls["查看歌单"]), &[], &lists);
        assert!(matches!(action, Some(Action::OnlineList(4242))));
        assert!(page.active.is_none());
    }

    #[test]
    fn enter_identifies_share_and_the_lyrics_action_keeps_its_song_id() {
        let ctx = Context::default();
        crate::design::setup(&ctx);
        let mut page = QqView::default();
        page.focus_search();
        let (_, controls) = frame(&ctx, &mut page, vec![], &[], &[]);
        for label in ["导入歌单", "查找歌词"] {
            assert!(
                controls.contains_key(label),
                "missing {label} in {controls:?}"
            );
        }
        for removed in ["个人授权", "个人助手"] {
            assert!(!controls.contains_key(removed));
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
    fn secondary_click_on_a_search_row_adds_that_recording_as_next() {
        let ctx = Context::default();
        crate::design::setup(&ctx);
        let mut page = QqView {
            query: "示例".into(),
            state: SearchState::Ready,
            hits: [vec![sample()], vec![], vec![]],
            ..Default::default()
        };
        page.set_playback(Some("current"), true);
        let (_, labels) = frame(&ctx, &mut page, vec![], &[], &[]);
        let mut secondary = click(labels["测试歌曲"]);
        for event in &mut secondary {
            if let Event::PointerButton { button, .. } = event {
                *button = PointerButton::Secondary;
            }
        }
        let (action, _) = frame(&ctx, &mut page, secondary, &[], &[]);
        assert!(action.is_none());
        frame(&ctx, &mut page, vec![], &[], &[]);
        let (_, labels) = frame(&ctx, &mut page, vec![], &[], &[]);
        assert!(labels.contains_key("加入播放队列"), "{:?}", labels.keys());
        let (action, _) = frame(&ctx, &mut page, click(labels["下一首播放"]), &[], &[]);
        assert!(
            matches!(action, Some(Action::AddToQueue { song, next: true }) if song == search_song(&sample()))
        );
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

    #[test]
    fn wide_qq_pages_keep_one_centered_bounded_column() {
        let wide = rect(0., 0., 2560., 1400.);
        let page = page_rect(wide);
        assert_eq!(page.width(), PAGE_MAX_WIDTH);
        assert!((page.center().x - wide.center().x).abs() < 0.01);
        assert_eq!(page.height(), wide.height());
        let narrow = rect(40., 20., 1200., 800.);
        assert_eq!(page_rect(narrow), narrow);
    }
}
