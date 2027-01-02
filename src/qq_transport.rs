//! QQ selections share Luma's audio engine, volume, system transport and
//! visuals. Network work has one receiver per selection. Dropping it makes
//! stale replies inert even when a user skips several songs rapidly.
use super::*;
use crate::{
    library::{QqList, QqSong},
    qq_lineup::Lineup,
    qq_native::{self as native, CancellationToken, PlayingQuality, Quality},
    qq_stream::Stream,
};
#[path = "qq_format_labels.rs"]
mod format_labels;
#[path = "qq_song_words.rs"]
mod song_words;
#[path = "qq_word_timing.rs"]
mod word_timing;

const LIKES: &str = "我喜欢 · QQ 音乐";
enum Update {
    Details(native::Recording),
    Audio(Result<native::Source, String>),
    PhoneAudio(Result<crate::qq_phone_stream::PhoneAudio, String>),
    Art(image::RgbaImage, [[f32; 3]; 4]),
}
struct Request {
    stop: CancellationToken,
    rx: Receiver<Update>,
}
impl Drop for Request {
    fn drop(&mut self) {
        self.stop.cancel();
    }
}
pub(super) struct Deck {
    pub(super) track: Option<Track>,
    pub(super) bookmark: Option<(Option<usize>, f32, usize)>,
    pub(super) quality: Quality,
    pub(super) options: bool,
    pub(super) handoff: Vec<QueueId>,
    before_handoff: usize,
    lineup: Lineup,
    available: Vec<Quality>,
    actual: Option<PlayingQuality>,
    request: Option<Request>,
    next: Option<(Stream, PlayingQuality)>,
    stream: Option<Stream>,
    pending: bool,
    failed: Option<String>,
    words: song_words::State,
    formats: format_labels::Catalog,
    report: Option<crate::qq_report::Meta>,
}
impl Deck {
    pub(super) fn new(quality: Quality) -> Self {
        Self {
            quality,
            track: None,
            bookmark: None,
            options: false,
            handoff: Vec::new(),
            before_handoff: 0,
            lineup: Lineup::default(),
            available: Vec::new(),
            actual: None,
            request: None,
            next: None,
            stream: None,
            pending: false,
            failed: None,
            words: Default::default(),
            formats: Default::default(),
            report: None,
        }
    }
    pub(super) fn current_mid(&self) -> Option<&str> {
        self.lineup.current().map(|t| t.mid.as_str())
    }
    pub(super) fn active(&self) -> bool {
        self.track.is_some()
    }
    pub(super) fn report_meta(&self) -> Option<crate::qq_report::Meta> {
        self.report.clone()
    }
    fn note_vkey(&mut self, vkey: String) {
        if vkey.is_empty() {
            return;
        }
        let Some(mid) = self.current_mid().map(str::to_owned) else {
            return;
        };
        let duration_ms = self
            .track
            .as_ref()
            .map(|track| {
                let seconds = if track.duration.is_finite() {
                    track.duration.max(0.0)
                } else {
                    0.0
                };
                (f64::from(seconds) * 1000.0).round() as u64
            })
            .unwrap_or(0);
        match self.report.as_mut() {
            Some(meta) if meta.mid == mid => {
                meta.vkey = vkey;
                if meta.duration_ms == 0 {
                    meta.duration_ms = duration_ms;
                }
            }
            _ => {
                self.report = Some(crate::qq_report::Meta {
                    mid,
                    duration_ms,
                    vkey,
                    ..Default::default()
                });
            }
        }
    }
    pub(super) fn pending(&self) -> bool {
        self.pending
    }
    pub(super) fn words_loading(&self) -> bool {
        self.words.loading() || self.words.pending.is_some()
    }
    pub(super) fn badge(&self) -> &'static str {
        self.actual.map_or("音质", |a| a.tier.short())
    }
    pub(super) fn subtitle(&self, artist: &str) -> String {
        if self.pending {
            if self.actual.is_some() {
                format!("切换至{}…", self.quality.label())
            } else {
                "QQ 音乐 · 正在缓冲…".into()
            }
        } else if self.failed.is_some() && self.actual.is_none() {
            "暂时无法播放 · 点音质查看".into()
        } else if artist.is_empty() {
            "QQ 音乐".into()
        } else {
            format!("QQ 音乐 · {artist}")
        }
    }
    fn apply_track(&mut self, song: &QqSong, likes: &[QqList]) {
        let favorite = likes
            .iter()
            .find(|list| is_likes(list))
            .is_some_and(|list| list.songs.iter().any(|entry| entry.mid == song.mid));
        self.track = Some(Track {
            title: if song.title.trim().is_empty() {
                "QQ 音乐".to_owned()
            } else {
                song.title.clone()
            },
            artist: song.artist.clone(),
            album: song.album.clone(),
            duration: if song.duration.is_finite() {
                song.duration.clamp(0., 86_400.)
            } else {
                0.
            },
            favorite,
            ..Track::default()
        });
    }
}
fn is_likes(list: &QqList) -> bool {
    list.is_likes()
}
/// Returns the next line start when replacing `current` with `next` in the
/// middle of a line would rewind the visible progression.
fn lyric_hold(current: &[Line], next: &[Line], position: f32) -> Option<f32> {
    if current.is_empty() || !song_words::has_words(next) || song_words::has_words(current) {
        return None;
    }
    if current.first()?.time < 0. {
        return None;
    }
    let end = current.partition_point(|line| line.time <= position);
    let start = current.get(end.checked_sub(1)?)?.time;
    if position <= start {
        return None;
    }
    let until = current.get(end)?.time;
    (until > position).then_some(until)
}
fn update(ctx: &Context, tx: &Sender<Update>, msg: Update) -> bool {
    if tx.send(msg).is_err() {
        return false;
    }
    ctx.request_repaint();
    true
}
impl App {
    pub(super) fn start_qq(&mut self, songs: Vec<QqSong>, slot: usize) {
        if self.capture.is_some() {
            return;
        }
        if !self.deck.lineup.replace(songs, slot) {
            self.say("这首歌缺少 QQ 音乐标识，请重新搜索");
            return;
        }
        if !self.deck.active() {
            self.deck.bookmark = Some((
                self.current,
                if self.current.is_some() {
                    self.position()
                } else {
                    0.
                },
                self.occurrence(),
            ));
        }
        self.begin_qq(false);
    }
    pub(super) fn leave_qq(&mut self) {
        if !self.deck.active() {
            return;
        }
        let prior = self.deck.bookmark;
        self.replace_qq();
        self.current = prior
            .and_then(|(id, _, _)| id)
            .filter(|id| *id < self.lib.tracks.len());
        self.resume_at = prior.map_or(0., |(_, pos, _)| pos);
        self.back.slot = order::locate(
            &self.queue,
            self.active_id(),
            prior.map_or(0, |(_, _, n)| n),
        );
        self.load_art(&self.ctx.clone());
    }
    /// A direct selection already has its own queue slot and artwork.
    /// Restoring the previous local slot here would jump between duplicates.
    pub(super) fn replace_qq(&mut self) {
        if !self.deck.active() {
            return;
        }
        self.engine.stop();
        self.loaded = false;
        self.history_index = None;
        self.ledger.reset(0.);
        self.deck = Deck::new(self.deck.quality);
        self.resume_at = 0.;
        self.lines.clear();
        self.karaoke = Default::default();
        self.cover = None;
        self.palette = DEFAULT_PALETTE;
        self.queue_open = false;
    }
    pub(super) fn cancel_qq_load(&mut self) {
        if !self.deck.pending {
            return;
        }
        self.deck.pending = false;
        self.deck.next = None;
        self.deck.request = None;
    }
    pub(super) fn cancel_qq_buffering(&mut self) {
        self.cancel_qq_load();
        self.deck.words.cancel_automatic();
    }
    pub(super) fn begin_qq(&mut self, switch: bool) {
        let Some(song) = self.deck.lineup.current().cloned() else {
            return;
        };
        if self.capture.is_some() {
            return;
        }
        self.cancel_qq_load();
        self.sources.cancel_song();
        self.server_queue.pending = None;
        self.server_queue.active = None;
        self.remote = None;
        self.current = None;
        self.notice = None;
        self.history_index = None;
        if !switch {
            self.engine.stop();
            self.loaded = false;
            self.deck.stream = None;
            self.deck.actual = None;
            self.deck.available.clear();
            self.deck.report = None;
            self.deck.apply_track(&song, &self.lib.qq_lists);
            self.resume_at = 0.;
            self.ledger.reset(0.);
            self.karaoke = Default::default();
            if self.deck.words.select(&song.mid) {
                self.deck.formats = Default::default();
                self.lines.clear();
            }
            self.cover = None;
            self.palette = DEFAULT_PALETTE;
        }
        self.deck.failed = None;
        self.deck.pending = true;
        self.dirty = true;
        let (tx, rx) = mpsc::channel();
        let stop = CancellationToken::new();
        self.deck.request = Some(Request {
            stop: stop.clone(),
            rx,
        });
        let quality = self.deck.quality;
        let ctx = self.ctx.clone();
        let mid = song.mid.clone();
        let tx1 = tx.clone();
        let child = stop.clone();
        let with_art = self.cover.is_none();
        let phone = crate::qq_phone_stream::available();
        let sender = std::thread::Builder::new()
            .name("Luma QQ source".into())
            .spawn(move || {
                let emit_details = |info: native::Recording| {
                    let album = info.album_mid.clone();
                    if !update(&ctx, &tx1, Update::Details(info))
                        || child.is_cancelled()
                        || !with_art
                        || album.is_empty()
                    {
                        return;
                    }
                    let tx = tx1.clone();
                    let ctx = ctx.clone();
                    let stop = child.clone();
                    let _ = std::thread::Builder::new()
                        .name("Luma QQ cover".into())
                        .spawn(move || {
                            if !stop.is_cancelled()
                                && let Ok(image) = crate::qq_cover::album_art(&album)
                                && !stop.is_cancelled()
                            {
                                let image = image.into_rgba8();
                                let palette = colors::extract(&image);
                                update(&ctx, &tx, Update::Art(image, palette));
                            }
                        });
                };
                if phone {
                    let detail_ctx = ctx.clone();
                    let detail_tx = tx1.clone();
                    let detail_stop = child.clone();
                    let detail_mid = mid.clone();
                    let _ = std::thread::Builder::new()
                        .name("Luma QQ phone details".into())
                        .spawn(move || {
                            if let Ok(mut info) = native::details(&detail_mid, &detail_stop) {
                                // The native stream resolver reports the
                                // upstream availability once it has resolved.
                                info.available.clear();
                                let album = info.album_mid.clone();
                                if !update(&detail_ctx, &detail_tx, Update::Details(info))
                                    || detail_stop.is_cancelled()
                                    || !with_art
                                    || album.is_empty()
                                {
                                    return;
                                }
                                let tx = detail_tx.clone();
                                let ctx = detail_ctx.clone();
                                let stop = detail_stop.clone();
                                let _ = std::thread::Builder::new()
                                    .name("Luma QQ phone cover".into())
                                    .spawn(move || {
                                        if !stop.is_cancelled()
                                            && let Ok(image) = crate::qq_cover::album_art(&album)
                                            && !stop.is_cancelled()
                                        {
                                            let image = image.into_rgba8();
                                            let palette = colors::extract(&image);
                                            update(&ctx, &tx, Update::Art(image, palette));
                                        }
                                    });
                            }
                        });
                    match crate::qq_phone_stream::resolve(&mid, quality, &child) {
                        Ok(audio) => {
                            if !child.is_cancelled() {
                                update(&ctx, &tx1, Update::PhoneAudio(Ok(audio)));
                            }
                            return;
                        }
                        Err(err)
                            if !quality.native_supported()
                                || err == crate::qq_phone_stream::LOGIN_EXPIRED
                                // The legacy resolver has no membership wording;
                                // keep the phone resolver's account explanation
                                // for SQ lossless instead of replacing it.
                                || (quality == Quality::Lossless && err.contains("会员专享")) =>
                        {
                            if !child.is_cancelled() {
                                update(&ctx, &tx1, Update::PhoneAudio(Err(err)));
                            }
                            return;
                        }
                        Err(_) => {}
                    }
                }
                let source = native::resolve(&mid, quality, &child, emit_details);
                if !child.is_cancelled() {
                    update(&ctx, &tx1, Update::Audio(source));
                }
            });
        if sender.is_err() {
            self.qq_failure("无法开始加载，请重试".to_owned());
            return;
        }
        if self.deck.words.should_load() {
            let local = crate::qq_local_words::resolve(&song, &self.lib.tracks, &self.lib.qq_lists)
                .and_then(|i| self.lib.tracks.get(i).cloned());
            self.deck.words.read(&self.ctx, local);
        }
        self.ctx.request_repaint();
    }
    fn qq_failure(&mut self, reason: String) {
        self.deck.pending = false;
        self.deck.next = None;
        self.deck.failed = Some(reason.clone());
        if self.loaded && self.deck.actual.is_some() {
            self.say(format!("{reason}，继续使用原音质"));
            return;
        }
        if !self.loaded {
            self.deck.actual = None;
            self.deck.stream = None;
        }
        self.say(reason);
    }
    fn replace_lines(&mut self, rows: Vec<Line>) {
        let same_layout = !self.lines.is_empty() && self.lines.len() == rows.len();
        self.lines = rows;
        if !same_layout {
            self.karaoke = Default::default();
        }
    }
    fn adopt_automatic(&mut self, delivery: song_words::Delivery) {
        let position = self.position();
        // Plain rows are shown before the word-timed upgrade. Replacing them
        // while a line is being sung would make its lit prefix jump back to
        // the current syllable, so hold the upgrade until the next line.
        if let Some(until) = lyric_hold(&self.lines, &delivery.rows, position) {
            self.deck
                .words
                .hold(delivery.rows, delivery.source, position, until);
            return;
        }
        self.deck.words.adopt(&delivery.rows, delivery.source);
        self.replace_lines(delivery.rows);
    }
    pub(super) fn release_qq_audio(&mut self) {
        self.cancel_qq_load();
        self.deck.actual = None;
        self.deck.stream = None;
    }
    pub(super) fn qq_decode_error(&mut self, error: String) {
        self.release_qq_audio();
        self.deck.failed = Some(error);
    }
    pub(super) fn poll_qq(&mut self, ctx: &Context) {
        if !self.deck.active() {
            return;
        }
        if let Some(rows) = self.deck.words.take_held(self.position()) {
            self.replace_lines(rows);
        }
        if let Some(delivery) = self.deck.words.take_automatic() {
            self.adopt_automatic(delivery);
        }
        if let Some(result) = self.deck.words.poll() {
            match result {
                Ok(rows) => {
                    self.deck.words.clear_held();
                    self.deck.words.undo = Some(std::mem::replace(&mut self.lines, rows));
                    self.lyric_open = true;
                    self.karaoke = Default::default();
                    self.say("已应用 AMLL 逐字时间");
                }
                Err(e) => self.say(e),
            }
        }
        while let Some(job) = self.deck.request.as_ref() {
            let reply = match job.rx.try_recv() {
                Ok(value) => value,
                Err(mpsc::TryRecvError::Empty) => break,
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.deck.request = None;
                    if self.deck.pending && self.deck.next.is_none() {
                        self.qq_failure("请求已中断，请重试".into());
                    }
                    break;
                }
            };
            match reply {
                Update::Details(meta) => {
                    let report = crate::qq_report::Meta::from_recording(&meta);
                    if let Some(song) = self.deck.lineup.update_current(meta.song) {
                        self.deck.apply_track(&song, &self.lib.qq_lists);
                        if !meta.available.is_empty() {
                            self.deck.available = meta.available;
                        }
                    }
                    if self.deck.current_mid() == Some(report.mid.as_str()) {
                        let vkey = self
                            .deck
                            .report
                            .as_ref()
                            .filter(|old| old.mid == report.mid)
                            .map(|old| old.vkey.clone())
                            .unwrap_or_default();
                        let mut report = report;
                        report.vkey = vkey;
                        self.deck.report = Some(report);
                    }
                }
                Update::Art(img, palette) => {
                    self.cover = Some(texture(ctx, &img));
                    self.palette = palette;
                }
                Update::Audio(result) => {
                    let vkey = result
                        .as_ref()
                        .map(|source| crate::qq_report::Meta::vkey_from_url(source.url.as_str()))
                        .unwrap_or_default();
                    match result.and_then(|s| Ok((crate::qq_stream::open(s.url)?, s.quality))) {
                        Ok(s) => {
                            self.deck.note_vkey(vkey);
                            self.deck.next = Some(s);
                        }
                        Err(e) => self.qq_failure(e),
                    }
                }
                Update::PhoneAudio(result) => match result {
                    Ok(audio) => {
                        let vkey = crate::qq_report::Meta::vkey_from_url(audio.source.url.as_str());
                        let quality = audio.source.quality;
                        let available = audio.available.clone();
                        let note = (!audio.fallback_reason.is_empty())
                            .then(|| audio.fallback_reason.clone());
                        match crate::qq_stream::open_phone(audio.source) {
                            Ok(stream) => {
                                self.deck.next = Some((stream, quality));
                                self.deck.note_vkey(vkey);
                                if !available.is_empty() {
                                    self.deck.available = available;
                                }
                                if let Some(note) = note {
                                    self.say(note);
                                }
                            }
                            Err(e) => self.qq_failure(e),
                        }
                    }
                    Err(e) => self.qq_failure(e),
                },
            }
        }
        if self.deck.pending {
            ctx.request_repaint_after(Duration::from_millis(55));
        }
        if self.loaded
            && self.deck.pending
            && (self.engine.ended() || self.engine.error().is_some())
        {
            // EOF and source errors belong to the current stream. They must
            // still reach tick() even if a quality change finished this frame.
            self.cancel_qq_load();
            return;
        }
        let target = self.position();
        let replacing = self.loaded && self.deck.actual.is_some();
        let Some(ready) = self.deck.next.as_mut().and_then(|(s, _)| {
            if replacing {
                s.poll_replacement(target)
            } else {
                s.poll()
            }
        }) else {
            return;
        };
        let Some((stream, quality)) = self.deck.next.take() else {
            return;
        };
        match ready {
            Err(e) => self.qq_failure(e),
            Ok((reader, extension)) => {
                if !quality.containers.contains(&extension) {
                    self.qq_failure("音频格式和所选音质不符，请换档重试".to_owned());
                    return;
                }
                if replacing && (self.engine.ended() || self.engine.error().is_some()) {
                    self.cancel_qq_load();
                    return;
                }
                let paused = self.loaded && self.engine.is_paused();
                let duration = self.track().duration;
                self.deck.pending = false;
                match self
                    .engine
                    .play_stream_at(reader, Some(extension), duration, target, paused)
                {
                    Ok(()) => {
                        self.loaded = true;
                        self.deck.actual = Some(quality);
                        self.deck.stream = Some(stream);
                        self.deck.failed = None;
                        self.ledger.reset(target);
                        self.karaoke.follow_position();
                        self.dirty = true;
                    }
                    Err(e) => {
                        self.loaded = false;
                        self.qq_failure(e);
                    }
                }
            }
        }
    }
    pub(super) fn queue_qq_song(&mut self, song: QqSong, next: bool) {
        if !self.deck.active() {
            self.say("请先选择一首 QQ 音乐歌曲");
            return;
        }
        if self.deck.lineup.enqueue(song, next, self.cycle_mode) {
            if next && !self.deck.handoff.is_empty() {
                self.deck.before_handoff += 1;
            }
            self.say(if next {
                "已加入下一首"
            } else {
                "已加入 QQ 音乐队列"
            });
        } else {
            self.say("队列已满或歌曲标识不可用");
        }
    }
    pub(super) fn offer_after_qq(&mut self, id: QueueId) -> bool {
        if !self.deck.active() || self.queue_track(id).is_none() {
            return false;
        }
        self.deck.handoff.retain(|entry| *entry != id);
        self.deck.handoff.push(id);
        self.deck.before_handoff = 0;
        self.say("已加入下一首，届时切换到本地与服务器队列");
        true
    }
    fn take_after_qq(&mut self) -> Option<QueueId> {
        if self.deck.before_handoff > 0 {
            self.deck.before_handoff -= 1;
            return None;
        }
        let items = std::mem::take(&mut self.deck.handoff);
        if items.is_empty() {
            return None;
        }
        self.back.clear();
        for id in items {
            order::play_next(&mut self.queue, None, id, &mut self.back);
        }
        self.back.clear();
        self.back.slot = Some(0);
        self.queue.first().copied()
    }
    pub(super) fn step_qq(&mut self, prev: bool, natural: bool) {
        if !prev && let Some(id) = self.take_after_qq() {
            self.select_queue(id);
            return;
        }
        if self.deck.lineup.step(prev, natural, self.cycle_mode) {
            self.begin_qq(false)
        } else if natural {
            self.cancel_qq_load();
            self.engine.stop();
            self.loaded = false;
            self.resume_at = 0.;
            self.deck.stream = None;
            self.deck.actual = None;
        }
    }
    pub(super) fn qq_queue(&mut self, ui: &mut Ui, mut r: Rect) {
        if let Some(entry) = self.deck.handoff.last()
            && let Some(track) = self.queue_track(*entry)
        {
            let y = r.bottom() - 21.;
            let n = self.deck.handoff.len();
            let summary = if self.deck.before_handoff > 0 {
                format!("稍后切换队列 · {}", track.title)
            } else if n > 1 {
                format!("接下来 · {} 等 {n} 首", track.title)
            } else {
                format!("接下来 · {}", track.title)
            };
            label(
                ui,
                r.left() + 6.,
                y,
                summary,
                TYPE_UI,
                WEIGHT_MEDIUM,
                ACC,
                r.width() - 93.,
            );
            if pill(
                ui,
                rect(r.right() - 72., y - 15., 70., 30.),
                None,
                "取消",
                false,
            ) {
                self.deck.handoff.pop();
            }
            r.max.y -= 44.;
        }
        if let Some(slot) = self.deck.lineup.show(ui, r, self.engine.is_playing())
            && self.deck.lineup.select(slot)
        {
            self.begin_qq(false);
        }
    }
    fn qq_word_action(&mut self) {
        if !self.deck.active() || self.capture.is_some() || self.deck.words.action().is_none() {
            return;
        }
        if self.deck.words.pending.take().is_some() {
            self.say("已取消查找逐字时间");
        } else if let Some(rows) = self.deck.words.undo.take() {
            self.lines = rows;
            self.karaoke = Default::default();
            self.say("已还原本次播放的歌词");
        } else if let Some(mid) = self.deck.current_mid().map(str::to_owned) {
            match self.deck.words.start(&self.ctx, &mid, &self.lines) {
                Ok(()) => self.say("正在查找 AMLL 逐字时间…"),
                Err(error) => self.say(error),
            }
        }
    }
    pub(super) fn choose_qq_words(&mut self) {
        if !self.deck.active() || self.capture.is_some() {
            return;
        }
        if let Some(path) = rfd::FileDialog::new()
            .add_filter("歌词", &["lrc", "ttml", "qrc", "json", "txt"])
            .pick_file()
        {
            self.attach_qq_words(&path);
        }
    }
    pub(super) fn attach_qq_words(&mut self, path: &Path) {
        let lines = match crate::qq_text_import::file(path, self.deck.current_mid()) {
            Ok(lines) if !lines.is_empty() => lines,
            Ok(_) => return self.say("所选文件没有可用的歌词"),
            Err(e) => return self.say(e),
        };
        self.deck.words.set(&lines, "所选文件", true);
        self.lines = lines;
        self.karaoke = Default::default();
        self.lyric_open = true;
        self.say("本次播放使用选中的歌词");
    }
    pub(super) fn qq_refresh_favorite(&mut self) {
        if let Some(song) = self.deck.lineup.current() {
            let liked = self
                .lib
                .qq_lists
                .iter()
                .find(|list| list.is_likes())
                .is_some_and(|list| list.songs.iter().any(|row| row.mid == song.mid));
            if let Some(track) = self.deck.track.as_mut() {
                track.favorite = liked;
            }
        }
    }
    pub(super) fn qq_heart(&mut self) {
        let Some(mut song) = self.deck.lineup.current().cloned() else {
            return;
        };
        let t = self.track();
        song.title = t.title;
        song.artist = t.artist;
        song.album = t.album;
        song.duration = t.duration;
        self.save_qq_like(song, true);
    }
    pub(super) fn save_qq_like(&mut self, song: QqSong, toggle: bool) {
        if song.mid.is_empty() {
            return;
        }
        let index = self
            .lib
            .qq_lists
            .iter()
            .position(is_likes)
            .unwrap_or_else(|| {
                let name = playlist_update::unique_name(&self.lib.qq_lists, LIKES);
                self.lib.qq_lists.push(QqList::likes(name));
                self.lib.qq_lists.len() - 1
            });
        let list = &mut self.lib.qq_lists[index];
        let like = if let Some(row) = list.songs.iter().position(|s| s.mid == song.mid) {
            if !toggle {
                self.say("这首歌已在本机喜欢中");
                return;
            }
            // Keep manual matches and disabled rows attached to the same
            // recording when removing an entry from the middle.
            let mut out = QqList::likes(list.name.clone());
            out.songs.reserve(list.songs.len() - 1);
            for (i, item) in list.songs.iter().enumerate() {
                if i == row {
                    continue;
                }
                out.songs.push(item.clone());
                out.set_binding(out.songs.len() - 1, list.binding(i));
            }
            *list = out;
            false
        } else {
            list.songs.push(song);
            true
        };
        self.qq_refresh_favorite();
        self.qq.library_changed();
        self.dirty = true;
        if like {
            self.say(format!(
                "已加入本机歌单「{}」",
                self.lib.qq_lists[index].name
            ));
        } else {
            self.say("已从本机喜欢中移除");
        }
    }
    pub(super) fn qq_options(&mut self, ctx: &Context) {
        if !self.deck.options || self.account.visible() {
            return;
        }
        if self.capture.is_none()
            && let Some(song) = self.deck.lineup.current()
        {
            self.deck.formats.update(ctx, &song.mid);
        }
        let mut action = None;
        let response = Modal::new(Id::new("qq-quality"))
            .frame(
                Frame::window(&ctx.style())
                    .inner_margin(22.)
                    .corner_radius(22.),
            )
            .show(ctx, |ui| {
                let download_label = self.download.label();
                action = quality_body(
                    ui,
                    &self.deck,
                    self.loaded,
                    self.engine.source_rate(),
                    !crate::qq_phone_stream::available(),
                    &download_label,
                );
                self.qq_window_chrome(ui);
            });
        if response.should_close() {
            action = Some(OptionAction::Close)
        }
        if let Some(option) = action {
            if option != OptionAction::Download {
                self.deck.options = false;
                self.deck.formats.retry_on_open();
            }
            match option {
                OptionAction::Tier(q) => {
                    let needs = self.deck.quality != q
                        || self.deck.failed.is_some()
                        || (!self.loaded && !self.deck.pending());
                    self.deck.quality = q;
                    self.dirty = true;
                    if self.deck.active() && needs {
                        self.begin_qq(true)
                    }
                }
                OptionAction::Words => self.choose_qq_words(),
                OptionAction::Timing => self.qq_word_action(),
                OptionAction::Account => self.account.open(),
                OptionAction::Download => {
                    self.toggle_download();
                    self.deck.options = true;
                }
                OptionAction::Close => {}
            }
            ctx.request_repaint();
        }
    }
}
#[derive(PartialEq, Debug)]
enum OptionAction {
    Tier(Quality),
    Account,
    Words,
    Timing,
    Download,
    Close,
}
fn quality_hint(d: &Deck, loaded: bool, source_rate: Option<u32>) -> String {
    if d.pending {
        let label = d.quality.label();
        if let Some((candidate, desired)) = &d.next
            && let Some(percent) = candidate.received()
        {
            return if percent < 100 {
                format!("正在缓冲{} · {percent}%", desired.tier.label())
            } else {
                format!("正在检查{}的播放位置…", desired.tier.label())
            };
        }
        return if d.quality == Quality::Auto {
            "正在选择可用音质…".into()
        } else {
            format!("正在请求{label}音质…")
        };
    }
    if let Some(a) = d.actual.filter(|_| loaded) {
        return if let Some(rate) = source_rate {
            let khz = rate as f64 / 1000.;
            format!("当前播放 · {} · {} · {khz} kHz", a.tier.label(), a.codec)
        } else {
            format!("准备播放 · {} · {}", a.tier.label(), a.codec)
        };
    }
    if d.active() {
        "播放范围以曲目和账号权益为准".into()
    } else {
        "设置 QQ 音乐的首选音质".into()
    }
}

