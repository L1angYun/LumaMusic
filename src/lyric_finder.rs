//! Text-only lyric finder. A lookup requires a deliberate click on a named source.
//! No audio, library paths or account material ever leave the player here.
use super::*;
use crate::{
    library::{QqList, QqSong},
    lyric_sources::{self, Candidate, Lyrics},
    qq_share::Share,
    qqmeta::Hit,
};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

const AMLL: &str = "https://github.com/amll-dev/amll-ttml-db";
const LRCLIB: &str = "https://lrclib.net/";
type QqKey = (String, Option<u64>);

enum LookupError {
    Missing(QqKey),
    Message(String),
}
impl From<String> for LookupError {
    fn from(message: String) -> Self {
        Self::Message(message)
    }
}
impl From<&str> for LookupError {
    fn from(message: &str) -> Self {
        Self::Message(message.to_owned())
    }
}

enum Choices {
    Qq(Vec<Hit>),
    Lrc(Vec<Candidate>),
    Preview {
        raw: String,
        lines: Vec<Line>,
        source: &'static str,
        version: Box<PreviewVersion>,
    },
}
impl Choices {
    fn preview(Lyrics { raw, song }: Lyrics, source: &'static str) -> Reply {
        let lines = if source == AMLL {
            crate::ttml::parse(&raw)
        } else {
            library::parse_lrc(&raw)
        };
        if lines.is_empty() {
            return Err("没有有效的歌词行，请尝试其他版本".into());
        }
        let version = Box::new(PreviewVersion {
            summary: if song.title.is_empty() && !song.mid.is_empty() {
                format!("QQ 音乐 · {}", song.mid)
            } else {
                summary(&song.title, &song.artist, &song.album)
            },
            song,
            span: lyric_span(&lines),
            review: None,
        });
        Ok(Self::Preview {
            raw,
            lines,
            source,
            version,
        })
    }
    fn amll(key: QqKey, mut song: QqSong, active: &AtomicBool) -> Reply {
        let Some(lyrics) = lyric_sources::amll(&key.0, key.1, active)? else {
            return Err(LookupError::Missing(key));
        };
        song.mid = qq_label(&key);
        Self::preview(lyrics.with_selection(song), AMLL)
    }
}
type Reply = Result<Choices, LookupError>;

struct Pending {
    rx: Receiver<Reply>,
    active: Arc<AtomicBool>,
    status: &'static str,
}
impl Drop for Pending {
    fn drop(&mut self) {
        self.active.store(false, Ordering::Relaxed);
    }
}

struct PreviewVersion {
    song: QqSong,
    summary: String,
    span: Option<(f32, f32)>,
    review: Option<Review>,
}

// The public suggestion contains no recording length. A locally saved QQ
// playlist may know it. Never infer it from a title, a filename or the lyrics.
fn qq_duration(mid: &str, lists: &[QqList]) -> Option<f32> {
    if mid.is_empty() {
        return None;
    }
    let mut times = lists
        .iter()
        .flat_map(|list| &list.songs)
        .filter(|song| song.mid == mid && song.duration.is_finite() && song.duration > 0.)
        .map(|song| song.duration);
    let first = times.next()?;
    let (mut low, mut high) = (first, first);
    for t in times {
        low = low.min(t);
        high = high.max(t);
        if high - low > 3. {
            return None;
        }
    }
    Some(first)
}

// Count only actual timing marks, including explicit word ends outside the
// first 200 displayed rows. Companion text never contributes a timestamp.
fn lyric_span(lines: &[Line]) -> Option<(f32, f32)> {
    let mut first = f32::INFINITY;
    let mut last = f32::NEG_INFINITY;
    for line in lines {
        for seconds in std::iter::once(line.time)
            .chain(line.end)
            .chain(line.words.iter().map(|w| w.0))
            .chain(line.word_ends.iter().flatten().copied())
            .filter(|v| v.is_finite() && *v >= 0.)
        {
            first = first.min(seconds);
            last = last.max(seconds);
        }
    }
    (first <= last).then_some((first, last))
}

#[derive(Clone)]
struct Review {
    local: Track,
    generation: u64,
    timing: String,
    warning: String,
}

impl Review {
    fn current(&self, t: &Track, generation: u64) -> bool {
        let local = &self.local;
        self.generation == generation
            && local.path == t.path
            && local.lyric_file == t.lyric_file
            && local.title == t.title
            && local.artist == t.artist
            && local.album == t.album
            && local.duration.to_bits() == t.duration.to_bits()
            && local.lyric_delay_ms == t.lyric_delay_ms
    }

    fn new(version: &PreviewVersion, track: &Track, generation: u64) -> Self {
        let mut song = version.song.clone();
        let mut local = track.clone();
        // An ID-only link or an untagged recording is not a title mismatch.
        // Exclude unknown fields from the shared QQ recording comparison.
        let known_title = !song.title.trim().is_empty() && !local.title.trim().is_empty();
        if !known_title {
            song.title = "未标注".into();
            local.title.clone_from(&song.title);
        }
        let unknown_album = |a: &str| {
            matches!(
                a.trim().to_ascii_lowercase().as_str(),
                "" | "未知专辑" | "未知" | "unknown album" | "unknown" | "<unknown>"
            )
        };
        if unknown_album(&song.album) || unknown_album(&local.album) {
            song.album.clear();
            local.album.clear();
        }
        let row =
            qq::match_rows(std::slice::from_ref(&song), std::slice::from_ref(&local)).remove(0);
        let mut reasons = Vec::new();
        if row.kind == qq::MatchKind::Missing {
            let reason = if row.candidates.is_empty() {
                qq::candidate_reason(&song, &local)
            } else {
                row.reason
            };
            let reason = reason.replace("歌单", "候选");
            reasons.push(if known_title {
                reason
            } else {
                reason
                    .replace("歌名、歌手相同", "歌手相同")
                    .replace("歌名相同 · ", "")
            });
        }
        let mut timing = vec![format!("本地 {}", duration_label(track.duration))];
        if song.duration > 0. && song.duration.is_finite() {
            timing.push(format!("候选 {}", duration_label(song.duration)));
        }
        if let Some((start, end)) = version.span {
            timing.push(format!("歌词 {}–{}", clock_text(start), clock_text(end)));
            // A long intro, a short lyric or an instrumental outro says
            // nothing about recording length. Only an overrun is evidence.
            let delay = track.lyric_delay_ms as f32 / 1000.;
            if let Some(over) = time_difference(end + delay, track.duration).filter(|v| *v > 8.) {
                let adjusted = if delay == 0. { "" } else { "校时后" };
                reasons.insert(0, format!("歌词{adjusted}超出本地时长 {over:.0} 秒"));
            }
        }
        if reasons.is_empty()
            && !song.album.is_empty()
            && version_name(&song.album) != version_name(&local.album)
        {
            timing.push("专辑不同".into());
        }
        Self {
            local: track.clone(),
            generation,
            timing: timing.join(" · "),
            warning: reasons.join(" · "),
        }
    }
}

