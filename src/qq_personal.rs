//! User-invoked QQ Music Skills personal queries. No background sync.
use super::*;
use crate::{
    qq_assistant::{AUTH_ERROR, Answer, Client, Devices, Request as Ask},
    qq_report::{DEVICES, DayComparison, Period, device_title},
};
use chrono::{Local, NaiveDate, NaiveTime};
use std::{
    collections::HashSet,
    time::{Duration, Instant},
};
use zeroize::Zeroize;

const KEY_ID: &str = "qq-personal-input";
const QUERY_ID: &str = "qq-personal-query";
const SKILL_URL: &str = "https://y.qq.com/n/ryqq_v2/qqmusic_skills";
const REPORT_DOC: &str = "https://github.com/tencentmusic/qqmusic-skills/blob/main/qqmusic/me.md";
type Reply = Result<Answer, String>;
#[derive(Default)]
pub(super) struct Personal {
    client: Option<Client>,
    secret: String,
    input: String,
    period: usize,
    device: usize,
    active: Option<(Ask, Receiver<Reply>)>,
    assistant: Tab,
    parent: Option<Tab>,
    report: Tab,
    comparison: DayComparison,
    day_requested: Option<NaiveDate>,
    auth_error: Option<String>,
    started: Option<Instant>,
    verified: bool,
    edit_key: bool,
    focus_key: bool,
    #[cfg(windows)]
    grant: crate::qq_grant::Store,
    saved_session: bool,
    from_env: bool,
    save_error: Option<String>,
}

// Share only the user's explicit authorization and one in-flight request.
// The two views own independent data, errors and manual retry actions.
#[derive(Default)]
struct Tab {
    result: Option<(Ask, Answer)>,
    error: Option<String>,
    retry: Option<Ask>,
    matches: Vec<Option<(usize, PathBuf)>>,
    indexed: usize,
    last_page_size: usize,
    reset: bool,
}
impl Tab {
    fn refresh_matches(&mut self, tracks: &[Track]) {
        let Some((req, answer)) = &self.result else {
            return;
        };
        if answer.songs.is_empty()
            || (self.matches.len() == answer.songs.len()
                && self.indexed == tracks.len()
                && self
                    .matches
                    .iter()
                    .flatten()
                    .all(|(i, path)| tracks.get(*i).is_some_and(|t| &t.path == path)))
        {
            return;
        }
        // Use the same duration/album-aware resolver that saved playlists use.
        let songs = song_metadata(answer, is_report(req));
        self.matches = crate::qq::resolve(&songs, tracks)
            .into_iter()
            .map(|entry| entry.map(|i| (i, tracks[i].path.clone())))
            .collect();
        self.indexed = tracks.len();
    }

    fn next(&self) -> Option<Ask> {
        let (last, answer) = self.result.as_ref()?;
        if !answer.more {
            return None;
        }
        last.next_page()
    }

    fn begin(&mut self, req: &Ask) -> bool {
        if req.is_continuation() {
            // Stale clicks and retries must never append to another query.
            if self.next().as_ref() != Some(req) {
                return false;
            }
            self.error = None;
            self.retry = None;
        } else {
            *self = Self::default();
        }
        true
    }

    fn fail(&mut self, req: Ask, message: String) {
        self.error = Some(message);
        self.retry = Some(req);
    }

    fn accept(&mut self, req: Ask, mut answer: Answer) {
        let page_size = answer.songs.len();
        let mut repeated = false;
        if req.is_continuation() {
            if self.next().as_ref() != Some(&req) {
                return;
            }
            if let Some((_, mut prev)) = self.result.take() {
                // Rankings can overlap as they change. Playlist entries may repeat by design.
                let nonempty = has_rows(&answer);
                match req {
                    Ask::SearchAlbums(..) => {
                        let seen: HashSet<_> = prev.albums.iter().map(|album| &album.mid).collect();
                        answer.albums.retain(|album| !seen.contains(&album.mid));
                    }
                    Ask::SearchLists(..) => {
                        let seen: HashSet<_> = prev
                            .collections
                            .iter()
                            .filter_map(|entry| {
                                if let Ask::Playlist(id, _) = entry.request {
                                    Some(id)
                                } else {
                                    None
                                }
                            })
                            .collect();
                        answer.collections.retain(|entry| matches!(entry.request, Ask::Playlist(id, _) if !seen.contains(&id)));
                    }
                    // Some responses claim another page but replay the preceding
                    // one. Keep intentional repeated songs and genuine final pages.
                    Ask::Playlist(..)
                        if answer.more
                            && page_size > 0
                            && self.last_page_size == page_size
                            && prev
                                .songs
                                .iter()
                                .rev()
                                .take(page_size)
                                .map(|h| &h.mid)
                                .eq(answer.songs.iter().rev().map(|h| &h.mid)) =>
                    {
                        answer.songs.clear();
                    }
                    Ask::Search(..) | Ask::Chart(..) => {
                        // Enrich a previous hit in place without changing its rank.
                        let incoming: HashMap<_, _> =
                            answer.songs.iter().map(|song| (&song.mid, song)).collect();
                        for hit in &mut prev.songs {
                            if let Some(extra) = incoming.get(&hit.mid) {
                                hit.numeric_id = hit.numeric_id.or(extra.numeric_id);
                                hit.title =
                                    crate::qq::display_title(&hit.title, Some(&extra.title), None);
                                if hit.artist.is_empty() {
                                    hit.artist.clone_from(&extra.artist);
                                }
                                if hit.album.is_empty() {
                                    hit.album.clone_from(&extra.album);
                                }
                            }
                        }
                        let seen: HashSet<_> = prev.songs.iter().map(|song| &song.mid).collect();
                        answer.songs.retain(|song| !seen.contains(&song.mid));
                    }
                    _ => {}
                }
                repeated = nonempty && !has_rows(&answer);
                answer.more &= has_rows(&answer);
                for (mid, seconds) in answer.durations {
                    prev.durations.entry(mid).or_insert(seconds);
                }
                answer.durations = prev.durations;
                prev.songs.append(&mut answer.songs);
                prev.collections.append(&mut answer.collections);
                prev.albums.append(&mut answer.albums);
                answer.collections = prev.collections;
                answer.songs = prev.songs;
                answer.albums = prev.albums;
                answer.heading = prev.heading;
            }
        } else {
            answer.more &= has_rows(&answer);
        }
        self.last_page_size = page_size;
        self.reset = !req.is_continuation();
        self.result = Some((req, answer));
        self.matches.clear();
        self.error = repeated.then(|| "QQ 音乐返回了重复页，已停止加载并保留之前的结果。".into());
        self.retry = None;
    }
}
fn has_rows(answer: &Answer) -> bool {
    !answer.songs.is_empty() || !answer.collections.is_empty() || !answer.albums.is_empty()
}

impl Drop for Personal {
    fn drop(&mut self) {
        self.cancel_request();
        self.secret.zeroize();
        self.input.zeroize();
    }
}
fn query(s: &str) -> Result<Ask, String> {
    let s = s.trim();
    if contains_key(s) {
        return Err("请仅在个人授权框中输入 Key".into());
    }
    if let Some(Share::Playlist(id)) = Share::parse(s) {
        return Ok(Ask::Playlist(id, 0));
    }
    if let Some(value) = s.strip_prefix("歌单") {
        let value = value.trim();
        if !value.is_empty() && value.bytes().all(|b| b.is_ascii_digit()) {
            return value
                .parse::<i64>()
                .ok()
                .filter(|&v| v > 0)
                .map(|id| Ask::Playlist(id, 0))
                .ok_or_else(|| "请填写有效的歌单编号".to_owned());
        }
    }
    if s.is_empty()
        || s.starts_with("//")
        || s.contains("://")
        || s.chars().any(char::is_control)
        || s.chars().count() > 120
    {
        return Err("请输入歌名、歌手或 QQ 音乐歌单链接".into());
    }
    Ok(match s {
        "每日推荐" | "今天听什么" => Ask::Daily,
        "猜你喜欢" => Ask::Radio,
        "排行榜" | "音乐榜单" => Ask::Charts,
        _ if s.starts_with("专辑 ") => Ask::SearchAlbums(s["专辑 ".len()..].trim().to_owned(), 0),
        _ if s.starts_with("歌单 ") => Ask::SearchLists(s["歌单 ".len()..].trim().to_owned(), 0),
        _ => Ask::Search(s.to_owned(), 0),
    })
}
#[derive(Clone, Copy)]
enum SearchKind {
    Song,
    List,
    Album,
}

