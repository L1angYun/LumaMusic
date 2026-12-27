//! User-invoked QQ Music Skills personal queries. No background sync.
use super::*;
use crate::{
    qq_assistant::{AUTH_ERROR, Answer, Client, Devices, Request as Ask},
    qq_report::Period,
};
use chrono::{Local, NaiveDate, NaiveTime};
use std::time::{Duration, Instant};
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
}

const DEVICES: [Devices; 4] = [
    Devices::All,
    Devices::Pc,
    Devices::Mobile,
    Devices::Standard,
];

#[derive(Clone, Copy)]
struct Reading {
    time: NaiveTime,
    seconds: u32,
    previous: Option<u32>,
}
#[derive(Default)]
struct DayComparison {
    date: Option<NaiveDate>,
    readings: [Option<Reading>; 4],
}

// One user request per reading. Device scopes overlap, so their totals must
// never be added together or used to predict the annual or friends' report.
impl DayComparison {
    fn record(&mut self, day: NaiveDate, time: NaiveTime, device: Devices, seconds: u32) {
        if self.date != Some(day) {
            self.date = Some(day);
            self.readings.fill(None);
        }
        if let Some(slot) = DEVICES
            .iter()
            .position(|d| *d == device)
            .and_then(|i| self.readings.get_mut(i))
        {
            let previous = slot.map(|r| r.seconds);
            *slot = Some(Reading {
                time,
                seconds,
                previous,
            });
        }
    }
    fn show(&self, ui: &mut Ui, today: NaiveDate) {
        if self.date != Some(today) {
            ui.label(
                RichText::new("分次查询不同设备，可在这里对比今天的时长。")
                    .size(13.)
                    .color(DIM),
            );
            return;
        }
        ui.horizontal_wrapped(|ui| {
            for ((name, dev), reading) in ["全部", "PC/Mac", "手机", "手机和车载"]
                .into_iter()
                .zip(DEVICES)
                .zip(&self.readings)
            {
                let Some(r) = reading else {
                    ui.label(RichText::new(format!("{name}  —")).color(DIM).size(13.))
                        .on_hover_text("选择此范围后点击查询报告");
                    continue;
                };
                let s = r.seconds;
                let delta = r
                    .previous
                    .map(|last| format!("\n较上次查询 {:+} 秒", i64::from(s) - i64::from(last)))
                    .unwrap_or_default();
                ui.label(
                    RichText::new(format!(
                        "{name}  {:02}:{:02}:{:02}",
                        s / 3600,
                        s / 60 % 60,
                        s % 60
                    ))
                    .size(13.)
                    .color(if dev == Devices::Pc { ACC } else { FG }),
                )
                .on_hover_text(format!(
                    "{}    最后查询 {}{delta}\n各范围可能重叠，不能相加。",
                    device_title(dev),
                    r.time.format("%H:%M:%S")
                ));
            }
        });
    }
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
    reset: bool,
}
impl Tab {
    fn next(&self) -> Option<Ask> {
        let (last, answer) = self.result.as_ref()?;
        if !answer.more {
            return None;
        }
        next_page(last)
    }

