//! Session-only OpenSubsonic account and asynchronous track selection.
use crate::provider::{Server, Song};
use egui::{
    Align, Button, Color32, Context, FontId, Id, Key, Label, Layout, Rect, RichText, ScrollArea,
    Stroke, TextEdit, Ui, UiBuilder, vec2,
};
use std::{
    path::{Path, PathBuf},
    sync::mpsc::{self, Receiver, TryRecvError},
    thread,
};
use tempfile::TempDir;

const TEXT: Color32 = Color32::from_rgb(241, 244, 249);
const MUTED: Color32 = Color32::from_rgb(163, 173, 191);
const BLUE: Color32 = Color32::from_rgb(137, 180, 255);
const SURFACE: Color32 = Color32::from_rgb(34, 38, 47);
const WARNING: Color32 = Color32::from_rgb(255, 164, 155);
const KEY_ID: &str = "private-library-key";
const ADDRESS_ID: &str = "private-library-address";
const SEARCH_ID: &str = "private-library-search";

type Selection = (Song, TempDir, PathBuf);

enum ResultData {
    Songs(Server, Vec<Song>),
    Audio(Selection),
}

struct Pending {
    rx: Receiver<Result<ResultData, String>>,
    message: String,
    autoplay: bool,
}

#[derive(Default)]
pub struct Sources {
    address: String,
    key: String,
    query: String,
    server: Option<Server>,
    songs: Vec<Song>,
    pending: Option<Pending>,
    ready: Option<Selection>,
    error: Option<String>,
    last_frame: Option<u64>,
    reset_scroll: bool,
}

impl Sources {
    pub fn show(&mut self, ui: &mut Ui, rect: Rect, data_dir: &Path) -> Option<Selection> {
        let frame = ui.ctx().cumulative_frame_nr();
        // A frame in which this page was not shown breaks the user's play intent.
        if self
            .last_frame
            .is_some_and(|last| frame > last.saturating_add(1))
        {
            if let Some(job) = &mut self.pending {
                job.autoplay = false;
            }
        }
        self.last_frame = Some(frame);
        let mut play = self.poll(ui.ctx());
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
                self.library(ui, data_dir, &mut play);
            }
        });
        if play { self.ready.take() } else { None }
    }

    fn start(
        &mut self,
        ctx: &Context,
        message: String,
        task: impl FnOnce() -> Result<ResultData, String> + Send + 'static,
    ) {
        self.ready = None;
        self.error = None;
        let (tx, rx) = mpsc::channel();
        let ctx = ctx.clone();
        let result = thread::Builder::new()
            .name("Luma library".into())
            .spawn(move || {
                let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(task))
                    .unwrap_or_else(|_| Err("曲库请求失败，请重试".into()));
                // Dropping the receiver after cancel or logout also drops any late TempDir.
                if tx.send(result).is_ok() {
                    ctx.request_repaint();
                }
            });
        if result.is_ok() {
            self.pending = Some(Pending {
                rx,
                message,
                autoplay: true,
            });
        } else {
            self.error = Some("无法启动曲库任务，请稍后重试".into());
        }
    }

    fn poll(&mut self, ctx: &Context) -> bool {
        let Some(job) = &self.pending else {
            return false;
        };
        let autoplay = job.autoplay;
        let result = match job.rx.try_recv() {
            Err(TryRecvError::Empty) => return false,
            Err(TryRecvError::Disconnected) => Err("曲库连接已中断".into()),
            Ok(result) => result,
        };
        self.pending = None;
        match result {
            Ok(ResultData::Songs(server, songs)) => {
                self.key = String::new();
                TextEdit::store_state(ctx, Id::new(KEY_ID), Default::default());
                self.server = Some(server);
                self.songs = songs;
                self.reset_scroll = true;
            }
            Ok(ResultData::Audio(audio)) => {
                self.ready = Some(audio);
                return autoplay;
            }
            Err(message) => self.error = Some(message),
        }
        false
    }

    fn clear(&mut self, ctx: &Context) {
        *self = Self::default();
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
        let query = self.query.clone();
        self.start(ctx, message.to_owned(), move || {
            let songs = server.search(&query)?;
            Ok(ResultData::Songs(server, songs))
        });
    }

    fn status(&mut self, ui: &mut Ui) {
        if let Some(job) = &self.pending {
            let mut cancel = false;
            ui.horizontal(|ui| {
                ui.spinner();
                clipped(ui, &job.message, ui.available_width() - 76., MUTED);
                cancel = ui.add(secondary("取消")).clicked();
            });
            if cancel {
                self.pending = None;
            }
        }
        if let Some(message) = &self.error {
            ui.label(RichText::new(message).size(14.).color(WARNING));
        }
    }

    fn library(&mut self, ui: &mut Ui, data_dir: &Path, play: &mut bool) {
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
        let Some(server) = self.server.clone() else {
            return;
        };
        ui.add_space(4.);
        let busy = self.pending.is_some();
        let mut search = false;
        ui.add_enabled_ui(!busy, |ui| {
            ui.horizontal(|ui| {
                let width = ui.available_width() - 98.;
                let query = field(
                    ui,
                    SEARCH_ID,
                    &mut self.query,
                    "搜索歌曲、歌手或专辑",
                    width,
                );
                let clicked = ui.add(primary("搜索", 88.)).clicked();
                search = submitted(ui, &query) || clicked;
            });
        });
        if search && !busy {
            self.search(ui.ctx(), server.clone(), "正在搜索");
        }
        self.status(ui);
        if !*play {
            if let Some((song, _, _)) = &self.ready {
                ui.horizontal(|ui| {
                    clipped(
                        ui,
                        &format!("已就绪 · {}", song.title),
                        ui.available_width() - 100.,
                        BLUE,
                    );
                    *play = ui.add(primary("播放", 84.)).clicked();
                });
            }
        }
        if self.songs.is_empty() {
            if self.pending.is_none() {
                ui.add_space(20.);
                ui.label(muted("没有找到歌曲，试试其他关键词。"));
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
                    if song_row(ui, song, self.pending.is_none()) {
                        selected = Some(song.clone());
                    }
                });
            }
        });
        if let Some(song) = selected {
            if self.ready.as_ref().is_some_and(|(s, _, _)| s.id == song.id) {
                *play = true;
                return;
            }
            let data_dir = data_dir.to_owned();
            self.start(
                ui.ctx(),
                format!("正在准备 · {}", song.title),
                move || {
                    let dir = tempfile::Builder::new()
                        .prefix("stream-")
                        .tempdir_in(data_dir)
                        .map_err(|_| "无法在播放器数据目录内创建临时文件夹")?;
                    let path = server.fetch(&song, dir.path())?;
                    Ok(ResultData::Audio((song, dir, path)))
                },
            );
        }
    }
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
        ui.add_enabled(enabled, secondary("播放")).clicked()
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