fn requested_query(input: &str, kind: Option<SearchKind>) -> Result<Ask, String> {
    let intent = query(input)?;
    if matches!(intent, Ask::Playlist(..)) {
        return Ok(intent);
    }
    let word = input.trim().to_owned();
    Ok(match kind {
        Some(SearchKind::List) => Ask::SearchLists(word, 0),
        Some(SearchKind::Song) => Ask::Search(word, 0),
        Some(SearchKind::Album) => Ask::SearchAlbums(word, 0),
        None => intent,
    })
}

fn is_report(ask: &Ask) -> bool {
    matches!(ask, Ask::Report(..))
}
fn result_title(ask: &Ask, answer: &Answer) -> String {
    match ask {
        Ask::SearchLists(keyword, _) => format!("歌单 · {keyword}"),
        Ask::SearchAlbums(keyword, _) => format!("专辑 · {keyword}"),
        Ask::Search(keyword, _) => format!("搜索 · {keyword}"),
        Ask::Report(_, dev) => format!("{}    ·    {}", answer.heading, device_title(*dev)),
        _ => answer.heading.clone(),
    }
}
fn song_metadata(answer: &Answer, report: bool) -> Vec<QqSong> {
    answer
        .songs
        .iter()
        .map(|hit| QqSong {
            title: hit.title.clone(),
            artist: hit.artist.clone(),
            mid: hit.mid.clone(),
            // The reports use this display column for play counts.
            album: if report {
                String::new()
            } else {
                hit.album.clone()
            },
            duration: answer.durations.get(&hit.mid).copied().unwrap_or_default(),
        })
        .collect()
}

fn loaded_playlist(ask: &Ask, answer: &Answer) -> Option<QqList> {
    if is_report(ask) || answer.songs.is_empty() {
        return None;
    }
    let mut list = QqList::new(result_title(ask, answer), song_metadata(answer, false));
    list.source_id = match ask {
        Ask::Playlist(id, _) if *id > 0 => Some(*id),
        _ => None,
    };
    list.partial = answer.more;
    Some(list)
}

fn result_description(ask: &Ask, answer: &Answer, matched: usize) -> String {
    if is_report(ask) {
        return answer.detail.clone();
    }
    if !has_rows(answer) {
        return match ask {
            Ask::Search(..) | Ask::SearchLists(..) | Ask::SearchAlbums(..) => {
                "没有找到相关结果，试试其他关键词。".into()
            }
            _ => "QQ 音乐暂未返回内容，可稍后重新查询。".into(),
        };
    }
    let mut parts = Vec::new();
    if let Ask::Search(_, index)
    | Ask::SearchLists(_, index)
    | Ask::SearchAlbums(_, index)
    | Ask::Chart(_, index)
    | Ask::Playlist(_, index) = ask
    {
        parts.push(format!("已查询 {} 页", u64::from(*index) + 1));
    }
    if !answer.songs.is_empty() {
        parts.push(format!("本地匹配 {matched} 首"));
        if answer.more {
            parts.push("仅保存已加载的歌曲".into());
        }
    } else if !answer.albums.is_empty() {
        parts.push("在 QQ 音乐官网查看专辑曲目".into());
    } else {
        parts.push("选择列表查看歌曲".into());
    }
    parts.join("    ·    ")
}

fn verification_request(report: bool) -> Ask {
    if report {
        Ask::Report(Period::Day, Devices::All)
    } else {
        Ask::Daily
    }
}

fn verifies_access(req: &Ask) -> bool {
    matches!(req, Ask::Daily | Ask::Report(Period::Day, Devices::All))
}

fn probe_name(report: bool) -> &'static str {
    if report {
        "全部设备的听歌日报"
    } else {
        "每日推荐"
    }
}

impl Personal {
    // Opening the editor neither reads the environment nor sends a request.
    pub fn open_authorization(&mut self) {
        if self.client.is_none() {
            self.edit_key = true;
            self.focus_key = true;
        }
    }
    pub fn library_changed(&mut self) {
        self.assistant.matches.clear();
        self.report.matches.clear();
    }

