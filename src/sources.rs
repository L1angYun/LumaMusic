//! Session-only OpenSubsonic account and asynchronous track selection.
use crate::{
    design::{self, ACC, CONTROL_HEIGHT, DIM, FG, INPUT_HEIGHT, S, SERVICE_MINT, WARNING},
    progressive::Reader,
    provider::{Server, Song, Transfer},
};
use egui::{
    Align, Align2, Color32, Context, Id, Key, Label, Layout, Margin, Rect, RichText, ScrollArea,
    Stroke, TextEdit, Ui, UiBuilder, pos2, vec2,
};
use std::{
    sync::{
        Arc, Weak,
        atomic::{AtomicBool, AtomicUsize, Ordering},
        mpsc::{self, Receiver, TryRecvError},
    },
    thread,
};
use zeroize::Zeroizing;

#[path = "server_resolver.rs"]
mod server_resolver;

const TEXT: Color32 = FG;
const MUTED: Color32 = DIM;
const BLUE: Color32 = ACC;
const KEY_ID: &str = "private-library-key";
const ADDRESS_ID: &str = "private-library-address";
const SEARCH_ID: &str = "private-library-search";

const DISCONNECTED: &str = "曲库连接已中断";

pub(crate) struct Selection {
    pub song: Song,
    pub server_id: String,
    pub stream: Playback,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SongAction {
    Play,
    PlayNext,
}

/// Owned by the player, including while paused or seeking. The page holds a
/// weak reference so leaving the library never cuts off an accepted stream.
pub(crate) struct Playback {
    active: Arc<Active>,
    completion: Option<Receiver<Reply>>,
}

struct Active {
    audio: Audio,
    transfer: Download,
    finished: AtomicBool,
    cancelled: AtomicBool,
}

impl Active {
    fn cancel(&self) {
        self.cancelled.store(true, Ordering::Release);
        self.transfer.progress.cancel();
        self.audio.reader.cancel();
    }
}

impl Playback {
    pub(crate) fn reader(&self) -> Reader {
        self.active.audio.reader.clone()
    }

    pub(crate) fn extension(&self) -> &'static str {
        self.active.audio.extension
    }

    pub(crate) fn take_lyrics(&self) -> Option<String> {
        self.active.transfer.progress.take_lyrics()
    }

    /// Called from the app tick even offscreen. Completion delivers optional
    /// lyrics once. It never starts playback again or resets the seek position.
    pub(crate) fn poll(&mut self) -> Option<Result<Option<String>, String>> {
        let result = if self.active.cancelled.swap(false, Ordering::AcqRel) {
            Err("已停止个人服务器播放".into())
        } else {
            match self.completion.as_ref()?.try_recv() {
                Err(TryRecvError::Empty) => return None,
                Ok(Ok(ResultData::Finished(lyrics))) => Ok(lyrics),
                Ok(Err(message)) => Err(message),
                _ => Err(DISCONNECTED.into()),
            }
        };
        self.completion = None;
        self.active.finished.store(true, Ordering::Release);
        Some(result)
    }
}

type Reply = Result<ResultData, String>;

enum ResultData {
    Songs(Server, Vec<Song>),
    Ready(Audio),
    Finished(Option<String>),
}

struct Audio {
    reader: Reader,
    extension: &'static str,
}

impl Drop for Audio {
    fn drop(&mut self) {
        // Also wakes a decoder blocked on a future byte when switching songs.
        self.reader.cancel();
    }
}

struct Pending {
    queued: Option<Box<dyn FnOnce() + Send>>,
    rx: Receiver<Reply>,
    message: String,
    transfer: Option<Download>,
}

struct Download {
    song: Song,
    server_id: String,
    from_queue: bool,
    progress: Arc<Transfer>,
}

impl Drop for Download {
    fn drop(&mut self) {
        // Ownership moves from Pending to Playback on the first audio event.
        // Cancel either an unclaimed selection or the player's old transfer.
        self.progress.cancel();
    }
}

#[derive(Default)]
pub struct Sources {
    running: Arc<AtomicUsize>,
    address: String,
    key: Zeroizing<String>,
    query: String,
    qq_title: Option<String>,
    server: Option<Server>,
    connection_generation: u64,
    versions: server_resolver::Resolver,
    songs: Vec<Song>,
    next: Option<(String, Song)>,
    pending: Option<Pending>,
    active: Weak<Active>,
    searched: bool,
    error: Option<String>,
    last_frame: Option<u64>,
    reset_scroll: bool,
}

impl Sources {
    fn change_connection(&mut self, server: Option<Server>) {
        // Even an identical URL and account represent a new authorization.
        // Clearing an unconnected form does not change the session.
        if self.server.is_some() || server.is_some() {
            self.connection_generation = self.connection_generation.wrapping_add(1);
        }
        if let Some(active) = std::mem::take(&mut self.active).upgrade() {
            active.cancel();
        }
        self.invalidate_results();
        self.versions.reset();
        self.server = server;
    }

    pub(crate) fn connection_generation(&self) -> u64 {
        self.connection_generation
    }

    pub(crate) fn server_id(&self) -> Option<&str> {
        self.server.as_ref().map(Server::identifier)
    }

    /// A one-shot queue edit. Never pass a session client to the queue or
    /// accept an old selection under another server's identity.
    pub(crate) fn take_next(&mut self) -> Option<(String, Song)> {
        let (id, song) = self.next.take()?;
        (self.server_id() == Some(id.as_str())).then_some((id, song))
    }

    pub(crate) fn song_pending(&self) -> bool {
        self.pending
            .as_ref()
            .is_some_and(|job| job.transfer.is_some())
    }

    pub(crate) fn queue_pending(&self) -> bool {
        self.pending
            .as_ref()
            .and_then(|job| job.transfer.as_ref())
            .is_some_and(|transfer| transfer.from_queue)
    }

    pub(crate) fn cancel_song(&mut self) {
        if self.song_pending() {
            self.pending = None;
        }
    }

