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
    Open(String),
    Search(String),
    Server(String, String),
    Save(QqList),
    Remove(usize),
    Queue { slot: usize, tracks: Vec<usize> },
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

#[derive(Default)]
pub struct QqView {
    section: usize,
    share: Option<Share>,
    collection: collection::Collection,
    personal: personal::Personal,
    query: String,
    active: Option<Request>,
    queued: Option<String>,
    searched: bool,
    error: Option<String>,
    hits: qqmeta::Results,
    category: usize,
    local: Vec<Option<(usize, PathBuf)>>,
    index_size: usize,
    reset_scroll: bool,
}

impl QqView {
    pub fn library_changed(&mut self) {
        self.collection.invalidate();
        self.local.clear();
    }
    pub fn select_list(&mut self, i: usize) {
        self.section = 1;
        self.collection.select(i);
    }
    pub fn select_section(&mut self, n: usize) {
        self.section = n.min(3);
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
            Share::Song(_) => "歌曲",
            Share::Album(_) => "专辑",
            Share::Singer(_) => "歌手",
            Share::Playlist(_) => "歌单",
        };
        let x = r.left();
        let y = r.top() + 21.;
        label(
            ui,
            x,
            y,
            format!("QQ 音乐{kind}链接"),
            20.,
            2,
            FG,
            r.width(),
        );
        label(ui, x, y + 38., s.url(), 14., 0, DIM, r.width());
        if pill(
            ui,
            rect(x, y + 71., 156., 36.),
            Some(S::OpenWithOtherApp),
            "打开官方页面",
            false,
        ) {
            return Some(Action::Open(s.url()));
        }
        if let Share::Song(mid) = &s {
            let item = shared_song(mid, lists);
            if pill(
                ui,
                rect(x + 169., y + 71., 156., 36.),
                None,
                "找逐字歌词",
                true,
            ) {
                let local = local_matches(std::slice::from_ref(&item), tracks)[0]
                    .as_ref()
                    .map(|(i, _)| *i);
                return Some(Action::Lyrics(item, local));
            }
            if !item.title.is_empty() {
                label(
                    ui,
                    x,
                    y + 144.,
                    format!("{}   ·   {}", item.title, item.artist),
                    16.,
                    1,
                    FG,
                    r.width(),
                );
                let matched = local_matches(std::slice::from_ref(&item), tracks)[0]
                    .as_ref()
                    .map(|(i, _)| *i);
                if let Some(i) = matched
                    && pill(
                        ui,
                        rect(x + 338., y + 71., 138., 36.),
                        Some(S::Play),
                        "本地播放",
                        false,
                    )
                {
                    return Some(Action::Play(i));
                }
            } else {
                label(
                    ui,
                    x,
                    y + 144.,
                    "按分享链接中的歌曲编号查找 AMLL 歌词，预览后可关联本地歌曲。",
                    14.,
                    0,
                    DIM,
                    r.width(),
                );
            }
        }
        if let Share::Playlist(id) = s
            && pill(
                ui,
                rect(x + 169., y + 71., 186., 36.),
                None,
                "在个人助手查看歌单",
                true,
            )
        {
            self.personal.set_playlist(id);
            self.section = 2;
        }
        None
    }
    /// Home-page submissions share one in-flight request and one replaceable slot.
    pub fn submit(&mut self, ctx: &egui::Context, query: String) {
        self.section = 0;
        self.discard_results();
        if let Some(s) = Share::parse(&query) {
            self.query = s.url();
            self.share = Some(s);
            return;
        }
        if query.contains("://") || query.contains("qmk-") {
            self.query.clear();
            self.error = Some("请粘贴 QQ 音乐官方歌曲、专辑、歌手或歌单链接".into());
            return;
        }
        self.query = query
            .trim()
            .chars()
            .filter(|c| !c.is_control())
            .take(120)
            .collect();
        self.discard_results();
        if self.query.is_empty() {
            return;
        }
        if let Some(request) = &self.active {
            if request.query != self.query {
                self.queued = Some(self.query.clone());
            }
        } else {
            self.launch(ctx, self.query.clone());
        }
        ctx.request_repaint();
    }

    fn discard_results(&mut self) {
        self.share = None;
        self.queued = None;
        self.searched = false;
        self.error = None;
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
            self.error = Some("无法启动搜索，请稍后重试".into());
        }
    }

    fn poll(&mut self, ctx: &Context) {
        let Some(request) = &self.active else { return };
        let result = match request.result.try_recv() {
            Ok(result) => result,
            Err(TryRecvError::Empty) => return,
            Err(TryRecvError::Disconnected) => Err("搜索已中断，请重试".into()),
        };
        let current = request.query == self.query.trim();
        self.active = None;
        if let Some(next) = self.queued.take() {
            self.launch(ctx, next);
        } else if current {
            self.searched = true;
            self.reset_scroll = true;
            match result {
                Ok(hits) => {
                    self.category = hits.iter().position(|g| !g.is_empty()).unwrap_or(0);
                    self.hits = hits;
                }
                Err(message) => self.error = Some(message),
            }
        }
    }

    pub fn show(
        &mut self,
        ui: &mut Ui,
        r: Rect,
        tracks: &[Track],
        lists: &[QqList],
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
                label(ui, x, y + 21., "QQ 音乐", 30., 2, FG, r.width() - 268.);
                if pill(
                    ui,
                    rect(right - 246., y + 2., 116., 36.),
                    Some(S::OpenWithOtherApp),
                    "打开官网",
                    false,
                ) {
                    return Some(Action::Open("https://y.qq.com/".into()));
                }
                if pill(
                    ui,
                    rect(right - 120., y + 2., 120., 36.),
                    Some(S::Import),
                    "导入歌单",
                    false,
                ) {
                    return Some(Action::Import);
                }
                let sections = ["搜索", "我的歌单", "个人助手", "听歌报告"];
                let mut left = x;
                for (i, name) in sections.iter().enumerate() {
                    let w = if i == 0 { 44. } else { 74. };
                    let area = rect(left, y + 54., w, 42.);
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
                        } else if resp.hovered() {
                            ACC
                        } else {
                            DIM
                        },
                        w,
                    );
                    if on {
                        ui.painter()
                            .rect_filled(rect(left + 2., y + 92., w - 10., 3.), 1.5, ACC);
                    }
                    left += w + 18.;
                }
                ui.painter()
                    .hline(r.x_range(), y + 96., Stroke::new(1_f32, pale(18)));
                let content = rect(x, y + 116., r.width(), r.height() - 116.);
                if self.section == 1 {
                    return self.collection.show(ui, content, tracks, lists);
                }
                if self.section >= 2 {
                    return self.personal.show(ui, content, tracks, self.section == 3);
                }
                let bar = rect(x, content.top(), r.width(), 46.);
                self.search_bar(ui, bar);
                let body = rect(
                    x,
                    bar.bottom() + 16.,
                    r.width(),
                    r.bottom() - bar.bottom() - 16.,
                );
                if let Some(share) = self.share.clone() {
                    return self.share_panel(ui, body, share, tracks, lists);
                }
                if self.hits.iter().all(Vec::is_empty) {
                    self.empty(ui, body);
                    return None;
                }

                let mut start = x;
                for (index, kind) in ["歌曲", "歌手", "专辑"].iter().enumerate() {
                    let len = self.hits[index].len();
                    if len == 0 {
                        continue;
                    }
                    let tab = rect(start, body.top() + 1., 81., 33.);
                    let resp = hit(ui, tab, ("qq-type", index));
                    let on = self.category == index;
                    if on || resp.hovered() {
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
                        76.,
                    );
                    if resp.clicked() {
                        self.category = index;
                        self.reset_scroll = true;
                    }
                    start += 88.;
                }
                let hits = &self.hits[self.category];
                // Re-index only when the results or library change, never on every painted row.
                if self.local.len() != self.hits[0].len()
                    || self.index_size != tracks.len()
                    || self
                        .local
                        .iter()
                        .flatten()
                        .any(|(i, path)| tracks.get(*i).is_none_or(|t| &t.path != path))
                {
                    self.local = local_matches(&self.hits[0], tracks);
                    self.index_size = tracks.len();
                }

                let matched = self.local.iter().flatten().count();
                txt(
                    ui,
                    pos2(r.right(), body.top() + 17.),
                    Align2::RIGHT_CENTER,
                    if self.category == 0 {
                        format!("本地匹配 {matched} 首")
                    } else {
                        String::new()
                    },
                    13.,
                    0,
                    DIM,
                    r.width() - 106.,
                );
                let list = rect(x, body.top() + 44., r.width(), body.height() - 44.);
                let reset = std::mem::take(&mut self.reset_scroll);
                rows(ui, list, "qq-results", hits.len(), reset, |ui, row, i| {
                    let local = if self.category == 0 {
                        self.local[i].as_ref().map(|(index, _)| *index)
                    } else {
                        None
                    };
                    result_row(ui, row, &hits[i], i, local, self.category)
                        .map(|a| a.in_queue(i, self.local.iter().map(|e| e.as_ref().map(|v| v.0))))
                })
            },
        )
        .inner
    }

    fn search_bar(&mut self, ui: &mut Ui, r: Rect) {
        let button_width = if r.width() < 420. { 74. } else { 100. };
        let field = rect(
            r.left(),
            r.top(),
            r.width() - button_width - 12.,
            r.height(),
        );
        let button = rect(r.right() - button_width, r.top(), button_width, r.height());
        let id = ui.make_persistent_id("qq-query");
        let cy = field.center().y;
        ui.painter().rect_filled(field, 23., PANEL);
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
                .hint_text(RichText::new("搜索歌名、歌手，或粘贴 QQ 音乐分享链接").color(QUIET))
                .min_size(edit.size())
                .desired_width(edit.width()),
        );
        let border = if input.has_focus() { ACC } else { pale(20) };
        ui.painter()
            .rect_stroke(field, 23., Stroke::new(1_f32, border), StrokeKind::Inside);
        if input.changed() {
            self.discard_results();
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
        let busy = self.active.is_some();
        let enabled = !busy && !self.query.trim().is_empty();
        let response = enabled.then(|| hit(ui, button, "search-qq"));
        let hover = response
            .as_ref()
            .is_some_and(|r| r.hovered() || r.has_focus());
        ui.painter().rect_filled(
            button,
            23.,
            if hover {
                Color32::from_rgb(170, 202, 255)
            } else if enabled {
                ACC
            } else {
                Color32::from_rgb(44, 58, 80)
            },
        );
        txt(
            ui,
            button.center(),
            Align2::CENTER_CENTER,
            if busy { "搜索中" } else { "搜索" },
            15.,
            1,
            if enabled { BASE } else { ACC },
            button.width() - 8.,
        );
        let enter = input.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
        if response.is_some_and(|r| r.clicked()) || (enter && !self.query.trim().is_empty()) {
            self.submit(ui.ctx(), self.query.clone());
        }
    }

    fn empty(&self, ui: &mut Ui, r: Rect) {
        let loading = self.active.is_some();
        let (heading, detail) = if loading {
            ("正在查询 QQ 音乐", "获取公开曲目信息…")
        } else if let Some(error) = &self.error {
            ("未能完成搜索", error.as_str())
        } else if self.searched {
            ("没有找到相关歌曲", "试试缩短歌名，或换用歌手名搜索。")
        } else {
            (
                "按歌名或歌手搜索",
                "可直接播放匹配的本地歌曲，或打开 QQ 音乐官方页面查看播放与歌词。",
            )
        };
        let x = r.center().x;
        let y = r.top() + r.height() * 0.44;
        let room = r.height() > 168.;
        if room {
            let c = pos2(x - 4., y - 40.);
            let p = ui.painter();
            p.circle_filled(c, 38., PANEL);
            for radius in [24., 29., 34.] {
                p.circle_stroke(c, radius, Stroke::new(1_f32, pale(18)));
            }
            p.circle_filled(c, 18., Color32::from_rgb(48, 68, 100));
            draw(ui, c.x, c.y, 21., S::Music2, ACC);
            let lens = c + vec2(25., 22.);
            p.circle_filled(lens, 19., BASE);
            if loading {
                ui.place(
                    Rect::from_center_size(lens, Vec2::splat(26.)),
                    Spinner::new().size(24.).color(ACC),
                );
            } else {
                draw(ui, lens.x, lens.y, 26., S::Search, ACC);
            }
        }
        let y = y + if room { 29. } else { -8. };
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
        let text = RichText::new(detail).font(font(14., 0)).color(DIM);
        let caption = center(x, y + 38., r.width().min(530.), 48.);
        ui.place(caption, Label::new(text).wrap().halign(Align::Center));
    }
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
    let y = r.center().y;
    let compact = r.width() < 480.;
    let external = rect(
        r.right() - if compact { 44. } else { 110. },
        y - 18.,
        if compact { 38. } else { 102. },
        36.,
    );
    let play = rect(external.left() - 100., y - 18., 96., 36.);
    let lyric = rect(play.left() - 70., y - 18., 64., 36.);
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
    let row = hit(ui, content, ("qq-title", index)).on_hover_text(if local.is_some() {
        "播放本地文件"
    } else {
        if item.mid.is_empty() {
            "查询 QQ 音乐"
        } else {
            "打开 QQ 音乐官方页面"
        }
    });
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
    label(
        ui,
        start,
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
        end - start - 12.,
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
        if b.on_hover_text("到自己已授权的在线曲库查找").clicked() {
            return Some(Action::Server(item.title.clone(), item.artist.clone()));
        }
    }
    let tint = if link.hovered() || link.has_focus() {
        ACC
    } else {
        DIM
    };
    if !compact {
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
        S::OpenWithOtherApp,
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

fn local_matches(hits: &[Hit], tracks: &[Track]) -> Vec<Option<(usize, PathBuf)>> {
    let mut wanted: HashMap<String, Vec<_>> = HashMap::new();
    for (i, song) in hits.iter().enumerate() {
        let names = artists(&song.artist);
        if !names.is_empty() {
            wanted.entry(normalized(&song.title)).or_default().push((
                i,
                names,
                normalized(&song.album),
            ));
        }
    }
    let mut best = vec![0; hits.len()];
    let mut matches = vec![None; hits.len()];
    for (index, track) in tracks.iter().enumerate() {
        let Some(candidates) = wanted.get(&normalized(&track.title)) else {
            continue;
        };
        let names = artists(&track.artist);
        for (i, artist, album) in candidates {
            if *artist != names {
                continue;
            }
            if !album.is_empty() && *album != normalized(&track.album) {
                continue;
            }
            let score = if !album.is_empty() && *album == normalized(&track.album) {
                2
            } else {
                1
            };
            if score > best[*i] {
                best[*i] = score;
                matches[*i] = Some((index, track.path.clone()));
            } else if score == best[*i] {
                // An ambiguous match must never silently choose a different recording.
                matches[*i] = None;
            }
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
        assert!(page.hits.iter().all(Vec::is_empty) && page.active.is_none() && !page.searched);
    }

    #[test]
    fn shared_song_uses_only_exact_user_imports_and_can_keep_a_bare_mid() {
        let list = [QqList {
            name: "收藏".into(),
            songs: vec![QqSong {
                mid: "a9".into(),
                title: "示例".into(),
                artist: "歌手甲".into(),
                ..Default::default()
            }],
        }];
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
