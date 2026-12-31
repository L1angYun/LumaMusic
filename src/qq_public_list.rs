//! Native playlist detail. Each visit owns its reply channel, including when
//! the same playlist is opened twice. Navigating away drops the receiver.
use super::{Action, home, share_button, song_menu};
use crate::{design::*, library::QqList, qq_feed::Feed, qq_share::Share};
use egui::*;
use std::{
    sync::mpsc::{self, Receiver, TryRecvError},
    thread,
};

type Reply = Result<QqList, String>;

enum State {
    Start,
    Waiting(Receiver<Reply>),
    Ready(QqList),
    Failed(String),
}

#[derive(Clone)]
enum Origin {
    Public(i64),
    Personal(i64, String),
    Daily,
    Works(Share, String),
    Chart(i64, String),
}
impl Origin {
    /// Personal IDs may be used to refresh a local copy. They must never
    /// implicitly turn a private visit into a public share.
    fn playlist_id(&self) -> Option<i64> {
        match self {
            Self::Public(id) | Self::Personal(id, _) => Some(*id),
            _ => None,
        }
    }
    fn title(&self) -> &str {
        match self {
            Self::Public(_) => "QQ 音乐歌单",
            Self::Daily => "每日推荐",
            Self::Works(Share::Singer(_), name) if name.is_empty() => "歌手作品",
            Self::Works(_, name) if name.is_empty() => "专辑",
            Self::Personal(_, name) | Self::Works(_, name) | Self::Chart(_, name) => name,
        }
    }
}
pub(super) struct Detail {
    origin: Origin,
    image: Option<TextureHandle>,
    image_rx: Option<Receiver<ColorImage>>,
    state: State,
    reset_scroll: bool,
}

pub(super) enum Event {
    Back,
    Send(Action),
}