    /// Unclaimed page requests expire on navigation. Explicit queue selections
    /// and accepted playback belong to the player, even in immersive mode.
    pub fn deactivate(&mut self) {
        self.next = None;
        if !self.queue_pending() {
            self.cancel_song();
        }
        self.last_frame = None;
    }

    fn invalidate_results(&mut self) {
        self.next = None;
        self.pending = None;
        self.error = None;
        self.songs.clear();
        self.searched = false;
        self.reset_scroll = true;
    }

    /// A QQ hit supplies search terms only. A server track can be fetched only
    /// by choosing a result in the library below.
    pub fn search_from_qq(&mut self, ctx: &egui::Context, title: &str, artist: &str) {
        let title = query_part(title);
        let artist = query_part(artist);
        let query = format!("{title} {artist}").trim().to_owned();
        let same_search = self.query == query
            && self
                .pending
                .as_ref()
                .is_some_and(|job| job.transfer.is_none());
        self.query = query;
        self.qq_title = (!title.is_empty()).then_some(title);
        TextEdit::store_state(ctx, Id::new(SEARCH_ID), Default::default());
        if !same_search {
            if let Some(server) = self.server.clone().filter(|_| !self.query.is_empty()) {
                self.search(ctx, server, "正在搜索个人曲库");
            } else {
                self.invalidate_results();
            }
        }
        ctx.request_repaint();
    }

    pub fn show(&mut self, ui: &mut Ui, rect: Rect) -> Option<Selection> {
        let frame = ui.ctx().cumulative_frame_nr();
        // A frame in which this page was not shown breaks the user's play intent.
        if self
            .last_frame
            .is_some_and(|last| frame > last.saturating_add(1))
        {
            self.deactivate();
        }
        self.last_frame = Some(frame);
        let scope = UiBuilder::new()
            .id_salt("private-library")
            .max_rect(rect)
            .layout(Layout::top_down(Align::Min));
        ui.scope_builder(scope, |ui| {
            ui.set_clip_rect(ui.clip_rect().intersect(rect));
            ui.spacing_mut().item_spacing = vec2(design::SPACE_12, design::SPACE_8);
            ui.visuals_mut().override_text_color = Some(TEXT);
            ui.visuals_mut().selection.stroke.color = BLUE;
            if self.server.is_none() {
                ScrollArea::vertical()
                    .id_salt("connect-form")
                    .show(ui, |ui| {
                        ui.set_max_width(ui.available_width().min(540.));
                        self.connection(ui);
                    });
            } else {
                self.library(ui);
            }
        });
        // Process cancel, logout, a changed query or a new selection before
        // consuming a completion that may have arrived during the same frame.
        self.poll(ui.ctx())
    }