pub(super) struct Finder {
    title: String,
    artist: String,
    id: Option<QqKey>,
    album: String,
    duration: f32,
    missing: HashSet<QqKey>,
    pending: Option<Pending>,
    choices: Option<Choices>,
    previous: Option<Choices>,
    error: String,
    target: Option<PathBuf>,
    filter: String,
    replace: Option<Review>,
    generation: u64,
    direct_edit: bool,
}
impl Finder {
    pub fn new(h: Hit, t: Option<&Track>, edit: bool) -> Self {
        let numeric = h.numeric_id.filter(|n| *n > 0);
        Self {
            title: h.title,
            artist: h.artist,
            id: (!h.mid.is_empty() || numeric.is_some()).then_some((h.mid, numeric)),
            album: h.album,
            duration: t.map_or(0., |t| t.duration),
            missing: HashSet::new(),
            pending: None,
            choices: None,
            previous: None,
            error: String::new(),
            target: t.map(|t| t.path.clone()),
            filter: String::new(),
            replace: None,
            generation: 0,
            direct_edit: edit,
        }
    }
    // Each request owns a fresh channel. Dropping the receiver invalidates even
    // replies which were already queued when the user changed songs or queries.
    fn reset_results(&mut self) {
        self.pending = None;
        self.choices = None;
        self.previous = None;
        self.error.clear();
        self.replace = None;
    }
    fn back(&mut self) {
        self.pending = None;
        self.replace = None;
        self.error.clear();
        self.choices = self.previous.take();
        self.generation += 1;
    }
    fn begin_request(&mut self, status: &'static str) -> Sender<Reply> {
        if matches!(self.choices, Some(Choices::Preview { .. })) {
            self.reset_results();
        }
        self.error.clear();
        self.replace = None;
        let (tx, rx) = mpsc::channel();
        self.pending = Some(Pending {
            rx,
            active: Arc::new(AtomicBool::new(true)),
            status,
        });
        tx
    }
    fn request(
        &mut self,
        ctx: &Context,
        status: &'static str,
        work: impl FnOnce(&AtomicBool) -> Reply + Send + 'static,
    ) {
        if self.pending.is_some() {
            return;
        }
        let tx = self.begin_request(status);
        let active = self.pending.as_ref().unwrap().active.clone();
        let ctx = ctx.clone();
        if std::thread::Builder::new()
            .name("Luma lyric lookup".into())
            .spawn(move || {
                if active.load(Ordering::Relaxed) && tx.send(work(&active)).is_ok() {
                    ctx.request_repaint()
                }
            })
            .is_err()
        {
            self.pending = None;
            self.error = "未能启动查询".into();
        }
    }
    fn poll(&mut self, lists: &[QqList]) {
        use std::sync::mpsc::TryRecvError;
        let Some(pending) = self.pending.as_ref() else {
            return;
        };
        match pending.rx.try_recv() {
            Err(TryRecvError::Empty) => return,
            Err(_) => self.error = "歌词查询已中断".into(),
            Ok(Ok(mut c)) => {
                if let Choices::Preview {
                    source, version, ..
                } = &mut c
                    && *source == AMLL
                    && version.song.duration <= 0.
                    && let Some(duration) = qq_duration(&version.song.mid, lists)
                {
                    version.song.duration = duration;
                }
                self.rank(&mut c);
                // While loading a candidate the list stays available for retry.
                // A successful preview can return to it without another request.
                self.previous = self.choices.take().filter(|old| {
                    matches!(c, Choices::Preview { .. })
                        && matches!(old, Choices::Qq(_) | Choices::Lrc(_))
                });
                self.choices = Some(c);
                self.generation += 1;
            }
            Ok(Err(LookupError::Message(e))) => self.error = e,
            Ok(Err(LookupError::Missing(key))) => {
                self.missing.insert(key);
                self.error = if self.title.trim().is_empty() {
                    "AMLL 未收录该版本。填写歌名后可换版本或查 LRCLIB。"
                } else if matches!(self.choices, Some(Choices::Qq(_))) {
                    "AMLL 未收录该版本。请试试其他版本或 LRCLIB。"
                } else {
                    "AMLL 未收录该版本。可在 QQ 音乐换版本，或查 LRCLIB。"
                }
                .into();
            }
        }
        self.pending = None;
    }
    fn clear(&mut self) {
        self.id = None;
        self.album.clear();
        self.missing.clear();
        self.reset_results();
    }
    fn change_query(&mut self) {
        self.clear();
        if let Some(Share::Song(mid)) = Share::parse(&self.title) {
            // Never retain the share message, its query parameters, or an
            // artist left over from a previously selected recording.
            self.id = Some((mid, None));
            self.title.clear();
            self.artist.clear();
        }
    }
    fn amll(&mut self, ctx: &Context) {
        self.reset_results();
        if let Some(key) = self.id.clone() {
            self.missing.remove(&key);
            let song = QqSong {
                title: self.title.clone(),
                artist: self.artist.clone(),
                album: self.album.clone(),
                ..Default::default()
            };
            self.request(ctx, "正在查询 AMLL 歌词", move |active| {
                Choices::amll(key, song, active)
            });
        }
    }
    fn metadata(&mut self) -> Option<(String, String)> {
        self.reset_results();
        let title = self.title.trim().to_owned();
        let artist = self.artist.trim().to_owned();
        if !safe_input(&title) || (!artist.is_empty() && !safe_input(&artist)) {
            self.error = "请输入歌名与可选的歌手".into();
            return None;
        }
        Some((title, artist))
    }
    fn versions(&mut self, ctx: &Context) {
        let Some((title, artist)) = self.metadata() else {
            return;
        };
        let query = format!("{title} {artist}");
        self.request(ctx, "正在查找 QQ 音乐版本", move |_| {
            let [items, _, _] = crate::qqmeta::search(query.trim())
                .map_err(|_| "暂时无法查询 QQ 音乐曲目，请稍后重试")?;
            if items.is_empty() {
                Err("QQ 音乐没有匹配版本。试试只填歌名，或查 LRCLIB。".into())
            } else {
                Ok(Choices::Qq(items))
            }
        });
    }
    fn search(&mut self, ctx: &Context) {
        let Some((title, artist)) = self.metadata() else {
            return;
        };
        self.request(ctx, "正在查找 LRCLIB 版本", move |active| {
            let items = lyric_sources::search(&title, &artist, active)?;
            if items.is_empty() {
                Err("LRCLIB 没有匹配歌词。试试在 QQ 音乐选版本。".into())
            } else {
                Ok(Choices::Lrc(items))
            }
        })
    }
    // Ranking only changes display order. Never choose a recording, request its
    // lyrics or send local album/duration information during a metadata search.
    fn rank(&self, choices: &mut Choices) {
        let title = version_name(&self.title);
        let artist = artists(&self.artist);
        let album = version_name(&self.album);
        let same_album = |name: &str| !album.is_empty() && version_name(name) == album;
        let same_song = |name: &str, singer: &str| {
            (
                version_name(name) != title,
                !artist.is_empty() && artists(singer) != artist,
            )
        };
        match choices {
            Choices::Qq(items) => items.sort_by_cached_key(|h| {
                (
                    self.missing.contains(&(h.mid.clone(), h.numeric_id)),
                    same_song(&h.title, &h.artist),
                    !same_album(&h.album),
                )
            }),
            Choices::Lrc(items) => items.sort_by_cached_key(|row| {
                let delta = time_difference(row.seconds, self.duration);
                let timing = match delta {
                    Some(d) if d.abs() <= 3. => 0,
                    None => 1,
                    _ => 2,
                };
                (
                    same_song(&row.title, &row.artist),
                    timing,
                    !same_album(&row.album),
                    !row.synced,
                    delta.map(|d| (d.abs() * 1000.) as u32),
                )
            }),
            Choices::Preview { .. } => {}
        }
    }
    fn top(&mut self, ui: &mut Ui, r: Rect) {
        let x = r.left();
        let y = r.top();
        let w = r.width();
        let compact = w < 530.;
        let link = if compact { 78. } else { 94. };
        label(
            ui,
            x,
            y + 14.,
            "查找歌词",
            TYPE_SECTION,
            WEIGHT_BOLD,
            FG,
            w - 2. * link - 14.,
        );
        for (offset, title, url) in [(1., "AMLL ↗", AMLL), (0., "LRCLIB ↗", LRCLIB)] {
            if pill(
                ui,
                rect(r.right() - link - offset * (link + 8.), y, link, 31.),
                None,
                title,
                false,
            ) {
                ui.ctx().open_url(OpenUrl::new_tab(url));
            }
        }
        let hint = self
            .id
            .as_ref()
            .map(|key| format!("QQ 音乐 · {}", qq_label(key)))
            .unwrap_or_else(|| "歌名或 QQ 音乐单曲链接".into());
        let name = rect(x, y + 47., w * 0.58 - 5., 38.);
        let artist = rect(x + w * 0.58 + 5., y + 47., w * 0.42 - 5., 38.);
        let title_id = Id::new("finder-title");
        let artist_id = Id::new("finder-artist");
        let rejected = crate::qqview::reject_key_paste(ui, title_id)
            || crate::qqview::reject_key_paste(ui, artist_id);
        let a = ui.put(
            name,
            TextEdit::singleline(&mut self.title)
                .id(title_id)
                .margin(Margin::symmetric(12, 8))
                .char_limit(120)
                .hint_text(hint),
        );
        let b = ui.put(
            artist,
            TextEdit::singleline(&mut self.artist)
                .id(artist_id)
                .margin(Margin::symmetric(12, 8))
                .char_limit(120)
                .hint_text("歌手，可留空"),
        );
        if rejected
            || crate::qqview::contains_key(&self.title)
            || crate::qqview::contains_key(&self.artist)
        {
            for (id, text) in [(a.id, &mut self.title), (b.id, &mut self.artist)] {
                if crate::qqview::contains_key(text) {
                    zeroize::Zeroize::zeroize(text);
                    TextEdit::store_state(ui.ctx(), id, Default::default());
                }
            }
            self.change_query();
            self.error = "请勿在歌词搜索框中输入授权信息".into();
        } else if a.changed() || b.changed() {
            self.change_query();
        }

        let y = y + 99.;
        if let Some(pending) = &self.pending {
            ui.place(rect(x, y + 5., 24., 24.), Spinner::new().color(ACC));
            label(
                ui,
                x + 34.,
                y + 17.,
                pending.status,
                TYPE_UI,
                WEIGHT_REGULAR,
                DIM,
                w - 145.,
            );
            if pill(
                ui,
                rect(r.right() - 99., y, 99., 35.),
                None,
                "停止等待",
                false,
            ) {
                self.pending = None;
            }
            return;
        }
        let direct = self.id.is_some();
        let back = self.previous.is_some();
        let count = (2 + usize::from(direct) + usize::from(back)) as f32;
        let width = ((w + 8.) / count - 8.).min(158.);
        let slot = |n: usize| rect(x + n as f32 * (width + 8.), y, width, 35.);
        let icon = (width >= 130.).then_some(S::Search);
        if direct
            && pill(
                ui,
                slot(0),
                icon,
                if compact { "AMLL" } else { "AMLL 查歌词" },
                true,
            )
        {
            self.amll(ui.ctx());
        }
        let version = if compact {
            "QQ 版本"
        } else {
            "QQ 音乐选版本"
        };
        if pill(
            ui,
            slot(usize::from(direct)),
            if direct { None } else { icon },
            version,
            !direct,
        ) {
            self.versions(ui.ctx());
        }
        if pill(
            ui,
            slot(usize::from(direct) + 1),
            None,
            if compact { "LRCLIB" } else { "LRCLIB 搜索" },
            false,
        ) {
            self.search(ui.ctx());
        }
        if back
            && pill(
                ui,
                rect(r.right() - width, y, width, 35.),
                None,
                if compact {
                    "返回"
                } else {
                    "返回候选列表"
                },
                false,
            )
        {
            self.back();
        }
    }
    fn body(&mut self, ui: &mut Ui, r: Rect) {
        let mut choose = None;
        let mut load = None;
        let mut content = r;
        let message = if let Some(check) = &self.replace {
            match (check.local.lyric_file.is_some(), check.warning.is_empty()) {
                (true, true) => "该曲目已关联歌词，确认更换？原文件仍保留。",
                (true, false) => "版本可能不符。仍要更换歌词？原文件会保留。",
                (false, _) => "版本可能不符。仍要关联到这首歌？",
            }
        } else {
            &self.error
        };
        if !message.is_empty() {
            label(
                ui,
                r.left(),
                r.top() + 13.,
                message,
                TYPE_UI,
                WEIGHT_REGULAR,
                HEART,
                r.width(),
            );
            content.min.y += 34.;
        }
        ui.painter().rect_filled(content, 14., BASE);
        let inner = content.shrink(15.);
        let Some(data) = self.choices.as_ref() else {
            let c = inner.center();
            let (title, hint) = match self.id.as_ref() {
                Some(key) if self.missing.contains(key) => (
                    "试试其他录音版本".to_owned(),
                    "核对现场版、翻唱或专辑版，再选择歌词。",
                ),
                Some(key) => (
                    format!("QQ 音乐 · {}", qq_label(key)),
                    "AMLL 按歌曲标识查找，换版本请填歌名。",
                ),
                None => (
                    "选一个与本地歌曲相符的版本".to_owned(),
                    "可粘贴 QQ 音乐单曲链接，直接查 AMLL。",
                ),
            };
            txt(
                ui,
                c - vec2(0., 25.),
                Align2::CENTER_CENTER,
                title,
                TYPE_ROW,
                WEIGHT_MEDIUM,
                FG,
                inner.width(),
            );
            txt(
                ui,
                c + vec2(0., 9.),
                Align2::CENTER_CENTER,
                hint,
                TYPE_UI,
                WEIGHT_REGULAR,
                DIM,
                inner.width(),
            );
            txt(
                ui,
                c + vec2(0., 33.),
                Align2::CENTER_CENTER,
                "QQ 音乐与 LRCLIB 只在点击后查询歌名和歌手。",
                TYPE_META,
                WEIGHT_REGULAR,
                QUIET,
                inner.width(),
            );
            return;
        };
        ui.scope_builder(
            UiBuilder::new()
                .id_salt(("lyrics-list", self.generation))
                .max_rect(inner)
                .layout(Layout::top_down(Align::Min)),
            |ui| {
                ui.set_clip_rect(inner.intersect(ui.clip_rect()));
                ui.spacing_mut().item_spacing.y = 7.;
                if let Choices::Preview {
                    raw: _,
                    lines,
                    source,
                    version,
                } = data
                {
                    let summary = &version.summary;
                    let info = if lines.iter().any(|l| !l.words.is_empty()) {
                        "逐字"
                    } else if lines[0].time >= 0. {
                        "逐行"
                    } else {
                        "纯文本，不跟随播放"
                    };
                    let origin = if *source == AMLL { "AMLL" } else { "LRCLIB" };
                    ui.add(
                        Label::new(
                            RichText::new(format!("{origin}   ·   {info}   ·   {summary}"))
                                .color(ACC)
                                .font(font(TYPE_UI, WEIGHT_MEDIUM)),
                        )
                        .truncate(),
                    )
                    .on_hover_text(summary);
                    if let Some(check) = &version.review {
                        if !check.warning.is_empty() {
                            ui.add(
                                Label::new(
                                    RichText::new(format!("请核对版本 · {}", check.warning))
                                        .font(font(TYPE_UI, WEIGHT_MEDIUM))
                                        .color(HEART),
                                )
                                .wrap(),
                            );
                        }
                        ui.add(
                            Label::new(
                                RichText::new(&check.timing)
                                    .font(font(TYPE_META, WEIGHT_REGULAR))
                                    .color(DIM),
                            )
                            .truncate(),
                        )
                        .on_hover_text(&check.timing);
                    }
                    ui.separator();
                } else {
                    let header = match data {
                        Choices::Lrc(items) if !items.iter().any(|c| c.synced) => {
                            "LRCLIB · 仅有纯文本。可预览，或在 QQ 音乐换版本。".into()
                        }
                        Choices::Lrc(_) if self.duration > 0. => format!(
                            "LRCLIB · 本地时长 {}，请选择相近的版本",
                            clock_text(self.duration.round())
                        ),
                        Choices::Lrc(_) => "LRCLIB · 选择一个版本预览".into(),
                        _ => "QQ 音乐 · 选择一个版本查询 AMLL".into(),
                    };
                    ui.label(RichText::new(header).color(ACC));
                }
                ScrollArea::vertical()
                    .id_salt("text-choices")
                    .auto_shrink([false; 2])
                    .show(ui, |ui| {
                        if self.pending.is_some() {
                            ui.disable();
                        }
                        match data {
                            Choices::Qq(items) => {
                                for (i, h) in items.iter().enumerate() {
                                    let missing =
                                        self.missing.contains(&(h.mid.clone(), h.numeric_id));
                                    let details =
                                        summary(&h.artist, &h.album, &format!("QQ · {}", h.mid));
                                    if pick(
                                        ui,
                                        i,
                                        &h.title,
                                        &details,
                                        if missing {
                                            "未收录 · 重试"
                                        } else {
                                            "查 AMLL"
                                        },
                                        missing,
                                    ) {
                                        choose = Some(h.clone());
                                    }
                                }
                            }
                            Choices::Lrc(items) => {
                                for (i, h) in items.iter().enumerate() {
                                    let (info, mismatch) = candidate_info(h, self.duration);
                                    let details = summary(&h.artist, &h.album, "");
                                    if pick(ui, i, &h.title, &details, &info, mismatch) {
                                        load = Some(h.clone());
                                    }
                                }
                            }
                            Choices::Preview { lines, .. } => {
                                for line in lines.iter().take(200) {
                                    let text = if line.time >= 0. {
                                        format!("{}   {}", clock_text(line.time), line.text)
                                    } else {
                                        line.text.clone()
                                    };
                                    ui.label(
                                        RichText::new(text)
                                            .font(font(TYPE_ROW, WEIGHT_MEDIUM))
                                            .color(FG),
                                    );
                                    for note in [&line.translation, &line.romanization] {
                                        if !note.is_empty() {
                                            ui.label(
                                                RichText::new(note)
                                                    .font(font(TYPE_UI, WEIGHT_REGULAR))
                                                    .color(DIM),
                                            );
                                        }
                                    }
                                }
                                if lines.len() > 200 {
                                    ui.label("仅预览前 200 行，关联会保留全部内容");
                                }
                            }
                        }
                    });
            },
        );
        if let Some(h) = choose {
            // The selected version belongs to this preview only. Keep the
            // user's search text and original MID intact for back/retry.
            let key = (h.mid, h.numeric_id);
            self.missing.remove(&key);
            self.request(ui.ctx(), "正在查询 AMLL 歌词", move |active| {
                let song = QqSong {
                    title: h.title,
                    artist: h.artist,
                    album: h.album,
                    ..Default::default()
                };
                Choices::amll(key, song, active)
            });
        }
        if let Some(h) = load {
            self.request(ui.ctx(), "正在获取 LRCLIB 歌词", move |active| {
                let song = QqSong {
                    title: h.title,
                    artist: h.artist,
                    album: h.album,
                    duration: h.seconds,
                    ..Default::default()
                };
                let lyrics = lyric_sources::lrc(h.id, active)?.with_selection(song);
                Choices::preview(lyrics, LRCLIB)
            });
        }
    }
    fn index(&self, tracks: &[Track]) -> Option<usize> {
        let path = self.target.as_ref()?;
        tracks.iter().position(|t| &t.path == path)
    }
    fn select_target(&mut self, track: &Track) {
        self.filter.clear();
        if self.target.as_ref() == Some(&track.path) {
            return;
        }
        self.pending = None;
        self.replace = None;
        self.duration = track.duration;
        self.error.clear();
        if self.direct_edit {
            // A local track lookup follows the explicitly selected file, never
            // the playback index, which can advance while the dialog is open.
            self.clear();
            self.title.clone_from(&track.title);
            self.artist = query_artist(track);
            self.album.clone_from(&track.album);
        } else if self.target.is_some() && matches!(self.choices, Some(Choices::Preview { .. })) {
            // A QQ-only result may have no initial local match. Keep its preview
            // on first assignment, but never carry it across local tracks.
            self.back();
        }
        if let Some(mut choices) = self.choices.take() {
            self.rank(&mut choices);
            self.choices = Some(choices);
        }
        if let Some(mut previous) = self.previous.take() {
            self.rank(&mut previous);
            self.previous = Some(previous);
        }
        self.target = Some(track.path.clone());
        self.review(track);
    }
    fn review(&mut self, track: &Track) {
        if let Some(Choices::Preview { version, .. }) = &mut self.choices
            && version
                .review
                .as_ref()
                .is_none_or(|r| !r.current(track, self.generation))
        {
            version.review = Some(Review::new(version, track, self.generation));
        }
    }
    fn reconcile(&mut self, tracks: &[Track]) {
        if self.target.is_none() {
            return;
        }
        let Some(i) = self.index(tracks) else {
            self.reset_results();
            self.target = None;
            self.duration = 0.;
            self.error = "目标歌曲已移出曲库，请重新选择歌曲".into();
            return;
        };
        let track = &tracks[i];
        self.duration = track.duration;
        self.review(track);
        if self
            .replace
            .as_ref()
            .is_some_and(|r| !r.current(track, self.generation))
        {
            self.replace = None;
            self.error = "本地歌曲或歌词关联已改变，请重新核对".into();
        }
    }
    fn ready(&self, tracks: &[Track]) -> bool {
        self.pending.is_none()
            && matches!(self.choices, Some(Choices::Preview { .. }))
            && self.index(tracks).is_some()
    }
    fn save_preview(
        &mut self,
        tracks: &[Track],
        save: impl FnOnce(&str) -> Result<PathBuf, String>,
    ) -> Option<(usize, PathBuf)> {
        if self.pending.is_some() {
            return None;
        }
        let i = self.index(tracks)?;
        let track = &tracks[i];
        self.review(track);
        let Some(Choices::Preview { raw, version, .. }) = &self.choices else {
            return None;
        };
        let check = version.review.as_ref()?;
        let needs_confirmation = track.lyric_file.is_some() || !check.warning.is_empty();
        self.error.clear();
        let confirmed = self.replace.take();
        if confirmed
            .as_ref()
            .is_some_and(|old| !old.current(track, self.generation))
        {
            self.error = "本地歌曲或歌词关联已改变，请重新核对".into();
            return None;
        }
        if needs_confirmation && confirmed.is_none() {
            self.replace = Some(check.clone());
            return None;
        }
        // Confirmation is single-use even on write failure.
        match save(raw) {
            Ok(path) => Some((i, path)),
            Err(e) => {
                self.error = e;
                None
            }
        }
    }
    fn selector(&mut self, ui: &mut Ui, r: Rect, tracks: &[Track]) {
        if tracks.is_empty() {
            label(
                ui,
                r.left(),
                r.center().y,
                "可预览歌词，关联前请先导入本地歌曲",
                TYPE_UI,
                WEIGHT_REGULAR,
                DIM,
                r.width(),
            );
            return;
        }
        let selected = self
            .index(tracks)
            .map(|i| summary(&tracks[i].title, &tracks[i].artist, &tracks[i].album))
            .unwrap_or_else(|| "选择要关联的本地歌曲".into());
        ui.scope_builder(
            UiBuilder::new()
                .max_rect(r)
                .layout(Layout::top_down(Align::Min)),
            |ui| {
                ui.spacing_mut().interact_size.y = 36.;
                ComboBox::from_id_salt("lyric-target")
                    .width(r.width())
                    .height(225.)
                    .truncate()
                    .selected_text(RichText::new(selected).color(FG))
                    .show_ui(ui, |ui| {
                        ui.add(
                            TextEdit::singleline(&mut self.filter)
                                .char_limit(128)
                                .hint_text("筛选本地歌曲"),
                        );
                        let key = self.filter.to_lowercase();
                        for t in tracks
                            .iter()
                            .filter(|t| {
                                key.is_empty()
                                    || t.title.to_lowercase().contains(&key)
                                    || t.artist.to_lowercase().contains(&key)
                            })
                            .take(100)
                        {
                            if ui
                                .selectable_label(
                                    self.target.as_ref() == Some(&t.path),
                                    format!("{} · {} · {}", t.title, t.artist, t.album),
                                )
                                .on_hover_text(t.path.to_string_lossy())
                                .clicked()
                            {
                                self.select_target(t);
                                ui.close();
                            }
                        }
                    });
            },
        );
    }
}
fn query_artist(t: &Track) -> String {
    if matches!(t.artist.as_str(), "未知歌手" | "未知艺术家") {
        String::new()
    } else {
        t.artist.clone()
    }
}
fn safe_input(s: &str) -> bool {
    let s = s.trim();
    !s.is_empty()
        && !s.contains("://")
        && !s.contains('\\')
        && !s.starts_with('/')
        && !s.contains(":/")
        && !s.to_ascii_lowercase().contains("qmk-")
        && s.chars().count() <= 120
        && !s.chars().any(char::is_control)
}
fn qq_label(key: &QqKey) -> String {
    if !key.0.is_empty() {
        key.0.clone()
    } else {
        key.1.map(|n| n.to_string()).unwrap_or_default()
    }
}
fn summary(title: &str, artist: &str, album: &str) -> String {
    [title, artist, album]
        .into_iter()
        .map(str::trim)
        .filter(|s| !s.is_empty() && *s != "未知专辑")
        .collect::<Vec<_>>()
        .join(" · ")
}
fn version_name(s: &str) -> String {
    // Whitespace and punctuation width vary across providers. Keep Live,
    // studio, remix and other version names significant.
    s.chars()
        .filter(|c| !c.is_whitespace())
        .map(|c| match c {
            '！'..='～' => char::from_u32(c as u32 - 0xfee0).unwrap_or(c),
            _ => c,
        })
        .collect::<String>()
        .to_lowercase()
}
fn artists(s: &str) -> Vec<String> {
    let mut names = version_name(s)
        .split(['/', '、', ';', ',', '&', '|'])
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .collect::<Vec<_>>();
    names.sort_unstable();
    names
}
fn time_difference(seconds: f32, local: f32) -> Option<f32> {
    (seconds > 0. && local > 0. && seconds.is_finite() && local.is_finite())
        .then_some(seconds - local)
}
fn duration_label(seconds: f32) -> String {
    if seconds.is_finite() && seconds > 0. {
        clock_text(seconds.round())
    } else {
        "时长未知".into()
    }
}
fn candidate_info(h: &Candidate, local: f32) -> (String, bool) {
    let time = duration_label(h.seconds);
    let kind = if h.synced { "同步" } else { "文本" };
    if let Some(delta) = time_difference(h.seconds, local).filter(|d| d.abs() > 3.) {
        (format!("{kind} · {time}  {delta:+.0} 秒"), true)
    } else {
        (format!("{kind} · {time}"), false)
    }
}
fn pick(ui: &mut Ui, i: usize, title: &str, details: &str, info: &str, warning: bool) -> bool {
    let (_, slot) = ui.allocate_space(vec2(ui.available_width(), 49.));
    let b = hit(ui, slot, ("pick-line", i));
    if b.hovered() || b.has_focus() {
        ui.painter().rect_filled(slot, 8., pale(14));
    }
    let right = (slot.width() * 0.53).min(175.);
    let left = slot.width() - right - 19.;
    let center = slot.center().y;
    label(
        ui,
        slot.left() + 7.,
        center - if details.is_empty() { 0. } else { 10. },
        title,
        TYPE_ROW,
        WEIGHT_MEDIUM,
        FG,
        left,
    );
    if !details.is_empty() {
        label(
            ui,
            slot.left() + 7.,
            center + 11.,
            details,
            TYPE_META,
            WEIGHT_REGULAR,
            DIM,
            left,
        );
    }
    txt(
        ui,
        slot.right_center() - vec2(7., 0.),
        Align2::RIGHT_CENTER,
        info,
        TYPE_META,
        WEIGHT_REGULAR,
        if warning { HEART } else { ACC },
        right,
    );
    b.on_hover_text(summary(title, details, info)).clicked()
}
impl App {
    pub(super) fn find_lyrics(&mut self, i: usize) {
        if let Some(t) = self.lib.tracks.get(i) {
            let h = Hit {
                title: t.title.clone(),
                artist: query_artist(t),
                mid: String::new(),
                album_mid: String::new(),
                numeric_id: None,
                album: t.album.clone(),
            };
            self.finder = Some(Finder::new(h, Some(t), true));
        }
    }
    pub(super) fn lyrics_window(&mut self, ctx: &Context) {
        let Some(mut f) = self.finder.take() else {
            return;
        };
        f.poll(&self.lib.qq_lists);
        f.reconcile(&self.lib.tracks);
        let mut close = false;
        let mut edit = false;
        let mut bind = false;
        let response = Modal::new(Id::new("lyric-finder"))
            .backdrop_color(Color32::from_black_alpha(150))
            .frame(
                Frame::window(&ctx.style())
                    .fill(PANEL)
                    .stroke(Stroke::new(1_f32, pale(23)))
                    .corner_radius(20.)
                    .inner_margin(24.),
            )
            .show(ctx, |ui| {
                let screen = ctx.screen_rect().size();
                let margin = if screen.x < 640. {
                    vec2(60., 65.)
                } else {
                    vec2(96., 100.)
                };
                let size = (screen - margin).min(vec2(704., 630.));
                let (_, r) = ui.allocate_space(size);
                let x = r.left();
                let y = r.top();
                let bottom = r.bottom() - 38.;
                let count = if f.direct_edit { 3. } else { 2. };
                let button = ((r.width() + 8.) / count - 8.).min(110.);
                let group = (button + 8.) * count;
                let footer = if r.width() - group < 192. {
                    rect(x, bottom - 46., r.width(), 38.)
                } else {
                    rect(x, bottom, r.width() - group, 38.)
                };
                f.top(ui, rect(x, y, r.width(), 135.));
                f.body(
                    ui,
                    rect(x, y + 151., r.width(), (footer.top() - y - 168.).max(0.)),
                );
                f.selector(ui, footer, &self.lib.tracks);
                let action =
                    |n: f32| rect(r.right() - button - n * (button + 8.), bottom, button, 36.);
                if f.direct_edit {
                    edit = pill(ui, action(2.), None, "手动编辑", false);
                }
                if pill(
                    ui,
                    action(1.),
                    None,
                    if f.replace.is_some() {
                        "取消确认"
                    } else {
                        "关闭"
                    },
                    false,
                ) {
                    close = f.replace.take().is_none();
                }
                let ready = f.ready(&self.lib.tracks);
                ui.add_enabled_ui(ready, |ui| {
                    if !ready {
                        ui.set_opacity(0.4);
                    }
                    bind = pill(
                        ui,
                        action(0.),
                        None,
                        if let Some(check) = &f.replace {
                            if check.warning.is_empty() {
                                "确认换歌词"
                            } else if check.local.lyric_file.is_some() {
                                "仍要更换"
                            } else {
                                "仍要关联"
                            }
                        } else {
                            "关联歌词"
                        },
                        true,
                    ) && ready;
                });
            });
        if close || response.should_close() {
            return;
        }
        if edit && let Some(i) = f.index(&self.lib.tracks) {
            self.edit_lyrics(i);
            return;
        }
        if bind && let Some((i, path)) = f.save_preview(&self.lib.tracks, crate::lyric_store::save)
        {
            self.bind_lyrics(i, path.clone());
            if self.lib.tracks[i].lyric_file.as_ref() == Some(&path) {
                self.save_now();
                return;
            }
            f.error = "歌词已另存，未能关联。请检查文件或尝试其他版本。".into();
        }
        self.finder = Some(f);
    }
}

