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
#[path = "lyric_editor.rs"]
mod lyric_editor;
#[path = "lyric_finder.rs"]
mod lyric_finder;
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
    Scan(Vec<Track>, Option<String>, usize, Vec<(PathBuf, PathBuf)>),
    Lyrics(Result<crate::lyric_store::Batch, String>),
    Import(Result<(Playlist, Vec<library::QqSong>, usize), String>),
    Art(
        PathBuf,
        Option<PathBuf>,
        Option<image::RgbaImage>,
        [[f32; 3]; 4],
        Vec<Line>,
    ),
    Thumb(PathBuf, Option<image::RgbaImage>),
}
struct Capture {
    out: PathBuf,
    started: Option<Instant>,
    focused: usize,
    minimized: usize,
    paced: usize,
    requested: bool,
    probe: crate::framecheck::Probe,
    observe: Duration,
    ticks: Vec<Instant>,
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
    remote: Option<(Track, crate::provider::StreamCache)>,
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
    steady: bool,
    steady_override: bool,
    deep: bool,
    full: bool,
    timer: crate::timer::Sleep,
    queue_open: bool,
    lyric_open: bool,
    finder: Option<lyric_finder::Finder>,
    lyric_editor: Option<lyric_editor::Editor>,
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
            started: None,
            focused: 0,
            minimized: 0,
            paced: 0,
            requested: false,
            ticks: Vec::new(),
            observe: Duration::from_secs(
                arg("--observe")
                    .and_then(|x| x.parse::<u64>().ok())
                    .unwrap_or(0)
                    .min(25),
            ),
            probe: crate::framecheck::Probe::new(
                arg("--frames").and_then(|n| n.parse().ok()).unwrap_or(1),
            ),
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
        let slot = order::locate(
            &restored.queue,
            restored.current,
            s["occurrence"]
                .as_u64()
                .and_then(|i| usize::try_from(i).ok())
                .unwrap_or(0),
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
                let palette = art.as_ref().map(colors::extract).unwrap_or(DEFAULT_PALETTE);
                if response
                    .send(Msg::Art(p, linked, art, palette, lines))
                    .is_err()
                {
                    break;
                }
                repaint.request_repaint();
            }
        });
        let now = Instant::now();
        let fx = visuals::Visuals::from_state(cc);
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
            steady: s["steady"].as_bool().unwrap_or(false),
            steady_override: args.iter().any(|a| a == "--steady"),
            reduced: s["reduced"].as_bool().unwrap_or(false),
            deep: false,
            full: false,
            timer: Default::default(),
            queue_open: false,
            lyric_open: true,
            finder: None,
            lyric_editor: None,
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
            a.current = Some(i);
            a.back.slot = order::locate(&a.queue, a.current, 0);
        }
        if a.capture.is_none() {
            a.back.slot = slot;
        }
        if let Some(capture) = &a.capture
            && let Some(dir) = arg("--lyric-folder")
            && let Ok(b) = crate::lyric_store::scan(Path::new(dir), &a.lib.tracks)
        {
            let out = &capture.out;
            let _ = fs::write(
                out.with_extension("counts"),
                format!(
                    "scanned={} matches={} invalid={} ambiguous={} unmatched={} skipped={} truncated={}",
                    b.scanned,
                    b.matches.len(),
                    b.invalid,
                    b.ambiguous,
                    b.unmatched,
                    b.skipped,
                    b.truncated
                ),
            );
        }
        a.load_art(ctx);
        if a.capture.is_some() {
            if args.iter().any(|s| s == "--playing")
                && a.current.is_some()
                && arg("--mode").is_none()
            {
                a.toggle();
            }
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
                Some("assistant") => {
                    a.qq.select_section(2);
                    Page::Qq
                }
                Some("qqreport") => {
                    a.qq.select_section(3);
                    Page::Qq
                }
                Some("qqlists") => {
                    a.qq.select_list(0);
                    Page::Qq
                }
                Some("lyricfind") => {
                    if let Some(i) = a.current {
                        a.find_lyrics(i)
                    }
                    Page::Home
                }
                Some("lyricedit") => {
                    if let Some(i) = a.current {
                        a.edit_lyrics(i)
                    }
                    Page::Home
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
        let preferences = serde_json::json!({
            "queue":queue, "occurrence":self.occurrence(),
            "seconds": if self.remote.is_some() {0.} else {self.position()},
            "current":self.current.and_then(|i|self.lib.tracks.get(i)).map(|t|&t.path),
            "remember":self.remember, "mode":self.mode, "volume":self.volume,
            "cycle":self.cycle_mode, "reduced":self.reduced, "steady":self.steady
        });
        if let Some(existing) = self.lib.settings.as_object_mut() {
            if let serde_json::Value::Object(map) = preferences {
                existing.extend(map)
            }
        } else {
            self.lib.settings = preferences
        }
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
            self.bind_lyrics(i, path)
        }
    }
    fn bind_lyrics(&mut self, i: usize, path: PathBuf) {
        if i >= self.lib.tracks.len() {
            return;
        }
        if library::is_stream_asset(&path) {
            self.say("无法关联临时播放歌词，请选择本地歌词文件");
            return;
        }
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
            if self.deep {
                self.queue_open = false;
                self.mode = 0;
            }
        }
        self.say("已关联歌词文件");
    }
    fn scan_lyrics(&mut self) {
        if self.lib.tracks.is_empty() {
            self.say("请先添加本地歌曲");
            return;
        }
        if let Some(dir) = rfd::FileDialog::new()
            .set_title("选择歌词文件夹")
            .pick_folder()
        {
            self.busy += 1;
            worker(
                self.ctx.clone(),
                self.tx.clone(),
                (dir, self.lib.tracks.clone()),
                |(dir, tracks)| Msg::Lyrics(crate::lyric_store::scan(&dir, &tracks)),
            );
        }
    }
    fn load_art(&mut self, ctx: &Context) {
        let path = self.track().path;
        // Replace art and palette together on the worker reply, without a
        // transient flash of the fallback palette between two real covers.
        if path.as_os_str().is_empty() {
            self.cover = None;
            self.palette = DEFAULT_PALETTE;
        }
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
        self.scan_with_lyrics(paths, vec![]);
    }
    fn scan_with_lyrics(&mut self, paths: Vec<PathBuf>, lyrics: Vec<PathBuf>) {
        self.busy += 1;
        worker(self.ctx.clone(), self.tx.clone(), paths, move |files| {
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
            let tracks = library::scan(playlist::expand(files));
            let pairs = crate::lyric_drop::pairs(&tracks, &lyrics)
                .into_iter()
                .filter(|(_, p)| crate::lyric_store::read(p).is_ok())
                .collect();
            Msg::Scan(tracks, title, lyrics.len(), pairs)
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
                |(p, tracks)| Msg::Import(qq::import_export(&p, &tracks)),
            );
        }
    }
    // A background scan may finish after the user has bound a file manually.
    // Resolve against the live library and do not replace the newer selection.
    fn attach_pairs(&mut self, pairs: Vec<(PathBuf, PathBuf)>) -> usize {
        let mut paths: std::collections::HashMap<_, _> = pairs
            .into_iter()
            .map(|(audio, lyric)| (library::path_key(&audio), lyric))
            .collect();
        let mut count = 0;
        let mut current = None;
        for (i, t) in self.lib.tracks.iter_mut().enumerate() {
            if t.lyric_file.is_none()
                && let Some(p) = paths.remove(&library::path_key(&t.path))
            {
                if Some(i) == self.current && self.remote.is_none() {
                    current = Some((i, p));
                } else {
                    t.lyric_file = Some(p);
                    count += 1;
                }
            }
        }
        if let Some((i, p)) = current {
            self.bind_lyrics(i, p);
            count += usize::from(self.lib.tracks[i].lyric_file.is_some());
        }
        self.dirty |= count > 0;
        count
    }
    fn events(&mut self, ctx: &Context) {
        while let Ok(m) = self.rx.try_recv() {
            match m {
                Msg::Scan(tracks, name, requested, pairs) => {
                    self.busy = self.busy.saturating_sub(1);
                    let before = self.lib.tracks.len();
                    self.catalog_cache.invalidate();
                    let (count, list) = self.lib.merge_import(tracks, name);
                    self.qq.library_changed();
                    if count > 0 {
                        let slot = self.queue_slot();
                        self.back.clear();
                        self.back.slot = slot;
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
                    if requested > 0 {
                        let done = self.attach_pairs(pairs);
                        self.say(format!("新加入 {count} 首，已关联 {done} / {requested} 份歌词。已有绑定和不确定的版本已跳过"));
                    } else {
                        self.say(if count > 0 {
                            format!("已加入 {count} 首歌曲")
                        } else {
                            "没有找到新的可用曲目".to_string()
                        });
                    }
                }
                Msg::Lyrics(result) => {
                    self.busy = self.busy.saturating_sub(1);
                    match result {
                        Err(e) => self.say(e),
                        Ok(b) if b.truncated => {
                            self.say("扫描超出上限，未改动歌词。请选择较小的文件夹。")
                        }
                        Ok(b) => {
                            let count = self.attach_pairs(b.matches);
                            self.say(format!(
                                "扫描 {} 份歌词，关联 {count} 首，{} 份格式不支持，{} 首有多个版本",
                                b.scanned, b.invalid, b.ambiguous
                            ));
                        }
                    }
                }
                Msg::Import(res) => {
                    self.busy = self.busy.saturating_sub(1);
                    match res {
                        Ok((list, songs, n)) => {
                            self.say(format!(
                                "已导入 {} 首，匹配 {} 首，其余 {n} 首仍保留在歌单中",
                                songs.len(),
                                songs.len().saturating_sub(n)
                            ));
                            self.page = Page::Qq;
                            self.qq.select_list(self.lib.qq_lists.len());
                            self.lib.qq_lists.push(library::QqList {
                                name: list.name,
                                songs,
                            });
                            self.query.clear();
                            self.dirty = true;
                        }
                        Err(e) => self.say(e),
                    }
                }
                Msg::Art(p, linked, img, palette, lines) => {
                    if p == self.track().path {
                        if self.track().lyric_file == linked {
                            self.lines = lines;
                        }
                        self.karaoke = Default::default();
                        self.palette = palette;
                        self.cover = img.as_ref().map(|cover| texture(ctx, cover));
                    }
                }
                Msg::Thumb(p, img) => {
                    self.pending.remove(&p);
                    self.thumbs.insert(p, img.map(|i| texture(ctx, &i)));
                }
            }
        }
    }
    fn paced(&self, ctx: &Context) -> bool {
        (self.steady || self.steady_override)
            && matches!(
                self.page,
                Page::Home | Page::Fav | Page::Recent | Page::List(_)
            )
            && !self.deep
            && !self.reduced
            && ctx.input(|i| i.viewport().minimized != Some(true) && i.focused)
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
            let minimized = ctx.input(|i| i.viewport().minimized == Some(true));
            if !self.reduced && !minimized {
                self.time += dt.min(0.12);
            }
            // Retain end-of-track and timer checks even out of view.
            ctx.request_repaint_after(Duration::from_millis(if minimized {
                200
            } else if self.deep && !self.reduced {
                16
            } else {
                33
            }));
        }
        // Fifo-paced redraw is opt-in. On panels with adaptive refresh, alternating
        // short and very long intervals can change visible brightness even when
        // the submitted pixels are stable. Do not keep minimized windows busy.
        if self.paced(ctx) {
            ctx.request_repaint();
        }
        if self.dirty {
            if self.last_save.elapsed() >= Duration::from_secs(8) {
                self.save_now()
            } else {
                ctx.request_repaint_after(
                    Duration::from_secs(8).saturating_sub(self.last_save.elapsed()),
                );
            }
        }
        let dropped = ctx.input(|i| {
            i.raw
                .dropped_files
                .iter()
                .filter_map(|f| f.path.clone())
                .collect::<Vec<_>>()
        });
        if !dropped.is_empty() && self.lyric_editor.is_none() && self.finder.is_none() {
            let (lyrics, files): (Vec<_>, Vec<_>) = dropped.into_iter().partition(|p| {
                p.extension().is_some_and(|e| {
                    ["lrc", "qrc", "ttml"]
                        .iter()
                        .any(|ext| e.eq_ignore_ascii_case(ext))
                })
            });
            if !files.is_empty() {
                self.scan_with_lyrics(files, lyrics);
            } else if let ([file], Some(i), None) =
                (lyrics.as_slice(), self.current, self.remote.as_ref())
            {
                self.bind_lyrics(i, file.clone());
            } else {
                self.say("可拖入单个歌词文件关联当前歌曲，或在设置中批量匹配");
            }
        }
    }
    fn snapshot(&mut self, ctx: &Context) {
        if self.capture.is_none() {
            return;
        }
        let paced = self.paced(ctx);
        let Some(c) = &mut self.capture else { return };
        let now = Instant::now();
        let elapsed = now.duration_since(*c.started.get_or_insert(now));
        // Do not include startup time in natural frame timings. The warm-up timer
        // is needed even for a truly idle window, which might not repaint at all.
        if !c.observe.is_zero() {
            let warmup = Duration::from_secs(1);
            if elapsed < warmup {
                ctx.request_repaint_after(warmup - elapsed);
                return;
            }
            if elapsed < warmup + c.observe {
                if c.ticks.len() < 24000 {
                    let (focused, minimized) =
                        ctx.input(|i| (i.focused, i.viewport().minimized == Some(true)));
                    c.focused += usize::from(focused);
                    c.minimized += usize::from(minimized);
                    c.paced += usize::from(paced);
                    c.ticks.push(now);
                }
                ctx.request_repaint_after(warmup + c.observe - elapsed);
                return;
            }
        }
        ctx.request_repaint();
        if !c.requested && elapsed.as_secs_f32() > if self.page == Page::Qq { 6.0 } else { 1.55 } {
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
            if !c.probe.sample(&image) && elapsed.as_secs() < 45 {
                ctx.send_viewport_cmd(ViewportCommand::Screenshot(Default::default()));
                return;
            }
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
                    "{}x{}, position {:.2}, duration {:.2}, active {}, energy {:.4}, error {:?}\nrenderer={} {}\nupdates {:?} window={}s focused={} minimized={} paced={}",
                    image.width(),
                    image.height(),
                    self.engine.position(),
                    self.engine.duration(),
                    self.engine.is_playing(),
                    self.engine.analysis().energy,
                    self.engine.error(),
                    self.fx.backend(),
                    c.probe.stats(),
                    crate::redraw_stats::summarize(
                        !c.observe.is_zero(),
                        Duration::from_micros(700),
                        c.ticks.iter().copied()
                    ),
                    c.observe.as_secs(),
                    c.focused,
                    c.minimized,
                    c.paced
                ),
            );
            ctx.send_viewport_cmd(ViewportCommand::Close);
        }
        if elapsed.as_secs() > 46 {
            ctx.send_viewport_cmd(ViewportCommand::Close);
        }
    }
}
impl eframe::App for App {
    fn clear_color(&self, _: &egui::Visuals) -> [f32; 4] {
        BASE.to_normalized_gamma_f32()
    }
    fn update(&mut self, ctx: &Context, _: &mut eframe::Frame) {
        if self.page != Page::Server || self.deep {
            self.sources.deactivate();
        }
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
        self.lyric_dialog(ctx);
        self.lyrics_window(ctx);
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