    fn start(
        &mut self,
        ctx: &Context,
        message: String,
        transfer: Option<Download>,
        task: impl FnOnce(&mpsc::Sender<Reply>) -> Reply + Send + 'static,
    ) -> Result<(), String> {
        self.pending = None;
        self.error = None;
        let (tx, rx) = mpsc::channel();
        self.pending = Some(Pending {
            rx,
            message,
            transfer,
            queued: Some(Box::new(move || {
                let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| task(&tx)))
                    .unwrap_or_else(|_| Err("曲库请求失败，请重试".into()));
                let _ = tx.send(result);
            })),
        });
        ctx.request_repaint();
        self.launch_pending(ctx)
    }

    // Only the UI thread starts jobs. Keep at most two workers to allow one
    // cancelled read to finish while the most recent selection starts.
    // Replacing Pending drops a queued job before it can touch the network.
    fn launch_pending(&mut self, ctx: &Context) -> Result<(), String> {
        if self.running.load(Ordering::Acquire) >= 2 {
            return Ok(());
        }
        let Some(run) = self.pending.as_mut().and_then(|p| p.queued.take()) else {
            return Ok(());
        };
        let repaint = ctx.clone();
        let running = self.running.clone();
        self.running.fetch_add(1, Ordering::AcqRel);
        if thread::Builder::new()
            .name("Luma library".into())
            .spawn(move || {
                run();
                running.fetch_sub(1, Ordering::AcqRel);
                // A cancelled task can release a slot for a different song.
                repaint.request_repaint();
            })
            .is_err()
        {
            self.running.fetch_sub(1, Ordering::AcqRel);
            self.pending = None;
            ctx.request_repaint();
            return Err("无法启动曲库任务，请稍后重试".into());
        }
        Ok(())
    }

    fn poll(&mut self, ctx: &Context) -> Option<Selection> {
        if self.queue_pending() {
            return None;
        }
        match self.poll_response(ctx)? {
            Ok(selection) => Some(selection),
            Err(message) => {
                self.error = Some(message);
                None
            }
        }
    }

    pub(crate) fn poll_queue(&mut self, ctx: &Context) -> Option<Result<Selection, String>> {
        if !self.queue_pending() {
            return None;
        }
        self.poll_response(ctx)
    }

    fn poll_response(&mut self, ctx: &Context) -> Option<Result<Selection, String>> {
        if let Err(message) = self.launch_pending(ctx) {
            return Some(Err(message));
        }
        let job = self.pending.as_ref()?;
        let result = match job.rx.try_recv() {
            Err(TryRecvError::Empty) => return None,
            Err(TryRecvError::Disconnected) => Err(DISCONNECTED.into()),
            Ok(result) => result,
        };
        let job = self.pending.take()?;
        ctx.request_repaint();
        match result {
            Ok(ResultData::Songs(server, songs)) => {
                if self.server.is_none() {
                    self.key = Default::default();
                    TextEdit::store_state(ctx, Id::new(KEY_ID), Default::default());
                    self.change_connection(Some(server));
                }
                self.songs = songs;
                self.searched = true;
                self.reset_scroll = true;
            }
            Ok(ResultData::Ready(audio)) => {
                let transfer = job.transfer?;
                // A transfer may have failed while the window was minimized.
                // Don't replace the current song with an unusable stream.
                if let Some(error) = audio.reader.error() {
                    return Some(Err(match job.rx.try_recv() {
                        Ok(Err(message)) => message,
                        _ => error.to_string(),
                    }));
                }
                let active = Arc::new(Active {
                    audio,
                    transfer,
                    finished: AtomicBool::new(false),
                    cancelled: AtomicBool::new(false),
                });
                self.active = Arc::downgrade(&active);
                return Some(Ok(Selection {
                    song: active.transfer.song.clone(),
                    server_id: active.transfer.server_id.clone(),
                    stream: Playback {
                        active,
                        completion: Some(job.rx),
                    },
                }));
            }
            Ok(ResultData::Finished(_)) => return Some(Err("曲库没有返回可播放的音频".into())),
            Err(message) => return Some(Err(message)),
        }
        None
    }

    fn clear(&mut self, ctx: &Context) {
        self.change_connection(None);
        *self = Self {
            running: self.running.clone(),
            connection_generation: self.connection_generation,
            // Retain the worker limits even if an old socket is still closing.
            versions: std::mem::take(&mut self.versions),
            ..Self::default()
        };
        for name in [ADDRESS_ID, KEY_ID, SEARCH_ID] {
            TextEdit::store_state(ctx, Id::new(name), Default::default());
        }
        ctx.request_repaint();
    }

    fn connection(&mut self, ui: &mut Ui) {
        ui.add_space(design::SPACE_8);
        ui.label(
            RichText::new("连接 OpenSubsonic")
                .size(design::TYPE_SECTION)
                .strong(),
        );
        ui.label(muted(
            "仅连接你拥有或获授权使用的个人曲库。服务器需支持 API Key 和表单 POST。",
        ));
        if self.qq_title.is_some() {
            ui.add(
                Label::new(
                    RichText::new(format!("连接后将在个人曲库中搜索「{}」", self.query))
                        .size(design::TYPE_UI)
                        .color(BLUE),
                )
                .truncate(),
            )
            .on_hover_text(&self.query);
        }
        ui.add_space(design::SPACE_12);
        let busy = self.pending.is_some();
        let mut connect = false;
        ui.add_enabled_ui(!busy, |ui| {
            let width = ui.available_width();
            ui.label(RichText::new("服务器地址").size(design::TYPE_META).strong());
            let address = field(
                ui,
                ADDRESS_ID,
                &mut self.address,
                "https://music.example.com",
                width,
            );
            if submitted(ui, &address) {
                ui.memory_mut(|m| m.request_focus(Id::new(KEY_ID)));
            }
            ui.add_space(design::SPACE_8);
            ui.label(RichText::new("API Key").size(design::TYPE_META).strong());
            let key = field(ui, KEY_ID, &mut self.key, "粘贴服务器签发的 API Key", width);
            if address.changed() || key.changed() {
                self.error = None;
            }
            connect = submitted(ui, &key);
            ui.label(muted(
                "密钥仅用于本次会话。除本机外，服务器地址必须使用 HTTPS。",
            ));
        });
        ui.add_space(design::SPACE_12);
        ui.horizontal(|ui| {
            connect |= capsule(ui, "连接曲库", 116., true, !busy);
            if (!self.address.is_empty() || !self.key.is_empty())
                && capsule(ui, "清空账号", 88., false, true)
            {
                self.clear(ui.ctx());
                connect = false;
            }
        });
        if connect && !busy {
            match Server::new(&self.address, &self.key) {
                Ok(server) => self.search(ui.ctx(), server, "正在连接曲库"),
                Err(e) => self.error = Some(e),
            }
        }
        self.status(ui);
    }

    fn search(&mut self, ctx: &Context, server: Server, message: &str) {
        self.invalidate_results();
        let query = self.query.clone();
        if let Err(message) = self.start(ctx, message.to_owned(), None, move |_| {
            let songs = server.search(&query)?;
            Ok(ResultData::Songs(server, songs))
        }) {
            self.error = Some(message);
        }
    }

    /// The queue only stores a song and its source identifier. Resolve the
    /// session here, so a stale queue can never send its ID to a new server.
    pub(crate) fn start_song(
        &mut self,
        ctx: &Context,
        server_id: &str,
        song: &Song,
    ) -> Result<(), String> {
        // Even a request that cannot be fulfilled supersedes the old choice.
        self.cancel_song();
        let Some(server) = self.server.clone().filter(|s| s.identifier() == server_id) else {
            return Err("请先连接这首歌曲所属的个人服务器".into());
        };
        self.request_song(ctx, server, song.clone(), true)
    }

    fn request_song(
        &mut self,
        ctx: &Context,
        server: Server,
        song: Song,
        from_queue: bool,
    ) -> Result<(), String> {
        let repaint = ctx.clone();
        let progress = Arc::new(Transfer::notifying(move |delay| {
            repaint.request_repaint_after(delay)
        }));
        let server = server.for_transfer(progress.clone());
        let transfer = Download {
            song: song.clone(),
            server_id: server.identifier().to_owned(),
            from_queue,
            progress,
        };
        let repaint = ctx.clone();
        self.start(ctx, song.title.clone(), Some(transfer), move |tx| {
            let lyrics = server.fetch_progressive(&song, |reader, extension| {
                let audio = Audio { reader, extension };
                if tx.send(Ok(ResultData::Ready(audio))).is_ok() {
                    // Wake immediately for the first playable bytes, independent
                    // of throttled progress updates or the end of the request.
                    repaint.request_repaint();
                }
            })?;
            Ok(ResultData::Finished(lyrics))
        })
    }

    fn choose_song(&mut self, ctx: &Context, action: SongAction, song: Song) {
        let Some(server) = self.server.as_ref() else {
            return;
        };
        match action {
            SongAction::PlayNext => self.next = Some((server.identifier().to_owned(), song)),
            SongAction::Play => {
                if let Err(message) = self.request_song(ctx, server.clone(), song, false) {
                    self.error = Some(message);
                }
            }
        }
    }

    fn buffering(&self) -> Option<Arc<Active>> {
        self.active
            .upgrade()
            .filter(|a| !a.finished.load(Ordering::Acquire))
    }

    fn status(&mut self, ui: &mut Ui) {
        let active = self.buffering();
        let status = if let Some(job) = &self.pending {
            Some(if job.queued.is_some() {
                (format!("等待上一项取消 · {}", job.message), None)
            } else if let Some(transfer) = &job.transfer {
                let (received, total) = transfer.progress.snapshot();
                transfer_status(&job.message, received, total)
            } else {
                (job.message.clone(), None)
            })
        } else {
            active.as_ref().map(|a| {
                let (received, total) = a.transfer.progress.snapshot();
                let (text, fraction) = transfer_status(&a.transfer.song.title, received, total);
                (format!("流式播放 · {text}"), fraction)
            })
        };
        if let Some((message, progress)) = status {
            let mut cancel = false;
            ui.horizontal(|ui| {
                clipped(ui, &message, ui.available_width() - 76., MUTED);
                cancel = capsule(
                    ui,
                    if self.pending.is_some() {
                        "取消"
                    } else {
                        "停止"
                    },
                    64.,
                    false,
                    true,
                );
            });
            if cancel {
                if self.pending.is_some() {
                    self.pending = None;
                } else if let Some(active) = active {
                    active.cancel();
                }
                ui.ctx().request_repaint();
            } else if let Some(fraction) = progress {
                ui.add(
                    egui::ProgressBar::new(fraction)
                        .desired_height(4.)
                        .fill(BLUE)
                        .animate(false),
                );
            }
        }
        if let Some(message) = &self.error {
            ui.label(RichText::new(message).size(design::TYPE_UI).color(WARNING));
        }
    }

    fn library(&mut self, ui: &mut Ui) {
        let mut clear = false;
        ui.horizontal(|ui| {
            let (dot, _) = ui.allocate_exact_size(vec2(8., 8.), egui::Sense::hover());
            ui.painter().circle_filled(dot.center(), 4., SERVICE_MINT);
            clipped(ui, self.address.trim(), ui.available_width() - 100., MUTED);
            clear = capsule(ui, "清空账号", 88., false, true);
        });
        if clear {
            self.clear(ui.ctx());
            return;
        }
        ui.add_space(design::SPACE_4);
        let mut search = ui
            .horizontal(|ui| {
                let width = ui.available_width() - 98.;
                let query = field(
                    ui,
                    SEARCH_ID,
                    &mut self.query,
                    "搜索歌曲、歌手或专辑",
                    width,
                );
                if query.changed() {
                    self.qq_title = None;
                    self.invalidate_results();
                }
                let idle = self.pending.is_none();
                let clicked = capsule(ui, "搜索", 88., true, idle);
                idle && (submitted(ui, &query) || clicked)
            })
            .inner;
        if let Some(title) = self.qq_title.clone() {
            ui.horizontal(|ui| {
                let can_shorten = title != self.query;
                let width = ui.available_width() - if can_shorten { 115. } else { 0. };
                clipped(
                    ui,
                    "来自 QQ 音乐的搜索词，请选择个人曲库中的版本",
                    width,
                    MUTED,
                );
                if can_shorten && capsule(ui, "仅搜歌名", 104., false, self.pending.is_none()) {
                    self.query = title;
                    search = true;
                }
            });
        }
        if search && let Some(server) = self.server.clone() {
            self.search(ui.ctx(), server, "正在搜索");
        }
        self.status(ui);
        if self.songs.is_empty() {
            if self.pending.is_none() && self.error.is_none() {
                let (_, area) = ui.allocate_space(vec2(ui.available_width(), 190.));
                let (title, hint) = if self.searched {
                    ("没有找到歌曲", "试试其他关键词，或换用歌手名搜索。")
                } else {
                    ("搜索个人曲库", "输入关键词后按回车或点搜索。")
                };
                design::state_message(ui, area, None, title, hint, 0.09);
            }
            return;
        }
        ui.add_space(design::SPACE_8);
        let count = self.songs.len();
        ui.label(muted(if count == 100 {
            "已显示前 100 首".into()
        } else {
            format!("{count} 首歌曲")
        }));
        ui.separator();
        let mut list = ScrollArea::vertical()
            .id_salt("authorized-songs")
            .auto_shrink([false; 2]);
        if std::mem::take(&mut self.reset_scroll) {
            list = list.vertical_scroll_offset(0.);
        }
        let mut selected = None;
        let active = self.buffering();
        list.show(ui, |ui| {
            for (index, song) in self.songs.iter().enumerate() {
                ui.push_id((index, &song.id), |ui| {
                    let blocked = if active
                        .as_ref()
                        .is_some_and(|a| a.transfer.song.id == song.id)
                    {
                        Some("缓冲中")
                    } else if self.pending.as_ref().is_some_and(|job| {
                        job.transfer.as_ref().is_none_or(|t| t.song.id == song.id)
                    }) {
                        Some("准备中")
                    } else {
                        None
                    };
                    if let Some(action) = song_row(ui, song, blocked) {
                        selected = Some((action, song.clone()));
                    }
                });
            }
        });
        if let Some((action, song)) = selected {
            self.choose_song(ui.ctx(), action, song);
        }
    }
}