#[cfg(test)]
fn sample_lyrics(raw: &str) -> Lyrics {
    Lyrics {
        raw: raw.to_owned(),
        song: QqSong::default(),
    }
}

#[test]
fn invalid_source_text_and_unrelated_queries_are_ignored() {
    for s in [
        "",
        "  ",
        "https://example.test",
        "qmk-test",
        "QMK-test",
        r"E:\path\song",
        "C:/path",
        "/home/music",
    ] {
        assert!(!safe_input(s));
    }
    assert!(safe_input("甲 / 乙"));
    assert!(Choices::preview(sample_lyrics("not XML"), AMLL).is_err());
    assert!(Choices::preview(sample_lyrics("[00:02.11]测试"), LRCLIB).is_ok());
}

#[cfg(test)]
mod tests {
    use super::*;

    fn track(title: &str) -> Track {
        Track {
            title: title.into(),
            path: format!("{title}.wav").into(),
            artist: "示例".into(),
            ..Default::default()
        }
    }

    fn finder(t: Option<&Track>) -> Finder {
        Finder::new(
            Hit {
                title: "甲".into(),
                mid: String::new(),
                album_mid: String::new(),
                numeric_id: None,
                artist: "示例".into(),
                album: String::new(),
            },
            t,
            t.is_some(),
        )
    }