fn quality_body(
    ui: &mut Ui,
    d: &Deck,
    loaded: bool,
    rate: Option<u32>,
    show_catalog: bool,
    download_label: &str,
) -> Option<OptionAction> {
    let mut action = None;
    let w = 382.;
    ui.set_width(w);
    ui.spacing_mut().item_spacing = vec2(8., 6.);
    let (_, head) = ui.allocate_space(vec2(w, 34.));
    super::shell::dialog_drag(ui, head);
    let x = head.left();
    label(
        ui,
        x + 2.,
        head.center().y,
        if d.active() {
            "播放音质与歌词"
        } else {
            "播放音质"
        },
        TYPE_SECTION,
        WEIGHT_BOLD,
        FG,
        w - 56.,
    );
    if icon(
        ui,
        head.right() - 14.,
        head.center().y,
        18.,
        S::Close,
        DIM,
        "关闭",
    ) {
        action = Some(OptionAction::Close)
    }
    let hint = quality_hint(d, loaded, rate);
    ui.label(
        RichText::new(hint)
            .font(font(TYPE_UI, WEIGHT_REGULAR))
            .color(DIM),
    );
    ui.add_space(4.);
    let columns = 2usize;
    let gap = 8.;
    let cell_w = (w - gap) / 2.;
    let row_h = 44.;
    // Follow the song's upstream availability.  Only show Auto plus tiers
    // the provider actually reported; before any reply arrives fall back to
    // the full list so the menu still works for local/native tracks.
    let visible: Vec<Quality> = if d.available.is_empty() {
        Quality::ALL.to_vec()
    } else {
        Quality::ALL
            .into_iter()
            .filter(|q| *q == Quality::Auto || d.available.contains(q))
            .collect()
    };
    let rows = visible.len().div_ceil(columns);
    for row in 0..rows {
        let (_, row_rect) = ui.allocate_space(vec2(w, row_h));
        for col in 0..columns {
            let Some(q) = visible.get(row * columns + col).copied() else {
                continue;
            };
            let r = rect(
                row_rect.left() + col as f32 * (cell_w + gap),
                row_rect.top(),
                cell_w,
                row_h,
            );
            let resp = hit(ui, r, ("tier", q.key()));
            let selected = q == d.quality;
            let enabled = d.available.is_empty() || d.available.contains(&q) || q == Quality::Auto;
            if selected || (enabled && (resp.hovered() || resp.has_focus())) {
                ui.painter().rect_filled(
                    r,
                    RADIUS_WIDGET,
                    if selected { OPTION_SELECTED } else { pale(12) },
                );
            }
            let color = if !enabled {
                QUIET
            } else if selected {
                ACC
            } else {
                FG
            };
            label(
                ui,
                r.left() + 10.,
                r.top() + 14.,
                q.label(),
                TYPE_META,
                WEIGHT_BOLD,
                color,
                cell_w - 50.,
            );
            label(
                ui,
                r.left() + 10.,
                r.top() + 31.,
                q.detail(),
                TYPE_TINY,
                WEIGHT_REGULAR,
                if enabled { DIM } else { QUIET },
                if q.membership().is_some() {
                    cell_w - 82.
                } else {
                    cell_w - 50.
                },
            );
            if let Some(membership) = q.membership() {
                let badge = rect(r.right() - 64., r.top() + 24., 34., 14.);
                ui.painter()
                    .rect_filled(badge, 7., if enabled { pale(18) } else { pale(6) });
                label(
                    ui,
                    badge.left() + 4.5,
                    badge.center().y,
                    membership.badge(),
                    9.5,
                    WEIGHT_BOLD,
                    if enabled { ACC } else { QUIET },
                    26.,
                );
            }
            let center = pos2(r.right() - 13., r.center().y);
            ui.painter().circle_stroke(
                center,
                7.,
                Stroke::new(1.3_f32, if selected { ACC } else { QUIET }),
            );
            if selected {
                ui.painter().circle_filled(center, 3.4, ACC);
            }
            if enabled && resp.clicked() {
                action = Some(OptionAction::Tier(q));
            }
        }
    }
    if visible.iter().any(|q| q.membership().is_some()) {
        let (_, row) = ui.allocate_space(vec2(w, 18.));
        label(
            ui,
            x + 4.,
            row.center().y,
            "VIP / SVIP 音质需对应 QQ 音乐会员权益",
            TYPE_TINY,
            WEIGHT_REGULAR,
            QUIET,
            w - 8.,
        );
    }
    if show_catalog {
        if let Some(context) = d.formats.context() {
            let (_, row) = ui.allocate_space(vec2(w, 23.));
            label(
                ui,
                x + 4.,
                row.center().y,
                &context,
                TYPE_META,
                WEIGHT_REGULAR,
                DIM,
                w - 8.,
            );
            ui.interact(row, ui.id().with("catalog-editions"), Sense::hover())
                .on_hover_text(context);
        }
    }
    if let Some(e) = &d.failed {
        ui.label(
            RichText::new(e)
                .font(font(TYPE_META, WEIGHT_REGULAR))
                .color(WARNING),
        );
    }
    if d.active() {
        ui.add_space(4.);
        let (_, row) = ui.allocate_space(vec2(w, 34.));
        label(
            ui,
            x + 4.,
            row.center().y,
            d.words.label(),
            TYPE_UI,
            WEIGHT_MEDIUM,
            DIM,
            w - 163.,
        );
        if let Some(title) = d.words.action() {
            let rect = rect(row.right() - 154., row.top(), 154., 34.);
            let button = crate::design::pill_response(ui, rect, None, title, false);
            let button = if d.words.pending.is_none() && d.words.undo.is_none() {
                button
                    .on_hover_text("仅用当前歌曲 ID 查询 GitHub 上的 AMLL 歌词库，不上传账号或歌词")
            } else {
                button
            };
            if button.clicked() {
                action = Some(OptionAction::Timing);
            }
        }
        let (_, r) = ui.allocate_space(vec2(w, 36.));
        if crate::design::pill_response(
            ui,
            rect(x, r.top(), w, 36.),
            Some(S::Download),
            download_label,
            false,
        )
        .on_hover_text("下载当前歌曲到 音乐\\LumaMusic，使用当前音质；下载中再次点击可取消")
        .clicked()
        {
            action = Some(OptionAction::Download);
        }
        ui.add_space(2.);
        let (_, r) = ui.allocate_space(vec2(w, 36.));
        if pill(
            ui,
            rect(x, r.top(), w * 0.5 - 5., 36.),
            None,
            "选择歌词",
            false,
        ) {
            action = Some(OptionAction::Words);
        }
        if pill(
            ui,
            rect(r.center().x + 5., r.top(), w * 0.5 - 5., 36.),
            None,
            "QQ 音乐账号",
            false,
        ) {
            action = Some(OptionAction::Account);
        }
    }
    action
}