fn transfer_status(title: &str, received: u64, total: Option<u64>) -> (String, Option<f32>) {
    let size = |bytes: u64| {
        if bytes < 1024 * 1024 {
            format!("{:.1} KiB", bytes as f64 / 1024.)
        } else {
            format!("{:.1} MiB", bytes as f64 / (1024. * 1024.))
        }
    };
    if let Some(total) = total.filter(|&n| n > 0) {
        if received >= total {
            return (format!("已缓冲 · {title}"), Some(1.));
        }
        let percent = received.saturating_mul(100) / total;
        let text = format!(
            "已缓冲 {percent}%    {} / {} · {title}",
            size(received),
            size(total)
        );
        (text, Some(received as f32 / total as f32))
    } else if received > 0 {
        (format!("已缓冲 {} · {title}", size(received)), None)
    } else {
        (format!("正在准备 · {title}"), None)
    }
}

fn query_part(value: &str) -> String {
    value
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .filter(|c| !c.is_control())
        .take(512)
        .collect()
}

fn song_row(ui: &mut Ui, song: &Song, blocked: Option<&'static str>) -> Option<SongAction> {
    let width = ui.available_width();
    let (_, slot) = ui.allocate_space(vec2(width, 54.));
    let row = Rect::from_min_size(
        pos2(slot.left(), slot.top() + design::SPACE_2),
        vec2(
            slot.width() - design::SPACE_16,
            slot.height() - 2. * design::SPACE_2,
        ),
    );
    let hot = ui.rect_contains_pointer(row);
    if let Some(tint) = design::row_highlight(false, false, hot) {
        ui.painter().rect_filled(row, design::RADIUS_ROW, tint);
    }
    let y = row.center().y;
    let hue = song
        .id
        .bytes()
        .fold(0u32, |a, b| a.wrapping_add(u32::from(b)))
        % 5;
    let cover = design::center(row.left() + 38. + 19., y, 38., 38.);
    ui.painter().rect_filled(
        cover,
        design::RADIUS_SMALL,
        Color32::from_rgb(44 + hue as u8 * 6, 55, 78 + hue as u8 * 4),
    );
    design::draw(
        ui,
        cover.center().x,
        cover.center().y,
        design::ICON_MEDIUM,
        S::Music,
        design::pale(168),
    );
    let play = design::center(
        row.right() - design::SPACE_12 - 32.,
        y,
        64.,
        design::CONTROL_HEIGHT_SMALL,
    );
    let next = design::center(
        play.left() - design::SPACE_8 - 48.,
        y,
        96.,
        design::CONTROL_HEIGHT_SMALL,
    );
    let title_x = row.left() + 38. + 49.;
    let time = song.duration.round() as u32;
    let time_label = if time == 0 {
        "—".into()
    } else {
        format!("{}:{:02}", time / 60, time % 60)
    };
    let show_time = next.left() - design::SPACE_16 - 56. - title_x >= 190.;
    if show_time {
        design::txt(
            ui,
            pos2(next.left() - design::SPACE_16, y),
            Align2::RIGHT_CENTER,
            &time_label,
            design::TYPE_META,
            design::WEIGHT_REGULAR,
            MUTED,
            52.,
        );
    }
    let text_right = if show_time {
        next.left() - design::SPACE_16 - 56. - design::SPACE_16
    } else {
        next.left() - design::SPACE_16
    };
    let title_width = (text_right - title_x).max(1.);
    design::txt(
        ui,
        pos2(title_x, y - 9.),
        Align2::LEFT_CENTER,
        &song.title,
        design::TYPE_ROW,
        design::WEIGHT_MEDIUM,
        TEXT,
        title_width,
    );
    let byline = if song.album.is_empty() {
        song.artist.clone()
    } else {
        format!("{}  ·  {}", song.artist, song.album)
    };
    design::txt(
        ui,
        pos2(title_x, y + 10.),
        Align2::LEFT_CENTER,
        &byline,
        design::TYPE_CAPTION,
        design::WEIGHT_REGULAR,
        MUTED,
        title_width,
    );
    design::hit(ui, next, "sources-next").on_hover_text("加入播放队列，当前歌曲继续播放");
    let next = design::pill(ui, next, None, "下一首播放", false);
    let play = if let Some(blocked) = blocked {
        ui.painter()
            .rect_filled(play, play.height() * 0.5, design::pale(23));
        design::txt(
            ui,
            play.center(),
            Align2::CENTER_CENTER,
            blocked,
            design::TYPE_UI,
            design::WEIGHT_MEDIUM,
            MUTED,
            play.width() - 8.,
        );
        false
    } else {
        design::pill(ui, play, Some(S::PlayFill), "播放", false)
    };
    if next {
        Some(SongAction::PlayNext)
    } else if play {
        Some(SongAction::Play)
    } else {
        None
    }
}