    fn begin(&mut self, req: &Ask) -> bool {
        if is_continuation(req) {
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
        if is_continuation(&req) {
            if self.next().as_ref() != Some(&req) {
                return;
            }
            if let Some((_, mut prev)) = self.result.take() {
                answer.more &= !answer.songs.is_empty() || !answer.collections.is_empty();
                prev.songs.append(&mut answer.songs);
                prev.collections.append(&mut answer.collections);
                answer.collections = prev.collections;
                answer.songs = prev.songs;
                answer.heading = prev.heading;
            }
        }
        self.reset = !is_continuation(&req);
        self.result = Some((req, answer));
        self.matches.clear();
        self.error = None;
        self.retry = None;
    }
}
impl Drop for Personal {
    fn drop(&mut self) {
        self.secret.zeroize();
    }
}
fn query(s: &str) -> Result<Ask, String> {
    let s = s.trim();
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
        || s.contains("://")
        || s.contains("qmk-")
        || s.chars().any(char::is_control)
        || s.chars().count() > 120
    {
        return Err("请输入歌名、歌手或 QQ 音乐歌单链接".into());
    }
    Ok(match s {
        "每日推荐" | "今天听什么" => Ask::Daily,
        "猜你喜欢" => Ask::Radio,
        "排行榜" | "音乐榜单" => Ask::Charts,
        _ if s.starts_with("歌单 ") => Ask::SearchLists(s["歌单 ".len()..].trim().to_owned(), 0),
        _ => Ask::Search(s.to_owned(), 0),
    })
}
fn requested_query(input: &str, song: bool, list: bool) -> Result<Ask, String> {
    let intent = query(input)?;
    if matches!(intent, Ask::Playlist(..)) || (!song && !list) {
        return Ok(intent);
    }
    let word = input.trim().to_owned();
    Ok(if list {
        Ask::SearchLists(word, 0)
    } else {
        Ask::Search(word, 0)
    })
}

fn next_page(ask: &Ask) -> Option<Ask> {
    match ask {
        Ask::Search(s, page) => Some(Ask::Search(s.clone(), page.checked_add(1)?)),
        Ask::Chart(id, page) => Some(Ask::Chart(*id, page.checked_add(1)?)),
        Ask::SearchLists(s, page) => Some(Ask::SearchLists(s.clone(), page.checked_add(1)?)),
        Ask::Playlist(id, page) => Some(Ask::Playlist(*id, page.checked_add(1)?)),
        _ => None,
    }
}
fn is_continuation(ask: &Ask) -> bool {
    matches!(ask, Ask::Search(_, n) | Ask::SearchLists(_,n) | Ask::Chart(_,n) | Ask::Playlist(_, n) if *n > 0)
}
fn is_report(ask: &Ask) -> bool {
    matches!(ask, Ask::Report(..))
}
fn result_title(ask: &Ask, answer: &Answer) -> String {
    match ask {
        Ask::SearchLists(keyword, _) => format!("歌单 · {keyword}"),
        Ask::Search(keyword, _) => format!("搜索 · {keyword}"),
        Ask::Report(_, dev) => format!("{}    ·    {}", answer.heading, device_title(*dev)),
        _ => answer.heading.clone(),
    }
}
fn device_title(dev: Devices) -> &'static str {
    match dev {
        Devices::All => "全部设备",
        Devices::Pc => "仅 PC/Mac",
        Devices::Mobile => "仅手机",
        Devices::Standard => "手机与车载",
    }
}
impl Personal {
    pub fn set_playlist(&mut self, id: i64) {
        self.input = format!("歌单 {id}");
        self.invalidate(false);
    }
    fn tab(&mut self, report: bool) -> &mut Tab {
        if report {
            &mut self.report
        } else {
            &mut self.assistant
        }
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
            self.active = None;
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
    }
    fn disconnect(&mut self, ctx: &Context) {
        self.forget_key(ctx);
        self.input.zeroize();
        TextEdit::store_state(ctx, Id::new(QUERY_ID), Default::default());
        *self = Self::default();
    }
    fn prepare(&mut self, ctx: &Context, env: bool) {
        let mut key = if env {
            std::env::var("QQMUSIC_API_KEY").unwrap_or_default()
        } else {
            std::mem::take(&mut self.secret)
        };
        let client = Client::new(key.trim());
        key.zeroize();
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
    fn begin(&mut self, req: &Ask, now: Instant) -> bool {
        let report = is_report(req);
        if self.active.is_some() || !self.tab(report).begin(req) {
            return false;
        }
        if self
            .started
            .is_some_and(|t| now.saturating_duration_since(t) < Duration::from_millis(1100))
        {
            self.tab(report)
                .fail(req.clone(), "请稍候一秒再查询".into());
            return false;
        }
        self.day_requested =
            matches!(req, Ask::Report(Period::Day, _)).then(|| Local::now().date_naive());
        self.started = Some(now);
        true
    }
    fn ask(&mut self, ctx: &Context, req: Ask) {
        let Some(c) = self.client.clone() else {
            self.edit_key = true;
            return;
        };
        if !self.begin(&req, Instant::now()) {
            return;
        }
        let report = is_report(&req);
        let (tx, rx) = mpsc::channel();
        let task = req.clone();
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
            self.tab(report).fail(req, "未能启动个人查询".into());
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
    fn poll(&mut self) {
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
                if e == AUTH_ERROR {
                    self.verified = false;
                }
                self.tab(report).fail(req, e);
            }
            Ok(answer) => {
                self.verified = true;
                if let (Ask::Report(Period::Day, dev), Some(day), Some(seconds)) =
                    (&req, self.day_requested.take(), answer.day_seconds)
                {
                    let now = Local::now().naive_local();
                    if day != now.date() {
                        self.comparison = DayComparison::default();
                        self.report.fail(req, "日期已变更，请重新查询日报".into());
                        return;
                    }
                    self.comparison.record(day, now.time(), *dev, seconds);
                }
                self.tab(report).accept(req, answer);
            }
        }
    }
    fn auth(&mut self, ui: &mut Ui, r: Rect, report: bool) -> Option<Action> {
        let mut out = None;
        ui.scope_builder(UiBuilder::new().id_salt("qq-skill-info").max_rect(r)
            .layout(Layout::top_down(Align::Min)),|ui|{
            ui.set_clip_rect(r.intersect(ui.clip_rect()));
            ScrollArea::vertical().id_salt("qq-skill-info-scroll").show(ui,|ui|{
                ui.spacing_mut().item_spacing=vec2(12.,12.);
                ui.spacing_mut().interact_size.y=34.;
                let title=if report {"核对 PC 听歌记录"}else{"连接 QQ 音乐个人助手"};
                ui.label(RichText::new(title).font(font(22.,2)).color(FG));
                let intro=if report{
                    "QQ 音乐的日、周、月报默认统计手机和车载。连接后可查全部设备，或单看 PC/Mac。"
                }else{
                    "使用 QQ 音乐个人授权查询推荐、歌单、音乐榜单和听歌报告。"
                };
                ui.label(RichText::new(intro).font(font(15.,0)).color(DIM));
                if report{
                    ui.label(RichText::new("Luma 的本地播放不会上报。个人报告不能确认好友排名或年度报告是否计入。").color(DIM));
                }else{
                    ui.label(RichText::new("可匹配本地歌曲、查找歌词或打开官网。个人授权不包含整曲播放。").color(DIM));
                }
                if !report && !self.input.is_empty(){
                    ui.label(RichText::new(format!("待查询    {}",self.input)).color(ACC));
                }
                ui.add_space(3.);
                ui.horizontal_wrapped(|ui|{
                    if ui.add(Button::new(RichText::new("获取个人授权 ↗").color(BASE).font(font(14.,1))).fill(ACC)
                        .min_size(vec2(142.,36.)).corner_radius(18.)).clicked(){
                        out=Some(Action::Open(SKILL_URL.into()));
                    }
                    if !self.edit_key && ui.button("使用我的 Key").clicked(){
                        self.edit_key=true;
                        self.auth_error=None;
                    }
                    if ui.button("读取环境变量").on_hover_text("仅在点击时读取 QQMUSIC_API_KEY").clicked(){
                        self.prepare(ui.ctx(),true);
                    }
                    if report && ui.link("设备范围说明").clicked(){out=Some(Action::Open(REPORT_DOC.into()));}
                });
                if self.edit_key{
                    ui.horizontal(|ui|{
                        let space=(ui.available_width()-190.).clamp(110.,418.);
                        let field=ui.add_sized([space,36.],TextEdit::singleline(&mut self.secret).password(true)
                          .font(font(15.,0)).id(Id::new(KEY_ID)).char_limit(512)
                          .hint_text("QQ 音乐 Skills 个人 Key"));
                        let go=field.lost_focus()&&ui.input(|i|i.key_pressed(Key::Enter));
                        if ui.button("本次使用").clicked()||go {self.prepare(ui.ctx(),false)}
                        if ui.button("取消").clicked(){self.forget_key(ui.ctx());self.auth_error=None;}
                    });
                }
                if let Some(e)=&self.auth_error {ui.colored_label(HEART,e);}
                ui.label(RichText::new("仅在你发起查询时发送给腾讯，不写入曲库或日志。请勿输入 QQ 密码。").size(13.).color(QUIET));
            });
        });
        out
    }
    pub fn show(&mut self, ui: &mut Ui, r: Rect, tracks: &[Track], report: bool) -> Option<Action> {
        self.expire_day(Local::now().date_naive());
        self.poll();
        if self.client.is_none() {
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
                        RichText::new(if self.verified {
                            "个人查询已连接"
                        } else {
                            "已载入 Key，查询时验证"
                        })
                        .color(if self.verified { ACC } else { DIM }),
                    );
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        exit = ui.button("断开连接").clicked();
                        if !report && self.parent.is_some() {
                            back = ui.button("返回列表").clicked();
                        }
                        if pending && ui.button("取消查询").clicked() {
                            // Dropping the receiver discards a late answer. Keep
                            // any pages the user had already loaded successfully.
                            self.active = None;
                        } else if busy && !pending {
                            ui.colored_label(
                                DIM,
                                if report {
                                    "个人助手查询中"
                                } else {
                                    "听歌报告查询中"
                                },
                            );
                        }
                    });
                });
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
                        if self.period == 0 {
                            self.comparison.show(ui, Local::now().date_naive());
                        }
                        ui.label(
                            RichText::new(
                                "设备筛选仅影响报告查询。好友排行与年度报告是否计入仍未确认。",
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
                            let space = (ui.available_width() - 139.).clamp(148., 620.);
                            let edit = ui.add_sized(
                                [space, 36.],
                                TextEdit::singleline(&mut self.input)
                                    .id(Id::new(QUERY_ID))
                                    .char_limit(1024)
                                    .font(font(14., 0))
                                    .hint_text("搜索关键词或歌单链接"),
                            );
                            if edit.changed() {
                                self.invalidate(false);
                            }
                            let song = ui.add_enabled(!busy, Button::new("搜歌曲")).clicked();
                            let list = ui.add_enabled(!busy, Button::new("搜歌单")).clicked();
                            if list
                                || song
                                || !busy
                                    && edit.lost_focus()
                                    && ui.input(|i| i.key_pressed(Key::Enter))
                            {
                                match requested_query(&self.input, song, list) {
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
        let grouped = matches!(ask, Ask::Charts | Ask::SearchLists(..));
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
        let heading = if grouped {
            format!("{title}    ·    {} 个", a.collections.len())
        } else if report {
            title.clone()
        } else {
            format!("{title}    ·    {} 首", a.songs.len())
        };
        label(ui, x, top + 16., heading, 19., 2, FG, w - right_gap);
        let (detail, color) = if pending {
            ("正在加载下一页…", DIM)
        } else if let Some(e) = &tab.error {
            (e.as_str(), HEART)
        } else {
            (a.detail.as_str(), DIM)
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
            let songs = a
                .songs
                .iter()
                .map(|h| QqSong {
                    title: h.title.clone(),
                    artist: h.artist.clone(),
                    mid: h.mid.clone(),
                    ..Default::default()
                })
                .collect();
            return Some(Action::Save(QqList { name: title, songs }));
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
                "qq-collections",
                a.collections.len(),
                std::mem::take(&mut tab.reset),
                |ui, row, i| {
                    let entry = &a.collections[i];
                    let response = hit(ui, row, ("personal-list", i));
                    if !busy && (response.hovered() || response.has_focus()) {
                        ui.painter().rect_filled(row, 12., pale(12));
                    }
                    let y = row.center().y;
                    label(
                        ui,
                        row.left() + 14.,
                        y - 10.,
                        &entry.name,
                        16.,
                        1,
                        FG,
                        row.width() - 120.,
                    );
                    label(
                        ui,
                        row.left() + 14.,
                        y + 12.,
                        &entry.subtitle,
                        13.,
                        0,
                        DIM,
                        row.width() - 120.,
                    );
                    label(
                        ui,
                        row.right() - 86.,
                        y,
                        "查看歌曲",
                        14.,
                        1,
                        if busy { DIM } else { ACC },
                        84.,
                    );
                    (!busy && response.clicked()).then(|| entry.request.clone())
                },
            );
            if let Some(request) = selected {
                self.parent = Some(std::mem::take(&mut self.assistant));
                self.ask(ui.ctx(), request);
            }
            return None;
        }
        if tab.matches.len() != a.songs.len()
            || tab.indexed != tracks.len()
            || tab
                .matches
                .iter()
                .flatten()
                .any(|(i, p)| tracks.get(*i).is_none_or(|t| &t.path != p))
        {
            if report {
                let clean: Vec<_> = a
                    .songs
                    .iter()
                    .map(|s| Hit {
                        album: String::new(),
                        ..s.clone()
                    })
                    .collect();
                tab.matches = local_matches(&clean, tracks);
            } else {
                tab.matches = local_matches(&a.songs, tracks);
            }
            tab.indexed = tracks.len();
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
        p.poll();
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
        for s in ["", "歌单 0", "https://other.invalid/", "qmk-example"] {
            assert!(query(s).is_err())
        }
    }
    #[test]
    fn only_paginated_results_can_request_more() {
        assert_eq!(next_page(&Ask::Radio), None);
        assert_eq!(next_page(&Ask::Playlist(2, 3)), Some(Ask::Playlist(2, 4)));
        assert_eq!(next_page(&Ask::Search("x".into(), u32::MAX)), None);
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
        p.poll();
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
        assert!(p.verified);
        assert_eq!(p.assistant.next(), Some(next.clone()));
        assert_eq!(p.assistant.retry.as_ref(), Some(&next));
        assert_eq!(p.assistant.result.as_ref().unwrap().1.songs[0].title, "甲");
        assert!(!p.begin(&Ask::Playlist(9, 1), now + Duration::from_secs(4)));

        assert!(p.begin(&next, now + Duration::from_secs(4)));
        deliver(&mut p, next.clone(), Ok(answer("乙", true)));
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
        let report = Ask::Report(Period::Week, Devices::Pc);
        let (tx, rx) = mpsc::channel();
        p.active = Some((Ask::Daily, rx));
        p.invalidate(true);
        assert!(!p.begin(&report, Instant::now()));
        assert!(tx.send(Ok(answer("推荐", false))).is_ok());
        p.poll();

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
        assert_eq!(next_page(&Ask::Chart(3, 4)), Some(Ask::Chart(3, 5)));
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
            requested_query("音乐榜单", false, true).unwrap(),
            Ask::SearchLists("音乐榜单".into(), 0)
        );
        assert_eq!(
            requested_query("歌单", true, false).unwrap(),
            Ask::Search("歌单".into(), 0)
        );
        assert_eq!(
            requested_query("歌单 123", false, true).unwrap(),
            Ask::Playlist(123, 0)
        );
        assert_eq!(
            requested_query("每日推荐", false, false).unwrap(),
            Ask::Daily
        );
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