#[cfg(test)]
mod tests {
    use super::*;
    fn app() -> App {
        let mut lib = Library::default();
        lib.tracks.push(Track {
            title: "本地样本".into(),
            path: "sample.wav".into(),
            duration: 120.,
            ..Default::default()
        });
        let mut app = App::with_state(
            &Context::default(),
            visuals::Visuals::default(),
            lib,
            &[],
            Some(Capture::new(PathBuf::new(), 0, 1, false)),
        );
        app.engine.set_volume(0.);
        app.current = None;
        app.deck.bookmark = Some((Some(0), 42., 0));
        let song = QqSong {
            mid: "fixture".into(),
            title: "网络样本".into(),
            artist: "测试".into(),
            duration: 10.,
            ..QqSong::default()
        };
        assert!(app.deck.lineup.replace(vec![song.clone(), song.clone()], 1));
        app.deck.apply_track(&song, &[]);
        app
    }
    fn pending(app: &mut App) -> (CancellationToken, Sender<Update>) {
        let stop = CancellationToken::new();
        let (tx, rx) = mpsc::channel();
        app.deck.request = Some(Request {
            stop: stop.clone(),
            rx,
        });
        app.deck.pending = true;
        (stop, tx)
    }
    fn tier(q: Quality) -> PlayingQuality {
        PlayingQuality {
            tier: q,
            codec: "PCM test",
            containers: &["wav"],
        }
    }
    fn pcm() -> Vec<u8> {
        let mut data =
            b"RIFF....WAVEfmt \x10\0\0\0\x01\0\x01\0\x40\x1f\0\0\x40\x1f\0\0\x01\0\x08\0data...."
                .to_vec();
        data[4..8].copy_from_slice(&80036u32.to_le_bytes());
        data[40..44].copy_from_slice(&80000u32.to_le_bytes());
        data.resize(80044, 128);
        data[7000] = 144;
        data[50000] = 111;
        data
    }
    #[test]
    fn qq_metadata_never_replaces_local_bookmarks_or_favorites() {
        let mut app = app();
        assert_eq!(app.preferences()["seconds"], 42.);
        assert_eq!(app.preferences()["current"], "sample.wav");
        assert_eq!(app.track().title, "网络样本");
        app.heart();
        assert!(app.track().favorite);
        assert!(!app.lib.tracks[0].favorite);
        assert_eq!(app.lib.qq_lists[0].songs.len(), 1);
        assert_eq!(app.lib.qq_lists[0].songs[0].mid, "fixture");
        app.heart();
        assert!(!app.track().favorite);
        assert!(app.lib.qq_lists[0].songs.is_empty());
        assert!(!app.preferences().to_string().contains("fixture"));
        app.leave_qq();
        assert_eq!(app.current, Some(0));
        assert_eq!(app.position(), 42.);
        assert_eq!(app.track().title, "本地样本");
    }
    #[test]
    fn repeated_menu_likes_are_idempotent_and_leave_current_selection_alone() {
        let mut app = app();
        let other = QqSong {
            mid: "other".into(),
            title: "另一首歌".into(),
            ..Default::default()
        };
        app.save_qq_like(other.clone(), false);
        app.save_qq_like(other.clone(), false);
        assert_eq!(app.lib.qq_lists.len(), 1);
        assert_eq!(app.lib.qq_lists[0].songs, [other]);
        assert!(!app.track().favorite);
        assert_eq!(app.deck.current_mid(), Some("fixture"));
        assert!(!app.deck.pending());
        app.heart();
        assert!(app.track().favorite);
        assert_eq!(app.lib.qq_lists[0].songs.len(), 2);
        app.heart();
        assert!(!app.track().favorite);
        assert_eq!(app.lib.qq_lists[0].songs[0].mid, "other");
    }

