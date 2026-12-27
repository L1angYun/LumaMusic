//! Session-only OpenSubsonic account and asynchronous track selection.
use crate::provider::{Server, Song, StreamCache, Transfer};
use egui::{
    Align, Button, Color32, Context, FontId, Id, Key, Label, Layout, Rect, RichText, ScrollArea,
    Stroke, TextEdit, Ui, UiBuilder, vec2,
};
use std::{
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
        mpsc::{self, Receiver, TryRecvError},
    },
    thread,
};
use zeroize::Zeroizing;

const TEXT: Color32 = Color32::from_rgb(241, 244, 249);
const MUTED: Color32 = Color32::from_rgb(163, 173, 191);
const BLUE: Color32 = Color32::from_rgb(137, 180, 255);
const SURFACE: Color32 = Color32::from_rgb(34, 38, 47);
const WARNING: Color32 = Color32::from_rgb(255, 164, 155);
const KEY_ID: &str = "private-library-key";
const ADDRESS_ID: &str = "private-library-address";
const SEARCH_ID: &str = "private-library-search";

type Selection = (Song, StreamCache, PathBuf);

enum ResultData {
    Songs(Server, Vec<Song>),
    Audio(Selection),
}

struct Pending {
    queued: Option<Box<dyn FnOnce() + Send>>,
    rx: Receiver<Result<ResultData, String>>,
    message: String,
    transfer: Option<Download>,
}

struct Download {
    song_id: String,
    progress: Arc<Transfer>,
}

impl Drop for Pending {
    fn drop(&mut self) {
        if let Some(transfer) = &self.transfer {
            transfer.progress.cancel();
        }
        // An unclaimed reply owns the handles. A late send fails after this
        // drop and releases the cache in the worker.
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
    songs: Vec<Song>,
    pending: Option<Pending>,
    searched: bool,
    error: Option<String>,
    last_frame: Option<u64>,
    reset_scroll: bool,
}

impl Sources {
    /// Called when navigation hides this page. A search may finish offscreen,
    /// but audio may only be handed off on the page where it was selected.
    pub fn deactivate(&mut self) {
        if self
            .pending
            .as_ref()
            .is_some_and(|job| job.transfer.is_some())
        {
            self.pending = None;
        }
        self.last_frame = None;
    }

    fn invalidate_results(&mut self) {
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

    pub fn show(&mut self, ui: &mut Ui, rect: Rect, data_dir: &Path) -> Option<Selection> {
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
            ui.spacing_mut().item_spacing = vec2(10., 8.);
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
                self.library(ui, data_dir);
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
        task: impl FnOnce() -> Result<ResultData, String> + Send + 'static,
    ) {
        self.pending = None;
        self.error = None;
        let (tx, rx) = mpsc::channel();
        self.pending = Some(Pending {
            rx,
            message,
            transfer,
            queued: Some(Box::new(move || {
                let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(task))
                    .unwrap_or_else(|_| Err("曲库请求失败，请重试".into()));
                // Dropping the receiver on cancellation releases unclaimed handles.
                let _ = tx.send(result);
            })),
        });
        self.launch_pending(ctx);
        ctx.request_repaint();
    }

    // Only the UI thread starts jobs. Keep at most two workers to allow one
    // cancelled read to finish while the most recent selection starts.
    // Replacing Pending drops a queued job before it can touch the network.
    fn launch_pending(&mut self, ctx: &Context) {
        if self.running.load(Ordering::Acquire) >= 2 {
            return;
        }
        let Some(run) = self.pending.as_mut().and_then(|p| p.queued.take()) else {
            return;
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
            self.error = Some("无法启动曲库任务，请稍后重试".into());
        }
    }