    fn deliver(f: &mut Finder, reply: Reply) {
        assert!(f.begin_request("示例").send(reply).is_ok());
        f.poll(&[]);
        assert!(f.pending.is_none());
    }

    fn preview(f: &mut Finder) {
        let text = format!("[00:01]{}", f.title);
        deliver(f, Choices::preview(sample_lyrics(&text), LRCLIB));
    }

    fn no_write(_: &str) -> Result<PathBuf, String> {
        panic!("must not save an unconfirmed or stale preview")
    }

    fn recording() -> Track {
        Track {
            artist: "青瓦".into(),
            album: "小镇年历".into(),
            duration: 180.,
            ..track("纸屋")
        }
    }

    fn version(title: &str, artist: &str, album: &str, seconds: f32) -> QqSong {
        QqSong {
            title: title.into(),
            artist: artist.into(),
            album: album.into(),
            duration: seconds,
            ..Default::default()
        }
    }

    fn review_for(song: QqSong, raw: &str, local: &Track) -> Review {
        let lyrics = sample_lyrics(raw).with_selection(song);
        let Ok(Choices::Preview { version, .. }) = Choices::preview(lyrics, LRCLIB) else {
            panic!("expected a valid synthetic preview");
        };
        Review::new(&version, local, 1)
    }

