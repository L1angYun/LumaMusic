use crate::{
    audio, clock, colors,
    design::*,
    karaoke,
    library::{self, History, Library, Line, Playlist, Track},
    order, pacing, playlist, qq, qqview, sources, visuals,
};
use chrono::Local;
use egui::*;
use std::{
    collections::HashSet,
    fs,
    path::{Path, PathBuf},
    sync::mpsc::{self, Receiver, Sender},
    time::{Duration, Instant},
};
#[path = "appearance.rs"]
mod appearance;
#[path = "background.rs"]
mod background;
#[path = "catalog.rs"]
mod catalog;
#[path = "immersive.rs"]
mod immersive;
#[path = "lyric_editor.rs"]
mod lyric_editor;
#[path = "lyric_finder.rs"]
mod lyric_finder;
#[path = "output_settings.rs"]
mod output_settings;
#[path = "playlist_update.rs"]
mod playlist_update;
#[path = "qq_account.rs"]
mod qq_account;
#[path = "qq_download.rs"]
mod qq_download;
#[path = "qq_transport.rs"]
mod qq_transport;
#[path = "scene_picker.rs"]
mod scene_picker;
#[path = "session.rs"]
mod session;
#[path = "version_picker.rs"]
mod version_picker;
use session::{QueueId, ServerQueue};
#[path = "player.rs"]
mod player;
#[path = "relink.rs"]
mod relink;
#[path = "shell.rs"]
mod shell;
#[path = "window_drag.rs"]
mod window_drag;

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
enum Page {
    Home,
    Fav,
    Recent,
    List(usize),
    Qq,
    Server,
    Settings,
}
enum Msg {
    Scan(Vec<Track>, Option<String>, usize, Vec<(PathBuf, PathBuf)>),
    Lyrics(Result<crate::lyric_store::Batch, String>),
    Relocate(Result<crate::relocate::Plan, String>),
    Import(Result<library::QqList, String>),
    Export(Result<usize, String>),
    Art(
        PathBuf,
        Option<PathBuf>,
        Option<image::RgbaImage>,
        [[f32; 3]; 4],
        Vec<Line>,
    ),
    Thumb(PathBuf, Option<image::RgbaImage>),
}
#[path = "capture.rs"]
mod capture;
use capture::Capture;
pub struct App {
    ctx: Context,
    lib: Library,
    catalog_cache: catalog::Cache,
    page: Page,
    query: String,
    sort: u8,
    current: Option<usize>,
    queue: Vec<QueueId>,
    back: order::Shuffle<QueueId>,
    cycle_mode: u8,
    engine: audio::Engine,
    output: output_settings::OutputSettings,
    media: crate::system_media::SystemMedia,
    overlay: crate::lyric_overlay::Overlay,
    versions: version_picker::Versions,
    loaded: bool,
    resume_at: f32,
    volume: f32,
    previous: f32,
    remote: Option<(Track, sources::Playback)>,
    server_queue: ServerQueue,
    history_index: Option<usize>,
    ledger: clock::Ledger,
    remember: bool,
    time: f32,
    last: Instant,
    last_save: Instant,
    dirty: bool,
    notice: Option<(Instant, String)>,
    cover: Option<TextureHandle>,
    art_pending: bool,
    had_lyrics_before_switch: bool,
    palette: [[f32; 3]; 4],
    background: Option<background::Background>,
    dock_glass: Option<TextureHandle>,
    /// Time until which the dock reuses its current glass capture.
    dock_glass_hold: f64,
    /// Whether the previous frame was on the immersive page.
    was_deep: bool,
    lines: Vec<Line>,
    karaoke: karaoke::Karaoke,
    fx: visuals::Visuals,
    mode: usize,
    glass: bool,
    preview_picker: bool,
    intensity: f32,
    scene_fps: u16,
    response: crate::reactive::Response,
    transition: crate::scenes::Transition,
    reveal: immersive::Reveal,
    rain: crate::water::Rain,
    pure: bool,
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
    updates: playlist_update::Updates,
    online_update: crate::update::Updates,
    relocation: Option<relink::Review>,
    tx: Sender<Msg>,
    rx: Receiver<Msg>,
    thumb_tx: Sender<PathBuf>,
    art_tx: Sender<(PathBuf, Option<PathBuf>)>,
    thumbs: crate::artwork::Cache<Option<TextureHandle>>,
    pending: HashSet<PathBuf>,
    busy: usize,
    qq: qqview::QqView,
    deck: qq_transport::Deck,
    qq_report: crate::qq_report::Tracker,
    download: qq_download::Downloads,
    account: qq_account::Account,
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
        setup_native(ctx);
        crate::glass_gpu::init(cc);
        let args: Vec<String> = std::env::args().collect();
        let arg = |k: &str| args.windows(2).find(|p| p[0] == k).map(|p| p[1].as_str());
        let sample_window = args.iter().any(|a| a == "--sample-window");
        let sample_scroll = sample_window && args.iter().any(|a| a == "--sample-scroll");
        let capture = arg("--snapshot").map(|s| {
            let restore = sample_window && args.iter().any(|a| a == "--sample-restore");
            let scenes = sample_window
                && !sample_scroll
                && !restore
                && args.iter().any(|a| a == "--sample-scenes");
            let player = sample_window && args.iter().any(|a| a == "--sample-player");
            let default_frames = if scenes {
                1200
            } else if sample_scroll || restore {
                120
            } else if player {
                600
            } else {
                1
            };
            Capture::new(
                s.into(),
                arg("--observe").and_then(|n| n.parse().ok()).unwrap_or(0),
                arg("--frames")
                    .and_then(|n| n.parse().ok())
                    .unwrap_or(default_frames),
                sample_window,
            )
            .sample_updates(args.iter().any(|a| a == "--sample-updates"))
            .scenarios(sample_scroll, restore, scenes, cc)
            .sample_player(player, !args.iter().any(|a| a == "--from-dock"))
        });
        // The explicit catalog scroll diagnostic exercises real local rows.
        let lib = if capture.is_some() && !sample_scroll && !args.iter().any(|s| s == "--local") {
            let mut lib = Library::default();
            if let Some(path) = arg("--audio") {
                lib.tracks = library::scan(vec![path.into()]);
            }
            lib
        } else {
            Library::load()
        };
        let mut player =
            Self::with_state(ctx, visuals::Visuals::from_state(cc), lib, &args, capture);
        // Exercise the real frame and hit testing in window diagnostics too.
        // The diagnostic process still never restores an account or output.
        #[cfg(windows)]
        window_drag::attach(cc);
        if player.capture.is_none() {
            player.engine.refresh_outputs();
            #[cfg(windows)]
            player.account.restore_saved(ctx);
        }
        player
    }
    fn with_state(
        ctx: &Context,
        fx: visuals::Visuals,
        lib: Library,
        args: &[String],
        capture: Option<Capture>,
    ) -> Self {
        let arg = |k: &str| args.windows(2).find(|p| p[0] == k).map(|p| p[1].as_str());
        let no_steady = capture.is_some() && args.iter().any(|a| a == "--no-steady");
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
        let quality = crate::qq_native::Quality::from_key(lib.settings["qq_quality"].as_str());
        let mut background_error = None;
        let background =
            s["background"].as_str().and_then(|path| {
                match background::Background::load(ctx, Path::new(path)) {
                    Ok(background) => Some(background),
                    Err(err) => {
                        background_error = Some(err);
                        None
                    }
                }
            });
        let mut a = Self {
            ctx: ctx.clone(),
            catalog_cache: Default::default(),
            page: Page::Home,
            query: String::new(),
            sort: 0,
            current: restored.current,
            queue: restored.queue.into_iter().map(QueueId::Local).collect(),
            resume_at: restored.seconds,
            back: Default::default(),
            cycle_mode: s["cycle"].as_u64().unwrap_or(0).min(3) as u8,
            engine,
            output: Default::default(),
            media: Default::default(),
            overlay: Default::default(),
            versions: Default::default(),
            loaded: false,
            volume,
            previous: volume.max(0.4),
            remote: None,
            server_queue: Default::default(),
            history_index: None,
            ledger: Default::default(),
            remember: s["remember"].as_bool().unwrap_or(true),
            time: 0.,
            last: now,
            last_save: now,
            dirty: false,
            notice: background_error
                .or_else(|| lib.load_warning.clone())
                .map(|s| (Instant::now(), s)),
            cover: None,
            art_pending: false,
            had_lyrics_before_switch: false,
            palette,
            background,
            dock_glass: None,
            dock_glass_hold: 0.,
            was_deep: false,
            lines: vec![],
            karaoke: Default::default(),
            fx,
            mode: crate::scenes::selected(s["mode"].as_u64().unwrap_or_default()),
            glass: s["glass"].as_bool().unwrap_or(true),
            preview_picker: false,
            intensity: crate::scenes::strength(s["intensity"].as_f64().unwrap_or(1.) as f32),
            scene_fps: pacing::scene_rate(s["scene_fps"].as_u64()),
            response: Default::default(),
            transition: Default::default(),
            reveal: Default::default(),
            rain: Default::default(),
            pure: false,
            steady: !no_steady && s["steady_desktop"].as_bool().unwrap_or(cfg!(windows)),
            steady_override: !no_steady && args.iter().any(|a| a == "--steady"),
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
            updates: Default::default(),
            online_update: crate::update::Updates::new(
                s["check_updates"].as_bool().unwrap_or(true),
                capture.is_none() && !cfg!(test),
            ),
            relocation: None,
            tx,
            rx,
            thumb_tx,
            art_tx,
            thumbs: crate::artwork::Cache::new(200),
            pending: HashSet::new(),
            busy: 0,
            qq: qqview::QqView::landing(),
            deck: qq_transport::Deck::new(quality),
            qq_report: Default::default(),
            download: Default::default(),
            account: Default::default(),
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
            a.back.slot = order::locate(&a.queue, a.active_id(), 0);
        }
        if a.capture.is_none() {
            a.back.slot = slot;
        }
        if a.capture.as_ref().is_none_or(Capture::window_trial) {
            a.fx.prepare(ctx, a.mode, false, false);
        }
        if let Some(capture) = &a.capture
            && let Some(dir) = arg("--lyric-folder")
            && let Ok(b) = crate::lyric_store::scan(Path::new(dir), &a.lib.tracks)
        {
            let out = &capture.out;
            let _ = fs::write(
                out.with_extension("counts"),
                format!(
                    "scanned={} matches={} invalid={} binary={} ambiguous={} unmatched={} skipped={} truncated={}",
                    b.scanned,
                    b.matches.len(),
                    b.invalid,
                    b.unsupported_binary,
                    b.ambiguous,
                    b.unmatched,
                    b.skipped,
                    b.truncated
                ),
            );
        }
        a.load_art(ctx);
        if a.capture.is_some() {
            if a.capture
                .as_ref()
                .and_then(Capture::scene_request)
                .is_some()
            {
                a.deep = true;
            }
            a.preview_picker = args.iter().any(|s| s == "--picker");
            a.glass &= !args.iter().any(|s| s == "--no-glass");
            a.reduced |= args.iter().any(|s| s == "--reduced");
            if let Some(raw) = arg("--scene-fps") {
                a.scene_fps = pacing::scene_rate(raw.parse().ok());
            }
            if let Some(level) = arg("--intensity").and_then(|v| v.parse().ok()) {
                a.intensity = crate::scenes::strength(level);
            }
            if args.iter().any(|s| s == "--playing")
                && a.current.is_some()
                && arg("--mode").is_none()
            {
                a.toggle();
            }
            if let Some(n) = arg("--mode") {
                a.deep = true;
                a.mode = crate::scenes::selected(n.parse().unwrap_or_default());
                a.pure = a.mode != 0 && !a.preview_picker && args.iter().any(|s| s == "--pure");
                if a.current.is_some() {
                    a.toggle();
                    a.seek(10.);
                }
            }
            a.page = match arg("--page") {
                Some("qq") => {
                    a.qq.select_section(0);
                    if let Some(q) = arg("--query") {
                        a.qq.submit(ctx, q.into())
                    }
                    Page::Qq
                }
                Some("discover") => Page::Qq,
                Some("qqradio") => {
                    a.qq.sample_radio();
                    Page::Qq
                }
                Some("qqcharts") => {
                    a.qq.select_section(3);
                    Page::Qq
                }
                Some("qqaccount") => {
                    a.account.open();
                    Page::Qq
                }
                Some("qqquality") => {
                    a.deck.options = true;
                    Page::Qq
                }
                Some("qqplaylist") => {
                    if let Some(id) = arg("--playlist")
                        .and_then(|value| value.parse::<i64>().ok())
                        .filter(|i| *i > 0)
                    {
                        a.qq.open_list(id);
                    }
                    Page::Qq
                }
                Some(page @ ("qqlists" | "qqversion")) => {
                    a.qq.select_list(0);
                    if page == "qqversion" {
                        a.choose_version(0, 0);
                    }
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
                Some("settings") => Page::Settings,
                Some("server") => Page::Server,
                _ => Page::Home,
            };
        } else if args.iter().any(|a| a == "--qq-login") {
            // Open the account chooser only. Scanning still needs an explicit selection.
            a.page = Page::Qq;
            a.account.open();
        }
        a
    }
    fn open_player(&mut self, banner: bool) {
        self.reveal.from_banner = banner;
        self.deep = true;
        self.ctx.request_repaint();
    }
    fn say(&mut self, s: impl Into<String>) {
        self.notice = Some((Instant::now(), s.into()));
    }
    fn selected_track(&self) -> Option<&Track> {
        self.deck
            .track
            .as_ref()
            .or_else(|| self.remote.as_ref().map(|r| &r.0))
            .or_else(|| self.current.and_then(|i| self.lib.tracks.get(i)))
    }
    fn track(&self) -> Track {
        self.selected_track().cloned().unwrap_or_default()
    }
    fn preferences(&self) -> serde_json::Value {
        let queue: Vec<_> = self
            .queue
            .iter()
            .filter_map(|i| self.lib.tracks.get(i.local()?).map(|t| &t.path))
            .collect();
        let (current, seconds, occurrence) = self.deck.bookmark.unwrap_or_else(|| {
            (
                self.current,
                if self.remote.is_some() {
                    0.
                } else {
                    self.position()
                },
                if self.current.is_some() {
                    self.occurrence()
                } else {
                    0
                },
            )
        });
        serde_json::json!({
            "queue":queue, "occurrence":occurrence,
            "seconds":seconds,"qq_quality":self.deck.quality.key(),
            "current":current.and_then(|i|self.lib.tracks.get(i)).map(|t|&t.path),
            "remember":self.remember, "mode":self.mode, "volume":self.volume,
            "glass":self.glass, "intensity":self.intensity, "scene_fps":self.scene_fps,
            "cycle":self.cycle_mode, "reduced":self.reduced, "steady_desktop":self.steady,
            "check_updates":self.online_update.auto_check(),
            "background":self.background.as_ref().map(|b| b.path().to_path_buf())
        })
    }
    fn save_now(&mut self) {
        if self.capture.is_some() {
            return;
        }
        let preferences = self.preferences();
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
                .rect_filled(r, radius, crate::design::ARTWORK_FALLBACK);
            draw(
                ui,
                r.center().x,
                r.center().y,
                r.width() * 0.44,
                S::Music,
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
            self.karaoke.prepare_for_new_lines();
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
        // transient flash of the fallback palette or an empty lyrics void.
        if path.as_os_str().is_empty() {
            self.art_pending = false;
            self.had_lyrics_before_switch = false;
            self.cover = None;
            self.palette = DEFAULT_PALETTE;
            self.lines.clear();
            self.karaoke = Default::default();
            return;
        }
        self.had_lyrics_before_switch = self.has_lyric_panel();
        self.art_pending = true;
        self.karaoke.begin_track_change();
        self.lines.clear();
        let linked = self.track().lyric_file;
        let _ = self.art_tx.send((path, linked));
        ctx.request_repaint();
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
                S::Music,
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
            worker(self.ctx.clone(), self.tx.clone(), p, |p| {
                Msg::Import(qq::read_playlist(&p).map(qq::ParsedPlaylist::into_list))
            });
        }
    }
    fn export_qq(&mut self, index: usize) {
        let Some(list) = self.lib.qq_lists.get(index) else {
            return;
        };
        let data = library::data_dir();
        let Some(out) = rfd::FileDialog::new()
            .set_directory(&data)
            .set_file_name("Luma-歌单.json")
            .add_filter("Luma 歌单", &["json"])
            .save_file()
        else {
            return;
        };
        self.busy += 1;
        worker(
            self.ctx.clone(),
            self.tx.clone(),
            (list.clone(), out, data),
            |(list, out, data)| {
                let result = qq::export_playlist(&list)
                    .and_then(|bytes| crate::json_export::save_new(&out, &data, &bytes, "歌单"))
                    .map(|()| list.songs.len());
                Msg::Export(result)
            },
        );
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
                        self.queue
                            .extend((before..self.lib.tracks.len()).map(QueueId::Local));
                        if self.current.is_none() && self.remote.is_none() && !self.deck.active() {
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
                        Ok(b)
                            if b.scanned > 0
                                && b.scanned == b.invalid
                                && b.unsupported_binary > 0 =>
                        {
                            self.say(format!("未找到可读歌词。{} 份中有 {} 份疑似二进制，请选择明文 LRC、QRC 或 TTML。", b.scanned, b.unsupported_binary));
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
                Msg::Relocate(result) => {
                    self.busy = self.busy.saturating_sub(1);
                    match result {
                        Ok(plan) => self.relocation = Some(relink::Review::new(plan)),
                        Err(reason) => self.say(reason),
                    }
                }
                Msg::Import(res) => {
                    self.busy = self.busy.saturating_sub(1);
                    match res {
                        Ok(list) => self.stage_playlist(list),
                        Err(e) => self.say(e),
                    }
                }
                Msg::Export(res) => {
                    self.busy = self.busy.saturating_sub(1);
                    match res {
                        Ok(n) => self.say(format!(
                            "已导出 {n} 首歌曲的信息。其他设备可使用「导入歌单」读取"
                        )),
                        Err(e) => self.say(e),
                    }
                }
                Msg::Art(p, linked, img, palette, lines) => {
                    if !self.deck.active() && self.remote.is_none() && p == self.track().path {
                        self.art_pending = false;
                        self.had_lyrics_before_switch = false;
                        if self.track().lyric_file == linked {
                            self.lines = lines;
                        }
                        self.karaoke.prepare_for_new_lines();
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
    fn cadence(&self, ctx: &Context) -> pacing::Cadence {
        if window_drag::moving() {
            return pacing::Cadence::After(Duration::from_millis(16));
        }
        ctx.input(|i| {
            pacing::State {
                focused: i.focused,
                minimized: i.viewport().minimized == Some(true),
                playing: self.engine.is_playing()
                    || self.sources.song_pending()
                    || (self.loaded && (self.engine.ended() || self.engine.error().is_some())),
                immersive: self.deep,
                scene_fps: self.scene_fps,
                reduced: self.reduced,
                steady: self.steady || self.steady_override,
            }
            .cadence()
        })
    }

    fn visual_audio(&mut self, ui: &Ui) -> Option<audio::Analysis> {
        if self.reduced || self.intensity == 0. || !self.engine.is_playing() {
            self.response.clear();
            return None;
        }
        Some(self.response.for_frame(
            ui.ctx().cumulative_frame_nr(),
            self.intensity,
            ui.input(|i| i.unstable_dt),
            || self.engine.analysis(),
        ))
    }

    fn media_input(&mut self) {
        use crate::system_media::Command;
        // Drain bounded bursts so holding a button cannot starve decoder progress.
        for n in 0..16 {
            let Some(command) = self.media.try_recv() else {
                break;
            };
            if n == 15 {
                self.ctx.request_repaint();
            }
            if !self.loaded && self.server_queue.pending.is_none() {
                continue;
            }
            match command {
                Command::Play if !self.engine.is_playing() && !self.sources.song_pending() => {
                    self.toggle()
                }
                Command::Pause if self.engine.is_playing() || self.sources.song_pending() => {
                    self.toggle()
                }
                Command::Next => self.step(false, false),
                Command::Previous => self.step(true, false),
                Command::Seek(t) if self.loaded && !self.sources.song_pending() => self.seek(t),
                _ => {}
            }
        }
    }
    fn sync_media(&mut self, ctx: &Context, frame: &eframe::Frame) {
        if self.capture.is_some() {
            return;
        }
        let track = self
            .deck
            .track
            .as_ref()
            .or_else(|| self.remote.as_ref().map(|r| &r.0))
            .or_else(|| self.current.and_then(|i| self.lib.tracks.get(i)));
        let playing = self.engine.is_playing();
        let pos = self.position();
        if self.overlay.is_open() {
            let offset = self.device_offset();
            self.overlay.set_reduced(self.reduced);
            self.overlay.show(
                ctx,
                frame,
                track.unwrap_or(&Track::default()),
                &self.lines,
                pos,
                offset,
                playing,
            );
        }
        let duration = if self.loaded { self.duration() } else { 0. };
        if let Err(error) = self.media.sync(
            ctx,
            frame,
            track.filter(|_| self.loaded),
            playing,
            pos,
            duration,
        ) {
            self.say(error);
        }
    }
    fn tick(&mut self, ctx: &Context) {
        self.events(ctx);
        if self.capture.is_none() {
            self.poll_output();
            self.media_input();
        }
        let now = Instant::now();
        self.poll_qq(ctx);
        self.poll_download(ctx);
        self.poll_account(ctx);
        self.online_update.poll();
        if let Some(notice) = self.online_update.take_notice() {
            self.say(notice);
        }
        crate::update::maybe_auto_start(ctx, &mut self.online_update);
        if self
            .timer
            .take_if_due(now, self.loaded && self.engine.ended())
        {
            self.cancel_qq_buffering();
            self.sources.cancel_song();
            self.server_queue.pending = None;
            if self.engine.ended() {
                self.engine.stop();
                self.release_qq_audio();
                self.loaded = false;
                self.resume_at = 0.;
            } else if self.engine.is_playing() {
                self.engine.pause();
            }
            self.say("定时播放已结束");
            self.qq_report.observe(None, None, 0.0, false, false);
        }
        if let Some(left) = self.timer.remaining(now) {
            ctx.request_repaint_after(left.min(Duration::from_secs(1)));
        }
        let dt = self.last.elapsed().as_secs_f32();
        self.last = Instant::now();
        let mut played = 0.0_f32;
        let mut report_end = false;
        let mut natural_end = false;
        if self.loaded {
            if let Some(message) = self.engine.take_output_warning() {
                self.dirty = true;
                self.say(message);
            }
            if let Some(e) = self.engine.error() {
                if self.deck.active() {
                    self.qq_decode_error(e.clone());
                }
                self.say(e);
                self.engine.stop();
                self.loaded = false;
                report_end = true;
            } else {
                let pos = self.engine.position();
                let delta = self.ledger.delta(pos, dt);
                played = delta;
                if !self.deck.active() && self.remember && delta > 0. {
                    self.record_progress(delta);
                }
                if !self.deck.active() {
                    self.poll_lyric_loop();
                }
                if self.engine.ended() {
                    report_end = true;
                    natural_end = true;
                }
            }
        }
        let report_mid = self.deck.current_mid().map(str::to_owned);
        let report_meta = self.deck.report_meta();
        self.qq_report.observe(
            report_mid.as_deref(),
            report_meta.as_ref(),
            played,
            self.engine.is_playing(),
            report_end,
        );
        if natural_end {
            self.step(false, true);
        }
        self.poll_server(ctx);
        self.poll_versions();
        if self.engine.is_playing() {
            let minimized = ctx.input(|i| i.viewport().minimized == Some(true));
            if !self.reduced && !minimized {
                self.time += dt.min(0.12);
            }
        }
        if self.overlay.is_open()
            && !self.reduced
            && self.engine.is_playing()
            && !self.lines.is_empty()
        {
            pacing::after(ctx, Duration::from_millis(crate::design::OVERLAY_FRAME_MS));
        }
        match self.cadence(ctx) {
            pacing::Cadence::Idle => {}
            pacing::Cadence::After(delay) => pacing::after(ctx, delay),
            pacing::Cadence::Vsync => ctx.request_repaint(),
        }
        if self.dirty && !window_drag::moving() {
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
        if !dropped.is_empty()
            && self.lyric_editor.is_none()
            && self.finder.is_none()
            && !self.versions.open()
        {
            if self.deck.active()
                && let [file] = dropped.as_slice()
                && crate::qq_text_import::extra_extension(file)
            {
                self.attach_qq_words(file);
                return;
            }
            let (lyrics, files): (Vec<_>, Vec<_>) = dropped.into_iter().partition(|p| {
                p.extension().is_some_and(|e| {
                    ["lrc", "qrc", "ttml"]
                        .iter()
                        .any(|ext| e.eq_ignore_ascii_case(ext))
                })
            });
            if !files.is_empty() {
                self.scan_with_lyrics(files, lyrics);
            } else if let [file] = lyrics.as_slice()
                && self.deck.active()
            {
                self.attach_qq_words(file);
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
        let paced = self.cadence(ctx) == pacing::Cadence::Vsync;
        let Some(c) = &mut self.capture else { return };
        let Some(([w, h], summary)) = c.update(ctx, paced, self.page == Page::Qq) else {
            return;
        };
        let report = format!(
            concat!(
                "{}x{}, position {:.2}, duration {:.2}, active {}, energy {:.4}, error {:?}",
                "\nrenderer={} {}\npage={:?} index={:?} reduced={} steady={} immersive={} mode={} glass={} intensity={:.2} scene_fps={} pure={}"
            ),
            w,
            h,
            self.engine.position(),
            self.engine.duration(),
            self.engine.is_playing(),
            self.engine.analysis().energy,
            self.engine.error(),
            self.fx.backend(),
            summary,
            self.page,
            self.current,
            self.reduced,
            self.steady || self.steady_override,
            self.deep,
            self.mode,
            self.glass,
            self.intensity,
            self.scene_fps,
            self.pure,
        );
        #[cfg(windows)]
        let report = format!("{report}\n{}", window_drag::paint_report());
        let report = if crate::qq_catalog_port::enabled() {
            let (lists, songs, search) = self.qq.sample_counts();
            format!("{report}\ncatalog=stdio playlists={lists} songs={songs} search={search}")
        } else {
            report
        };
        if let Err(error) = fs::write(c.out.with_extension("txt"), report) {
            eprintln!("Could not save snapshot diagnostics: {error}");
        }
        ctx.send_viewport_cmd(ViewportCommand::Close);
    }
}
impl App {
    /// Decide when the dock may spend another software-glass capture.
    ///
    /// A fresh sample costs a visible slice of a frame, and every scrolling
    /// step or page redraw changes the recorded backdrop. Keep the current
    /// capture while the page is moving, and give the return from the
    /// immersive page a moment to finish before refreshing.
    fn pace_dock_glass(&mut self, ctx: &Context) {
        let now = ctx.input(|i| i.time);
        let scrolling = ctx.input(|i| {
            i.raw_scroll_delta != egui::Vec2::ZERO || i.smooth_scroll_delta != egui::Vec2::ZERO
        });
        if scrolling {
            let until = now + crate::design::DOCK_GLASS_SCROLL_HOLD;
            self.dock_glass_hold = self.dock_glass_hold.max(until);
            crate::glass::note_dock_scroll(ctx, until);
        }
        if self.was_deep && !self.deep {
            self.dock_glass_hold = self
                .dock_glass_hold
                .max(now + crate::design::DOCK_GLASS_RETURN_HOLD);
            crate::glass::request_dock_full_refresh(ctx);
        }
        self.was_deep = self.deep;
        crate::glass::set_hold(ctx, self.dock_glass_hold);
    }
}

impl eframe::App for App {
    fn raw_input_hook(&mut self, _: &Context, input: &mut RawInput) {
        // Background snapshots should not depend on the system pointer
        // resting above an unrelated window. Foreground trials use real input.
        if self.capture.as_ref().is_some_and(|c| !c.window_trial()) {
            input
                .events
                .retain(|event| !matches!(event, Event::PointerMoved(_) | Event::MouseMoved(_)));
        }
    }
    fn clear_color(&self, _: &egui::Visuals) -> [f32; 4] {
        crate::design::BASE.to_normalized_gamma_f32()
    }
    fn update(&mut self, ctx: &Context, frame: &mut eframe::Frame) {
        crate::design::warm_clock_glyphs(ctx);
        self.pace_dock_glass(ctx);
        if self.page != Page::Server || self.deep {
            self.sources.deactivate();
        }
        self.tick(ctx);
        if let Some((open, banner)) = self.capture.as_ref().and_then(Capture::player_request) {
            self.deep = open;
            self.reveal.from_banner = banner;
        }
        // A minimized window shows nothing: rebuilding the desktop, the
        // immersive scene and the dialogs merely burns UI time, even while the
        // desktop lyrics keep their own 30 Hz beat below. Only the media sync
        // and the capture report still run in that state.
        if ctx.input(|i| i.viewport().minimized == Some(true)) {
            window_drag::begin_layout(ctx.pixels_per_point(), false);
        } else {
            let can_drag = !self.full
                && !self.reveal.lifting()
                && !Popup::is_any_open(ctx)
                && self.finder.is_none()
                && self.lyric_editor.is_none()
                && !self.versions.open()
                && !self.library_action_open()
                && self.relocation.is_none()
                && !self.updates.reviewing()
                && (self.page != Page::Qq || self.deep || !self.qq.dialog_open());
            window_drag::begin_layout(ctx.pixels_per_point(), can_drag);
            if !self.account.visible() && !self.deck.options {
                self.shortcuts(ctx);
            }
            CentralPanel::default()
                .frame(Frame::NONE.fill(BASE))
                .show(ctx, |ui| {
                    if self.reduced {
                        ui.style_mut().animation_time = 0.;
                    }
                    let r = ui.max_rect();
                    let amount = self.reveal.advance(
                        self.deep,
                        self.reduced || !self.fx.supports_lenses(),
                        ui.input(|i| i.unstable_dt),
                    );
                    if self.reveal.lifting() {
                        ui.ctx().request_repaint();
                    }
                    // Keep the desktop underneath both directions of the cover
                    // flight. Entering fades the stage in over the page that
                    // launched it, so opening never cuts to a dark frame; the
                    // lifted sleeve is hidden by its source while in flight.
                    if amount < 1. && !(self.reveal.lifting() && amount > 0.995) {
                        let mut desk =
                            ui.new_child(UiBuilder::new().id_salt("desktop").max_rect(r));
                        if self.reveal.lifting() {
                            // Keep the desktop underneath the crossfade so leaving
                            // the immersive view never cuts back with a flash. Hits
                            // are disabled without egui's instant dimming.
                            desk.disable();
                            desk.set_opacity(1.);
                        }
                        self.desktop(&mut desk, r);
                    }
                    if amount > 0. {
                        self.immersive(ui, r, amount);
                    } else {
                        self.transition = Default::default();
                        self.rain = Default::default();
                        self.pure = false;
                    }
                    if let Some(c) = self.capture.as_mut() {
                        c.player_applied(
                            ctx.cumulative_frame_nr(),
                            amount,
                            self.reveal.lifted_banner,
                        );
                    }
                    self.edges(ui, r);
                    self.overlays(ui, r);
                });
            self.lyric_dialog(ctx);
            self.lyrics_window(ctx);
            self.version_dialog(ctx);
            self.qq_options(ctx);
            self.account_window(ctx);
        }
        self.sync_media(ctx, frame);
        self.snapshot(ctx);
    }
    fn on_exit(&mut self, gl: Option<&eframe::glow::Context>) {
        self.qq_report.finish();
        self.account.close();
        crate::qq_native::disconnect();
        self.save_now();
        self.media.clear();
        self.engine.stop();
        if let Some(gl) = gl {
            crate::glass_gpu::destroy_gl(&self.ctx, gl);
            self.fx.destroy(gl);
        }
    }
}