    fn poll(&mut self, ctx: &Context) -> Option<Selection> {
        self.launch_pending(ctx);
        let job = self.pending.as_ref()?;
        let result = match job.rx.try_recv() {
            Err(TryRecvError::Empty) => return None,
            Err(TryRecvError::Disconnected) => Err("曲库连接已中断".into()),
            Ok(result) => result,
        };
        self.pending = None;
        ctx.request_repaint();
        match result {
            Ok(ResultData::Songs(server, songs)) => {
                if self.server.is_none() {
                    self.key = Default::default();
                    TextEdit::store_state(ctx, Id::new(KEY_ID), Default::default());
                    self.server = Some(server);
                }
                self.songs = songs;
                self.searched = true;
                self.reset_scroll = true;
            }
            Ok(ResultData::Audio(audio)) => return Some(audio),
            Err(message) => self.error = Some(message),
        }
        None
    }

    fn clear(&mut self, ctx: &Context) {
        *self = Self {
            running: self.running.clone(),
            ..Self::default()
        };
        for name in [ADDRESS_ID, KEY_ID, SEARCH_ID] {
            TextEdit::store_state(ctx, Id::new(name), Default::default());
        }
    }

    fn connection(&mut self, ui: &mut Ui) {
        ui.add_space(8.);
        ui.label(RichText::new("连接 OpenSubsonic").size(20.).strong());
        ui.label(muted(
            "仅连接你拥有或获授权使用的个人曲库。服务器需支持 API Key 和表单 POST。",
        ));
        if self.qq_title.is_some() {
            ui.add(
                Label::new(
                    RichText::new(format!("连接后将在个人曲库中搜索「{}」", self.query))
                        .size(14.)
                        .color(BLUE),
                )
                .truncate(),
            )
            .on_hover_text(&self.query);
        }
        ui.add_space(12.);
        let busy = self.pending.is_some();
        let mut connect = false;
        ui.add_enabled_ui(!busy, |ui| {
            let width = ui.available_width();
            ui.label(RichText::new("服务器地址").size(14.));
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
            ui.add_space(8.);
            ui.label(RichText::new("API Key").size(14.));
            let key = field(ui, KEY_ID, &mut self.key, "粘贴服务器签发的 API Key", width);
            if address.changed() || key.changed() {
                self.error = None;
            }
            connect = submitted(ui, &key);
            ui.label(muted(
                "密钥仅用于本次会话。除本机外，服务器地址必须使用 HTTPS。",
            ));
        });
        ui.add_space(12.);
        ui.horizontal(|ui| {
            connect |= ui.add_enabled(!busy, primary("连接曲库", 116.)).clicked();
            if (!self.address.is_empty() || !self.key.is_empty())
                && ui.add(secondary("清空账号")).clicked()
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
        self.start(ctx, message.to_owned(), None, move || {
            let songs = server.search(&query)?;
            Ok(ResultData::Songs(server, songs))
        });
    }

    fn status(&mut self, ui: &mut Ui) {
        if let Some(job) = &self.pending {
            let mut cancel = false;
            let (message, progress) = if job.queued.is_some() {
                (format!("等待上一项取消 · {}", job.message), None)
            } else if let Some(transfer) = &job.transfer {
                let (received, total) = transfer.progress.snapshot();
                transfer_status(&job.message, received, total)
            } else {
                (job.message.clone(), None)
            };
            ui.horizontal(|ui| {
                clipped(ui, &message, ui.available_width() - 76., MUTED);
                cancel = ui.add(secondary("取消")).clicked();
            });
            if cancel {
                self.pending = None;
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
            ui.label(RichText::new(message).size(14.).color(WARNING));
        }
    }

    fn library(&mut self, ui: &mut Ui, data_dir: &Path) {
        let mut clear = false;
        ui.horizontal(|ui| {
            let (dot, _) = ui.allocate_exact_size(vec2(8., 8.), egui::Sense::hover());
            ui.painter()
                .circle_filled(dot.center(), 4., Color32::from_rgb(115, 213, 171));
            clipped(ui, self.address.trim(), ui.available_width() - 100., MUTED);
            clear = ui.add(secondary("清空账号")).clicked();
        });
        if clear {
            self.clear(ui.ctx());
            return;
        }
        ui.add_space(4.);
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
                let clicked = ui.add_enabled(idle, primary("搜索", 88.)).clicked();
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
                if can_shorten
                    && ui
                        .add_enabled(self.pending.is_none(), secondary("仅搜歌名"))
                        .clicked()
                {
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
                ui.add_space(20.);
                ui.label(muted(if self.searched {
                    "没有找到歌曲，试试其他关键词。"
                } else {
                    "输入关键词后按回车或点搜索。"
                }));
            }
            return;
        }
        ui.add_space(8.);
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
        list.show(ui, |ui| {
            for (index, song) in self.songs.iter().enumerate() {
                ui.push_id(index, |ui| {
                    let enabled = self.pending.as_ref().is_none_or(|job| {
                        job.transfer.as_ref().is_some_and(|t| t.song_id != song.id)
                    });
                    if song_row(ui, song, enabled) {
                        selected = Some(song.clone());
                    }
                });
            }
        });
        if let Some(song) = selected
            && let Some(server) = self.server.clone()
        {
            let data_dir = data_dir.to_owned();
            let repaint = ui.ctx().clone();
            let progress = Arc::new(Transfer::notifying(move |delay| {
                repaint.request_repaint_after(delay)
            }));
            let server = server.for_transfer(progress.clone());
            let transfer = Download {
                song_id: song.id.clone(),
                progress,
            };
            self.start(ui.ctx(), song.title.clone(), Some(transfer), move || {
                let cache = server.fetch(&song, &data_dir)?;
                let path = cache.path().to_owned();
                Ok(ResultData::Audio((song, cache, path)))
            });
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
            return (format!("正在校验 · {title}"), Some(1.));
        }
        let percent = received.saturating_mul(100) / total;
        let text = format!(
            "{percent}%    {} / {} · {title}",
            size(received),
            size(total)
        );
        (text, Some(received as f32 / total as f32))
    } else if received > 0 {
        (format!("已接收 {} · {title}", size(received)), None)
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

fn song_row(ui: &mut Ui, song: &Song, enabled: bool) -> bool {
    ui.horizontal(|ui| {
        let width = ui.available_width();
        let show_time = width >= 330.;
        let details = (width - if show_time { 146. } else { 84. }).max(50.);
        ui.allocate_ui_with_layout(vec2(details, 52.), Layout::top_down(Align::Min), |ui| {
            ui.set_width(details);
            ui.spacing_mut().item_spacing.y = 3.;
            ui.add(Label::new(RichText::new(&song.title).size(15.).color(TEXT)).truncate())
                .on_hover_text(&song.title);
            let byline = if song.album.is_empty() {
                song.artist.clone()
            } else {
                format!("{}  ·  {}", song.artist, song.album)
            };
            ui.add(Label::new(muted(&byline)).truncate())
                .on_hover_text(byline);
        });
        if show_time {
            let time = song.duration.round() as u32;
            let label = if time == 0 {
                "—".into()
            } else {
                format!("{}:{:02}", time / 60, time % 60)
            };
            clipped(ui, &label, 52., MUTED);
        }
        ui.add_enabled(enabled, secondary(if enabled { "播放" } else { "准备中" }))
            .clicked()
    })
    .inner
}

fn field(
    ui: &mut Ui,
    id: &'static str,
    value: &mut String,
    hint: &str,
    width: f32,
) -> egui::Response {
    let width = width.max(60.);
    let mut output = TextEdit::singleline(value)
        .id(Id::new(id))
        .password(id == KEY_ID)
        .char_limit(2048)
        .hint_text(muted(hint))
        .font(FontId::proportional(15.))
        .background_color(SURFACE)
        .margin(egui::Margin::symmetric(12, 9))
        .desired_width(width - 24.)
        .min_size(vec2(width, 40.))
        .vertical_align(Align::Center)
        .show(ui);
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
    ui.allocate_ui_with_layout(
        vec2(width, 32.),
        Layout::left_to_right(Align::Center),
        |ui| {
            ui.set_width(width);
            ui.add(Label::new(RichText::new(text).color(color).size(14.)).truncate());
        },
    );
}

fn muted(text: impl Into<String>) -> RichText {
    RichText::new(text).size(13.).color(MUTED)
}

fn primary(text: &'static str, width: f32) -> Button<'static> {
    Button::new(
        RichText::new(text)
            .size(14.)
            .strong()
            .color(Color32::from_rgb(13, 32, 59)),
    )
    .fill(BLUE)
    .stroke(Stroke::NONE)
    .corner_radius(10)
    .min_size(vec2(width, 40.))
}

fn secondary(text: &'static str) -> Button<'static> {
    Button::new(RichText::new(text).size(14.).color(BLUE))
        .stroke(Stroke::NONE)
        .corner_radius(10)
        .min_size(vec2(64., 32.))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::provider::tests::{mock, scratch};
    use std::time::{Duration, Instant};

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

    #[test]
    fn shows_known_size_unknown_size_and_validation_without_fake_percentages() {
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
            let dir = scratch();
            let cache = StreamCache::create(dir.path(), ".wav").unwrap();
            let path = cache.path().to_owned();
            let (tx, rx) = mpsc::channel();
            let mut page = Sources {
                searched: true,
                songs: vec![sample_song()],
                error: Some("旧错误".into()),
                pending: Some(Pending {
                    queued: None,
                    rx,
                    message: "准备中".into(),
                    transfer: Some(Download {
                        song_id: "previous".into(),
                        progress: Arc::default(),
                    }),
                }),
                ..Default::default()
            };
            assert!(
                tx.send(Ok(ResultData::Audio((sample_song(), cache, path.clone()))))
                    .is_ok()
            );
            if leaving {
                page.deactivate();
                assert_eq!(page.songs.len(), 1);
            } else {
                page.invalidate_results();
                assert!(page.songs.is_empty() && !page.searched && page.error.is_none());
            }
            assert!(page.poll(&ctx).is_none());
            assert!(!path.exists() && !path.with_extension("lrc").exists());
            assert!(dir.path().is_dir());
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
        assert!(tx.send(Err("原查询已结束".into())).is_ok());
        assert!(page.poll(&ctx).is_none());
        assert_eq!(page.error.as_deref(), Some("原查询已结束"));
    }

    #[test]
    fn logout_rejects_late_audio_without_waiting_for_a_worker() {
        let ctx = Context::default();
        let dir = scratch();
        let cache = StreamCache::create(dir.path(), ".wav").unwrap();
        let path = cache.path().to_owned();
        let (tx, rx) = mpsc::channel();
        let mut page = Sources {
            pending: Some(Pending {
                queued: None,
                rx,
                message: "示例".into(),
                transfer: Some(Download {
                    song_id: "previous".into(),
                    progress: Arc::default(),
                }),
            }),
            ..Default::default()
        };
        page.clear(&ctx);
        assert!(page.pending.is_none() && path.exists());
        assert!(
            tx.send(Ok(ResultData::Audio((sample_song(), cache, path.clone()))))
                .is_err()
        );
        assert!(!path.exists() && !path.with_extension("lrc").exists());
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
            let stale = sample_song();
            let pending_dir = scratch();
            let cache = StreamCache::create(pending_dir.path(), ".flac").unwrap();
            let path = cache.path().to_owned();
            let (tx, rx) = mpsc::channel();
            page.pending = Some(Pending {
                queued: None,
                rx,
                message: "准备旧曲目".into(),
                transfer: Some(Download {
                    song_id: stale.id.clone(),
                    progress: Arc::default(),
                }),
            });
            assert!(
                tx.send(Ok(ResultData::Audio((stale, cache, path.clone()))))
                    .is_ok()
            );
            drop(tx);
            page.search_from_qq(&ctx, " 测试曲目 ", "测试者");
            assert!(!path.exists() && !path.with_extension("lrc").exists());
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
            page.start(&ctx, String::new(), None, move || {
                let _ = started.send(id);
                let _ = wait.recv_timeout(Duration::from_secs(5));
                Err("旧选择".into())
            });
            assert_eq!(events.recv_timeout(Duration::from_secs(2)).unwrap(), id);
        }
        for id in 2..100 {
            let started = started.clone();
            page.start(&ctx, String::new(), None, move || {
                let _ = started.send(id);
                Err("最后选择".into())
            });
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