impl Detail {
    fn from_origin(origin: Origin, state: State) -> Self {
        Self {
            origin,
            state,
            image: None,
            image_rx: None,
            reset_scroll: true,
        }
    }
    pub(super) fn new(id: i64) -> Self {
        Self::from_origin(Origin::Public(id), State::Start)
    }
    pub(super) fn personal(id: i64, title: String) -> Self {
        let title = if title.trim().is_empty() {
            "个人歌单".into()
        } else {
            title
        };
        Self::from_origin(Origin::Personal(id, title), State::Start)
    }
    pub(super) fn daily(mut list: QqList) -> Self {
        list.source_id = None;
        if list.name.trim().is_empty() {
            list.name = "每日推荐".into();
        }
        Self::from_origin(Origin::Daily, State::Ready(list))
    }
    pub(super) fn works(share: Share, title: String) -> Self {
        Self::from_origin(Origin::Works(share, title), State::Start)
    }
    pub(super) fn chart(id: i64, title: String) -> Self {
        Self::from_origin(Origin::Chart(id, title), State::Start)
    }
    fn start(&mut self, ctx: &Context, need_cover: bool) {
        let target = self.origin.clone();
        let (img, receive_img) = mpsc::channel();
        self.image_rx = Some(receive_img);
        let (send, receive) = mpsc::channel();
        let wake = ctx.clone();
        let worker = thread::Builder::new()
            .name("Luma QQ playlist".into())
            .spawn(move || {
                let mut link = String::new();
                let reply =
                    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| match &target {
                        Origin::Chart(id, title) => crate::qq_native::chart(*id, title),
                        Origin::Works(share, title) => crate::qq_native::works(share, title),
                        Origin::Personal(id, _) | Origin::Public(id) => {
                            crate::qq_native::playlist(*id, |url| link = url.to_owned())
                        }
                        Origin::Daily => Err("请重新选择每日推荐".into()),
                    }))
                    .unwrap_or_else(|_| Err("未能读取歌曲，请稍后重试。".into()));
                let load_art = need_cover && reply.is_ok();
                if send.send(reply).is_err() {
                    return;
                }
                wake.request_repaint();
                if load_art {
                    let image = match target {
                        Origin::Works(Share::Album(mid), _) => {
                            crate::qq_cover::album_art(&mid).ok().map(|image| {
                                let rgba = image.thumbnail(320, 320).into_rgba8();
                                ColorImage::from_rgba_unmultiplied(
                                    [rgba.width() as usize, rgba.height() as usize],
                                    rgba.as_raw(),
                                )
                            })
                        }
                        _ if !link.is_empty() => crate::qq_cover::thumbnail(&link).ok(),
                        _ => None,
                    };
                    if let Some(image) = image
                        && img.send(image).is_ok()
                    {
                        wake.request_repaint();
                    }
                }
            });
        self.state = if worker.is_ok() {
            State::Waiting(receive)
        } else {
            State::Failed("暂时无法加载歌单，请重试。".into())
        };
    }

    fn poll(&mut self, expected: u32) {
        let State::Waiting(receive) = &self.state else {
            return;
        };
        let reply = match receive.try_recv() {
            Ok(reply) => reply,
            Err(TryRecvError::Empty) => return,
            Err(TryRecvError::Disconnected) => Err("加载中断，请重试。".into()),
        };
        self.state = match reply {
            Ok(list) if list.source_id.is_some() && list.source_id != self.origin.playlist_id() => {
                State::Failed("返回的歌单与所选歌单不同，请重试。".into())
            }
            Ok(mut list) => {
                list.source_id = self.origin.playlist_id();
                // The catalog supplies a generic name when the response
                // omits its title. Keep the account's name on saved copies.
                if let Origin::Personal(_, title) = &self.origin
                    && matches!(list.name.trim(), "" | "QQ 音乐歌单")
                {
                    list.name.clone_from(title);
                }
                // A shorter public response cannot safely replace a saved full list.
                list.partial |= list.songs.len() < expected as usize;
                self.reset_scroll = true;
                State::Ready(list)
            }
            Err(reason) => State::Failed(reason),
        };
    }

    fn retry(&mut self, ctx: &Context) -> Option<Event> {
        let action = match &self.origin {
            Origin::Works(target, title) => Action::Browse(target.clone(), title.clone()),
            Origin::Public(id) => Action::OnlineList(*id),
            Origin::Personal(..) | Origin::Chart(..) => {
                self.state = State::Start;
                self.image = None;
                self.image_rx = None;
                ctx.request_repaint();
                return None;
            }
            Origin::Daily => return None,
        };
        Some(Event::Send(action))
    }

    pub(super) fn show(
        &mut self,
        ui: &mut Ui,
        r: Rect,
        feed: &Feed,
        now: Option<song_menu::Current>,
        albums: &mut crate::qq_feed::Albums,
    ) -> Option<Event> {
        let compact = r.height() < 400. || r.width() < 750.;
        let top = r.top();
        let left = r.left();
        let right = r.right();
        if pill(
            ui,
            rect(left, top, 84., 34.),
            Some(S::ChevronBackward),
            "返回",
            false,
        ) {
            return Some(Event::Back);
        }
        let public_id = match self.origin {
            Origin::Public(id) => Some(id),
            _ => None,
        };
        let item = public_id.and_then(|id| feed.lists().iter().find(|item| item.id == id));
        let existing = public_id.and_then(|id| feed.cover(id));
        if matches!(self.state, State::Start) {
            self.start(ui.ctx(), existing.is_none());
        }
        if let Some(images) = &self.image_rx {
            match images.try_recv() {
                Ok(img) => {
                    self.image = Some(crate::design::texture_image(
                        ui.ctx(),
                        "qq-detail",
                        img,
                        TextureOptions::LINEAR,
                    ));
                    self.image_rx = None;
                }
                Err(TryRecvError::Disconnected) => self.image_rx = None,
                Err(TryRecvError::Empty) => {}
            }
        }
        self.poll(item.map_or(0, |item| item.count));
        let list = match &self.state {
            State::Ready(list) => Some(list),
            _ => None,
        };
        let share = match &self.origin {
            Origin::Works(target, _) => Some(target.clone()),
            _ => public_id.map(Share::Playlist),
        };
        let end = if let Some(target) = &share {
            let copy = rect(right - 114., top, 114., 34.);
            share_button(ui, copy, target);
            copy.left() - 10.
        } else {
            right
        };
        // Keep the row hit targets alive on the same frame as a toolbar
        // click. egui resolves presses against the previous frame's widgets.
        let mut header_event = None;
        if let Some(list) = list.filter(|list| !list.songs.is_empty()) {
            let save = rect(end - 128., top, 128., 34.);
            let play = rect(save.left() - 126., top, 116., 34.);
            if let Some(slot) = crate::qqview::first_playable_slot(&list.songs)
                && pill(ui, play, Some(S::PlayFill), "播放全部", true)
            {
                header_event = Some(Event::Send(Action::OnlineSong {
                    songs: list.songs.clone(),
                    slot,
                }));
            }
            let caption = if list.partial {
                "保存已加载"
            } else {
                "保存到歌单"
            };
            if pill(ui, save, Some(S::Save), caption, false) {
                header_event = Some(Event::Send(Action::Save(list.clone())));
            }
        }

        let side = if compact { 64. } else { 94. };
        let art = rect(left, top + if compact { 45. } else { 52. }, side, side);
        home::cover_art(
            ui,
            art,
            existing.or_else(|| self.image.as_ref().map(TextureHandle::id)),
        );
        let x = art.right() + 16.;
        let name = list
            .map(|l| l.name.as_str())
            .filter(|s| !s.trim().is_empty())
            .or_else(|| item.map(|item| item.title.as_str()))
            .unwrap_or_else(|| self.origin.title());
        let title = rect(x, art.center().y - 32., right - x, 34.);
        label(
            ui,
            x,
            title.center().y,
            name,
            if compact { 20. } else { 24. },
            WEIGHT_BOLD,
            FG,
            title.width(),
        );
        ui.interact(
            title,
            ui.make_persistent_id(("qq-list-title", self.origin.playlist_id())),
            Sense::hover(),
        )
        .on_hover_text(name);
        let mut metadata = match list {
            Some(list) if list.partial && matches!(self.origin, Origin::Chart(..)) => {
                format!("部分榜单 · 已加载 {} 首", list.songs.len())
            }
            Some(list) if list.partial && matches!(self.origin, Origin::Works(..)) => {
                format!("部分作品 · 已加载 {} 首", list.songs.len())
            }
            Some(list) if list.partial => format!("部分歌单 · 已加载 {} 首", list.songs.len()),
            Some(list) => format!("{} 首", list.songs.len()),
            None => public_id
                .map(|id| format!("歌单编号 {id}"))
                .unwrap_or_default(),
        };
        if let Some(creator) = item.map(|v| v.creator.trim()).filter(|s| !s.is_empty()) {
            metadata.push_str("  ·  ");
            metadata.push_str(creator);
        }
        label(
            ui,
            x,
            art.center().y + 16.,
            metadata,
            TYPE_UI,
            WEIGHT_REGULAR,
            DIM,
            right - x,
        );

        let body = Rect::from_min_max(
            pos2(left, art.bottom() + if compact { 10. } else { 16. }),
            r.max,
        );
        if !body.is_positive() {
            return None;
        }
        ui.painter()
            .hline(body.x_range(), body.top(), Stroke::new(1_f32, pale(18)));
        if let Some(list) = list.filter(|list| !list.songs.is_empty()) {
            let selected = song_rows(
                ui,
                body,
                list,
                std::mem::take(&mut self.reset_scroll),
                now,
                albums,
            );
            if header_event.is_some() {
                return header_event;
            }
            return selected.map(Event::Send);
        }
        let c = body.center();
        if matches!(self.origin, Origin::Daily) {
            txt(
                ui,
                c,
                Align2::CENTER_CENTER,
                "暂无每日推荐，请稍后再试。",
                TYPE_ROW,
                WEIGHT_MEDIUM,
                DIM,
                body.width() - 20.,
            );
            return None;
        };
        let message = match &self.state {
            State::Ready(_) => "这个歌单暂时没有可播放的歌曲",
            State::Failed(reason) => reason.as_str(),
            _ => {
                Spinner::new()
                    .size(19.)
                    .color(ACC)
                    .paint_at(ui, center(c.x - 67., c.y, 20., 20.));
                let status = match self.origin {
                    Origin::Chart(..) => "正在加载榜单…",
                    Origin::Works(..) => "正在加载作品…",
                    _ => "正在加载歌单…",
                };
                label(
                    ui,
                    c.x - 43.,
                    c.y,
                    status,
                    TYPE_ROW,
                    WEIGHT_MEDIUM,
                    DIM,
                    160.,
                );
                return None;
            }
        };
        txt(
            ui,
            c - vec2(0., 21.),
            Align2::CENTER_CENTER,
            message,
            TYPE_ROW,
            WEIGHT_MEDIUM,
            DIM,
            body.width() - 20.,
        );
        if pill(
            ui,
            center(c.x, c.y + 22., 104., 34.),
            Some(S::Refresh),
            "重试",
            false,
        ) {
            return self.retry(ui.ctx());
        }
        None
    }
}