fn field(
    ui: &mut Ui,
    id: &'static str,
    value: &mut String,
    hint: &str,
    width: f32,
) -> egui::Response {
    let width = width.max(120.);
    let (_, rect) = ui.allocate_space(vec2(width, INPUT_HEIGHT));
    ui.painter()
        .rect_filled(rect, design::RADIUS_INPUT, design::PANEL);
    let edit = Rect::from_min_max(
        pos2(rect.left() + design::SPACE_12, rect.top()),
        pos2(rect.right() - design::SPACE_12, rect.bottom()),
    );
    let input_id = Id::new(id);
    let mut output = {
        let mut area = ui.new_child(
            UiBuilder::new()
                .id_salt(input_id)
                .max_rect(edit)
                .layout(Layout::left_to_right(Align::Center)),
        );
        TextEdit::singleline(value)
            .id(input_id)
            .password(id == KEY_ID)
            .char_limit(2048)
            .hint_text(
                RichText::new(hint)
                    .size(design::TYPE_INPUT)
                    .color(design::QUIET),
            )
            .font(design::font(design::TYPE_INPUT, design::WEIGHT_REGULAR))
            .frame(false)
            .margin(Margin::ZERO)
            .text_color(FG)
            .vertical_align(Align::Center)
            .desired_width(edit.width())
            .min_size(vec2(edit.width(), INPUT_HEIGHT))
            .show(&mut area)
    };
    let border = if output.response.has_focus() {
        ACC
    } else {
        design::pale(20)
    };
    ui.painter().rect_stroke(
        rect,
        design::RADIUS_INPUT,
        Stroke::new(1_f32, border),
        egui::StrokeKind::Inside,
    );
    if output.response.has_focus() {
        design::focus_ring(ui, rect, design::RADIUS_INPUT);
    }
    if id == KEY_ID {
        output.state.clear_undoer();
        TextEdit::store_state(ui.ctx(), output.response.id, output.state);
    }
    output.response
}

