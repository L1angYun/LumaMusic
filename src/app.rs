use crate::{
    audio, clock, colors,
    design::*,
    karaoke,
    library::{self, History, Library, Line, Playlist, Track},
    order, playlist, qq, qqview, report, sources, visuals,
};
use chrono::{Datelike, Local};
use egui::*;
use std::{
    collections::HashSet,
    fs,
    path::{Path, PathBuf},
    sync::mpsc::{self, Receiver, Sender},
    time::{Duration, Instant},
};
#[path = "catalog.rs"]
mod catalog;
#[path = "immersive.rs"]
mod immersive;
#[path = "player.rs"]
mod player;
#[path = "shell.rs"]
mod shell;

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
enum Page {
    Home,
    Fav,
    Recent,
    List(usize),
    Qq,
    Server,
    Report,
    Settings,
}
enum Msg {
    Scan(Vec<Track>, Option<String>),
    Import(Result<(Playlist, usize), String>),
    Art(
        PathBuf,
        Option<PathBuf>,
        Option<image::RgbaImage>,
        Vec<Line>,
    ),
    Thumb(PathBuf, Option<image::RgbaImage>),
}
struct Capture {
    out: PathBuf,
    started: Instant,
    requested: bool,
}
pub struct App {
    ctx: Context,
    lib: Library,
    catalog_cache: catalog::Cache,
    page: Page,
    query: String,
    sort: u8,
    year: i32,
    current: Option<usize>,
    queue: Vec<usize>,
    back: order::Shuffle,
    cycle_mode: u8,
    engine: audio::Engine,
    loaded: bool,
    resume_at: f32,
    volume: f32,
    previous: f32,
    remote: Option<(Track, tempfile::TempDir)>,
    history_index: Option<usize>,
    ledger: clock::Ledger,
    remember: bool,
    time: f32,
    last: Instant,
    last_save: Instant,
    dirty: bool,
    notice: Option<(Instant, String)>,
    cover: Option<TextureHandle>,
    palette: [[f32; 3]; 4],
    lines: Vec<Line>,
    karaoke: karaoke::Karaoke,
    fx: visuals::Visuals,
    mode: usize,
    reduced: bool,
    deep: bool,
    full: bool,
    timer: crate::timer::Sleep,
    queue_open: bool,
    lyric_open: bool,
    menu: Option<usize>,
    delete_list: Option<usize>,
    new_list: Option<String>,
    add_to: Option<usize>,
    clear_history: bool,
    tx: Sender<Msg>,
    rx: Receiver<Msg>,
    thumb_tx: Sender<PathBuf>,
    art_tx: Sender<(PathBuf, Option<PathBuf>)>,
    thumbs: crate::artwork::Cache<Option<TextureHandle>>,
    pending: HashSet<PathBuf>,
    busy: usize,
    qq: qqview::QqView,
    sources: sources::Sources,
    capture: Option<Capture>,
}
const DEFAULT_PALETTE: [[f32; 3]; 4] = [
    [0.19, 0.27, 0.47],
    [0.29, 0.24, 0.42],
    [0.22, 0.36, 0.48],
    [0.12, 0.15, 0.25],
];
fn read_lines(p: &Path) -> Vec<Line> {
    for ext in ["ttml", "qrc"] {
        let lyrics = library::lyric_file(&p.with_extension(ext));
        if !lyrics.is_empty() {
            return lyrics;
        }
    }
    library::lyrics(p)
}
fn worker<T: Send + 'static>(
    ctx: Context,
    tx: Sender<Msg>,
    arg: T,
    f: impl FnOnce(T) -> Msg + Send + 'static,
) {
    std::thread::spawn(move || {
        let _ = tx.send(f(arg));
        ctx.request_repaint();
    });
}
impl App {
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        let ctx = &cc.egui_ctx;
        setup(ctx);
        let args: Vec<String> = std::env::args().collect();
        let arg = |k: &str| args.windows(2).find(|p| p[0] == k).map(|p| p[1].as_str());
        let capture = arg("--snapshot").map(|s| Capture {
            out: s.into(),
            started: Instant::now(),
            requested: false,
        });
        let lib = if capture.is_some() && !args.iter().any(|s| s == "--local") {
            let mut lib = Library::default();
            if let Some(path) = arg("--audio") {
                lib.tracks = library::scan(vec![path.into()]);
            }
            lib
        } else {
            Library::load()
        };
        let s = &lib.settings;
        let restored = crate::resume::restore(
            lib.tracks.iter().map(|t| (t.path.as_path(), t.duration)),
            s["queue"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|v| v.as_str())
                .map(Path::new),
            s["current"].as_str().map(Path::new),
            s["seconds"].as_f64().unwrap_or(0.) as f32,
        );
        let volume = (s["volume"].as_f64().unwrap_or(0.58) as f32).clamp(0., 1.);
        let mut engine = audio::Engine::new();
        engine.set_volume(if capture.is_some() { 0. } else { volume });
        let palette = DEFAULT_PALETTE;
        let (tx, rx) = mpsc::channel();
        let (thumb_tx, recv) = mpsc::channel::<PathBuf>();
        let ch = tx.clone();
        let redraw = ctx.clone();
        std::thread::spawn(move || {
            for p in recv {
                let img = library::cover(&p, 96);
                if ch.send(Msg::Thumb(p, img)).is_err() {
                    break;
                }
                redraw.request_repaint();
            }
        });
        let (art_tx, requests) = mpsc::channel::<(PathBuf, Option<PathBuf>)>();
        let response = tx.clone();
        let repaint = ctx.clone();
        std::thread::spawn(move || {
            while let Some((p, linked)) = crate::artwork::latest(&requests) {
                let art = library::cover(&p, 1050);
                let lines = linked
                    .as_deref()
                    .map(library::lyric_file)
                    .filter(|v| !v.is_empty())
                    .unwrap_or_else(|| read_lines(&p));
                if response.send(Msg::Art(p, linked, art, lines)).is_err() {
                    break;
                }
                repaint.request_repaint();
            }
        });
        let now = Instant::now();
        let fx = cc
            .gl
            .as_ref()
            .and_then(|gl| visuals::Visuals::new(gl).ok())
            .unwrap_or_default();
        let mut a = Self {
            ctx: ctx.clone(),
            catalog_cache: Default::default(),
            page: Page::Home,
            query: String::new(),
            sort: 0,
            year: Local::now().year(),
            current: restored.current,
            queue: restored.queue,
            resume_at: restored.seconds,
            back: Default::default(),
            cycle_mode: s["cycle"].as_u64().unwrap_or(0).min(3) as u8,
            engine,
            loaded: false,
            volume,
            previous: volume.max(0.4),
            remote: None,
            history_index: None,
            ledger: Default::default(),
            remember: s["remember"].as_bool().unwrap_or(true),
            time: 0.,
            last: now,
            last_save: now,
            dirty: false,
            notice: lib.load_warning.clone().map(|s| (Instant::now(), s)),
            cover: None,
            palette,
            lines: vec![],
            karaoke: Default::default(),
            fx,
            mode: s["mode"].as_u64().unwrap_or(0).min(3) as usize,
            reduced: s["reduced"].as_bool().unwrap_or(false),
            deep: false,
            full: false,
            timer: Default::default(),
            queue_open: false,
            lyric_open: true,
            menu: None,
            delete_list: None,
            new_list: None,
            add_to: None,
            clear_history: false,
            tx,
            rx,
            thumb_tx,
            art_tx,
            thumbs: crate::artwork::Cache::new(200),
            pending: HashSet::new(),
            busy: 0,
            qq: Default::default(),
            sources: Default::default(),
            capture,
            lib,
        };
        if a.capture.is_some()
            && let Some(i) = arg("--index")
                .and_then(|n| n.parse::<usize>().ok())
                .filter(|i| *i < a.lib.tracks.len())
        {
            a.current = Some(i)
        }
        a.load_art(ctx);
        if a.capture.is_some() {
            if let Some(n) = arg("--mode") {
                a.deep = true;
                a.mode = n.parse::<usize>().unwrap_or(0).min(3);
                if a.current.is_some() {
                    a.toggle();
                    a.seek(10.);
                }
            }
            a.page = match arg("--page") {
                Some("qq") => {
                    if let Some(q) = arg("--query") {
                        a.qq.submit(ctx, q.into())
                    }
                    Page::Qq
                }
                Some("queue") => {
                    a.queue_open = true;
                    Page::Home
                }
                Some("report") => Page::Report,
                Some("settings") => Page::Settings,
                Some("server") => Page::Server,
                _ => Page::Home,
            };
        }
        a
    }
    fn say(&mut self, s: impl Into<String>) {
        self.notice = Some((Instant::now(), s.into()));
    }
    fn track(&self) -> Track {
        self.remote
            .as_ref()
            .map(|r| r.0.clone())
            .or_else(|| self.current.and_then(|i| self.lib.tracks.get(i).cloned()))
            .unwrap_or_default()
    }
    fn save_now(&mut self) {
        if self.capture.is_some() {
            return;
        }
        let queue: Vec<_> = self
            .queue
            .iter()
            .filter_map(|&i| self.lib.tracks.get(i).map(|t| &t.path))
            .collect();
        self.lib.settings = serde_json::json!({"queue":queue,"seconds":if self.remote.is_some(){0.}else{self.position()},"current":self.current.and_then(|i|self.lib.tracks.get(i)).map(|t|&t.path),"remember":self.remember,"mode":self.mode,"volume":self.volume,"cycle":self.cycle_mode,"reduced":self.reduced});
        let result = self.lib.save();
        self.dirty = result.is_err();
        if let Err(e) = result {
            self.say(e);
        }
        self.last_save = Instant::now();
    }
    fn artwork(&self, ui: &Ui, r: Rect, radius: f32) {
        if let Some(t) = &self.cover {
            image_rect(ui, r, t, radius, 0.5)
        } else {
            ui.painter()
                .rect_filled(r, radius, Color32::from_rgb(54, 62, 80));
            draw(
                ui,
                r.center().x,
                r.center().y,
                r.width() * 0.44,
                S::Music1,
                pale(165),
            );
        }
    }
    fn link_lyrics(&mut self, i: usize) {
        if let Some(path) = rfd::FileDialog::new()
            .add_filter("同步歌词", &["lrc", "ttml", "qrc"])
            .pick_file()
        {
            let lines = library::lyric_file(&path);
            if lines.is_empty() {
                self.say("可选择 LRC、TTML 或明文 QRC 文件，暂不支持二进制缓存");
                return;
            }
            self.lib.tracks[i].lyric_file = Some(path);
            self.dirty = true;
            if self.current == Some(i) {
                self.lines = lines;
                self.karaoke = Default::default();
                self.lyric_open = true;
            }
            self.say("已关联歌词文件");
        }
    }
    fn load_art(&mut self, ctx: &Context) {
        let path = self.track().path;
        self.cover = None;
        self.palette = DEFAULT_PALETTE;
        self.lines.clear();
        self.karaoke = Default::default();
        if !path.as_os_str().is_empty() {
            let linked = self.track().lyric_file;
            let _ = self.art_tx.send((path, linked));
            ctx.request_repaint();
        }
    }

    fn thumb(&mut self, ui: &mut Ui, r: Rect, index: usize) {
        let path = &self.lib.tracks[index].path;
        let mut image = None;
        if let Some(tex) = self.thumbs.get(path) {
            image = tex.as_ref();
        } else if self.pending.len() < 24 && self.pending.insert(path.clone()) {
            let _ = self.thumb_tx.send(path.clone());
        }
        if let Some(t) = image {
            image_rect(ui, r, t, 6., 0.5)
        } else {
            let hue = (index % 5) as u8;
            ui.painter()
                .rect_filled(r, 6., Color32::from_rgb(44 + hue * 6, 55, 78 + hue * 4));
            draw(
                ui,
                r.center().x,
                r.center().y,
                r.width() * 0.51,
                S::Music1,
                pale(168),
            );
        }
    }
    fn pick(&mut self, folder: bool) {
        let picker = rfd::FileDialog::new();
        let paths = if folder {
            picker.pick_folder().map(|p| vec![p])
        } else {
            let mut exts = library::EXTENSIONS.to_vec();
            exts.extend(["m3u", "m3u8"]);
            picker.add_filter("音乐或播放列表", &exts).pick_files()
        };
        if let Some(p) = paths {
            self.scan(p);
        }
    }
    fn scan(&mut self, paths: Vec<PathBuf>) {
        self.busy += 1;
        worker(self.ctx.clone(), self.tx.clone(), paths, |files| {
            let title = (files.len() == 1
                && files[0].extension().is_some_and(|e| {
                    matches!(
                        e.to_string_lossy().to_ascii_lowercase().as_str(),
                        "m3u" | "m3u8"
                    )
                }))
            .then(|| {
                files[0]
                    .file_stem()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .to_string()
            });
            Msg::Scan(library::scan(playlist::expand(files)), title)
        });
    }
    fn import(&mut self) {
        if let Some(p) = rfd::FileDialog::new()
            .add_filter("QQ 音乐歌单", &["csv", "tsv", "json", "txt"])
            .pick_file()
        {
            self.busy += 1;
            worker(
                self.ctx.clone(),
                self.tx.clone(),
                (p, self.lib.tracks.clone()),
                |(p, tracks)| Msg::Import(qq::match_export(&p, &tracks)),
            );
        }
    }
    fn events(&mut self, ctx: &Context) {
        while let Ok(m) = self.rx.try_recv() {
            match m {
                Msg::Scan(tracks, name) => {
                    self.busy = self.busy.saturating_sub(1);
                    let before = self.lib.tracks.len();
                    let list = name.map(|name| Playlist {
                        name,
                        paths: tracks.iter().map(|t| t.path.clone()).collect(),
                    });
                    self.catalog_cache.invalidate();
                    let count = self.lib.merge(tracks);
                    if count > 0 {
                        self.back.clear();
                        self.queue.extend(before..self.lib.tracks.len());
                        if self.current.is_none() && self.remote.is_none() {
                            self.current = Some(before);
                            self.load_art(ctx);
                        }
                        self.dirty = true;
                    }
                    self.page = Page::Home;
                    self.query.clear();
                    if let Some(p) = list.filter(|p| !p.paths.is_empty()) {
                        self.page = Page::List(self.lib.playlists.len());
                        self.lib.playlists.push(p);
                        self.dirty = true;
                    }
                    self.say(if count > 0 {
                        format!("已加入 {count} 首歌曲")
                    } else {
                        "没有找到新的可用曲目".to_string()
                    });
                }
                Msg::Import(res) => {
                    self.busy = self.busy.saturating_sub(1);
                    match res {
                        Ok((list, n)) if !list.paths.is_empty() => {
                            self.say(format!(
                                "匹配了 {} 首本地曲目，{n} 首未匹配",
                                list.paths.len()
                            ));
                            self.page = Page::List(self.lib.playlists.len());
                            self.lib.playlists.push(list);
                            self.catalog_cache.invalidate();
                            self.query.clear();
                            self.dirty = true;
                        }
                        Ok((_, n)) => {
                            self.say(format!("{n} 首歌曲均未匹配，请先将对应音频加入曲库"))
                        }
                        Err(e) => self.say(e),
                    }
                }
                Msg::Art(p, linked, img, lines) => {
                    if p == self.track().path {
                        if self.track().lyric_file == linked {
                            self.lines = lines;
                        }
                        self.karaoke = Default::default();
                        if let Some(img) = img {
                            self.palette = colors::extract(&img);
                            self.cover = Some(texture(ctx, &img));
                        }
                    }
                }
                Msg::Thumb(p, img) => {
                    self.pending.remove(&p);
                    self.thumbs.insert(p, img.map(|i| texture(ctx, &i)));
                }
            }
        }
    }
    fn tick(&mut self, ctx: &Context) {
        self.events(ctx);
        let now = Instant::now();
        if self
            .timer
            .take_if_due(now, self.loaded && self.engine.ended())
        {
            if self.engine.ended() {
                self.engine.stop();
                self.loaded = false;
                self.resume_at = 0.;
            } else if self.engine.is_playing() {
                self.engine.pause();
            }
            self.say("定时播放已结束");
        }
        if let Some(left) = self.timer.remaining(now) {
            ctx.request_repaint_after(left.min(Duration::from_secs(1)));
        }
        let dt = self.last.elapsed().as_secs_f32();
        self.last = Instant::now();
        if self.loaded {
            if let Some(e) = self.engine.error() {
                self.say(e);
                self.engine.stop();
                self.loaded = false;
            } else {
                let pos = self.engine.position();
                let delta = self.ledger.delta(pos, dt);
                if self.remember
                    && delta > 0.
                    && self.remote.is_none()
                    && let Some(i) = self.current
                {
                    if self.history_index.is_none() {
                        self.catalog_cache.invalidate();
                    }
                    let id = *self.history_index.get_or_insert_with(|| {
                        self.lib.history.push(History {
                            path: self.lib.tracks[i].path.clone(),
                            started: Local::now().timestamp() as u64,
                            seconds: 0.,
                        });
                        self.lib.history.len() - 1
                    });
                    self.lib.history[id].seconds += delta;
                    self.dirty = true;
                }
                if self.engine.ended() {
                    self.step(false, true);
                }
            }
        }
        if self.engine.is_playing() {
            if !self.reduced {
                self.time += dt.min(0.12);
            }
            ctx.request_repaint_after(Duration::from_millis(if self.deep && !self.reduced {
                15
            } else {
                62
            }));
        }
        if self.dirty {
            if self.last_save.elapsed().as_secs() > 8 {
                self.save_now()
            } else {
                ctx.request_repaint_after(Duration::from_secs(1));
            }
        }
        let dropped = ctx.input(|i| {
            i.raw
                .dropped_files
                .iter()
                .filter_map(|f| f.path.clone())
                .collect::<Vec<_>>()
        });
        if !dropped.is_empty() {
            self.scan(dropped);
        }
    }
    fn snapshot(&mut self, ctx: &Context) {
        let Some(c) = &mut self.capture else { return };
        ctx.request_repaint();
        if !c.requested
            && c.started.elapsed().as_secs_f32() > if self.page == Page::Qq { 6.0 } else { 1.55 }
        {
            ctx.send_viewport_cmd(ViewportCommand::Screenshot(Default::default()));
            c.requested = true;
        }
        if let Some(image) = ctx.input(|i| {
            i.events.iter().find_map(|e| {
                if let Event::Screenshot { image, .. } = e {
                    Some(image.clone())
                } else {
                    None
                }
            })
        }) {
            let bytes: Vec<u8> = image.pixels.iter().flat_map(|p| p.to_array()).collect();
            let _ = image::save_buffer(
                &c.out,
                &bytes,
                image.width() as u32,
                image.height() as u32,
                image::ColorType::Rgba8,
            );
            let _ = fs::write(
                c.out.with_extension("txt"),
                format!(
                    "{}x{}, position {:.2}, duration {:.2}, active {}, energy {:.4}, error {:?}",
                    image.width(),
                    image.height(),
                    self.engine.position(),
                    self.engine.duration(),
                    self.engine.is_playing(),
                    self.engine.analysis().energy,
                    self.engine.error()
                ),
            );
            ctx.send_viewport_cmd(ViewportCommand::Close);
        }
        if c.started.elapsed().as_secs() > 19 {
            ctx.send_viewport_cmd(ViewportCommand::Close);
        }
    }
}
impl eframe::App for App {
    fn update(&mut self, ctx: &Context, _: &mut eframe::Frame) {
        self.tick(ctx);
        self.shortcuts(ctx);
        CentralPanel::default()
            .frame(Frame::NONE.fill(BASE))
            .show(ctx, |ui| {
                let r = ui.max_rect();
                if self.deep {
                    self.immersive(ui, r)
                } else {
                    self.desktop(ui, r)
                }
                self.edges(ui, r);
                self.overlays(ui, r);
            });
        self.snapshot(ctx);
    }
    fn on_exit(&mut self, gl: Option<&eframe::glow::Context>) {
        self.save_now();
        self.engine.stop();
        if let Some(gl) = gl {
            self.fx.destroy(gl);
        }
    }
}