    pub fn set_playlist(&mut self, id: i64) {
        self.input = format!("歌单 {id}");
        if self.verified || self.client.is_none() {
            self.invalidate(false);
        }
    }
    fn tab(&mut self, report: bool) -> &mut Tab {
        if report {
            &mut self.report
        } else {
            &mut self.assistant
        }
    }
    fn cancel_request(&mut self) {
        if self.active.take().is_some()
            && let Some(client) = &self.client
        {
            client.cancel();
        }
        self.day_requested = None;
    }
    fn invalidate(&mut self, report: bool) {
        if !report {
            self.parent = None;
        }
        if self
            .active
            .as_ref()
            .is_some_and(|(req, _)| is_report(req) == report)
        {
            self.cancel_request();
        }
        *self.tab(report) = Tab::default();
    }
    fn back_to_lists(&mut self) {
        if let Some(tab) = self.parent.take() {
            self.invalidate(false);
            self.assistant = tab;
        }
    }
    fn forget_key(&mut self, ctx: &Context) {
        self.secret.zeroize();
        TextEdit::store_state(ctx, Id::new(KEY_ID), Default::default());
        self.edit_key = false;
        self.focus_key = false;
    }
    fn disconnect(&mut self, ctx: &Context) {
        #[cfg(windows)]
        let error = self
            .saved_session
            .then(|| self.grant.forget().err())
            .flatten();
        self.reset_connection(ctx);
        #[cfg(windows)]
        {
            self.auth_error = error;
        }
    }
    fn reset_connection(&mut self, ctx: &Context) {
        self.forget_key(ctx);
        self.input.zeroize();
        TextEdit::store_state(ctx, Id::new(QUERY_ID), Default::default());
        *self = Self::default();
    }
    fn cancel_connection(&mut self, ctx: &Context) {
        // A link handed off from the public search bar is still the user's
        // pending intent. Cancelling verification never sends that link.
        let pending = query(&self.input);
        self.reset_connection(ctx);
        if let Ok(Ask::Playlist(id, _)) = pending {
            self.set_playlist(id);
        }
    }
    fn connect(&mut self, ctx: &Context, env: bool, report: bool) {
        if self.client.is_some() || self.active.is_some() {
            return;
        }
        let mut key = if env {
            std::env::var("QQMUSIC_API_KEY").unwrap_or_default()
        } else {
            std::mem::take(&mut self.secret)
        };
        let client = Client::new(key.trim());
        key.zeroize();
        self.begin_connection(ctx, report, client, env, false);
    }
    fn begin_connection(
        &mut self,
        ctx: &Context,
        report: bool,
        client: Result<Client, String>,
        env: bool,
        stored: bool,
    ) {
        self.saved_session = stored && client.is_ok();
        self.from_env = env;
        self.save_error = None;
        self.forget_key(ctx);
        self.invalidate(false);
        self.invalidate(true);
        self.comparison = DayComparison::default();
        self.day_requested = None;
        self.client = None;
        self.verified = false;
        self.auth_error = None;
        match client {
            Ok(c) => {
                self.client = Some(c);
                self.ask(ctx, verification_request(report));
            }
            Err(e) => {
                self.auth_error = Some(if env {
                    "启动环境没有可用的 QQMUSIC_API_KEY".into()
                } else {
                    e
                });
                self.edit_key = true;
            }
        }
    }
    #[cfg(windows)]
    fn remember_verified(&mut self) {
        if !self.verified || self.saved_session || self.from_env {
            return;
        }
        if let Some(client) = &self.client {
            self.save_error = client.save_to(&mut self.grant).err();
            self.saved_session = self.save_error.is_none();
        }
    }
    fn fail(&mut self, req: Ask, message: String) {
        if self.client.is_some() && !self.verified {
            self.auth_error = Some(message);
        } else {
            self.tab(is_report(&req)).fail(req, message);
        }
    }
    fn begin(&mut self, req: &Ask, now: Instant) -> bool {
        let report = is_report(req);
        if self.active.is_some() || !self.tab(report).begin(req) {
            return false;
        }
        if self
            .started
            .is_some_and(|t| now.saturating_duration_since(t) < Duration::from_millis(1100))
        {
            self.fail(req.clone(), "请稍候一秒再查询".into());
            return false;
        }
        self.day_requested =
            matches!(req, Ask::Report(Period::Day, _)).then(|| Local::now().date_naive());
        self.started = Some(now);
        true
    }
    fn ask(&mut self, ctx: &Context, req: Ask) {
        if !self.verified && !verifies_access(&req) {
            return;
        }
        self.auth_error = None;
        let Some(c) = self.client.clone() else {
            self.edit_key = true;
            return;
        };
        if !self.begin(&req, Instant::now()) {
            return;
        }
        let (tx, rx) = mpsc::channel();
        let task = req.clone();
        let c = c.ticket();
        let repaint = ctx.clone();
        if thread::Builder::new()
            .name("Luma QQ personal query".into())
            .spawn(move || {
                if tx.send(c.query(&task)).is_ok() {
                    repaint.request_repaint();
                }
            })
            .is_ok()
        {
            self.active = Some((req, rx));
        } else {
            self.fail(req, "未能启动个人查询".into());
        }
    }
    fn expire_day(&mut self, today: NaiveDate) {
        if self.comparison.date.is_some_and(|d| d != today) {
            self.comparison = DayComparison::default();
            if matches!(
                self.report.result.as_ref(),
                Some((Ask::Report(Period::Day, _), _))
            ) {
                self.report = Tab::default();
                self.report.error = Some("日期已变更，请重新查询日报".into());
            }
        }
    }
    fn poll(&mut self, ctx: &Context) {
        let Some((_, rx)) = &self.active else { return };
        let answer = match rx.try_recv() {
            Err(TryRecvError::Empty) => return,
            Err(TryRecvError::Disconnected) => Err("查询已中断".into()),
            Ok(v) => v,
        };
        let (req, _) = self.active.take().unwrap();
        let report = is_report(&req);
        match answer {
            Err(e) => {
                self.day_requested = None;
                if e == AUTH_ERROR {
                    if self.verified {
                        // Only the dedicated disconnect and forget buttons
                        // remove a saved grant. A service error is not consent.
                        self.reset_connection(ctx);
                    } else {
                        self.cancel_connection(ctx);
                    }
                    self.auth_error = Some(e);
                    self.open_authorization();
                } else {
                    self.fail(req, e);
                }
            }
            Ok(answer) => {
                if matches!(req, Ask::Report(Period::Day, _)) && answer.day_seconds.is_none() {
                    self.fail(req, "日报缺少有效的听歌时长".into());
                    self.day_requested = None;
                    return;
                }
                if let (Ask::Report(Period::Day, dev), Some(day), Some(seconds)) =
                    (&req, self.day_requested.take(), answer.day_seconds)
                {
                    let now = Local::now().naive_local();
                    if day != now.date() {
                        self.comparison = DayComparison::default();
                        self.fail(req, "日期已变更，请重新查询日报".into());
                        return;
                    }
                    self.comparison.record(day, now.time(), *dev, seconds);
                }
                if self.client.is_some() && verifies_access(&req) {
                    self.verified = true;
                    self.auth_error = None;
                }
                self.tab(report).accept(req, answer);
            }
        }
    }
    fn auth(&mut self, ui: &mut Ui, r: Rect, report: bool) -> Option<Action> {
        let mut out = None;
        let panel = UiBuilder::new()
            .id_salt("qq-skill-info")
            .max_rect(r)
            .layout(Layout::top_down(Align::Min));
        ui.scope_builder(panel, |ui| {
            ui.set_clip_rect(r.intersect(ui.clip_rect()));
            ScrollArea::vertical()
                .id_salt("qq-skill-info-scroll")
                .show(ui, |ui| {
                    ui.spacing_mut().item_spacing = vec2(10., 10.);
                    ui.spacing_mut().interact_size.y = 34.;
                    let title = if report {
                        "查看 QQ 音乐听歌报告"
                    } else {
                        "连接 QQ 音乐个人助手"
                    };
                    ui.label(RichText::new(title).font(font(22., 2)).color(FG));
                    if let Some((active, _)) = &self.active {
                        let name = probe_name(is_report(active));
                        ui.horizontal_wrapped(|ui| {
                            ui.add(Spinner::new().size(19.).color(ACC));
                            ui.label(format!("正在查询{name}，验证个人授权…"));
                            if ui.button("取消连接").clicked() {
                                self.cancel_connection(ui.ctx());
                            }
                        });
                        return;
                    }
                    let intro = if report {
                        "可单看 PC/Mac 或手机，也可查询全部设备的日、周、月报。Luma 不会上报本地播放。"
                    } else {
                        "查询推荐、歌曲、专辑和歌单，匹配本地音乐。个人授权不包含整曲播放。"
                    };
                    ui.label(RichText::new(intro).font(font(15., 0)).color(DIM));
                    ui.label(
                        RichText::new(format!(
                            "连接时将向 QQ 音乐查询一次{}，验证成功后显示结果。",
                            probe_name(report)
                        ))
                        .color(FG),
                    );
                    if !report && let Ok(Ask::Playlist(id, _)) = query(&self.input) {
                        ui.label(
                            RichText::new(format!("待查询歌单  {id}    ·    连接后点「查看歌单」"))
                                .color(ACC),
                        );
                    }
                    if let Some(e) = &self.auth_error {
                        ui.colored_label(HEART, e);
                    }
                    if self.client.is_some() {
                        ui.horizontal_wrapped(|ui| {
                            if ui.button("重新验证").clicked() {
                                self.ask(ui.ctx(), verification_request(report));
                            }
                            if ui.button("取消连接").clicked() {
                                self.cancel_connection(ui.ctx());
                            }
                        });
                        ui.label(
                            RichText::new(if report {
                                "暂无日报时，可切换到个人助手，用每日推荐重新验证。"
                            } else {
                                "也可以切换到听歌报告，用全部设备的日报重新验证。"
                            })
                            .size(13.)
                            .color(DIM),
                        );
                        return;
                    }
                    #[cfg(windows)]
                    if self.grant.present() {
                        ui.horizontal_wrapped(|ui| {
                            if ui.add(Button::new("使用已保存授权").fill(ACC).min_size(vec2(148.,36.)))
                                .on_hover_text("用当前 Windows 用户读取并验证这份个人授权")
                                .clicked() {
                                let client = Client::from_store(&mut self.grant);
                                self.begin_connection(ui.ctx(), report, client, false, true);
                            }
                            if ui.button("忘记已保存授权").clicked() {
                                self.auth_error = self.grant.forget().err();
                            }
                        });
                        if self.client.is_some() { return; }
                    }
                    ui.horizontal_wrapped(|ui| {
                        if ui
                            .add(
                                Button::new(
                                    RichText::new("获取个人授权 ↗")
                                        .color(BASE)
                                        .font(font(14., 1)),
                                )
                                .fill(ACC)
                                .min_size(vec2(142., 36.))
                                .corner_radius(18.),
                            )
                            .on_hover_text("在 QQ 音乐官网获取自己的 Skills Key")
                            .clicked()
                        {
                            out = Some(Action::Open(SKILL_URL.into()));
                        }
                        if !self.edit_key && ui.button("使用我的 Key").clicked() {
                            self.open_authorization();
                            self.auth_error = None;
                        }
                        if ui
                            .button("用环境变量连接")
                            .on_hover_text("点击后读取 QQMUSIC_API_KEY 并向 QQ 音乐验证")
                            .clicked()
                        {
                            self.connect(ui.ctx(), true, report);
                        }
                        if report && ui.link("设备范围说明").clicked() {
                            out = Some(Action::Open(REPORT_DOC.into()));
                        }
                    });
                    if self.edit_key {
                        ui.horizontal_wrapped(|ui| {
                            let space = (ui.available_width() - 170.).clamp(120., 418.);
                            let field = ui.add_sized(
                                [space, 36.],
                                TextEdit::singleline(&mut self.secret)
                                    .password(true)
                                    .font(font(15., 0))
                                    .id(Id::new(KEY_ID))
                                    .char_limit(513)
                                    .hint_text("QQ 音乐 Skills 个人 Key"),
                            );
                            if std::mem::take(&mut self.focus_key) {
                                field.request_focus();
                            }
                            if let Some(mut state) = TextEdit::load_state(ui.ctx(), field.id) {
                                state.clear_undoer();
                                TextEdit::store_state(ui.ctx(), field.id, state);
                            }
                            let go = field.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
                            let ready = !self.secret.trim().is_empty();
                            let connect =
                                ui.add_enabled(ready, Button::new("连接并验证")).clicked();
                            if connect || (go && ready) {
                                self.connect(ui.ctx(), false, report);
                            }
                            if ui.button("取消").clicked() {
                                self.forget_key(ui.ctx());
                                self.auth_error = None;
                            }
                        });
                    }
                    ui.label(
                        RichText::new("新授权默认仅本次使用。请勿输入 QQ 密码。")
                            .size(13.)
                            .color(DIM),
                    );
                });
        });
        out
    }
    pub fn show(&mut self, ui: &mut Ui, r: Rect, tracks: &[Track], report: bool) -> Option<Action> {
        self.expire_day(Local::now().date_naive());
        self.poll(ui.ctx());
        if self.client.is_none() || !self.verified {
            return self.auth(ui, r, report);
        }
        if report && self.period == 0 && self.comparison.date.is_some() {
            let now = Local::now().naive_local();
            let tomorrow = now
                .date()
                .succ_opt()
                .unwrap_or(now.date())
                .and_time(NaiveTime::MIN);
            if let Ok(d) = (tomorrow - now).to_std() {
                ui.ctx().request_repaint_after(d);
            }
        }
        let x = r.left();
        let y = r.top();
        let w = r.width();
        let end = r.right();
        let mut request = None;
        let mut exit = false;
        let mut back = false;
        let busy = self.active.is_some();
        let pending = self
            .active
            .as_ref()
            .is_some_and(|(req, _)| is_report(req) == report);
        let mut controls_end = y;
        ui.scope_builder(
            UiBuilder::new()
                .id_salt("qq-assistant-controls")
                .max_rect(r)
                .layout(Layout::top_down(Align::Min)),
            |ui| {
                ui.set_clip_rect(r.intersect(ui.clip_rect()));
                ui.spacing_mut().item_spacing = vec2(10., 9.);
                ui.spacing_mut().interact_size.y = 34.;
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new(if self.saved_session {"Skills 已连接  ·  已保存  ·  只读"} else {"Skills 已连接  ·  本次只读查询"})
                            .font(font(14., 1))
                            .color(ACC),
                    )
                    .on_hover_text("可查询推荐、搜索结果和听歌报告。保存歌单仅写入本地。");
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        exit = ui
                            .button("断开连接")
                            .on_hover_text("清除当前授权及其本机副本、报告和查询结果，保留已保存的歌单")
                            .clicked();
                        #[cfg(windows)]
                        if !self.from_env && !self.saved_session && !self.grant.present()
                            && ui.button("记住授权").on_hover_text("将当前授权交由 Windows 用户保护，存入 LumaData。下次需主动连接。").clicked() {
                            self.remember_verified();
                        }
                        if !report && self.parent.is_some() {
                            back = ui.button("返回列表").clicked();
                        }
                        if busy {
                            let cancel = if pending {
                                "取消查询"
                            } else if report {
                                "取消助手查询"
                            } else {
                                "取消报告查询"
                            };
                            if ui.button(cancel).clicked() {
                                self.cancel_request();
                            }
                        }
                    });
                });
                if let Some(error) = &self.save_error {
                    ui.label(RichText::new(error).size(13.).color(DIM));
                }
                ui.add_enabled_ui(!pending, |ui| {
                    if report {
                        let periods = [Period::Day, Period::Week, Period::Month];
                        let devices = DEVICES;
                        let before = (self.period, self.device);
                        ui.horizontal_wrapped(|ui| {
                            for (i, title) in ["日报", "周报", "月报"].iter().enumerate() {
                                ui.selectable_value(&mut self.period, i, *title);
                            }
                            ComboBox::from_id_salt("qq-device-scope")
                                .width(138.)
                                .selected_text(device_title(devices[self.device]))
                                .show_ui(ui, |ui| {
                                    for (i, &dev) in devices.iter().enumerate() {
                                        ui.selectable_value(&mut self.device, i, device_title(dev));
                                    }
                                });
                            if ui.add_enabled(!busy, Button::new("查询报告")).clicked() {
                                request =
                                    Some(Ask::Report(periods[self.period], devices[self.device]))
                            }
                        });
                        if before != (self.period, self.device) {
                            self.invalidate(true);
                        }
                        if self.period == 0
                            && let Some(dev) = self.comparison.show(
                                ui,
                                Local::now().date_naive(),
                                devices[self.device],
                                !busy,
                            )
                            && let Some(index) = devices.iter().position(|&d| d == dev)
                        {
                            self.device = index;
                            request = Some(Ask::Report(Period::Day, dev));
                        }
                        ui.label(
                            RichText::new(
                                "设备筛选仅影响报告查询。好友排行与年度回顾是否计入 PC 仍未确认。",
                            )
                            .color(DIM)
                            .size(13.),
                        );
                    } else {
                        ui.horizontal_wrapped(|ui| {
                            if ui.add_enabled(!busy, Button::new("每日推荐")).clicked() {
                                request = Some(Ask::Daily);
                            }
                            if ui.add_enabled(!busy, Button::new("猜你喜欢")).clicked() {
                                request = Some(Ask::Radio);
                            }
                            if ui.add_enabled(!busy, Button::new("音乐榜单")).clicked() {
                                request = Some(Ask::Charts);
                            }
                            let playlist = matches!(query(&self.input), Ok(Ask::Playlist(..)));
                            let gap = if playlist { 100. } else { 220. };
                            let space = (ui.available_width() - gap).clamp(148., 620.);
                            let rejected = reject_key_paste(ui, Id::new(QUERY_ID));
                            let edit = ui.add_sized(
                                [space, 36.],
                                TextEdit::singleline(&mut self.input)
                                    .id(Id::new(QUERY_ID))
                                    .char_limit(1024)
                                    .font(font(14., 0))
                                    .hint_text("关键词或歌单链接"),
                            );
                            if rejected || edit.changed() {
                                self.invalidate(false);
                                if rejected || contains_key(&self.input) {
                                    self.input.zeroize();
                                    TextEdit::store_state(
                                        ui.ctx(),
                                        Id::new(QUERY_ID),
                                        Default::default(),
                                    );
                                    self.assistant.error = Some(KEY_WARNING.into());
                                    ui.ctx().request_repaint();
                                }
                            }
                            let mut kind = None;
                            let ready = !busy && !self.input.trim().is_empty();
                            if playlist {
                                if ui.add_enabled(ready, Button::new("查看歌单")).clicked() {
                                    kind = Some(SearchKind::List);
                                }
                            } else {
                                for (label, search) in [
                                    ("搜歌曲", SearchKind::Song),
                                    ("搜歌单", SearchKind::List),
                                    ("搜专辑", SearchKind::Album),
                                ] {
                                    if ui.add_enabled(ready, Button::new(label)).clicked() {
                                        kind = Some(search);
                                    }
                                }
                            }
                            if kind.is_some()
                                || ready
                                    && edit.lost_focus()
                                    && ui.input(|i| i.key_pressed(Key::Enter))
                            {
                                match requested_query(&self.input, kind) {
                                    Ok(q) => request = Some(q),
                                    Err(e) => {
                                        self.invalidate(false);
                                        self.assistant.error = Some(e);
                                    }
                                }
                            }
                        });
                    }
                });
                controls_end = ui.min_rect().bottom() + 14.;
            },
        );
        if exit {
            self.disconnect(ui.ctx());
            return None;
        }
        if back {
            self.back_to_lists();
            return None;
        }
        if let Some(req) = request {
            if !report {
                self.parent = None;
            }
            self.ask(ui.ctx(), req)
        }
        let top = controls_end;
        let busy = self.active.is_some();
        let pending = self
            .active
            .as_ref()
            .is_some_and(|(req, _)| is_report(req) == report);
        let tab = self.tab(report);
        if pending && tab.result.is_none() {
            ui.place(
                center(x + 10., top + 16., 22., 22.),
                Spinner::new().size(19.).color(ACC),
            );
            label(
                ui,
                x + 33.,
                top + 16.,
                "正在查询 QQ 音乐…",
                14.,
                0,
                DIM,
                w - 34.,
            );
            return None;
        }
        tab.refresh_matches(tracks);
        let Some((ask, a)) = tab.result.as_ref() else {
            if let Some(e) = &tab.error {
                label(ui, x, top + 17., e, 14., 0, HEART, w - 100.);
                if !busy
                    && let Some(req) = tab.retry.clone()
                    && pill(ui, rect(end - 91., top, 91., 32.), None, "重试", false)
                {
                    self.ask(ui.ctx(), req);
                }
                return None;
            }
            let helper = if report {
                "请选择设备范围，查询 QQ 音乐的统计数据。"
            } else {
                "可搜歌单名、粘贴歌单链接或输入“歌单 12345”按编号查询。"
            };
            label(ui, x, top + 22., helper, 15., 0, DIM, w);
            return None;
        };
        let next = tab.next();
        let albums = matches!(ask, Ask::SearchAlbums(..));
        let grouped = albums || matches!(ask, Ask::Charts | Ask::SearchLists(..));
        let right_gap = if grouped {
            if next.is_some() { 100. } else { 0. }
        } else if report {
            0.
        } else if next.is_some() {
            221.
        } else {
            124.
        };
        let title = result_title(ask, a);
        let heading = if albums {
            format!("{title}    ·    {} 张", a.albums.len())
        } else if grouped {
            format!("{title}    ·    {} 个", a.collections.len())
        } else if report {
            title.clone()
        } else {
            format!("{title}    ·    {} 首", a.songs.len())
        };
        label(ui, x, top + 16., heading, 19., 2, FG, w - right_gap);
        let summary = result_description(ask, a, tab.matches.iter().flatten().count());
        let (detail, color) = if pending {
            ("正在加载下一页…", DIM)
        } else if let Some(e) = &tab.error {
            (e.as_str(), HEART)
        } else {
            (summary.as_str(), DIM)
        };
        label(ui, x, top + 46., detail, 14., 0, color, w);
        if !report
            && !a.songs.is_empty()
            && pill(
                ui,
                rect(end - 117., top, 117., 32.),
                None,
                "保存到歌单",
                false,
            )
        {
            return loaded_playlist(ask, a).map(|mut list| {
                // Pagination can stop early on a repeated page or a failed
                // next request. Such snapshots must not replace a full list.
                list.partial |= tab.error.is_some();
                Action::Save(list)
            });
        }
        if !busy
            && let Some(n) = next
            && pill(
                ui,
                rect(end - if grouped { 91. } else { 216. }, top, 91., 32.),
                None,
                if tab.retry.is_some() {
                    "重试此页"
                } else {
                    "加载更多"
                },
                false,
            )
        {
            self.ask(ui.ctx(), n);
            return None;
        }
        if grouped {
            let table = rect(x, top + 70., w, r.bottom() - top - 70.);
            let selected = rows(
                ui,
                table,
                if albums {
                    "qq-albums"
                } else {
                    "qq-collections"
                },
                if albums {
                    a.albums.len()
                } else {
                    a.collections.len()
                },
                std::mem::take(&mut tab.reset),
                |ui, row, i| {
                    let (title, subtitle, action) = if albums {
                        let album = &a.albums[i];
                        let subtitle = [album.artist.as_str(), album.public_time.as_str()]
                            .into_iter()
                            .filter(|s| !s.is_empty())
                            .collect::<Vec<_>>()
                            .join("    ·    ");
                        (album.title.as_str(), subtitle, "官网专辑")
                    } else {
                        let entry = &a.collections[i];
                        (entry.name.as_str(), entry.subtitle.clone(), "查看歌曲")
                    };
                    let response = hit(ui, row, ("personal-list", i));
                    let enabled = !busy || albums;
                    if enabled && (response.hovered() || response.has_focus()) {
                        ui.painter().rect_filled(row, 12., pale(12));
                    }
                    let y = row.center().y;
                    label(
                        ui,
                        row.left() + 14.,
                        if subtitle.is_empty() { y } else { y - 10. },
                        title,
                        16.,
                        1,
                        FG,
                        row.width() - 120.,
                    );
                    if !subtitle.is_empty() {
                        label(
                            ui,
                            row.left() + 14.,
                            y + 12.,
                            &subtitle,
                            13.,
                            0,
                            DIM,
                            row.width() - 120.,
                        );
                    }
                    label(
                        ui,
                        row.right() - 86.,
                        y,
                        action,
                        14.,
                        1,
                        if enabled { ACC } else { DIM },
                        84.,
                    );
                    (enabled && response.clicked()).then_some(i)
                },
            );
            if let Some(index) = selected {
                if albums {
                    let url = Share::Album(a.albums[index].mid.clone()).url();
                    return (!url.is_empty()).then_some(Action::Open(url));
                }
                let request = a.collections[index].request.clone();
                self.parent = Some(std::mem::take(&mut self.assistant));
                self.ask(ui.ctx(), request);
            }
            return None;
        }
        let table = rect(x, top + 70., w, r.bottom() - top - 70.);
        rows(
            ui,
            table,
            if report {
                "qq-report-answer"
            } else {
                "qq-answer"
            },
            a.songs.len(),
            std::mem::take(&mut tab.reset),
            |ui, row, i| {
                result_row(
                    ui,
                    row,
                    &a.songs[i],
                    i,
                    tab.matches[i].as_ref().map(|m| m.0),
                    0,
                )
                .map(|a| a.in_queue(i, tab.matches.iter().map(|m| m.as_ref().map(|m| m.0))))
            },
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn answer(title: &str, more: bool) -> Answer {
        Answer {
            collections: Vec::new(),
            albums: Vec::new(),
            durations: HashMap::new(),
            day_seconds: None,
            heading: "示例".to_owned(),
            detail: String::new(),
            songs: vec![Hit {
                numeric_id: None,
                title: title.to_owned(),
                artist: "示例歌手".to_owned(),
                mid: "A1".to_owned(),
                album: String::new(),
            }],
            more,
        }
    }

    // Feed the UI the same messages an explicit worker would send, without
    // constructing a client, starting a worker or reading any credentials.
    fn deliver(p: &mut Personal, req: Ask, reply: Reply) {
        let (tx, rx) = mpsc::channel();
        p.active = Some((req, rx));
        assert!(tx.send(reply).is_ok());
        p.poll(&Context::default());
        assert!(p.active.is_none());
    }

    #[test]
    fn intent_is_explicit_and_skips_secrets_or_foreign_links() {
        assert_eq!(query("今天听什么").unwrap(), Ask::Daily);
        assert_eq!(query(" 歌单 987 ").unwrap(), Ask::Playlist(987, 0));
        assert_eq!(
            query("https://i2.y.qq.com/a/playlist/443?from=x").unwrap(),
            Ask::Playlist(443, 0)
        );
        for s in [
            "",
            "歌单 0",
            "https://other.invalid/",
            "qmk-example",
            "QMK-EXAMPLE",
            "//other.invalid/",
            "https://i2.y.qq.com/a/playlist/443?x=qmk-example",
        ] {
            assert!(query(s).is_err())
        }
    }
    #[test]
    fn personal_success_is_required_and_rejected_access_erases_both_views() {
        let ctx = Context::default();
        let mut p = Personal::default();
        p.open_authorization();
        assert!(p.edit_key && p.focus_key && p.active.is_none());
        assert_eq!(verification_request(false), Ask::Daily);
        assert_eq!(
            verification_request(true),
            Ask::Report(Period::Day, Devices::All)
        );
        p.secret = "invalid example".into();
        p.connect(&ctx, false, false);
        assert!(p.client.is_none() && p.active.is_none() && p.secret.is_empty());
        assert!(p.auth_error.is_some() && !p.verified);

        p.client = Some(Client::new("qmk-offline-test").unwrap());
        deliver(&mut p, Ask::Search("甲".into(), 0), Ok(answer("甲", false)));
        assert!(!p.verified);
        deliver(
            &mut p,
            verification_request(true),
            Ok(answer("缺失时长", false)),
        );
        assert!(!p.verified && p.report.result.is_none());
        deliver(&mut p, verification_request(false), Err("网络超时".into()));
        assert!(!p.verified && p.client.is_some());
        assert_eq!(p.auth_error.as_deref(), Some("网络超时"));
        let req = verification_request(true);
        assert!(p.begin(&req, Instant::now()));
        let mut day = answer("日报", false);
        day.day_seconds = Some(0);
        deliver(&mut p, req, Ok(day));
        assert!(p.verified && p.auth_error.is_none());
        assert_eq!(p.comparison.readings[0].unwrap().seconds, 0);
        deliver(&mut p, Ask::Daily, Ok(answer("推荐", false)));
        p.input = "合成关键词".into();
        deliver(&mut p, Ask::Radio, Err(AUTH_ERROR.into()));
        assert!(p.client.is_none() && !p.verified && p.edit_key);
        assert!(p.input.is_empty() && p.secret.is_empty());
        assert!(p.report.result.is_none() && p.assistant.result.is_none());
        assert!(p.comparison.date.is_none());
        assert_eq!(p.auth_error.as_deref(), Some(AUTH_ERROR));
    }

    #[test]
    fn cancellation_preserves_staged_playlist_and_rejects_late_verification() {
        let ctx = Context::default();
        let mut p = Personal::default();
        let (tx, rx) = mpsc::channel();
        p.client = Some(Client::new("qmk-offline-test").unwrap());
        p.active = Some((Ask::Daily, rx));
        p.set_playlist(4242);
        assert!(p.active.is_some());
        p.cancel_connection(&ctx);
        assert!(tx.send(Ok(answer("过期结果", false))).is_err());
        p.poll(&ctx);
        assert!(!p.verified && p.client.is_none() && p.active.is_none());
        assert_eq!(p.input, "歌单 4242");
        assert!(p.assistant.result.is_none());
    }

    #[test]
    fn long_playlist_snapshots_retain_duplicates_and_recording_metadata() {
        let mut tab = Tab::default();
        for page in 0..64 {
            let req = Ask::Playlist(432, page);
            assert!(tab.begin(&req));
            let mut a = Answer {
                heading: if page == 0 {
                    "第一张歌单".into()
                } else {
                    "歌单详情".into()
                },
                more: page < 63,
                ..Default::default()
            };
            for offset in 0..50 {
                let i = page * 50 + offset;
                let mid = format!("MID{i}");
                a.durations.insert(mid.clone(), 120.25 + i as f32);
                a.songs.push(Hit {
                    numeric_id: None,
                    title: format!("第 {i} 首"),
                    artist: "歌手".into(),
                    album: format!("专辑 {page}"),
                    mid,
                });
            }
            if page == 0 {
                a.songs.push(a.songs[0].clone());
            }
            tab.accept(req, a);
            let (last, data) = tab.result.as_ref().unwrap();
            if page == 7 {
                let partial = loaded_playlist(last, data).unwrap();
                assert_eq!(partial.songs.len(), 401);
                assert!(result_description(last, data, 0).contains("仅保存已加载"));
            }
        }
        assert!(tab.next().is_none());
        let (req, a) = tab.result.as_ref().unwrap();
        let saved = loaded_playlist(req, a).unwrap();
        assert_eq!(saved.name, "第一张歌单");
        assert_eq!(saved.songs.len(), 3201);
        assert_eq!(saved.songs[0].mid, saved.songs[50].mid);
        assert_eq!(saved.songs[50].duration, 120.25);
        assert_eq!(saved.songs[51].title, "第 50 首");
        let last = saved.songs.last().unwrap();
        assert_eq!(last.title, "第 3199 首");
        assert_eq!(last.artist, "歌手");
        assert_eq!(last.mid, "MID3199");
        assert_eq!(last.album, "专辑 63");
        assert_eq!(last.duration, 3319.25);
        assert!(!result_description(req, a, 1).contains("仅保存已加载"));
    }

    #[test]
    fn album_results_are_distinct_from_song_and_collection_pages() {
        use crate::qq_assistant::Album;
        let mut tab = Tab::default();
        let first = Ask::SearchAlbums("钢琴".into(), 0);
        assert_eq!(query("专辑 钢琴").unwrap(), first);
        assert_eq!(
            requested_query("钢琴", Some(SearchKind::Album)).unwrap(),
            first
        );
        for (page, mids) in [["A1", "A2"], ["A2", "A3"], ["A3", "A1"]]
            .into_iter()
            .enumerate()
        {
            let req = Ask::SearchAlbums("钢琴".into(), page as u32);
            if page > 0 {
                assert!(!tab.begin(&Ask::Search("钢琴".into(), page as u32)));
                assert_eq!(tab.next(), Some(req.clone()));
            }
            let albums = mids
                .into_iter()
                .map(|mid| Album {
                    mid: mid.into(),
                    title: format!("专辑 {mid}"),
                    artist: "演奏家".into(),
                    public_time: "2020-01-01".into(),
                })
                .collect();
            tab.accept(
                req,
                Answer {
                    albums,
                    more: true,
                    ..Default::default()
                },
            );
        }
        assert!(tab.next().is_none());
        let (req, a) = tab.result.as_ref().unwrap();
        assert_eq!(
            a.albums.iter().map(|v| v.mid.as_str()).collect::<Vec<_>>(),
            ["A1", "A2", "A3"]
        );
        assert!(loaded_playlist(req, a).is_none());
    }

    #[test]
    fn local_match_uses_duration_and_refreshes_on_library_edits() {
        let mut p = Personal::default();
        let mut a = answer("录音", false);
        a.songs[0].album = "录音室".into();
        a.durations.insert("A1".into(), 150.);
        let mut tracks = [128., 150.].map(|duration| Track {
            title: "录音".into(),
            artist: "示例歌手".into(),
            album: "录音室".into(),
            path: format!("{duration}.mp3").into(),
            duration,
            ..Default::default()
        });
        p.assistant.accept(Ask::Daily, a);
        p.assistant.refresh_matches(&tracks);
        assert_eq!(p.assistant.matches[0].as_ref().unwrap().0, 1);
        tracks[0].duration = 150.;
        p.library_changed();
        p.assistant.refresh_matches(&tracks);
        assert!(p.assistant.matches[0].is_none());
        let mut report = answer("录音", false);
        report.songs[0].album = "2 次".into();
        assert!(song_metadata(&report, true)[0].album.is_empty());
        assert!(loaded_playlist(&verification_request(true), &report).is_none());
    }

    #[test]
    fn playlist_pagination_stops_on_replayed_pages_but_keeps_repeated_songs() {
        fn page(mids: [&str; 3], more: bool) -> Answer {
            let mut a = answer("甲", more);
            a.songs = mids
                .map(|mid| Hit {
                    mid: mid.into(),
                    ..a.songs[0].clone()
                })
                .into();
            a
        }
        let mut tab = Tab::default();
        tab.accept(Ask::Playlist(8, 0), page(["A1", "A1", "A2"], true));
        tab.accept(tab.next().unwrap(), page(["A2", "A1", "A3"], true));
        tab.accept(tab.next().unwrap(), page(["A2", "A1", "A3"], true));
        assert!(tab.next().is_none());
        assert!(tab.error.as_deref().unwrap().contains("重复页"));
        let (_, a) = tab.result.unwrap();
        assert_eq!(
            a.songs.iter().map(|s| s.mid.as_str()).collect::<Vec<_>>(),
            ["A1", "A1", "A2", "A2", "A1", "A3"]
        );
    }

    #[test]
    fn authorization_screen_masks_input_and_shows_actual_pending_query_across_tabs() {
        let ctx = Context::default();
        crate::design::setup(&ctx);
        let render = |p: &mut Personal, report: bool| {
            let area = rect(0., 0., 658., 308.);
            let frame = ctx.run(
                RawInput {
                    screen_rect: Some(area),
                    ..Default::default()
                },
                |ctx| {
                    CentralPanel::default().frame(Frame::NONE).show(ctx, |ui| {
                        assert!(p.show(ui, area, &[], report).is_none());
                    });
                },
            );
            let mut labels = Vec::new();
            for shape in frame.shapes {
                if let Shape::Text(text) = shape.shape {
                    let value = text.galley.text();
                    assert!(!value.contains("offline-test"));
                    labels.push(value.to_owned());
                }
            }
            labels.join(" ")
        };
        let mut p = Personal::default();
        p.open_authorization();
        p.secret = "qmk-offline-test".into();
        let initial = render(&mut p, false);
        for phrase in [
            "获取个人授权",
            "连接并验证",
            "每日推荐",
            "用环境变量连接",
            "取消",
        ] {
            assert!(initial.contains(phrase), "missing {phrase} in {initial}");
        }
        assert!(!initial.contains("已连接"));
        assert!(p.active.is_none() && p.client.is_none());
        p.forget_key(&ctx);
        p.client = Some(Client::new("qmk-offline-test").unwrap());
        let (tx, rx) = mpsc::channel();
        p.active = Some((Ask::Daily, rx));
        let pending = render(&mut p, true);
        assert!(pending.contains("正在查询每日推荐") && pending.contains("取消连接"));
        assert!(!pending.contains("已连接"));
        assert!(tx.send(Ok(answer("每日推荐结果", false))).is_ok());
        let connected = render(&mut p, false);
        for phrase in ["已连接", "只读", "断开连接", "每日推荐结果", "保存到歌单"]
        {
            assert!(
                connected.contains(phrase),
                "missing {phrase} in {connected}"
            );
        }
        p.disconnect(&ctx);
        let disconnected = render(&mut p, true);
        assert!(!disconnected.contains("已连接"));
        assert!(disconnected.contains("全部设备的听歌日报"));
    }

    #[test]
    fn overlapping_search_pages_complete_missing_credits_without_reordering() {
        let mut tab = Tab::default();
        let mut first = answer("录音", true);
        first.songs[0].artist.clear();
        tab.accept(Ask::Search("录音".into(), 0), first);
        let mut second = answer("录音 (Live)", true);
        second.songs[0].album = "现场".into();
        second.songs[0].numeric_id = Some(470);
        second.durations.insert("A1".into(), 185.);
        second.songs.push(Hit {
            mid: "B2".into(),
            ..second.songs[0].clone()
        });
        tab.accept(tab.next().unwrap(), second);
        let (req, a) = tab.result.as_ref().unwrap();
        assert_eq!(a.songs[0].numeric_id, Some(470));
        let saved = loaded_playlist(req, a).unwrap();
        assert_eq!(saved.songs.len(), 2);
        assert_eq!(saved.songs[0].mid, "A1");
        assert_eq!(saved.songs[0].title, "录音 (Live)");
        assert_eq!(saved.songs[0].artist, "示例歌手");
        assert_eq!(saved.songs[0].album, "现场");
        assert_eq!(saved.songs[0].duration, 185.);
        assert_eq!(saved.songs[1].mid, "B2");
    }

    #[test]
    fn only_paginated_results_can_request_more() {
        assert_eq!(Ask::Radio.next_page(), None);
        assert_eq!(Ask::Playlist(2, 3).next_page(), Some(Ask::Playlist(2, 4)));
        assert_eq!(Ask::Search("x".into(), u32::MAX).next_page(), None);
    }

    #[test]
    fn changed_input_discards_old_rows_retries_and_late_replies() {
        let mut p = Personal::default();
        let old = Ask::Search("甲".into(), 0);
        deliver(&mut p, old, Ok(answer("甲", true)));
        let (req, data) = p.assistant.result.as_ref().unwrap();
        assert_eq!(result_title(req, data), "搜索 · 甲");
        let next = p.assistant.next().unwrap();
        p.assistant.fail(next.clone(), "暂时不可用".into());
        p.assistant.matches.push(Some((0, PathBuf::from("sample"))));
        p.input = "乙".into();
        p.invalidate(false);
        assert!(p.assistant.result.is_none() && p.assistant.retry.is_none());
        assert!(p.assistant.matches.is_empty() && p.assistant.error.is_none());
        assert!(!p.assistant.begin(&next));

        let (tx, rx) = mpsc::channel();
        p.active = Some((Ask::Search("乙".into(), 0), rx));
        p.set_playlist(42);
        assert!(tx.send(Ok(answer("乙", false))).is_err());
        p.poll(&Context::default());
        assert_eq!(p.input, "歌单 42");
        assert!(p.assistant.result.is_none() && p.active.is_none());
    }

    #[test]
    fn pagination_keeps_previous_rows_on_throttle_or_error_and_appends_once() {
        let mut p = Personal::default();
        let now = Instant::now();
        let first = Ask::Playlist(8, 0);
        assert!(p.begin(&first, now));
        deliver(&mut p, first, Ok(answer("甲", true)));
        let next = Ask::Playlist(8, 1);
        assert!(!p.begin(&next, now + Duration::from_millis(100)));
        assert_eq!(p.assistant.retry.as_ref(), Some(&next));
        assert_eq!(p.assistant.result.as_ref().unwrap().1.songs.len(), 1);

        assert!(p.begin(&next, now + Duration::from_secs(2)));
        deliver(&mut p, next.clone(), Err("查询超时".into()));
        assert!(
            !p.verified,
            "a playlist query does not verify personal access"
        );
        assert_eq!(p.assistant.next(), Some(next.clone()));
        assert_eq!(p.assistant.retry.as_ref(), Some(&next));
        assert_eq!(p.assistant.result.as_ref().unwrap().1.songs[0].title, "甲");
        assert!(!p.begin(&Ask::Playlist(9, 1), now + Duration::from_secs(4)));

        assert!(p.begin(&next, now + Duration::from_secs(4)));
        let mut second = answer("乙", true);
        second.songs[0].mid = "B2".into();
        deliver(&mut p, next.clone(), Ok(second));
        assert!(!p.begin(&next, now + Duration::from_secs(6)));
        assert_eq!(p.assistant.next(), Some(Ask::Playlist(8, 2)));
        assert!(p.assistant.error.is_none() && p.assistant.retry.is_none());
        assert!(!p.assistant.reset);
        let songs = &p.assistant.result.as_ref().unwrap().1.songs;
        assert_eq!(songs.len(), 2);
        assert_eq!(songs[0].title, "甲");
        assert_eq!(songs[1].title, "乙");
    }

    #[test]
    fn empty_extra_page_keeps_rows_and_ends_pagination() {
        let mut tab = Tab::default();
        tab.accept(Ask::Search("甲".into(), 0), answer("甲", true));
        let mut empty = answer("空", true);
        empty.songs.clear();
        tab.accept(tab.next().unwrap(), empty);
        assert_eq!(tab.next(), None);
        assert_eq!(tab.result.unwrap().1.songs.len(), 1);
    }

    #[test]
    fn tabs_keep_independent_results_errors_and_in_flight_ownership() {
        let mut p = Personal::default();
        p.client = Some(Client::new("qmk-offline-test").unwrap());
        let report = Ask::Report(Period::Week, Devices::Pc);
        let (tx, rx) = mpsc::channel();
        p.active = Some((Ask::Daily, rx));
        p.invalidate(true);
        assert!(!p.begin(&report, Instant::now()));
        assert!(tx.send(Ok(answer("推荐", false))).is_ok());
        p.poll(&Context::default());

        deliver(&mut p, report.clone(), Err("本周暂无报告".into()));
        assert!(p.verified);
        assert_eq!(p.report.retry.as_ref(), Some(&report));
        assert!(p.assistant.error.is_none() && p.assistant.result.is_some());
        p.invalidate(true);
        assert!(p.report.error.is_none() && p.report.retry.is_none());
        assert_eq!(
            p.assistant.result.as_ref().unwrap().1.songs[0].title,
            "推荐"
        );

        deliver(&mut p, report.clone(), Ok(answer("周报", false)));
        p.set_playlist(42);
        assert_eq!(p.report.result.as_ref().unwrap().0, report);
        deliver(&mut p, Ask::Playlist(42, 0), Err(AUTH_ERROR.into()));
        assert!(!p.verified && p.report.error.is_none());
    }

    #[cfg(windows)]
    #[test]
    fn remember_needs_consent_and_a_verified_non_environment_grant() {
        let tmp = tempfile::tempdir().unwrap();
        let mut p = Personal::default();
        p.grant = crate::qq_grant::Store::isolated(tmp.path());
        p.client = Some(Client::new("qmk-standalone-fixture").unwrap());
        p.remember_verified();
        assert!(!p.grant.present());
        p.verified = true;
        p.from_env = true;
        p.remember_verified();
        assert!(!p.grant.present());
        p.from_env = false;
        p.remember_verified();
        assert!(p.saved_session && p.grant.present());
        let mut next = Personal::default();
        next.grant = crate::qq_grant::Store::isolated(tmp.path());
        assert!(next.active.is_none() && next.client.is_none() && !next.verified);
        next.client = Some(Client::from_store(&mut next.grant).unwrap());
        next.saved_session = true;
        next.cancel_connection(&Context::default());
        next.grant = crate::qq_grant::Store::isolated(tmp.path());
        assert!(next.grant.present());
        p.disconnect(&Context::default());
        assert!(next.grant.load().is_err());
    }
    #[test]
    fn disconnect_erases_previous_records_and_drops_late_results() {
        let ctx = Context::default();
        for id in [KEY_ID, QUERY_ID].map(Id::new) {
            let mut state = TextEdit::load_state(&ctx, id).unwrap_or_default();
            let mut undoer = state.undoer();
            undoer.add_undo(&(Default::default(), "离线示例".into()));
            assert!(undoer.has_undo(&Default::default()));
            state.set_undoer(undoer);
            TextEdit::store_state(&ctx, id, state);
        }
        let (tx, rx) = mpsc::channel();
        let mut p = Personal::default();
        deliver(&mut p, Ask::Radio, Ok(answer("推荐", false)));
        deliver(
            &mut p,
            Ask::Report(Period::Day, Devices::All),
            Ok(answer("日报", false)),
        );
        p.secret = "example".into();
        p.input = "离线示例".into();
        p.active = Some((Ask::Daily, rx));
        p.disconnect(&ctx);
        assert!(tx.send(Err("old".into())).is_err());
        assert!(p.secret.is_empty() && p.input.is_empty() && !p.verified);
        assert!(p.assistant.result.is_none() && p.report.result.is_none());
        for id in [KEY_ID, QUERY_ID].map(Id::new) {
            let state = TextEdit::load_state(&ctx, id).unwrap();
            assert!(!state.undoer().has_undo(&Default::default()));
        }
    }

    #[test]
    fn day_readings_distinguish_zero_unknown_and_changes_and_expire() {
        let day = NaiveDate::from_ymd_opt(2026, 11, 2).unwrap();
        let now = NaiveTime::from_hms_opt(17, 21, 16).unwrap();
        let mut readings = DayComparison::default();
        readings.record(day, now, Devices::Pc, 0);
        assert_eq!(readings.readings[1].unwrap().seconds, 0);
        assert!(readings.readings[0].is_none());
        readings.record(day, now, Devices::Standard, 670);
        readings.record(day, now, Devices::Pc, 82);
        assert_eq!(readings.readings[1].unwrap().previous, Some(0));
        assert_eq!(readings.readings[3].unwrap().seconds, 670);
        readings.record(day.succ_opt().unwrap(), now, Devices::All, 21);
        assert_eq!(readings.readings.iter().flatten().count(), 1);
        assert_eq!(readings.readings[0].unwrap().previous, None);
    }
    #[test]
    fn day_comparison_survives_scope_changes_only_in_current_session() {
        let mut p = Personal::default();
        let req = Ask::Report(Period::Day, Devices::Pc);
        assert!(p.begin(&req, Instant::now()));
        let mut a = answer("日报", false);
        a.day_seconds = Some(132);
        deliver(&mut p, req, Ok(a));
        p.invalidate(true);
        assert_eq!(p.comparison.readings[1].unwrap().seconds, 132);
        p.disconnect(&Context::default());
        assert!(p.comparison.date.is_none());
        assert!(p.comparison.readings.iter().all(Option::is_none));
    }

    #[test]
    fn collection_pages_retain_order_and_dismiss_stale_detail_requests() {
        use crate::qq_assistant::Collection;
        let req = query("歌单 钢琴").unwrap();
        assert_eq!(req, Ask::SearchLists("钢琴".into(), 0));
        assert_eq!(query("音乐榜单").unwrap(), Ask::Charts);
        assert_eq!(Ask::Chart(3, 4).next_page(), Some(Ask::Chart(3, 5)));
        let mut p = Personal::default();
        for page in 0..2 {
            let mut a = answer("结果", true);
            a.songs.clear();
            a.collections.push(Collection {
                name: format!("结果 {page}"),
                subtitle: String::new(),
                request: Ask::Playlist(100 + i64::from(page), 0),
            });
            deliver(&mut p, Ask::SearchLists("钢琴".into(), page), Ok(a));
        }
        assert_eq!(p.assistant.next(), Some(Ask::SearchLists("钢琴".into(), 2)));
        p.parent = Some(std::mem::take(&mut p.assistant));
        let (tx, rx) = mpsc::channel();
        p.active = Some((Ask::Playlist(101, 0), rx));
        p.back_to_lists();
        assert!(tx.send(Ok(answer("错误详情", false))).is_err());
        let lists = &p.assistant.result.as_ref().unwrap().1.collections;
        assert_eq!(lists.len(), 2);
        assert_eq!(lists[1].request, Ask::Playlist(101, 0));
    }

    #[test]
    fn explicit_search_wins_over_command_and_yesterday_expires() {
        assert_eq!(
            requested_query("音乐榜单", Some(SearchKind::List)).unwrap(),
            Ask::SearchLists("音乐榜单".into(), 0)
        );
        assert_eq!(
            requested_query("歌单", Some(SearchKind::Song)).unwrap(),
            Ask::Search("歌单".into(), 0)
        );
        assert_eq!(
            requested_query("歌单 123", Some(SearchKind::List)).unwrap(),
            Ask::Playlist(123, 0)
        );
        assert_eq!(requested_query("每日推荐", None).unwrap(), Ask::Daily);
        let mut p = Personal::default();
        let req = Ask::Report(Period::Day, Devices::Standard);
        assert!(p.begin(&req, Instant::now()));
        let mut a = answer("昨日", false);
        a.day_seconds = Some(15);
        deliver(&mut p, req, Ok(a));
        p.expire_day(p.comparison.date.unwrap().succ_opt().unwrap());
        assert!(p.report.result.is_none());
        assert!(p.comparison.date.is_none());
    }

    #[test]
    fn compact_layout_renders_detail_controls_and_day_readings_without_secrets() {
        use crate::qq_assistant::Collection;
        let ctx = Context::default();
        crate::design::setup(&ctx);
        let mut p = Personal::default();
        p.client = Some(Client::new("qmk-test-fake-value").unwrap());
        let mut lists = answer("列表", true);
        lists.songs.clear();
        lists.collections = vec![Collection {
            name: "分组测试".into(),
            subtitle: "合成数据".into(),
            request: Ask::Chart(7, 0),
        }];
        deliver(&mut p, Ask::Daily, Ok(answer("验证", false)));
        deliver(&mut p, Ask::Charts, Ok(lists));
        let req = Ask::Report(Period::Day, Devices::Pc);
        assert!(p.begin(&req, Instant::now()));
        let mut report = answer("日报", false);
        report.day_seconds = Some(3723);
        deliver(&mut p, req, Ok(report));
        for report in [false, true] {
            let area = rect(0., 0., 658., 308.);
            let mut seen = Vec::new();
            let out = ctx.run(
                RawInput {
                    screen_rect: Some(area),
                    ..Default::default()
                },
                |ctx| {
                    CentralPanel::default().frame(Frame::NONE).show(ctx, |ui| {
                        assert!(p.show(ui, area, &[], report).is_none());
                    });
                },
            );
            for shape in out.shapes {
                if let Shape::Text(t) = shape.shape {
                    let value = t.galley.text();
                    assert!(!value.contains("qmk-"));
                    if [
                        "查看歌曲",
                        "分组测试",
                        "搜歌单",
                        "查询报告",
                        "PC/Mac  01:02:03",
                    ]
                    .contains(&value)
                    {
                        let bounds = t.visual_bounding_rect();
                        assert!(
                            shape.clip_rect.expand(3.).contains_rect(bounds),
                            "{value} at {bounds:?} clipped by {:?}",
                            shape.clip_rect
                        );
                        seen.push(value.to_string());
                    }
                }
            }
            for entry in if report {
                &["查询报告", "PC/Mac  01:02:03"][..]
            } else {
                &["查看歌曲", "分组测试", "搜歌单"][..]
            } {
                assert!(
                    seen.iter().any(|s| s == entry),
                    "missing {entry} in {seen:?}"
                );
            }
        }
    }
}