fn submitted(ui: &Ui, field: &egui::Response) -> bool {
    field.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter))
}

fn clipped(ui: &mut Ui, text: &str, width: f32, color: Color32) {
    let width = width.max(16.);
    let (_, row) = ui.allocate_space(vec2(width, design::CONTROL_HEIGHT_SMALL));
    design::txt(
        ui,
        row.left_center(),
        Align2::LEFT_CENTER,
        text,
        design::TYPE_UI,
        design::WEIGHT_REGULAR,
        color,
        width,
    );
}

fn muted(text: impl Into<String>) -> RichText {
    RichText::new(text).size(design::TYPE_META).color(MUTED)
}

fn capsule(ui: &mut Ui, text: &str, width: f32, bright: bool, enabled: bool) -> bool {
    let (_, r) = ui.allocate_space(vec2(width, CONTROL_HEIGHT));
    if !enabled {
        ui.painter()
            .rect_filled(r, r.height() * 0.5, design::pale(23));
        design::txt(
            ui,
            r.center(),
            Align2::CENTER_CENTER,
            text,
            design::TYPE_UI,
            design::WEIGHT_MEDIUM,
            DIM,
            width - 8.,
        );
        return false;
    }
    design::pill(ui, r, None, text, bright)
}

#[cfg(test)]
impl Sources {
    pub(crate) fn connect_fixture(&mut self, server: Server) {
        self.change_connection(Some(server));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{progressive, provider::tests::mock};
    use std::{
        io::{Read, Seek, SeekFrom, Write},
        time::{Duration, Instant},
    };

    fn search_server() -> (
        Server,
        thread::JoinHandle<std::collections::HashMap<String, String>>,
    ) {
        let data = serde_json::json!({"subsonic-response":{"status":"ok","searchResult3":{
            "song":[{"id":"selected-by-user","title":"测试曲目","artist":"测试者"}]
        }}})
        .to_string()
        .into_bytes();
        mock("search3", "200 OK", data.len() as u64, data)
    }

    fn sample_song() -> Song {
        Song {
            id: "previous".into(),
            title: "旧选择".into(),
            artist: String::new(),
            album: String::new(),
            duration: 1.,
        }
    }

    const SOURCE: &str = "https://music.example.com/rest/";

    fn pending_song(page: &mut Sources, from_queue: bool) -> mpsc::Sender<Reply> {
        let (tx, rx) = mpsc::channel();
        page.pending = Some(Pending {
            queued: None,
            rx,
            message: "准备中".into(),
            transfer: Some(Download {
                song: sample_song(),
                server_id: SOURCE.into(),
                from_queue,
                progress: Arc::default(),
            }),
        });
        tx
    }

    fn ready(reader: Reader) -> Reply {
        Ok(ResultData::Ready(Audio {
            reader,
            extension: "wav",
        }))
    }

    #[test]
    fn same_account_reconnect_invalidates_picker_results_and_pending_audio() {
        let ctx = Context::default();
        let (server, task) = search_server();
        let mut page = Sources::default();
        page.clear(&ctx);
        assert_eq!(page.connection_generation(), 0);
        page.connect_fixture(server.clone());
        let first = page.connection_generation();
        assert_eq!(first, 1);
        page.find_version(&ctx, "测试曲目".into()).unwrap();
        task.join().unwrap();
        page.deactivate();
        page.invalidate_results();
        assert_eq!(page.connection_generation(), first);

        let item = page.register_version(sample_song()).unwrap();
        page.restore_versions(&ctx, vec![item.clone()]).unwrap();
        page.songs.push(sample_song());
        page.next = Some((server.identifier().to_owned(), sample_song()));
        let old = pending_song(&mut page, true);
        let (_writer, reader) = progressive::channel(None);
        assert!(old.send(ready(reader.clone())).is_ok());
        page.connect_fixture(server.clone());
        assert_eq!(page.connection_generation(), first + 1);
        assert!(page.version_result().is_none() && page.restore_status().is_none());
        assert!(page.version(&item.key).is_none() && page.ready_versions().is_empty());
        assert!(page.songs.is_empty() && page.take_next().is_none());
        assert!(page.pending.is_none() && reader.error().is_some());
        assert!(old.send(Err("迟到的回复".into())).is_err());

        page.clear(&ctx);
        page.clear(&ctx);
        assert_eq!(page.connection_generation(), first + 2);
        page.connect_fixture(server);
        assert_eq!(page.connection_generation(), first + 3);
    }

    #[test]
    fn only_the_first_successful_search_opens_a_session() {
        let ctx = Context::default();
        let (server, _listener) = crate::provider::tests::listener();
        let mut page = Sources::default();
        for connected in [false, true] {
            let (tx, rx) = mpsc::channel();
            page.pending = Some(Pending {
                queued: None,
                rx,
                message: String::new(),
                transfer: None,
            });
            assert_eq!(page.server_id().is_some(), connected);
            assert!(
                tx.send(Ok(ResultData::Songs(server.clone(), vec![sample_song()])))
                    .is_ok()
            );
            assert!(page.poll(&ctx).is_none());
            assert_eq!(page.connection_generation(), 1);
            assert_eq!(page.songs.len(), 1);
        }
    }

    fn server_frame(
        ctx: &Context,
        page: &mut Sources,
        width: f32,
        click: Option<egui::Pos2>,
    ) -> std::collections::HashMap<String, Rect> {
        let area = Rect::from_min_size(egui::Pos2::ZERO, vec2(width, 334.));
        let mut input = egui::RawInput {
            screen_rect: Some(area),
            ..Default::default()
        };
        if let Some(pos) = click {
            input.events.push(egui::Event::PointerMoved(pos));
            for pressed in [true, false] {
                input.events.push(egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: egui::Modifiers::NONE,
                });
            }
        }
        let output = ctx.run(input, |ctx| {
            egui::CentralPanel::default()
                .frame(egui::Frame::NONE)
                .show(ctx, |ui| {
                    assert!(page.show(ui, area).is_none());
                });
        });
        let mut labels = std::collections::HashMap::new();
        for shape in output.shapes {
            if let egui::Shape::Text(text) = shape.shape {
                let bounds = text.visual_bounding_rect();
                if shape.clip_rect.expand(3.).contains_rect(bounds) {
                    labels.insert(text.galley.text().to_owned(), bounds);
                }
            }
        }
        labels
    }