    #[test]
    fn obvious_recording_conflicts_use_the_selected_version_and_the_actual_target() {
        let local = recording();
        for (candidate, reason) in [
            (version("纸屋 (Live)", "青瓦", "", 0.), "现场版"),
            (version("纸屋（伴奏）", "青瓦", "", 180.), "伴奏版"),
            (
                version("纸屋", "青瓦", "小镇年历演唱会", 180.),
                "专辑版本不同",
            ),
            (version("纸屋", "红砖", "", 180.), "歌手不同"),
            (version("纸船", "青瓦", "", 180.), "歌名不同"),
            (version("纸屋", "青瓦", "", 171.), "时长差 9 秒"),
            (version("纸屋", "青瓦", "", 210.), "时长差 30 秒"),
        ] {
            let check = review_for(candidate, "[01:00]云沿屋檐拐弯", &local);
            assert!(check.warning.contains(reason), "{}", check.warning);
            assert!(!check.warning.contains("歌单"));
        }
    }

    #[test]
    fn amll_supplements_duration_once_from_consistent_exact_mid_matches() {
        let tracks = [recording()];
        let mut f = finder(tracks.first());
        let mut chosen = version("纸屋", "青瓦", "", 0.);
        chosen.mid = "qA8".into();
        let imported = |mid: &str, duration| QqSong {
            mid: mid.into(),
            duration,
            ..chosen.clone()
        };
        let mut lists = [QqList::new(
            "示例".into(),
            vec![
                imported("Qa8", 181.),
                imported("qA8", 204.),
                imported("qA8", 205.),
            ],
        )];
        assert_eq!(qq_duration("QA8", &lists), None);
        assert_eq!(qq_duration("", &lists), None);
        let lyrics = sample_lyrics(r#"<tt><body><p begin="2s">屋檐清晨</p></body></tt>"#)
            .with_selection(chosen.clone());
        assert!(
            f.begin_request("测试")
                .send(Choices::preview(lyrics, AMLL))
                .is_ok()
        );
        f.poll(&lists);
        assert!(f.save_preview(&tracks, no_write).is_none());
        assert!(f.replace.as_ref().unwrap().warning.contains("时长差 24 秒"));
        lists[0].songs.push(imported("qA8", 177.));
        assert_eq!(qq_duration("qA8", &lists), None);
    }

    #[test]
    fn partial_credits_compilations_unknown_times_or_sparse_lyrics_do_not_force_a_warning() {
        let local = recording();
        let same = version("纸屋", "青瓦 / 石阶", "精选集", 183.);
        let check = review_for(same, "[02:00]木门轻响\n[02:03]风落在台阶上", &local);
        assert!(check.warning.is_empty());
        assert!(check.timing.contains("专辑不同"));
        assert!(check.timing.contains("2:00–2:03"));
        for (song, raw) in [
            (QqSong::default(), "纯音乐"),
            (version("纸屋", "未知歌手", "", 0.), "[00:02]一小段"),
            (version("纸屋", "青瓦", "", 188.), "[03:08]淡出"),
        ] {
            assert!(review_for(song, raw, &local).warning.is_empty());
        }
        let instrumental = Track {
            title: "纸屋（纯音乐）".into(),
            ..recording()
        };
        assert!(
            review_for(
                version("纸屋（纯音乐）", "青瓦", "", 0.),
                "器乐",
                &instrumental
            )
            .warning
            .is_empty()
        );
        let unknown = Track {
            duration: 0.,
            ..recording()
        };
        assert!(
            review_for(QqSong::default(), "[08:00]一行", &unknown)
                .warning
                .is_empty()
        );
    }

    #[test]
    fn preview_checks_all_sung_word_ends_preserves_companions_and_asks_once_for_both_risks() {
        let xml = r#"<tt xmlns:m="urn:example"><body><p begin="80s">
            <span begin="80s" end="82s">小路</span><span begin="82s" end="100s">向北</span>
            <span m:role="x-translation" begin="0s" end="311s">A lane north</span>
            <span m:role="x-roman" begin="1s" end="420s">xiao lu xiang bei</span>
        </p></body></tt>"#;
        let tracks = [Track {
            duration: 90.,
            lyric_file: Some("previous.lrc".into()),
            ..recording()
        }];
        let mut f = finder(None);
        deliver(&mut f, Choices::preview(sample_lyrics(xml), AMLL));
        f.select_target(&tracks[0]);
        let Some(Choices::Preview { version, lines, .. }) = &f.choices else {
            panic!()
        };
        assert_eq!(version.span, Some((80., 100.)));
        assert_eq!(lines[0].translation, "A lane north");
        assert_eq!(lines[0].romanization, "xiao lu xiang bei");
        assert!(f.save_preview(&tracks, no_write).is_none());
        assert!(
            f.replace
                .as_ref()
                .unwrap()
                .warning
                .contains("超出本地时长 10 秒")
        );
        let saved = f.save_preview(&tracks, |raw| {
            assert_eq!(raw, xml);
            Ok("accepted.ttml".into())
        });
        assert_eq!(saved, Some((0, "accepted.ttml".into())));
        assert!(f.replace.is_none());
    }

    #[test]
    fn unbound_conflict_requires_fresh_consent_after_metadata_changes_or_a_write_error() {
        let mut tracks = [recording()];
        let mut f = finder(tracks.first());
        let data = sample_lyrics("[02:03]云落在手心").with_selection(version(
            "纸屋",
            "青瓦",
            "小镇年历",
            220.,
        ));
        deliver(&mut f, Choices::preview(data, LRCLIB));
        f.reconcile(&tracks);
        assert!(f.save_preview(&tracks, no_write).is_none());
        assert!(f.replace.as_ref().unwrap().local.lyric_file.is_none());
        tracks[0].duration = 191.;
        f.reconcile(&tracks);
        assert!(f.replace.is_none());
        assert!(f.save_preview(&tracks, no_write).is_none());
        assert!(f.replace.as_ref().unwrap().warning.contains("29 秒"));
        tracks[0].artist = "斜坡".into();
        assert!(f.save_preview(&tracks, no_write).is_none());
        assert!(f.replace.is_none());
        assert!(f.save_preview(&tracks, no_write).is_none());
        assert!(f.save_preview(&tracks, |_| Err("未写入".into())).is_none());
        assert!(f.replace.is_none());
        assert!(f.save_preview(&tracks, no_write).is_none());
        assert!(f.save_preview(&tracks, |_| Ok("new.lrc".into())).is_some());
    }

    #[test]
    fn final_marks_beyond_the_preview_limit_are_checked_with_the_tracks_existing_delay() {
        let mut text = String::new();
        for i in 0..201 {
            text.push_str(&format!("[{:02}:{:02}]格子{}\n", i / 60, i % 60, i));
        }
        let mut local = Track {
            duration: 191.,
            ..recording()
        };
        let check = review_for(QqSong::default(), &text, &local);
        assert!(check.warning.contains("超出本地时长 9 秒"));
        local.lyric_delay_ms = -2_000;
        assert!(
            review_for(QqSong::default(), &text, &local)
                .warning
                .is_empty()
        );
    }

    #[test]
    fn qq_share_discards_tracking_text_and_cancels_an_old_reply_before_a_new_search() {
        let tracks = [track("甲")];
        let mut f = finder(tracks.first());
        let tx = f.begin_request("旧版本");
        let active = f.pending.as_ref().unwrap().active.clone();
        assert!(
            tx.send(Choices::preview(sample_lyrics("[00:02]旧"), LRCLIB))
                .is_ok()
        );
        f.title = "分享：https://i2.y.qq.com/a/song/Ab42?from=example#extra".into();
        f.change_query();
        f.poll(&[]);
        assert!(!active.load(Ordering::Relaxed));
        assert_eq!(f.id, Some(("Ab42".into(), None)));
        assert!(f.title.is_empty() && f.artist.is_empty() && f.album.is_empty());
        assert!(f.metadata().is_none()); // never send an identifier to a text search
        assert!(f.save_preview(&tracks, no_write).is_none());

        f.title = "https://y.qq.com/n/ryqq/albumDetail/Ab42".into();
        f.change_query();
        assert!(f.id.is_none() && f.metadata().is_none());
        f.title = " 甲（现场） ".into();
        f.artist = " 乙 ".into();
        f.change_query();
        assert_eq!(f.metadata(), Some(("甲（现场）".into(), "乙".into())));
        assert!(f.id.is_none());
    }

    #[test]
    fn amll_misses_are_specific_to_the_requested_identifiers_and_keep_manual_choice() {
        let mut f = finder(None);
        let key = ("A1".to_owned(), None);
        f.id = Some(key.clone());
        deliver(&mut f, Err("无法连接歌词服务".into()));
        assert!(f.missing.is_empty());
        deliver(&mut f, Err(LookupError::Missing(key.clone())));
        assert!(f.error.contains("LRCLIB") && f.pending.is_none());
        let song = |mid: &str, id| Hit {
            title: "甲".into(),
            artist: "示例".into(),
            album: "乙".into(),
            mid: mid.into(),
            album_mid: String::new(),
            numeric_id: id,
        };
        deliver(
            &mut f,
            Ok(Choices::Qq(vec![
                song("A1", None),
                song("A1", Some(2)),
                song("B1", None),
            ])),
        );
        let Some(Choices::Qq(rows)) = &f.choices else {
            panic!()
        };
        assert_eq!(rows[0].numeric_id, Some(2)); // an additional identifier may still work
        assert_eq!(rows[1].mid, "B1");
        assert_eq!((rows[2].mid.clone(), rows[2].numeric_id), key);
        deliver(&mut f, Err(LookupError::Missing(("B1".into(), None))));
        assert!(matches!(f.choices, Some(Choices::Qq(_))));
        assert_eq!(f.id, Some(key));
        assert!(f.previous.is_none() && f.pending.is_none());
        f.clear();
        assert!(f.missing.is_empty() && f.id.is_none());
    }

    #[test]
    fn version_ranking_preserves_distinct_recordings_and_does_not_choose_any_of_them() {
        let tracks = [Track {
            duration: 180.,
            ..track("甲")
        }];
        let mut f = finder(tracks.first());
        f.title = "甲（Live）".into();
        f.artist = "示例 / 乙".into();
        f.album = "专辑".into();
        let row = |id, name: &str, seconds, synced| Candidate {
            id,
            title: name.into(),
            artist: "乙、示例".into(),
            album: "专辑".into(),
            seconds,
            synced,
        };
        deliver(
            &mut f,
            Ok(Choices::Lrc(vec![
                row(1, "甲", 180., true),
                row(2, "甲 (Live)", 214., true),
                row(3, "甲 (live)", 180., false),
                row(4, "甲 (LIVE)", 181., true),
                row(5, "甲 (LIVE)", 0., true),
            ])),
        );
        let Some(Choices::Lrc(rows)) = &f.choices else {
            panic!()
        };
        assert_eq!(
            rows.iter().map(|r| r.id).collect::<Vec<_>>(),
            [4, 3, 5, 2, 1]
        );
        assert_eq!(
            candidate_info(&rows[3], 180.),
            ("同步 · 3:34  +34 秒".into(), true)
        );
        assert_eq!(
            candidate_info(&rows[2], 180.),
            ("同步 · 时长未知".into(), false)
        );
        assert!(f.pending.is_none() && !f.ready(&tracks));
        assert!(f.save_preview(&tracks, no_write).is_none());
    }

    #[test]
    fn choosing_a_target_stops_an_in_flight_unmatched_qq_request() {
        let tracks = [track("甲")];
        let mut f = finder(None);
        let stale = f.begin_request("示例");
        let active = f.pending.as_ref().unwrap().active.clone();
        f.select_target(&tracks[0]);
        assert!(!active.load(Ordering::Relaxed));
        assert!(
            stale
                .send(Err(LookupError::Missing(("A1".into(), None))))
                .is_err()
        );
        f.poll(&[]);
        assert!(f.missing.is_empty() && f.error.is_empty());
    }

    #[test]
    fn failed_interrupted_and_cancelled_requests_never_revive_a_previous_preview() {
        let tracks = [track("甲")];
        let mut f = finder(tracks.first());
        preview(&mut f);
        assert!(f.ready(&tracks));
        deliver(&mut f, Err("查询失败".into()));
        assert!(!f.ready(&tracks));
        assert!(f.save_preview(&tracks, no_write).is_none());
        preview(&mut f);
        drop(f.begin_request("示例"));
        f.poll(&[]);
        assert!(!f.ready(&tracks));
        assert!(f.save_preview(&tracks, no_write).is_none());
        preview(&mut f);
        let stale = f.begin_request("示例");
        f.pending = None;
        assert!(
            stale
                .send(Choices::preview(sample_lyrics("旧"), LRCLIB))
                .is_err()
        );
        assert!(f.save_preview(&tracks, no_write).is_none());
        preview(&mut f);
        f.title.clear();
        f.search(&Context::default()); // invalid input must fail before a worker starts
        assert!(f.pending.is_none() && !f.ready(&tracks));
    }

    #[test]
    fn failed_candidate_and_back_both_keep_the_results_for_retry() {
        let tracks = [track("甲")];
        let mut f = finder(tracks.first());
        let row = Candidate {
            id: 10,
            title: "甲".into(),
            artist: "示例".into(),
            album: "乙".into(),
            seconds: 12.,
            synced: true,
        };
        deliver(&mut f, Ok(Choices::Lrc(vec![row])));
        deliver(&mut f, Err("该版本不可用".into()));
        assert!(matches!(&f.choices, Some(Choices::Lrc(items)) if items[0].id == 10));
        preview(&mut f);
        assert!(f.ready(&tracks));
        f.back();
        assert!(matches!(&f.choices, Some(Choices::Lrc(items)) if items[0].id == 10));
        assert!(f.error.is_empty() && !f.ready(&tracks));
        preview(&mut f);
        assert!(f.ready(&tracks));
    }

    #[test]
    fn new_target_drops_queued_replies_and_reordering_keeps_the_original_path() {
        let mut tracks = [track("甲"), track("乙")];
        let mut f = finder(tracks.first());
        let pending = f.begin_request("示例");
        assert!(
            pending
                .send(Choices::preview(sample_lyrics("旧"), LRCLIB))
                .is_ok()
        );
        f.select_target(&tracks[1]);
        f.poll(&[]);
        assert_eq!(f.title, "乙");
        assert!(!f.ready(&tracks));
        assert!(f.save_preview(&tracks, no_write).is_none());
        preview(&mut f);
        tracks.swap(0, 1);
        f.reconcile(&tracks);
        let (i, _) = f
            .save_preview(&tracks, |raw| {
                assert_eq!(raw, "[00:01]乙");
                Ok("new.lrc".into())
            })
            .unwrap();
        assert_eq!(tracks[i].title, "乙");
        f.reconcile(&tracks[1..]);
        assert!(f.target.is_none() && !f.ready(&tracks));
        assert!(f.save_preview(&tracks, no_write).is_none());
    }

    #[test]
    fn unmatched_qq_preview_can_be_assigned_once_but_not_carried_between_songs() {
        let tracks = [track("甲"), track("乙")];
        let mut f = finder(None);
        preview(&mut f);
        assert!(!f.ready(&tracks));
        f.select_target(&tracks[0]);
        assert!(f.ready(&tracks));
        f.select_target(&tracks[1]);
        assert!(f.save_preview(&tracks, no_write).is_none());
        assert!(!f.ready(&tracks));
    }

    #[test]
    fn replacement_consent_is_bound_to_track_file_and_preview_and_consumed_on_failure() {
        let mut tracks = [track("甲"), track("乙")];
        for t in &mut tracks {
            t.lyric_file = Some("first.lrc".into());
        }
        let mut f = finder(tracks.first());
        preview(&mut f);
        assert!(f.save_preview(&tracks, no_write).is_none());
        assert!(f.replace.is_some());
        tracks[0].lyric_file = Some("changed.lrc".into());
        f.reconcile(&tracks);
        assert!(f.replace.is_none());
        assert!(f.save_preview(&tracks, no_write).is_none());
        preview(&mut f);
        assert!(f.replace.is_none());
        assert!(f.save_preview(&tracks, no_write).is_none());
        f.select_target(&tracks[1]);
        assert!(f.replace.is_none());
        preview(&mut f);
        assert!(f.save_preview(&tracks, no_write).is_none());
        assert!(
            f.save_preview(&tracks, |_| Err("写入失败".into()))
                .is_none()
        );
        assert_eq!(f.error, "写入失败");
        assert!(f.replace.is_none());
        assert!(f.save_preview(&tracks, no_write).is_none());
        let saved = f.save_preview(&tracks, |_| Ok("new.lrc".into()));
        assert_eq!(saved, Some((1, PathBuf::from("new.lrc"))));
        assert!(f.replace.is_none());
    }
}