    #[test]
    fn quality_selector_accepts_all_five_choices_and_ignores_missing_formats() {
        let ctx = Context::default();
        crate::design::setup(&ctx);
        let mut d = Deck::new(Quality::Auto);
        let frame = |deck: &Deck, events| {
            let mut result = None;
            let out = ctx.run(
                RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(446., 640.))),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    CentralPanel::default().frame(Frame::NONE).show(ctx, |ui| {
                        if let Some(a) = quality_body(ui, deck, false, None, true, "下载当前歌曲")
                        {
                            result = Some(a);
                        }
                    });
                },
            );
            (result, out.shapes)
        };
        let pick = |deck: &Deck, q: Quality| -> Option<OptionAction> {
            let (_, shapes) = frame(deck, vec![]);
            let pos = shapes.iter().find_map(|shape| match &shape.shape {
                Shape::Text(t) if t.galley.text() == q.label() => {
                    Some(t.visual_bounding_rect().center())
                }
                _ => None,
            })?;
            let click = |pressed| Event::PointerButton {
                pos,
                button: PointerButton::Primary,
                pressed,
                modifiers: Modifiers::NONE,
            };
            frame(
                deck,
                vec![Event::PointerMoved(pos), click(true), click(false)],
            )
            .0
        };
        for q in Quality::ALL {
            assert_eq!(pick(&d, q), Some(OptionAction::Tier(q)));
        }
        let (_, shapes) = frame(&d, vec![]);
        let texts: Vec<&str> = shapes
            .iter()
            .filter_map(|shape| match &shape.shape {
                Shape::Text(t) => Some(t.galley.text()),
                _ => None,
            })
            .collect();
        assert_eq!(texts.iter().filter(|t| **t == "VIP").count(), 2);
        assert_eq!(texts.iter().filter(|t| **t == "SVIP").count(), 9);
        d.available = vec![Quality::Auto, Quality::Standard];
        assert_eq!(pick(&d, Quality::Lossless), None);
        assert_eq!(
            pick(&d, Quality::Standard),
            Some(OptionAction::Tier(Quality::Standard))
        );
    }

    #[test]
    fn like_does_not_edit_an_imported_playlist_with_the_same_name() {
        let mut app = app();
        let song = app.deck.lineup.current().unwrap().clone();
        let imported = QqList::new(LIKES.to_owned(), vec![song.clone()]);
        app.lib.qq_lists.push(imported);
        app.deck.apply_track(&song, &app.lib.qq_lists);
        assert!(!app.track().favorite);
        app.heart();
        assert!(app.track().favorite);
        assert_eq!(app.lib.qq_lists.len(), 2);
        assert!(!app.lib.qq_lists[0].is_likes());
        assert!(app.lib.qq_lists[1].is_likes());
        assert_ne!(app.lib.qq_lists[1].name, LIKES);
        let stored = serde_json::to_vec(&app.lib.qq_lists).unwrap();
        app.lib.qq_lists = serde_json::from_slice(&stored).unwrap();
        app.heart();
        assert!(!app.track().favorite);
        assert_eq!(app.lib.qq_lists[0].songs, [song]);
        assert!(app.lib.qq_lists[1].songs.is_empty());
        app.heart();
        app.lib.qq_lists.remove(1);
        app.qq_refresh_favorite();
        assert!(!app.track().favorite);
    }

    #[test]
    fn leaving_qq_restores_the_bookmarked_duplicate_after_library_edits() {
        let mut app = app();
        app.lib.tracks.push(Track::default());
        app.lib.tracks.push(Track::default());
        app.queue = [0, 1, 0, 2].map(QueueId::Local).to_vec();
        app.deck.bookmark = Some((Some(0), 42., 1));
        app.remove(2);
        app.leave_qq();
        assert_eq!(app.current, Some(0));
        assert_eq!(app.queue_slot(), Some(2));
        assert_eq!(app.position(), 42.);
    }

    #[test]
    fn adding_next_keeps_qq_active_and_reindexes_local_requests() {
        let mut app = app();
        app.lib.tracks.push(Track::default());
        app.lib.tracks.push(Track::default());
        app.queue = [0, 1, 0, 2].map(QueueId::Local).to_vec();
        assert!(app.offer_after_qq(QueueId::Local(0)));
        assert!(app.offer_after_qq(QueueId::Local(1)));
        assert!(app.offer_after_qq(QueueId::Local(2)));
        assert!(app.offer_after_qq(QueueId::Local(2)));
        app.remove(1);
        assert!(app.deck.active());
        assert_eq!(app.deck.handoff, [QueueId::Local(0), QueueId::Local(1)]);
        assert_eq!(app.take_after_qq(), Some(QueueId::Local(1)));
        assert_eq!(app.queue, [1, 0, 0].map(QueueId::Local));
        app.replace_qq();
        assert!(!app.deck.active());
        assert_eq!(app.back.slot, Some(0));
    }

    #[test]
    fn richer_song_metadata_updates_only_the_current_occurrence() {
        let mut app = app();
        let (_, tx) = pending(&mut app);
        tx.send(Update::Details(native::Recording {
            song: QqSong {
                mid: "fixture".into(),
                title: "录音室版".into(),
                artist: String::new(),
                duration: 0.,
                ..Default::default()
            },
            album_mid: String::new(),
            available: vec![Quality::Auto, Quality::Standard],
            song_id: 0,
            singer_id: 0,
            co_singer: String::new(),
            song_type: 0,
        }))
        .ok()
        .unwrap();
        app.poll_qq(&app.ctx.clone());
        assert_eq!(app.deck.lineup.current().unwrap().title, "录音室版");
        assert_eq!(app.track().artist, "测试");
        assert_eq!(app.track().duration, 10.);
        assert!(app.deck.lineup.select(0));
        assert_eq!(app.deck.lineup.current().unwrap().title, "网络样本");
    }

    #[test]
    fn skipping_and_cancelling_stale_qq_loads_never_restarts_a_local_track() {
        let mut app = app();
        let (stop, tx) = pending(&mut app);
        app.toggle();
        assert!(stop.is_cancelled());
        assert!(tx.send(Update::Audio(Err("late".into()))).is_err());
        assert!(app.deck.active() && !app.loaded && !app.engine.is_playing());
        let (stop, tx) = pending(&mut app);
        app.leave_qq();
        assert!(stop.is_cancelled() && tx.send(Update::Audio(Err("late".into()))).is_err());
        assert!(app.deck.next.is_none() && !app.loaded);
        assert!(app.lib.history.is_empty());
    }
    #[test]
    fn an_audio_container_mismatch_never_displays_the_requested_quality() {
        let mut app = app();
        app.deck.pending = true;
        app.deck.next = Some((
            crate::qq_stream::fixture(pcm()),
            PlayingQuality {
                tier: Quality::Lossless,
                codec: "FLAC",
                containers: &["flac"],
            },
        ));
        let before = Instant::now();
        while app.deck.pending {
            app.poll_qq(&app.ctx.clone());
            assert!(before.elapsed() < Duration::from_secs(3));
            std::thread::sleep(Duration::from_millis(1));
        }
        assert_eq!(app.deck.badge(), "音质");
        assert!(!app.loaded && app.deck.actual.is_none());
        assert!(app.deck.failed.as_deref().unwrap().contains("格式"));
    }

    #[test]
    fn detail_quality_hint_uses_the_decoder_rate_and_current_tier_not_preferences() {
        let mut deck = Deck::new(Quality::Lossless);
        deck.actual = Some(tier(Quality::Standard));
        let status = quality_hint(&deck, true, Some(44100));
        assert!(status.contains("标准") && status.contains("44.1 kHz"));
        assert!(!status.contains("无损"));
        assert!(quality_hint(&deck, true, None).contains("准备播放"));
        assert!(!quality_hint(&deck, false, Some(48000)).contains("kHz"));
    }

    #[test]
    fn a_failed_quality_change_does_not_change_the_active_tier() {
        let mut app = app();
        app.loaded = true;
        app.deck.quality = Quality::Lossless;
        app.deck.actual = Some(tier(Quality::Standard));
        let (_, tx) = pending(&mut app);
        tx.send(Update::Audio(Err("无权限".to_owned())))
            .ok()
            .unwrap();
        app.poll_qq(&app.ctx.clone());
        assert_eq!(app.deck.badge(), "标准");
        assert_eq!(app.deck.failed.as_deref(), Some("无权限"));
        assert!(!app.deck.pending && app.loaded);
    }
    #[test]
    fn corrupt_quality_candidate_keeps_the_prior_tier_and_transfer() {
        let mut app = app();
        let before = Instant::now();
        app.loaded = true;
        app.deck.actual = Some(tier(Quality::Standard));
        app.deck.stream = Some(crate::qq_stream::fixture(pcm()));
        app.deck.pending = true;
        let mut bad = pcm();
        bad[12..44].fill(0);
        app.deck.next = Some((crate::qq_stream::fixture(bad), tier(Quality::High)));
        while app.deck.pending {
            assert!(before.elapsed() < Duration::from_secs(4));
            app.poll_qq(&app.ctx.clone());
            std::thread::sleep(Duration::from_millis(2));
        }
        assert!(app.deck.stream.is_some() && app.loaded && app.deck.failed.is_some());
        assert_eq!(app.deck.badge(), "标准");
        app.release_qq_audio();
        assert_eq!(app.deck.badge(), "音质");
    }

    #[test]
    fn quality_change_preserves_early_local_lyrics_and_the_late_word_upgrade() {
        let mut app = app();
        let _ = app.deck.words.select("fixture");
        let (stop, tx) = app.deck.words.fixture();
        let local = Line {
            text: "测试".into(),
            time: 2.,
            translation: "示例".into(),
            ..Default::default()
        };
        let delivery = |row: Line, source| song_words::Delivery {
            rows: vec![row],
            source,
        };
        tx.send(delivery(local.clone(), "本地")).ok().unwrap();
        app.poll_qq(&app.ctx.clone());
        assert!(app.deck.words_loading() && app.lines[0].words.is_empty());
        let (audio, old) = pending(&mut app);
        app.cancel_qq_load();
        assert!(audio.is_cancelled() && !stop.is_cancelled());
        assert!(old.send(Update::Audio(Err("late".into()))).is_err());
        let (_, new_audio) = pending(&mut app);
        drop(new_audio);
        app.poll_qq(&app.ctx.clone());
        assert!(app.deck.words_loading() && app.deck.words.action().is_none());
        tx.send(delivery(
            Line {
                words: vec![(2., "测".into()), (2.3, "试".into())],
                ..local
            },
            "本地 · QQ 音乐逐字",
        ))
        .ok()
        .unwrap();
        drop(tx);
        app.poll_qq(&app.ctx.clone());
        assert!(!app.deck.words_loading() && app.deck.words.action().is_none());
        assert_eq!(app.lines[0].translation, "示例");
        assert_eq!(app.lines[0].words[1].0, 2.3);
        assert_eq!(app.deck.words.label(), "本地 · QQ 音乐逐字");
    }
    #[test]
    fn word_upgrade_waits_for_the_next_line_instead_of_rewinding_the_sung_prefix() {
        let mut app = app();
        let _ = app.deck.words.select("fixture");
        let (_, tx) = app.deck.words.fixture();
        let plain = |text: &str, time: f32| Line {
            text: text.into(),
            time,
            ..Default::default()
        };
        let words = |text: &[(&str, f32, f32)], time: f32| Line {
            words: text
                .iter()
                .map(|(part, start, _)| (*start, (*part).into()))
                .collect(),
            word_ends: text.iter().map(|(_, _, end)| Some(*end)).collect(),
            ..plain(
                &text.iter().map(|(part, _, _)| *part).collect::<String>(),
                time,
            )
        };
        tx.send(song_words::Delivery {
            rows: vec![plain("第一句", 1.), plain("第二句", 5.)],
            source: "本地",
        })
        .ok()
        .unwrap();
        app.poll_qq(&app.ctx.clone());
        assert_eq!(app.lines.len(), 2);
        assert!(app.lines[0].words.is_empty());
        app.resume_at = 2.;
        tx.send(song_words::Delivery {
            rows: vec![
                words(&[("第", 1., 1.4), ("一", 1.4, 1.8), ("句", 1.8, 2.4)], 1.),
                words(&[("第", 5., 5.4), ("二", 5.4, 5.8), ("句", 5.8, 6.4)], 5.),
            ],
            source: "本地 · QQ 音乐逐字",
        })
        .ok()
        .unwrap();
        drop(tx);
        app.poll_qq(&app.ctx.clone());
        assert!(app.lines[0].words.is_empty());
        assert_eq!(app.deck.words.label(), "逐行 · 本地");
        app.resume_at = 5.;
        app.poll_qq(&app.ctx.clone());
        assert_eq!(app.lines[0].words.len(), 3);
        assert_eq!(app.deck.words.label(), "本地 · QQ 音乐逐字");
    }
    #[test]
    fn cancelled_buffer_discards_automatic_timing_but_allows_retry() {
        let mut app = app();
        let _ = app.deck.words.select("fixture");
        let (stop, _) = app.deck.words.fixture();
        let (audio, _) = pending(&mut app);
        app.toggle();
        assert!(audio.is_cancelled() && stop.is_cancelled());
        assert!(app.deck.words.should_load());
    }
    #[test]
    fn manual_lyrics_win_over_late_replies_and_are_not_saved_to_local_files() {
        let mut app = app();
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("text.lrc");
        fs::write(&p, "[00:01.00]测试第一行\n[00:03.00]测试第二行\n").unwrap();
        let (stop, tx) = app.deck.words.fixture();
        app.attach_qq_words(&p);
        assert!(stop.is_cancelled());
        assert!(
            tx.send(song_words::Delivery {
                rows: vec![],
                source: "QQ 音乐",
            })
            .is_err()
        );
        app.poll_qq(&app.ctx.clone());
        assert_eq!(app.lines.len(), 2);
        assert!(app.lib.tracks[0].lyric_file.is_none());
        assert!(!app.preferences().to_string().contains("text.lrc"));
    }
    fn wait_for_audio(app: &mut App, ready: impl Fn(&mut App) -> bool) {
        let ctx = app.ctx.clone();
        let start = Instant::now();
        loop {
            app.poll_qq(&ctx);
            assert!(
                app.engine.error().is_none() && app.deck.failed.is_none(),
                "audio error: {:?} {:?}",
                app.engine.error(),
                app.deck.failed
            );
            assert!(
                app.engine.take_output_warning().is_none(),
                "output device failed"
            );
            if ready(app) {
                return;
            }
            assert!(
                start.elapsed() < Duration::from_secs(8),
                "timeout, loaded={} pos={} rate={:?}",
                app.loaded,
                app.position(),
                app.engine.source_rate()
            );
            std::thread::sleep(Duration::from_millis(8));
        }
    }

    #[test]
    #[ignore = "uses real audio output muted, synthetic non-musical PCM only"]
    fn native_transport_muted_changes_quality_while_paused_and_seeks_in_both_directions() {
        let mut app = app();
        let ctx = app.ctx.clone();
        app.deck.pending = true;
        app.deck.next = Some((crate::qq_stream::fixture(pcm()), tier(Quality::Standard)));
        wait_for_audio(&mut app, |a| {
            a.loaded && a.engine.is_playing() && a.position() > 0.12
        });
        app.toggle();
        assert!(!app.engine.is_playing());
        app.seek(3.25);
        assert!((app.position() - 3.25).abs() < 0.1);
        app.deck.pending = true;
        app.deck.next = Some((crate::qq_stream::fixture(pcm()), tier(Quality::Lossless)));
        wait_for_audio(&mut app, |a| !a.deck.pending);
        assert_eq!(app.deck.badge(), "无损");
        wait_for_audio(&mut app, |a| a.engine.source_rate().is_some());
        assert_eq!(app.engine.source_rate(), Some(8000));
        assert!(quality_hint(&app.deck, app.loaded, app.engine.source_rate()).ends_with("8 kHz"));
        assert!(!app.engine.is_playing());
        let paused = app.position();
        std::thread::sleep(Duration::from_millis(140));
        assert_eq!(paused, app.position());
        assert!((paused - 3.25).abs() < 0.1);
        app.toggle();
        wait_for_audio(&mut app, |a| a.position() > 3.4);
        app.seek(1.);
        wait_for_audio(&mut app, |a| a.position() > 1.1 && a.position() < 2.);
        assert_eq!(app.preferences()["seconds"], 42.);
        app.tick(&ctx);
        assert!(app.lib.history.is_empty());
        app.leave_qq();
        assert!(!app.engine.is_playing() && !app.deck.active());
        println!(
            "native PCM clock={paused:.2}s pause preserved, seek both directions, source changed"
        );
    }

    // The output must be seekable so FFmpeg writes the sample count back
    // into STREAMINFO. Both files live under the project's test directory.
    fn encode_flac(work: &Path, rate: u32, bits: u32) -> Vec<u8> {
        use std::process::{Command, Stdio};
        let exe = std::env::var_os("LUMA_TEST_FFMPEG").unwrap_or_else(|| "ffmpeg".into());
        let mut cmd = Command::new(exe);
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
        }
        let name = format!("fixture-{rate}.flac");
        let mut child = cmd
            .current_dir(work)
            .env("TMP", work)
            .env("TEMP", work)
            .env("TMPDIR", work)
            .env_remove("FFREPORT")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .args(["-nostdin", "-hide_banner", "-v", "error", "-xerror", "-n"])
            .args(["-protocol_whitelist", "file"])
            .args(["-f", "wav", "-i", "fixture.wav"])
            .args(["-map", "0:a:0", "-map_metadata", "-1", "-ac", "2", "-ar"])
            .arg(rate.to_string())
            .args(["-c:a", "flac", "-sample_fmt"])
            .arg(if bits == 16 { "s16" } else { "s32" })
            .arg("-bits_per_raw_sample")
            .arg(bits.to_string())
            .args(["-threads", "1", "-f", "flac", "-protocol_whitelist", "file"])
            .arg(&name)
            .spawn()
            .expect("install FFmpeg on PATH or set LUMA_TEST_FFMPEG to its executable");
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            if let Some(status) = child.try_wait().unwrap() {
                assert!(
                    status.success(),
                    "FFmpeg failed at {bits} bit / {rate} Hz: {status}"
                );
                break;
            }
            if Instant::now() >= deadline {
                let _ = child.kill();
                let _ = child.wait();
                panic!("FFmpeg timeout at {bits} bit / {rate} Hz");
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let data = fs::read(work.join(name)).unwrap();
        assert!(data.len() > 32 * 1024 && data.starts_with(b"fLaC"));
        assert_eq!(data[4] & 0x7f, 0); // STREAMINFO
        assert_eq!(&data[5..8], &[0, 0, 34]);
        let fields = u64::from_be_bytes(data[18..26].try_into().unwrap());
        assert_eq!(fields >> 44, u64::from(rate));
        assert_eq!(((fields >> 41) & 7) + 1, 2);
        assert_eq!(((fields >> 36) & 31) + 1, u64::from(bits));
        assert_eq!(fields & ((1u64 << 36) - 1), u64::from(rate) * 10);
        data
    }

    #[test]
    #[ignore = "requires FFmpeg and muted audio output, only generated PCM and FLAC"]
    fn native_transport_muted_switches_pcm_to_flac_16_44k1_and_24_96k() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("checks/tmp");
        fs::create_dir_all(&root).unwrap();
        let work = tempfile::Builder::new()
            .prefix("qq-flac-")
            .tempdir_in(root)
            .unwrap();
        let mut input = pcm();
        // The first three seconds are silent. Deterministic non-musical
        // noise makes the post-seek signal observable before output gain.
        input[44..].fill(128);
        let mut rng = fastrand::Rng::with_seed(0x5f1ac);
        for value in &mut input[44 + 3 * 8000..44 + 9 * 8000] {
            *value = rng.u8(112..=144);
        }
        fs::write(work.path().join("fixture.wav"), &input).unwrap();
        let variants = [(44_100, 16, "44.1 kHz"), (96_000, 24, "96 kHz")]
            .map(|(rate, bits, label)| (rate, bits, label, encode_flac(work.path(), rate, bits)));
        drop(work);

        for (rate, bits, label, flac) in variants {
            let mut app = app();
            app.deck.quality = Quality::Standard;
            app.deck.pending = true;
            app.deck.next = Some((
                crate::qq_stream::fixture(input.clone()),
                tier(Quality::Standard),
            ));
            wait_for_audio(&mut app, |a| {
                a.loaded && a.engine.is_playing() && a.position() > 0.12
            });
            assert_eq!(app.engine.source_rate(), Some(8000));
            app.toggle();
            app.seek(3.25);
            wait_for_audio(&mut app, |a| a.engine.source_rate() == Some(8000));
            assert!(app.engine.is_paused());
            let paused = app.position();
            assert!((paused - 3.25).abs() < 0.001);

            app.deck.quality = Quality::Lossless;
            app.deck.pending = true;
            app.deck.next = Some((
                crate::qq_stream::fixture_with_mime(flac, "audio/flac"),
                PlayingQuality {
                    tier: Quality::Lossless,
                    codec: "FLAC",
                    containers: &["flac"],
                },
            ));
            wait_for_audio(&mut app, |a| {
                assert!(a.engine.is_paused() && !a.engine.is_playing());
                assert_eq!(a.position(), paused);
                !a.deck.pending && a.engine.source_rate().is_some()
            });
            assert_eq!(app.engine.source_rate(), Some(rate));
            assert_eq!(app.deck.badge(), "无损");
            let hint = quality_hint(&app.deck, app.loaded, app.engine.source_rate());
            assert!(hint.contains("FLAC") && hint.ends_with(label));
            std::thread::sleep(Duration::from_millis(100));
            assert_eq!(app.position(), paused);
            app.toggle();
            wait_for_audio(&mut app, |a| {
                a.position() > paused + 0.15 && a.engine.analysis().energy > 0.01
            });
            assert!(app.position() < 5.);
            app.seek(1.);
            wait_for_audio(&mut app, |a| {
                a.engine.source_rate() == Some(rate) && a.position() > 1.15
            });
            assert!(app.position() < 2.5 && app.engine.analysis().energy < 0.001);
            app.seek(6.);
            wait_for_audio(&mut app, |a| {
                a.position() > 6.15 && a.engine.analysis().energy > 0.01
            });
            assert!(app.position() < 8.5 && app.engine.is_playing());
            assert_eq!(app.engine.source_rate(), Some(rate));
            assert_eq!(app.preferences()["seconds"], 42.);
            assert!(app.lib.history.is_empty());
            app.engine.stop();
            app.release_qq_audio();
            println!("muted PCM to FLAC {bits} bit / {rate} Hz, pause and two seeks verified");
        }
    }
}