    #[test]
    fn next_and_play_are_distinct_and_queueing_never_starts_or_replaces_a_transfer() {
        let (server, task) = search_server();
        let mut songs = server.search("测试曲目").unwrap();
        task.join().unwrap();
        songs[0].title = "长标题".repeat(80);
        for width in [320., 658.] {
            let ctx = Context::default();
            crate::design::setup(&ctx);
            let mut page = Sources {
                server: Some(server.clone()),
                address: server.identifier().to_owned(),
                songs: songs.clone(),
                // Keep even a direct play request queued, without fetching audio.
                running: Arc::new(AtomicUsize::new(2)),
                ..Default::default()
            };
            let labels = server_frame(&ctx, &mut page, width, None);
            let next = labels["下一首播放"];
            let play = labels["播放"];
            assert!(next.right() + 10. < play.left());
            server_frame(&ctx, &mut page, width, Some(next.center()));
            assert!(page.pending.is_none() && !page.song_pending());
            let (id, song) = page.take_next().unwrap();
            assert_eq!(id, server.identifier());
            assert_eq!(song.id, "selected-by-user");
            assert!(page.take_next().is_none());

            server_frame(&ctx, &mut page, width, Some(play.center()));
            assert!(page.song_pending() && !page.queue_pending());
            assert!(page.take_next().is_none());
            let busy = server_frame(&ctx, &mut page, width, None);
            server_frame(&ctx, &mut page, width, Some(busy["下一首播放"].center()));
            assert!(page.song_pending() && page.next.is_some());
            page.clear(&ctx);
            page.server = Some(server.clone());
            assert!(page.take_next().is_none());
            page.next = Some((SOURCE.into(), sample_song()));
            assert!(page.take_next().is_none() && page.next.is_none());
        }
    }

    #[test]
    fn shows_buffered_bytes_without_assuming_an_unknown_total() {
        let (label, fraction) = transfer_status("示例", 512, Some(1024));
        assert!(label.contains("50%") && label.contains("示例"));
        assert_eq!(fraction, Some(0.5));
        let (label, fraction) = transfer_status("示例", 1024 * 1024, None);
        assert!(label.contains("1.0 MiB") && !label.contains('%'));
        assert_eq!(fraction, None);
        assert_eq!(transfer_status("示例", 0, Some(0)).1, None);
        assert_eq!(transfer_status("示例", 1024, Some(1024)).1, Some(1.));
    }

    #[test]
    fn edit_or_page_exit_cancels_queued_audio_before_polling() {
        let ctx = Context::default();
        for leaving in [false, true] {
            let mut page = Sources {
                searched: true,
                songs: vec![sample_song()],
                error: Some("旧错误".into()),
                ..Default::default()
            };
            let tx = pending_song(&mut page, false);
            let (mut writer, reader) = progressive::channel(None);
            assert!(tx.send(ready(reader.clone())).is_ok());
            if leaving {
                page.deactivate();
                assert_eq!(page.songs.len(), 1);
            } else {
                page.invalidate_results();
                assert!(page.songs.is_empty() && !page.searched && page.error.is_none());
            }
            assert!(page.poll(&ctx).is_none());
            assert!(reader.error().is_some() && writer.write_all(b"x").is_err());
            assert!(tx.send(Err("迟到的旧结果".into())).is_err());
        }
    }

    #[test]
    fn duplicate_qq_selection_reuses_a_pending_search_without_another_request() {
        let ctx = Context::default();
        let (tx, rx) = mpsc::channel();
        let mut page = Sources {
            query: "标题 歌手".into(),
            pending: Some(Pending {
                queued: None,
                rx,
                message: "搜索".into(),
                transfer: None,
            }),
            ..Default::default()
        };
        page.deactivate();
        page.search_from_qq(&ctx, "标题", "歌手");
        assert!(!page.song_pending() && !page.queue_pending());
        assert!(tx.send(Err("原查询已结束".into())).is_ok());
        assert!(page.poll(&ctx).is_none());
        assert_eq!(page.error.as_deref(), Some("原查询已结束"));
    }

    #[test]
    fn logout_rejects_late_audio_without_waiting_for_a_worker() {
        let ctx = Context::default();
        let mut page = Sources::default();
        let tx = pending_song(&mut page, false);
        let (_writer, reader) = progressive::channel(None);
        page.clear(&ctx);
        assert!(page.pending.is_none() && reader.error().is_none());
        assert!(tx.send(ready(reader.clone())).is_err());
        assert!(reader.error().is_some());
    }

    #[test]
    fn accepted_stream_seeks_before_completion_and_receives_lyrics_only_once() {
        let ctx = Context::default();
        let mut page = Sources::default();
        let tx = pending_song(&mut page, false);
        let (mut writer, reader) = progressive::channel(Some(4));
        writer.write_all(b"ab").unwrap();
        assert!(tx.send(ready(reader)).is_ok());
        assert!(page.poll_queue(&ctx).is_none());
        let mut selected = page.poll(&ctx).unwrap();
        assert_eq!(selected.song.id, sample_song().id);
        assert_eq!(selected.server_id, SOURCE);
        assert_eq!(selected.stream.extension(), "wav");
        assert!(selected.stream.poll().is_none());
        assert!(selected.stream.take_lyrics().is_none());
        assert!(page.poll(&ctx).is_none());
        page.deactivate();
        page.invalidate_results();
        let mut cursor = selected.stream.reader();
        cursor.seek(SeekFrom::Start(1)).unwrap();
        let mut byte = [0];
        cursor.read_exact(&mut byte).unwrap();
        assert_eq!(&byte, b"b");
        selected.stream.reader().read_exact(&mut byte).unwrap();
        assert_eq!(&byte, b"a");
        writer.write_all(b"cd").unwrap();
        writer.finish().unwrap();
        let text = Some("test".to_owned());
        assert!(tx.send(Ok(ResultData::Finished(text.clone()))).is_ok());
        assert_eq!(selected.stream.poll(), Some(Ok(text)));
        assert!(selected.stream.poll().is_none());
        cursor.read_exact(&mut byte).unwrap();
        assert_eq!(&byte, b"c");
        // Clearing an account must also stop a fully buffered track.
        page.clear(&ctx);
        assert!(matches!(selected.stream.poll(), Some(Err(_))));
        assert!(selected.stream.poll().is_none());
    }