fn song_rows(
    ui: &mut Ui,
    r: Rect,
    list: &QqList,
    reset: bool,
    now: Option<song_menu::Current>,
    albums: &mut crate::qq_feed::Albums,
) -> Option<Action> {
    let mut slot = None;
    ui.scope_builder(
        UiBuilder::new()
            .id_salt(("qq-public", list.source_id))
            .max_rect(r)
            .layout(Layout::top_down(Align::Min)),
        |ui| {
            ui.set_clip_rect(ui.clip_rect().intersect(r));
            ui.spacing_mut().item_spacing.y = 0.;
            let mut scroll = ScrollArea::vertical()
                .id_salt("songs")
                .auto_shrink([false; 2]);
            if reset {
                scroll = scroll.vertical_scroll_offset(0.);
            }
            let height = if r.width() < 750. { 43. } else { 50. };
            let pad = (crate::design::DOCK_CLEARANCE / height).ceil() as usize;
            scroll.show_rows(ui, height, list.songs.len() + pad, |ui, visible| {
                for i in visible {
                    let (_, row) = ui.allocate_space(vec2(ui.available_width() - 10., height));
                    if i >= list.songs.len() {
                        continue;
                    }
                    let cover = albums.show(ui.ctx(), &list.songs[i].album_mid);
                    if let Some(action) = home::new_song(ui, row, i, &list.songs, now, cover) {
                        slot = Some(action);
                    }
                }
            });
        },
    );
    slot
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        library::QqSong,
        qqview::{
            QqView,
            tests::{click, frame},
        },
    };

    fn playlist() -> QqList {
        let song = QqSong {
            title: "第一首".into(),
            artist: "示例".into(),
            album: "首张".into(),
            mid: "A9".into(),
            duration: 175.,
            album_mid: String::new(),
        };
        QqList::new(
            "重复曲目".into(),
            vec![
                song.clone(),
                song,
                QqSong {
                    mid: "B2".into(),
                    title: "第二首".into(),
                    ..Default::default()
                },
            ],
        )
    }

    // Install a synthetic reply before the first frame. No test launches a request.
    fn visit(page: &mut QqView, id: i64) -> mpsc::Sender<Reply> {
        page.open_list(id);
        let (send, receive) = mpsc::channel();
        page.detail.as_mut().unwrap().state = State::Waiting(receive);
        send
    }

    fn personal_visit(page: &mut QqView, title: &str) -> mpsc::Sender<Reply> {
        page.open_personal(91473, title.into());
        let (send, receive) = mpsc::channel();
        page.detail.as_mut().unwrap().state = State::Waiting(receive);
        send
    }

    #[test]
    fn personal_detail_keeps_the_directory_name_and_only_saves_the_source_id_locally() {
        let ctx = Context::default();
        crate::design::setup(&ctx);
        let mut page = QqView::default();
        let send = personal_visit(&mut page, "午间精选");
        let (_, loading) = frame(&ctx, &mut page, vec![], &[], &[]);
        assert!(loading.contains_key("午间精选") && loading.contains_key("正在加载歌单…"));
        assert!(!loading.contains_key("复制分享"));
        assert!(loading.keys().all(|label| !label.contains("91473")));
        let mut list = playlist();
        list.name = "QQ 音乐歌单".into();
        list.partial = true;
        send.send(Ok(list.clone())).unwrap();
        let (_, controls) = frame(&ctx, &mut page, vec![], &[], &[]);
        assert!(controls.contains_key("午间精选") && !controls.contains_key("复制分享"));
        let (save, _) = frame(&ctx, &mut page, click(controls["保存已加载"]), &[], &[]);
        assert!(matches!(save, Some(Action::Save(saved))
            if saved.name == "午间精选" && saved.source_id == Some(91473)
                && saved.partial && saved.songs == list.songs));
        let (back, _) = frame(&ctx, &mut page, click(controls["返回"]), &[], &[]);
        assert!(back.is_none() && page.detail.is_none() && page.section == 0);
    }

    #[test]
    fn personal_retry_stays_private_and_back_discards_inflight_rows() {
        let ctx = Context::default();
        crate::design::setup(&ctx);
        let mut page = QqView::default();
        personal_visit(&mut page, "原名称")
            .send(Err("加载失败".into()))
            .unwrap();
        let (_, failed) = frame(&ctx, &mut page, vec![], &[], &[]);
        assert!(failed.contains_key("重试") && !failed.contains_key("复制分享"));
        let detail = page.detail.as_mut().unwrap();
        assert!(detail.retry(&ctx).is_none());
        assert!(matches!(detail.state, State::Start));
        // Replace the pending retry with an offline channel before drawing.
        let (send, receive) = mpsc::channel();
        detail.state = State::Waiting(receive);
        send.send(Ok(playlist())).unwrap();
        let (_, ready) = frame(&ctx, &mut page, vec![], &[], &[]);
        assert!(ready.contains_key("重复曲目") && !ready.contains_key("原名称"));
        assert!(!ready.contains_key("复制分享"));
        let late = personal_visit(&mut page, "");
        let (_, pending) = frame(&ctx, &mut page, vec![], &[], &[]);
        assert!(pending.contains_key("个人歌单") && !pending.contains_key("复制分享"));
        let _ = frame(&ctx, &mut page, click(pending["返回"]), &[], &[]);
        assert!(page.detail.is_none());
        assert!(late.send(Ok(playlist())).is_err());
    }

    #[test]
    fn replacing_or_leaving_a_visit_discards_even_same_id_replies() {
        let mut page = QqView::default();
        let first = visit(&mut page, 823);
        let second = visit(&mut page, 823);
        assert!(first.send(Ok(playlist())).is_err());
        page.focus_search();
        assert!(second.send(Ok(playlist())).is_err());
        let last = visit(&mut page, 12);
        let mut other = playlist();
        other.source_id = Some(13);
        last.send(Ok(other)).unwrap();
        let detail = page.detail.as_mut().unwrap();
        detail.poll(0);
        assert!(matches!(detail.state, State::Failed(_)));
    }

    #[test]
    fn play_all_uses_the_first_playable_slot_in_the_unfiltered_list() {
        let ctx = Context::default();
        crate::design::setup(&ctx);
        let mut list = playlist();
        list.songs.insert(
            0,
            QqSong {
                mid: "bad mid".into(),
                title: "坏标识".into(),
                ..Default::default()
            },
        );
        let mut page = QqView::default();
        page.open_daily(list.clone());
        let (_, controls) = frame(&ctx, &mut page, vec![], &[], &[]);
        let (action, _) = frame(&ctx, &mut page, click(controls["播放全部"]), &[], &[]);
        let Some(Action::OnlineSong { songs, slot }) = action else {
            panic!("expected the online queue")
        };
        assert_eq!(songs, list.songs);
        assert_eq!(slot, 1);
        assert_eq!(songs[slot].mid, "A9");
        let mut lineup = crate::qq_lineup::Lineup::default();
        assert!(lineup.replace(songs, slot));
    }

    #[test]
    fn compact_detail_plays_and_saves_the_same_order_then_returns_to_search() {
        let ctx = Context::default();
        crate::design::setup(&ctx);
        let mut page = QqView::default();
        page.submit(&ctx, Share::Playlist(823).url());
        let source = playlist();
        visit(&mut page, 823).send(Ok(source.clone())).unwrap();
        page.detail.as_mut().unwrap().poll(9);
        let (idle, controls) = frame(&ctx, &mut page, vec![], &[], &[]);
        assert!(idle.is_none());
        assert!(controls.contains_key("部分歌单 · 已加载 3 首"));
        assert!(controls.contains_key("复制分享"));
        for (label, index) in [("播放全部", 0), ("2", 1)] {
            let (action, _) = frame(&ctx, &mut page, click(controls[label]), &[], &[]);
            assert!(matches!(action, Some(Action::OnlineSong { songs, slot })
                if slot == index && songs == source.songs));
        }
        let (save, _) = frame(&ctx, &mut page, click(controls["保存已加载"]), &[], &[]);
        assert!(matches!(save, Some(Action::Save(list))
            if list.partial && list.source_id == Some(823) && list.songs == source.songs));
        let (back, _) = frame(&ctx, &mut page, click(controls["返回"]), &[], &[]);
        assert!(back.is_none() && page.detail.is_none() && page.section == 0);
        let (_, controls) = frame(&ctx, &mut page, vec![], &[], &[]);
        assert!(controls.contains_key("查看歌单"));
    }

    #[test]
    fn daily_list_stays_private_and_account_changes_drop_pending_or_visible_rows() {
        let ctx = Context::default();
        crate::design::setup(&ctx);
        let mut page = QqView::default();
        page.set_account(Some("访客甲".into()));
        let pending = visit(&mut page, 23);
        page.set_account(Some("访客乙".into()));
        assert!(pending.send(Ok(playlist())).is_err());
        let mut source = playlist();
        source.name.clear();
        source.source_id = Some(1234);
        page.open_daily(source.clone());
        page.set_account(Some("访客乙".into()));
        let (_, controls) = frame(&ctx, &mut page, vec![], &[], &[]);
        assert!(controls.contains_key("每日推荐") && !controls.contains_key("复制分享"));
        let (save, _) = frame(&ctx, &mut page, click(controls["保存到歌单"]), &[], &[]);
        assert!(matches!(save, Some(Action::Save(list))
            if list.source_id.is_none() && list.songs == source.songs && !list.partial));
        let (play, _) = frame(&ctx, &mut page, click(controls["2"]), &[], &[]);
        assert!(
            matches!(play, Some(Action::OnlineSong { songs, slot: 1 }) if songs == source.songs)
        );
        page.set_account(None);
        assert!(page.detail.is_none());
        let (_, controls) = frame(&ctx, &mut page, vec![], &[], &[]);
        assert!(!controls.contains_key("第一首") && controls.contains_key("登录 QQ 音乐"));
    }

    #[test]
    fn chart_retry_never_uses_daily_or_playlist_routes() {
        let ctx = Context::default();
        crate::design::setup(&ctx);
        let mut page = QqView::default();
        let mut detail = Detail::chart(42, "示例榜单".into());
        let (send, receive) = mpsc::channel();
        detail.state = State::Waiting(receive);
        page.detail = Some(detail);
        let (_, controls) = frame(&ctx, &mut page, vec![], &[], &[]);
        assert!(controls.contains_key("正在加载榜单…") && controls.contains_key("示例榜单"));
        assert!(!controls.contains_key("复制分享"));
        send.send(Err("暂时无法读取榜单".into())).unwrap();
        let (_, controls) = frame(&ctx, &mut page, vec![], &[], &[]);
        let (result, _) = frame(&ctx, &mut page, click(controls["重试"]), &[], &[]);
        assert!(result.is_none());
        let detail = page.detail.as_ref().unwrap();
        assert!(matches!(detail.state, State::Start));
        assert!(matches!(detail.origin, Origin::Chart(42, _)));
    }

    #[test]
    fn failed_and_empty_results_retry_without_play_or_save_actions() {
        let ctx = Context::default();
        crate::design::setup(&ctx);
        let mut page = QqView::default();
        for reply in [Err("暂时无法读取歌单".into()), Ok(QqList::default())] {
            visit(&mut page, 81).send(reply).unwrap();
            let (_, controls) = frame(&ctx, &mut page, vec![], &[], &[]);
            assert!(!controls.contains_key("播放全部") && !controls.contains_key("保存到歌单"));
            let (action, _) = frame(&ctx, &mut page, click(controls["重试"]), &[], &[]);
            assert!(matches!(action, Some(Action::OnlineList(81))));
        }
        let pending = visit(&mut page, 81);
        let (_, controls) = frame(&ctx, &mut page, vec![], &[], &[]);
        assert!(controls.contains_key("正在加载歌单…") && !controls.contains_key("重试"));
        let _ = frame(&ctx, &mut page, click(controls["返回"]), &[], &[]);
        assert!(pending.send(Ok(playlist())).is_err());
    }
}
