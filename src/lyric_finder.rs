//! Text-only lyric finder. A lookup requires a deliberate click on a named source.
//! No audio, library paths or account material ever leave the player here.
use super::*;
use crate::{
    lyric_sources::{self, Candidate},
    qqmeta::Hit,
};

const AMLL: &str = "https://github.com/amll-dev/amll-ttml-db";
const LRCLIB: &str = "https://lrclib.net/";
enum Choices {
    Qq(Vec<Hit>),
    Lrc(Vec<Candidate>),
    Preview {
        raw: String,
        lines: Vec<Line>,
        source: &'static str,
        summary: String,
    },
}
impl Choices {
    fn preview(raw: String, summary: String, source: &'static str) -> Result<Self, String> {
        let lines = if source == AMLL {
            crate::ttml::parse(&raw)
        } else {
            library::parse_lrc(&raw)
        };
        if lines.is_empty() {
            return Err("没有有效的歌词行，请尝试其他版本".into());
        }
        Ok(Self::Preview {
            raw,
            lines,
            source,
            summary,
        })
    }
}
type Reply = Result<Choices, String>;

#[derive(PartialEq, Eq)]
struct Replacement {
    target: PathBuf,
    original: PathBuf,
    generation: u64,
}

pub(super) struct Finder {
    title: String,
    artist: String,
    id: Option<(String, Option<u64>)>,
    pending: Option<Receiver<Reply>>,
    choices: Option<Choices>,
    previous: Option<Choices>,
    error: String,
    target: Option<PathBuf>,
    filter: String,
    replace: Option<Replacement>,
    generation: u64,
    direct_edit: bool,
}
impl Finder {
    pub fn new(h: Hit, t: Option<&Track>, edit: bool) -> Self {
        Self {
            title: h.title,
            artist: h.artist,
            id: (!h.mid.is_empty()).then_some((h.mid, h.numeric_id)),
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
    fn begin_request(&mut self) -> Sender<Reply> {
        if matches!(self.choices, Some(Choices::Preview { .. })) {
            self.reset_results();
        }
        self.error.clear();
        self.replace = None;
        let (tx, rx) = mpsc::channel();
        self.pending = Some(rx);
        tx
    }
    fn request(&mut self, ctx: &Context, work: impl FnOnce() -> Reply + Send + 'static) {
        if self.pending.is_some() {
            return;
        }
        let tx = self.begin_request();
        let ctx = ctx.clone();
        if std::thread::Builder::new()
            .name("Luma lyric lookup".into())
            .spawn(move || {
                if tx.send(work()).is_ok() {
                    ctx.request_repaint()
                }
            })
            .is_err()
        {
            self.pending = None;
            self.error = "未能启动查询".into();
        }
    }
    fn poll(&mut self) {
        use std::sync::mpsc::TryRecvError;
        let Some(rx) = self.pending.as_ref() else {
            return;
        };
        match rx.try_recv() {
            Err(TryRecvError::Empty) => return,
            Err(_) => self.error = "歌词查询已中断".into(),
            Ok(Ok(c)) => {
                // While loading a candidate the list stays available for retry.
                // A successful preview can return to it without another request.
                self.previous = self.choices.take().filter(|old| {
                    matches!(c, Choices::Preview { .. })
                        && matches!(old, Choices::Qq(_) | Choices::Lrc(_))
                });
                self.choices = Some(c);
                self.generation += 1;
            }
            Ok(Err(e)) => self.error = e,
        }
        self.pending = None;
    }
    fn clear(&mut self) {
        self.id = None;
        self.reset_results();
    }
    fn amll(&mut self, ctx: &Context) {
        self.reset_results();
        if let Some((mid, id)) = self.id.clone() {
            let name = if self.title.is_empty() {
                format!("QQ 音乐 · {mid}")
            } else if self.artist.is_empty() {
                self.title.clone()
            } else {
                format!("{} · {}", self.title, self.artist)
            };
            self.request(ctx, move || {
                Choices::preview(lyric_sources::amll(&mid, id)?, name, AMLL)
            })
        } else {
            let name = self.title.trim().to_owned();
            if !safe_input(&name) {
                self.error = "请输入歌曲名".into();
                return;
            }
            self.request(ctx, move || {
                let [items, _, _] = crate::qqmeta::search(&name)
                    .map_err(|_| "暂时无法查询 QQ 音乐曲目，请稍后重试")?;
                if items.is_empty() {
                    Err("QQ 音乐未匹配到曲目，试试 LRCLIB".into())
                } else {
                    Ok(Choices::Qq(items))
                }
            });
        }
    }
    fn search(&mut self, ctx: &Context) {
        self.reset_results();
        let title = self.title.trim().to_owned();
        let artist = self.artist.trim().to_owned();
        if !safe_input(&title) || (!artist.is_empty() && !safe_input(&artist)) {
            self.error = "请输入歌名与可选的歌手".into();
            return;
        }
        self.request(ctx, move || {
            let items = lyric_sources::search(&title, &artist)?;
            if items.is_empty() {
                Err("LRCLIB 没有匹配的版本".into())
            } else {
                Ok(Choices::Lrc(items))
            }
        })
    }
    fn top(&mut self, ui: &mut Ui, r: Rect) {
        let x = r.left();
        let y = r.top();
        let w = r.width();
        label(ui, x, y + 14., "查找歌词", 22., 2, FG, 130.);
        let mut amll = false;
        let mut search = false;
        let mut source = None;
        if pill(
            ui,
            rect(r.right() - 198., y, 94., 31.),
            None,
            "AMLL ↗",
            false,
        ) {
            source = Some(AMLL);
        }
        if pill(
            ui,
            rect(r.right() - 94., y, 94., 31.),
            None,
            "LRCLIB ↗",
            false,
        ) {
            source = Some(LRCLIB);
        }
        if let Some(origin) = source {
            ui.ctx().open_url(OpenUrl::new_tab(origin));
        }
        ui.add_enabled_ui(self.pending.is_none(), |ui| {
            let name = rect(x, y + 47., w * 0.55 - 6., 38.);
            let artist = rect(x + w * 0.55 + 6., y + 47., w * 0.45 - 6., 38.);
            let a = ui.put(
                name,
                TextEdit::singleline(&mut self.title)
                    .id_salt("finder-title")
                    .margin(Margin::symmetric(12, 8))
                    .char_limit(120)
                    .hint_text("歌名"),
            );
            let b = ui.put(
                artist,
                TextEdit::singleline(&mut self.artist)
                    .id_salt("finder-artist")
                    .margin(Margin::symmetric(12, 8))
                    .char_limit(120)
                    .hint_text("歌手，可留空"),
            );
            if a.changed() || b.changed() {
                self.clear()
            }
            let desc = if self.id.is_some() {
                "AMLL 逐字歌词"
            } else {
                "在 QQ 音乐选版本"
            };
            amll = pill(ui, rect(x, y + 99., 166., 35.), Some(S::Search), desc, true);
            search = pill(
                ui,
                rect(x + 177., y + 99., 149., 35.),
                None,
                "LRCLIB 搜索",
                false,
            );
        });
        if amll {
            self.amll(ui.ctx());
        }
        if search {
            self.search(ui.ctx());
        }
        if self.pending.is_some() {
            ui.place(
                rect(x + 345., y + 105., 24., 24.),
                Spinner::new().color(ACC),
            );
            if pill(
                ui,
                rect(r.right() - 104., y + 99., 104., 34.),
                None,
                "停止等待",
                false,
            ) {
                self.pending = None;
            }
        } else if self.previous.is_some()
            && pill(
                ui,
                rect(r.right() - 122., y + 99., 122., 34.),
                None,
                "返回候选列表",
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
        let message = if self.replace.is_some() {
            "该曲目已关联歌词，确认更换？原文件仍保留。"
        } else {
            &self.error
        };
        if !message.is_empty() {
            label(
                ui,
                r.left(),
                r.top() + 13.,
                message,
                14.,
                0,
                HEART,
                r.width(),
            );
            content.min.y += 34.;
        }
        ui.painter().rect_filled(content, 14., BASE);
        let inner = content.shrink(15.);
        let Some(data) = self.choices.as_ref() else {
            let c = inner.center();
            txt(
                ui,
                c - vec2(0., 25.),
                Align2::CENTER_CENTER,
                if self.id.is_some() {
                    "按 QQ 歌曲标识查找逐字歌词"
                } else {
                    "先选择歌曲版本"
                },
                17.,
                1,
                FG,
                inner.width(),
            );
            txt(
                ui,
                c + vec2(0., 9.),
                Align2::CENTER_CENTER,
                "AMLL 按标识查询，LRCLIB 按歌名和歌手查询。",
                14.,
                0,
                DIM,
                inner.width(),
            );
            txt(
                ui,
                c + vec2(0., 33.),
                Align2::CENTER_CENTER,
                "点击后只发送所选来源需要的信息。",
                13.,
                0,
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
                    summary,
                } = data
                {
                    let info = if lines.iter().any(|l| !l.words.is_empty()) {
                        "逐字"
                    } else if lines[0].time >= 0. {
                        "逐行"
                    } else {
                        "纯文本"
                    };
                    let origin = if *source == AMLL { "AMLL" } else { "LRCLIB" };
                    ui.add(
                        Label::new(
                            RichText::new(format!("{origin}   ·   {info}   ·   {summary}"))
                                .color(ACC)
                                .font(font(14., 1)),
                        )
                        .truncate(),
                    );
                    ui.separator();
                } else {
                    ui.label(
                        RichText::new(if matches!(data, Choices::Lrc(_)) {
                            "LRCLIB   ·   选择一个版本预览"
                        } else {
                            "QQ 音乐   ·   选择一个版本查询 AMLL"
                        })
                        .color(ACC),
                    );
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
                                    if pick(
                                        ui,
                                        i,
                                        &format!("{}   ·   {}", h.title, h.artist),
                                        "查逐字歌词",
                                    ) {
                                        choose = Some(h.clone());
                                    }
                                }
                            }
                            Choices::Lrc(items) => {
                                for (i, h) in items.iter().enumerate() {
                                    let summary =
                                        format!("{}   ·   {}   ·   {}", h.title, h.artist, h.album);
                                    let dur = h.seconds.round() as u64;
                                    let kind = if h.synced { "同步" } else { "文本" };
                                    if pick(
                                        ui,
                                        i,
                                        &summary,
                                        &format!("{:02}:{:02}   {kind}", dur / 60, dur % 60),
                                    ) {
                                        load = Some((h.id, summary));
                                    }
                                }
                            }
                            Choices::Preview { lines, .. } => {
                                for line in lines.iter().take(200) {
                                    ui.label(
                                        RichText::new(&line.text).font(font(17., 1)).color(FG),
                                    );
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
            self.request(ui.ctx(), move || {
                let summary = format!("{} · {}", h.title, h.artist);
                Choices::preview(lyric_sources::amll(&h.mid, h.numeric_id)?, summary, AMLL)
            });
        }
        if let Some((id, name)) = load {
            self.request(ui.ctx(), move || {
                Choices::preview(lyric_sources::lrc(id)?, name, LRCLIB)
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
        if self.direct_edit {
            // A local track lookup follows the explicitly selected file, never
            // the playback index, which can advance while the dialog is open.
            self.clear();
            self.title.clone_from(&track.title);
            self.artist = query_artist(track);
        } else if self.target.is_some() {
            // A QQ-only result may have no initial local match. Keep its preview
            // on first assignment, but never carry it across local tracks.
            self.pending = None;
            self.replace = None;
            self.error.clear();
            if matches!(self.choices, Some(Choices::Preview { .. })) {
                self.back();
            }
        }
        self.target = Some(track.path.clone());
    }
    fn reconcile(&mut self, tracks: &[Track]) {
        if self.target.is_none() {
            return;
        }
        let Some(i) = self.index(tracks) else {
            self.reset_results();
            self.target = None;
            self.error = "目标歌曲已移出曲库，请重新选择歌曲".into();
            return;
        };
        let track = &tracks[i];
        if self.replace.as_ref().is_some_and(|same| {
            same.target != track.path
                || track.lyric_file.as_ref() != Some(&same.original)
                || same.generation != self.generation
        }) {
            self.replace = None;
            self.error = "歌词关联已改变，请重新确认".into();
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
        let Some(Choices::Preview { raw, .. }) = &self.choices else {
            return None;
        };
        let i = self.index(tracks)?;
        let track = &tracks[i];
        let expected = track.lyric_file.as_ref().map(|old| Replacement {
            target: track.path.clone(),
            original: old.clone(),
            generation: self.generation,
        });
        self.error.clear();
        if self.replace.take() != expected {
            self.replace = expected;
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
                14.,
                0,
                DIM,
                r.width(),
            );
            return;
        }
        let selected = self
            .index(tracks)
            .map(|i| format!("{} · {}", tracks[i].title, tracks[i].artist))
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
    !s.trim().is_empty()
        && !s.contains("://")
        && !s.contains("qmk-")
        && s.chars().count() <= 120
        && !s.chars().any(char::is_control)
}
fn pick(ui: &mut Ui, i: usize, summary: &str, info: &str) -> bool {
    let (_, slot) = ui.allocate_space(vec2(ui.available_width(), 38.));
    let b = hit(ui, slot, ("pick-line", i));
    if b.hovered() {
        ui.painter().rect_filled(slot, 8., pale(14));
    }
    label(
        ui,
        slot.left() + 5.,
        slot.center().y,
        summary,
        15.,
        1,
        FG,
        slot.width() - 150.,
    );
    txt(
        ui,
        slot.right_center() - vec2(8., 0.),
        Align2::RIGHT_CENTER,
        info,
        14.,
        0,
        ACC,
        136.,
    );
    b.on_hover_text(summary).clicked()
}
impl App {
    pub(super) fn find_lyrics(&mut self, i: usize) {
        if let Some(t) = self.lib.tracks.get(i) {
            let h = Hit {
                title: t.title.clone(),
                artist: query_artist(t),
                mid: String::new(),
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
        f.reconcile(&self.lib.tracks);
        f.poll();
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
                let size = (ctx.screen_rect().size() - vec2(96., 100.)).min(vec2(704., 630.));
                let (_, r) = ui.allocate_space(size);
                let x = r.left();
                let y = r.top();
                f.top(ui, rect(x, y, r.width(), 135.));
                f.body(ui, rect(x, y + 151., r.width(), r.height() - 211.));
                let bottom = r.bottom() - 38.;
                let space = if f.direct_edit { 359. } else { 247. };
                f.selector(
                    ui,
                    rect(x, bottom, r.width() - space, 38.),
                    &self.lib.tracks,
                );
                if f.direct_edit {
                    edit = pill(
                        ui,
                        rect(r.right() - 346., bottom, 106., 36.),
                        None,
                        "手动编辑",
                        false,
                    );
                }
                if pill(
                    ui,
                    rect(r.right() - 228., bottom, 88., 36.),
                    None,
                    if f.replace.is_some() {
                        "取消更换"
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
                        rect(r.right() - 128., bottom, 128., 36.),
                        None,
                        if f.replace.is_some() {
                            "确认换歌词"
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

#[test]
fn invalid_source_text_and_unrelated_queries_are_ignored() {
    for s in ["", "  ", "https://example.test", "qmk-test"] {
        assert!(!safe_input(s));
    }
    assert!(Choices::preview("not XML".into(), "test".into(), AMLL).is_err());
    assert!(Choices::preview("[00:02.11]测试".into(), "test".into(), LRCLIB).is_ok());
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
                numeric_id: None,
                artist: "示例".into(),
                album: String::new(),
            },
            t,
            t.is_some(),
        )
    }

    fn deliver(f: &mut Finder, reply: Reply) {
        assert!(f.begin_request().send(reply).is_ok());
        f.poll();
        assert!(f.pending.is_none());
    }

    fn preview(f: &mut Finder) {
        let text = format!("[00:01]{}", f.title);
        deliver(f, Choices::preview(text, "示例".into(), LRCLIB));
    }

    fn no_write(_: &str) -> Result<PathBuf, String> {
        panic!("must not save an unconfirmed or stale preview")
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
        drop(f.begin_request());
        f.poll();
        assert!(!f.ready(&tracks));
        assert!(f.save_preview(&tracks, no_write).is_none());
        preview(&mut f);
        let stale = f.begin_request();
        f.pending = None;
        assert!(
            stale
                .send(Choices::preview("旧".into(), "旧".into(), LRCLIB))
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
        let pending = f.begin_request();
        assert!(
            pending
                .send(Choices::preview("旧".into(), "旧".into(), LRCLIB))
                .is_ok()
        );
        f.select_target(&tracks[1]);
        f.poll();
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