    #[test]
    fn queue_selection_survives_navigation_and_drop_cancels_the_producer() {
        let ctx = Context::default();
        let mut page = Sources::default();
        let tx = pending_song(&mut page, true);
        let (mut writer, reader) = progressive::channel(None);
        assert!(tx.send(ready(reader.clone())).is_ok());
        page.deactivate();
        assert!(page.song_pending() && page.queue_pending() && page.poll(&ctx).is_none());
        let selected = page.poll_queue(&ctx).unwrap().unwrap();
        assert!(!page.song_pending() && !page.queue_pending() && page.poll_queue(&ctx).is_none());
        assert!(writer.write_all(b"a").is_ok());
        drop(selected);
        assert!(reader.error().is_some() && writer.write_all(b"b").is_err());
        assert!(tx.send(Err("迟到的旧结果".into())).is_err());
        assert!(page.active.upgrade().is_none());
    }

    #[test]
    fn unavailable_queue_selection_still_invalidates_an_older_request() {
        let ctx = Context::default();
        let mut page = Sources::default();
        let tx = pending_song(&mut page, true);
        let (_writer, reader) = progressive::channel(None);
        assert!(tx.send(ready(reader.clone())).is_ok());
        assert!(page.start_song(&ctx, SOURCE, &sample_song()).is_err());
        assert!(!page.queue_pending() && page.poll_queue(&ctx).is_none());
        assert!(reader.error().is_some());
    }

    #[test]
    fn failure_before_or_after_handoff_is_reported_once_to_the_correct_owner() {
        let ctx = Context::default();
        for accepted in [false, true] {
            let mut page = Sources::default();
            let tx = pending_song(&mut page, false);
            let (writer, reader) = progressive::channel(None);
            assert!(tx.send(ready(reader)).is_ok());
            let selection = accepted.then(|| page.poll(&ctx).unwrap());
            drop(writer);
            assert!(tx.send(Err("未收到完整音频".into())).is_ok());
            assert!(page.poll(&ctx).is_none());
            if let Some(mut selected) = selection {
                assert_eq!(selected.stream.poll(), Some(Err("未收到完整音频".into())));
                assert!(selected.stream.poll().is_none() && page.error.is_none());
            } else {
                assert_eq!(page.error.as_deref(), Some("未收到完整音频"));
                assert!(page.active.upgrade().is_none());
            }
        }
    }

    #[test]
    fn qq_lookup_never_plays_the_first_result_or_a_stale_download() {
        let ctx = Context::default();
        for connected in [true, false] {
            let (server, task) = search_server();
            let mut page = Sources::default();
            if connected {
                page.server = Some(server.clone());
            }
            let tx = pending_song(&mut page, false);
            let (_writer, reader) = progressive::channel(None);
            assert!(tx.send(ready(reader.clone())).is_ok());
            drop(tx);
            page.search_from_qq(&ctx, " 测试曲目 ", "测试者");
            assert!(reader.error().is_some());
            assert_eq!(page.query, "测试曲目 测试者");
            assert!(!page.searched && page.songs.is_empty());
            if !connected {
                assert!(page.pending.is_none());
                page.search(&ctx, server, "正在连接曲库");
            }
            let start = Instant::now();
            while page.pending.is_some() {
                assert!(page.poll(&ctx).is_none());
                assert!(start.elapsed() < Duration::from_secs(4));
                thread::sleep(Duration::from_millis(5));
            }
            assert_eq!(task.join().unwrap()["query"], "测试曲目 测试者");
            assert_eq!(page.songs.len(), 1);
            assert!(page.searched && page.poll(&ctx).is_none());
            assert_ne!(page.server_id(), Some(SOURCE));
            assert!(page.start_song(&ctx, SOURCE, &sample_song()).is_err());
            assert!(page.pending.is_none());
        }
    }

    #[test]
    fn burst_of_selections_holds_two_workers_and_only_the_latest_waiter() {
        let ctx = Context::default();
        let mut page = Sources::default();
        let (started, events) = mpsc::channel();
        let mut gates = Vec::new();
        for id in 0..2 {
            let (unlock, wait) = mpsc::channel::<()>();
            gates.push(unlock);
            let started = started.clone();
            page.start(&ctx, String::new(), None, move |_| {
                let _ = started.send(id);
                let _ = wait.recv_timeout(Duration::from_secs(5));
                Err("旧选择".into())
            })
            .unwrap();
            assert_eq!(events.recv_timeout(Duration::from_secs(2)).unwrap(), id);
        }
        for id in 2..100 {
            let started = started.clone();
            page.start(&ctx, String::new(), None, move |_| {
                let _ = started.send(id);
                Err("最后选择".into())
            })
            .unwrap();
        }
        assert_eq!(page.running.load(Ordering::Acquire), 2);
        assert!(events.try_recv().is_err());
        drop(gates);
        let until = Instant::now() + Duration::from_secs(4);
        while (page.pending.is_some() || page.running.load(Ordering::Acquire) > 0)
            && Instant::now() < until
        {
            page.poll(&ctx);
            thread::yield_now();
        }
        assert_eq!(page.error.as_deref(), Some("最后选择"));
        assert_eq!(events.try_iter().collect::<Vec<_>>(), [99]);
    }
}
