use super::*;
use crate::{lyric_clock, lyric_store};
use egui::text::{CCursor, CCursorRange};

#[path = "lyric_alignment.rs"]
mod alignment;
use alignment::{Action, Alignment};

const LIMIT_MS: i32 = 30_000;
const MAX_BYTES: usize = 2 * 1024 * 1024;

pub(super) struct Editor {
    index: usize,
    audio: PathBuf,
    original_link: Option<PathBuf>,
    original: String,
    original_delay: i32,
    text: String,
    delay: i32,
    error: Option<String>,
    confirm: bool,
    focus: bool,
    reveal: bool,
    alignment: Option<Alignment>,
}

enum Edit {
    Load(String),
    Stamp(String),
    Undo,
    Redo,
}

fn text_id() -> Id {
    Id::new("luma-lyric-edit-text")
}

fn reset_input(ctx: &Context) {
    ctx.memory_mut(|m| m.surrender_focus(text_id()));
    let mut state = egui::text_edit::TextEditState::default();
    state.set_undoer(egui::util::undoer::Undoer::with_settings(
        egui::util::undoer::Settings {
            max_undos: 24,
            ..Default::default()
        },
    ));
    state.store(ctx, text_id());
}

fn load_source(track: &Track) -> Result<String, String> {
    let mut error = None;
    if let Some(path) = &track.lyric_file {
        match lyric_store::read(path) {
            Ok(text) => return Ok(text),
            Err(e) => error = Some(e),
        }
    }
    let mut appended = track.path.as_os_str().to_owned();
    appended.push(".lrc");
    for file in [
        track.path.with_extension("ttml"),
        track.path.with_extension("qrc"),
        track.path.with_extension("lrc"),
        PathBuf::from(appended),
    ] {
        if track.lyric_file.as_ref() != Some(&file) && file.is_file() {
            match lyric_store::read(&file) {
                Ok(text) => return Ok(text),
                Err(e) => error = Some(e),
            }
        }
    }
    if let Some(text) = lyric_store::embedded(&track.path) {
        return Ok(text);
    }
    error.map_or_else(|| Ok(String::new()), Err)
}

fn clock(seconds: f32) -> String {
    let ticks = (seconds.max(0.) * 100.).round() as u64;
    format!(
        "{:02}:{:02}.{:02}",
        ticks / 6000,
        ticks / 100 % 60,
        ticks % 100
    )
}

fn lrc_offset(text: &str) -> Result<i32, String> {
    let text = text.trim_start_matches('\u{feff}').trim_start();
    let mut offset = None;
    if text.starts_with('<') {
        return Err("XML 歌词请直接编辑原文或调整整首歌的时间".into());
    }
    for line in text.split(['\r', '\n']) {
        let Some((head, _)) = line
            .trim_start()
            .strip_prefix('[')
            .and_then(|s| s.split_once(']'))
        else {
            continue;
        };
        if let Some((a, b)) = head.split_once(',')
            && a.trim().parse::<u32>().is_ok()
            && b.trim().parse::<u32>().is_ok()
        {
            return Err("逐字 QRC 请直接编辑原文或调整整首歌的时间".into());
        }
        if offset.is_none()
            && let Some((key, value)) = line
                .trim()
                .strip_prefix('[')
                .and_then(|s| s.strip_suffix(']'))
                .and_then(|s| s.split_once(':'))
            && key.trim().eq_ignore_ascii_case("offset")
        {
            offset = value.trim().parse::<i32>().ok();
        }
    }
    Ok(offset.unwrap_or(0))
}

fn lrc_mark(text: &str, position: f32, delay: i32) -> Result<String, String> {
    // The LRC parser subtracts its offset, then playback adds the per-track delay.
    let raw = lyric_clock::display(position, delay) + lrc_offset(text)? as f32 / 1000.;
    Ok(format!("[{}]", clock(raw)))
}

/// Locate the leading stamp or its insertion point. Skip metadata-only lines
/// and blank separators. A repeated chorus keeps its other timestamps.
fn stamp_range(text: &str, mut start: usize) -> Option<std::ops::Range<usize>> {
    while start < text.len() {
        let end = text[start..]
            .find(['\r', '\n'])
            .map_or(text.len(), |i| start + i);
        let mut body = text[start..end].trim_start_matches('\u{feff}').trim_start();
        while let Some((token, tail)) = body.strip_prefix('[').and_then(|s| s.split_once(']')) {
            if !token.contains(':') {
                break;
            }
            if token
                .trim_start()
                .as_bytes()
                .first()
                .is_some_and(u8::is_ascii_digit)
            {
                return Some(end - body.len()..end - tail.len());
            }
            body = tail.trim_start();
        }
        if !body.is_empty() {
            let pos = end - body.len();
            return Some(pos..pos);
        }
        start = end + 1;
    }
    None
}

/// egui counts Unicode scalar values, while string edits use byte offsets.
fn insert_mark(text: &mut String, range: CCursorRange, mark: &str) -> CCursorRange {
    let at = range.as_sorted_char_range().start;
    let mut byte = text.char_indices().nth(at).map_or(text.len(), |(i, _)| i);
    if text[..byte].ends_with('\r') && text[byte..].starts_with('\n') {
        byte -= 1;
    }
    let start = text[..byte].rfind(['\r', '\n']).map_or(0, |i| i + 1);
    let target = stamp_range(text, start).unwrap_or_else(|| {
        if !text[start..].trim().is_empty() && !text.ends_with(['\n', '\r']) {
            text.push_str(if text.contains("\r\n") { "\r\n" } else { "\n" });
        }
        text.len()..text.len()
    });
    let pos = target.start;
    text.replace_range(target, mark);
    let next = text[pos..]
        .find(['\r', '\n'])
        .and_then(|i| stamp_range(text, pos + i + 1))
        .map_or(text.len(), |r| r.start);
    CCursorRange::one(CCursor::new(text[..next].chars().count()))
}

impl Editor {
    fn open(index: usize, track: &Track) -> Self {
        let (text, error) = match load_source(track) {
            Ok(text) => (text, None),
            Err(e) => (String::new(), Some(e)),
        };
        let delay = track.lyric_delay_ms.clamp(-LIMIT_MS, LIMIT_MS);
        Self {
            index,
            audio: track.path.clone(),
            original_link: track.lyric_file.clone(),
            original: text.clone(),
            original_delay: delay,
            text,
            delay,
            error,
            confirm: false,
            focus: true,
            reveal: true,
            alignment: None,
        }
    }

    fn dirty(&self) -> bool {
        self.delay != self.original_delay || self.text_changed()
    }

    fn text_changed(&self) -> bool {
        self.text != self.original
    }

    fn adjust(&mut self, step: i32) {
        self.delay = self.delay.saturating_add(step).clamp(-LIMIT_MS, LIMIT_MS);
        self.confirm = false;
    }

    fn start_alignment(&mut self, ctx: &Context) {
        match Alignment::new(&self.text, self.delay) {
            Ok(alignment) => {
                ctx.memory_mut(|m| m.surrender_focus(text_id()));
                self.alignment = Some(alignment);
                self.error = None;
                self.confirm = false;
            }
            Err(e) => self.error = Some(e),
        }
    }

    fn finish_alignment(&mut self, ctx: &Context, apply: bool) {
        let Some(alignment) = self.alignment.take() else {
            return;
        };
        if apply && let Some(text) = alignment.into_preview() {
            self.change(ctx, Edit::Load(text));
        }
        self.focus = true;
        self.error = None;
    }

    // Programmatic edits share the TextEdit undo stack with keyboard/IME edits.
    fn change(&mut self, ctx: &Context, edit: Edit) {
        let mut state = TextEdit::load_state(ctx, text_id()).unwrap_or_default();
        let mut undo = state.undoer();
        let range = state.cursor.char_range().unwrap_or_default();
        let before = (range, self.text.clone());
        let record = matches!(&edit, Edit::Load(_) | Edit::Stamp(_));
        let updated = match edit {
            Edit::Undo => undo.undo(&before).cloned(),
            Edit::Redo => undo.redo(&before).cloned(),
            Edit::Load(text) => Some((CCursorRange::default(), text)),
            Edit::Stamp(mark) => {
                let mut text = self.text.clone();
                Some((insert_mark(&mut text, range, &mark), text))
            }
        };
        let Some(after) = updated else { return };
        if record {
            undo.add_undo(&before);
            undo.feed_state(ctx.input(|i| i.time), &after);
            undo.add_undo(&after);
        }
        state.set_undoer(undo);
        state.cursor.set_char_range(Some(after.0));
        state.store(ctx, text_id());
        self.text = after.1;
        self.error = None;
        self.confirm = false;
        self.focus = true;
        self.reveal = true;
    }

    fn load_file(&mut self, ctx: &Context) {
        if let Some(path) = rfd::FileDialog::new()
            .set_title("载入歌词原文")
            .add_filter("歌词", &["lrc", "ttml", "qrc"])
            .pick_file()
        {
            match lyric_store::read(&path) {
                Ok(text) => self.change(ctx, Edit::Load(text)),
                Err(e) => self.error = Some(e),
            }
        }
    }

    fn document(&mut self, ui: &mut Ui, bounds: Rect) {
        let id = text_id();
        if self.focus {
            ui.memory_mut(|m| m.request_focus(id));
            self.focus = false;
        }
        let active = ui.memory(|m| m.has_focus(id));
        if active {
            let mut too_large = false;
            ui.input_mut(|i| {
                i.events.retain(|event| {
                    if matches!(event, Event::Paste(s) if s.len() > MAX_BYTES) {
                        too_large = true;
                        return false;
                    }
                    true
                })
            });
            if too_large {
                self.error = Some("粘贴内容超过 2 MB，原文已保留".into());
            }
        }
        let border = if active {
            Color32::from_rgb(83, 112, 153)
        } else {
            pale(24)
        };
        ui.painter().rect(
            bounds,
            12,
            BASE,
            Stroke::new(1_f32, border),
            StrokeKind::Inside,
        );
        let inner = bounds.shrink2(vec2(15., 12.));
        let mut child = ui.new_child(
            UiBuilder::new()
                .max_rect(inner)
                .layout(Layout::top_down(Align::Min)),
        );
        child.set_clip_rect(ui.clip_rect().intersect(inner));
        ScrollArea::vertical()
            .id_salt("lyric-editor-scroll")
            .max_height(inner.height())
            .auto_shrink([false, false])
            .show(&mut child, |ui| {
                let w = (ui.available_width() - 8.).max(1.);
                let response = TextEdit::multiline(&mut self.text)
                    .id(id)
                    .frame(false)
                    .margin(0.)
                    .desired_width(w)
                    .min_size(vec2(w, inner.height()))
                    .cursor_at_end(false)
                    .font(font(16., 0))
                    .text_color(FG)
                    .hint_text("在这里粘贴歌词，或载入 LRC、TTML、明文 QRC 文件。")
                    .show(ui);
                if response.response.changed() {
                    self.confirm = false;
                    self.error = None;
                }
                if self.reveal {
                    let cursor = response
                        .state
                        .cursor
                        .char_range()
                        .unwrap_or_default()
                        .primary;
                    let caret = response
                        .galley
                        .pos_from_cursor(cursor)
                        .translate(response.galley_pos.to_vec2());
                    ui.scroll_to_rect(caret, None);
                    self.reveal = false;
                }
            });
    }
}

impl App {
    pub(super) fn edit_lyrics(&mut self, i: usize) {
        if self.lyric_editor.is_some() {
            return;
        }
        let Some(track) = self.lib.tracks.get(i) else {
            return;
        };
        reset_input(&self.ctx);
        self.lyric_editor = Some(Editor::open(i, track));
    }

    fn save_lyric_edit(&mut self, ed: &Editor) -> Result<(), String> {
        let i = ed.index;
        let Some(track) = self.lib.tracks.get(i).filter(|t| t.path == ed.audio) else {
            return Err("这首歌已移出曲库，草稿仍可复制".into());
        };
        if ed.text_changed() {
            if track.lyric_file != ed.original_link {
                return Err("歌词关联已改变，请复制草稿后重新打开编辑器".into());
            }
            let path = lyric_store::save(&ed.text)?;
            self.bind_lyrics(i, path.clone());
            if self.lib.tracks[i].lyric_file.as_ref() != Some(&path) {
                return Err("新文件已保存，但未能关联。草稿仍在编辑器中。".into());
            }
        }
        if ed.delay != ed.original_delay {
            self.lib.tracks[i].lyric_delay_ms = ed.delay;
            self.dirty = true;
            if self.current == Some(i) {
                self.karaoke = Default::default();
            }
        }
        self.say(if ed.original == ed.text {
            "已保存歌词时间调整"
        } else {
            "已保存并关联新歌词"
        });
        Ok(())
    }

    fn editor_player(&mut self, ui: &mut Ui, r: Rect, ed: &mut Editor) {
        let i = ed.index;
        if !self.lib.tracks.get(i).is_some_and(|t| t.path == ed.audio) {
            ed.error = Some("这首歌已移出曲库，草稿仍可复制".into());
            return;
        }
        let active = self.remote.is_none() && self.current == Some(i);
        let playing = active && self.engine.is_playing();
        let y = r.center().y;
        let center = pos2(r.left() + 18., y);
        let button = hit(
            ui,
            Rect::from_center_size(center, vec2(36., 36.)),
            "lyrics-play",
        );
        ui.painter()
            .circle_filled(center, 18., if button.hovered() { FG } else { ACC });
        draw(
            ui,
            center.x,
            y,
            19.,
            if playing { S::PauseFill } else { S::PlayFill },
            BASE,
        );
        let calibrating = ed.alignment.is_some();
        let space = calibrating && ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Space));
        if button
            .on_hover_text(if playing { "暂停" } else { "播放这首歌" })
            .clicked()
            || space
        {
            if active {
                self.toggle();
            } else {
                self.select(i);
            }
            if !self.loaded {
                ed.error = Some("无法播放，请检查音频文件".into());
            }
        }
        let position = if active { self.position() } else { 0. };
        let duration = if active {
            self.duration()
        } else {
            self.lib.tracks[i].duration
        };
        label(ui, r.left() + 48., y, clock(position), 15., 1, FG, 92.);
        let width = if calibrating { 84. } else { 104. };
        let right = rect(r.right() - width, y - 17., width, 34.);
        let left = right.translate(vec2(-width - 8., 0.));
        let seek = rect(r.left() + 136., y - 14., left.left() - r.left() - 210., 28.);
        if duration > 0. {
            if let Some(t) = slider(ui, seek, "lyrics-seek", position / duration, ACC, 4., true) {
                if !active {
                    self.select(i);
                }
                self.seek(t * duration);
            }
        } else {
            ui.painter()
                .rect_filled(rect(seek.left(), y - 2., seek.width(), 4.), 2, pale(45));
        }
        txt(
            ui,
            pos2(left.left() - 14., y),
            Align2::RIGHT_CENTER,
            clock_text(duration),
            13.,
            0,
            DIM,
            55.,
        );
        if calibrating {
            for (bounds, name, delta) in [(left, "−0.1 秒", -0.1), (right, "+0.1 秒", 0.1)] {
                if pill(ui, bounds, None, name, false) {
                    if active && self.loaded {
                        self.seek(position + delta);
                    } else {
                        ed.error = Some("请先播放这首歌，暂停后也可微调位置".into());
                    }
                }
            }
            return;
        }
        let hotkey = ui.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::Enter));
        if pill(ui, left, Some(S::Timer), "逐行打轴", false) || hotkey {
            if !active {
                ed.error = Some("请先播放这首歌，再插入当前时间".into());
            } else {
                match lrc_mark(&ed.text, position, ed.delay) {
                    Ok(mark) => ed.change(ui.ctx(), Edit::Stamp(mark)),
                    Err(e) => ed.error = Some(e),
                }
            }
        }
        if pill(ui, right, None, "两点校准", false) {
            ed.start_alignment(ui.ctx());
        }
    }

    fn alignment_panel(&mut self, ui: &mut Ui, bounds: Rect, ed: &mut Editor) {
        let Some(alignment) = ed.alignment.as_mut() else {
            return;
        };
        let valid = self
            .lib
            .tracks
            .get(ed.index)
            .is_some_and(|t| t.path == ed.audio);
        let active = valid && self.remote.is_none() && self.current == Some(ed.index);
        let position = (active && self.loaded).then(|| self.position());
        match alignment.show(ui, bounds, &ed.text, position, ed.error.as_deref()) {
            Some(Action::Listen(t)) if valid => {
                if !active {
                    self.select(ed.index);
                }
                self.seek(t);
                if self.loaded {
                    self.engine.resume();
                } else {
                    ed.error = Some("无法试听，请检查音频文件".into());
                }
            }
            Some(Action::Mark(which, row)) => {
                ed.error = match position {
                    Some(t) => alignment.mark(&ed.text, which, row, t).err(),
                    None => Some("请先点歌词试听，再标记这一句的开始时间".into()),
                };
            }
            Some(Action::Clear) => {
                alignment.clear();
                ed.error = None;
            }
            Some(Action::Back) => ed.finish_alignment(ui.ctx(), false),
            Some(Action::Apply) => ed.finish_alignment(ui.ctx(), true),
            _ => {}
        }
    }

    pub(super) fn lyric_dialog(&mut self, ctx: &egui::Context) {
        let Some(mut ed) = self.lyric_editor.take() else {
            return;
        };
        if !self
            .lib
            .tracks
            .get(ed.index)
            .is_some_and(|t| t.path == ed.audio)
            && let Some(i) = self.lib.tracks.iter().position(|t| t.path == ed.audio)
        {
            ed.index = i;
        }
        let caption = self
            .lib
            .tracks
            .get(ed.index)
            .filter(|t| t.path == ed.audio)
            .map(|t| format!("{}  ·  {}", t.title, t.artist))
            .unwrap_or_else(|| "已移出曲库".into());
        let screen = ctx.screen_rect().size();
        let size = vec2(
            (screen.x - 96.).clamp(520., 736.),
            (screen.y - 92.).clamp(410., 650.),
        );
        let mut close = false;
        let mut cancel = false;
        let mut save = false;
        let modal = Modal::new(Id::new("lyric-editor"))
            .backdrop_color(Color32::from_black_alpha(154))
            .frame(
                Frame::window(&ctx.style())
                    .fill(PANEL)
                    .stroke(Stroke::new(1_f32, pale(24)))
                    .inner_margin(22.)
                    .corner_radius(20.),
            )
            .show(ctx, |ui| {
                let (_, r) = ui.allocate_space(size);
                let x = r.left();
                let y = r.top();
                if ed.alignment.is_some() {
                    label(ui, x, y + 12., "两点校准", 21., 2, FG, 110.);
                    label(ui, x, y + 40., &caption, 14., 0, DIM, r.width());
                    label(
                        ui,
                        x + 114.,
                        y + 12.,
                        "点歌词提前 2 秒试听，起唱时点 A 或 B。",
                        14.,
                        0,
                        DIM,
                        r.width() - 220.,
                    );
                    self.editor_player(ui, rect(x, y + 61., r.width(), 42.), &mut ed);
                    self.alignment_panel(ui, r, &mut ed);
                    return;
                }
                label(ui, x, y + 12., "编辑歌词", 21., 2, FG, 128.);
                label(ui, x, y + 40., &caption, 14., 0, DIM, r.width() - 255.);
                if pill(
                    ui,
                    rect(r.right() - 218., y + 6., 116., 34.),
                    Some(S::Folder),
                    "载入文件",
                    false,
                ) {
                    ed.load_file(ctx);
                }
                if pill(
                    ui,
                    rect(r.right() - 92., y + 6., 92., 34.),
                    Some(S::Paste),
                    "粘贴",
                    false,
                ) {
                    ed.focus = true;
                    ctx.send_viewport_cmd(ViewportCommand::RequestPaste);
                }
                self.editor_player(ui, rect(x, y + 61., r.width(), 42.), &mut ed);
                if ed.alignment.is_some() {
                    ctx.request_discard("show lyric alignment");
                    return;
                }
                let controls_y = r.bottom() - 78.;
                label(ui, x, controls_y, "歌词时间", 14., 1, DIM, 76.);
                if pill(
                    ui,
                    rect(x + 83., controls_y - 16., 108., 32.),
                    None,
                    "提前 0.1 秒",
                    false,
                ) {
                    ed.adjust(-100);
                }
                let delay = if ed.delay == 0 {
                    "0.0 秒".into()
                } else {
                    format!("{:+.1} 秒", ed.delay as f32 / 1000.)
                };
                txt(
                    ui,
                    pos2(x + 239., controls_y),
                    Align2::CENTER_CENTER,
                    delay,
                    15.,
                    1,
                    ACC,
                    90.,
                );
                if pill(
                    ui,
                    rect(x + 287., controls_y - 16., 108., 32.),
                    None,
                    "延后 0.1 秒",
                    false,
                ) {
                    ed.adjust(100);
                }
                if icon(ui, x + 420., controls_y, 18., S::Reset, DIM, "重置歌词时间") {
                    ed.adjust(-ed.delay);
                }
                if icon(
                    ui,
                    r.right() - 58.,
                    controls_y,
                    18.,
                    S::Undo,
                    DIM,
                    "撤销  Ctrl+Z",
                ) {
                    ed.change(ctx, Edit::Undo);
                }
                if icon(
                    ui,
                    r.right() - 17.,
                    controls_y,
                    18.,
                    S::Redo,
                    DIM,
                    "重做  Ctrl+Y",
                ) {
                    ed.change(ctx, Edit::Redo);
                }
                ed.document(
                    ui,
                    Rect::from_min_max(pos2(x, y + 115.), pos2(r.right(), controls_y - 31.)),
                );
                let footer = r.bottom() - 19.;
                let primary = rect(r.right() - 116., footer - 19., 116., 38.);
                let secondary = rect(primary.left() - 114., footer - 19., 104., 38.);
                if ed.confirm {
                    label(
                        ui,
                        x,
                        footer,
                        "放弃尚未保存的修改？",
                        15.,
                        1,
                        FG,
                        r.width() - 248.,
                    );
                    if pill(ui, secondary, None, "继续编辑", false) {
                        ed.confirm = false;
                        ed.focus = true;
                    }
                    close = pill(ui, primary, None, "放弃修改", true);
                } else {
                    let hint = ed.error.as_deref().unwrap_or(if ed.text_changed() {
                        "Ctrl+Z 撤销修改。保存时另存副本，保留原文件。"
                    } else if ed.delay != ed.original_delay {
                        "只调整这首歌的歌词时间，不修改文件。"
                    } else {
                        "Ctrl+Enter 逐行打轴，回到原行可替换时间  ·  Ctrl+S 保存"
                    });
                    let hint_box = rect(x, footer - 17., r.width() - 246., 34.);
                    label(
                        ui,
                        x,
                        footer,
                        hint,
                        13.,
                        0,
                        if ed.error.is_some() { HEART } else { DIM },
                        hint_box.width(),
                    );
                    if ed.error.is_some() {
                        ui.interact(hint_box, Id::new("lyric-error"), Sense::hover())
                            .on_hover_text(hint);
                    }
                    cancel = pill(ui, secondary, None, "取消", false);
                    if ed.dirty() {
                        save = pill(
                            ui,
                            primary,
                            None,
                            if ed.text == ed.original {
                                "保存调整"
                            } else {
                                "另存并关联"
                            },
                            true,
                        ) || ui.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::S));
                    } else {
                        ui.painter().rect_filled(primary, 19, pale(12));
                        txt(
                            ui,
                            primary.center(),
                            Align2::CENTER_CENTER,
                            "保存",
                            14.,
                            1,
                            QUIET,
                            100.,
                        );
                    }
                }
            });
        // Backdrop clicks never discard a draft. Escape follows the explicit cancel flow.
        let escape = modal.is_top_modal
            && !modal.any_popup_open
            && ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape));
        if escape && ed.alignment.is_some() {
            ed.finish_alignment(ctx, false);
        } else if cancel || escape {
            if ed.dirty() {
                ed.confirm = !ed.confirm;
                ed.focus = !ed.confirm;
            } else {
                close = true;
            }
        } else if save {
            match self.save_lyric_edit(&ed) {
                Ok(()) => close = true,
                Err(e) => ed.error = Some(e),
            }
        }
        if close {
            reset_input(ctx);
        } else {
            self.lyric_editor = Some(ed);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn draft() -> Editor {
        Editor {
            index: 0,
            audio: "test.wav".into(),
            original_link: None,
            original: "甲乙".into(),
            original_delay: 0,
            text: "甲乙".into(),
            delay: 0,
            error: None,
            confirm: false,
            focus: false,
            reveal: false,
            alignment: None,
        }
    }

    #[test]
    fn unicode_selection_stamps_the_line_and_advances_across_crlf() {
        let mut text = "甲🌿乙\r\n丙丁".to_owned();
        let range = CCursorRange::two(CCursor::new(3), CCursor::new(2));
        let cursor = insert_mark(&mut text, range, "[00:01.20]");
        assert_eq!(text, "[00:01.20]甲🌿乙\r\n丙丁");
        assert_eq!(cursor.primary.index, 15);
        assert!(cursor.is_empty());
        let cursor = insert_mark(&mut text, cursor, "[00:02.00]");
        assert_eq!(text, "[00:01.20]甲🌿乙\r\n[00:02.00]丙丁");
        assert_eq!(cursor.primary.index, text.chars().count());
        insert_mark(&mut text, range, "[00:01.40]");
        assert_eq!(text, "[00:01.40]甲🌿乙\r\n[00:02.00]丙丁");
        assert_eq!(library::parse_lrc(&text).len(), 2);
    }

    #[test]
    fn sequential_marks_skip_metadata_blank_lines_and_preserve_repetitions() {
        for nl in ["\n", "\r", "\r\n"] {
            let mut text = format!("[ti:测试]{nl}甲{nl}{nl}[00:03][00:08]乙");
            let cursor = insert_mark(&mut text, CCursorRange::default(), "[00:01]");
            insert_mark(&mut text, cursor, "[00:02]");
            assert_eq!(
                text,
                format!("[ti:测试]{nl}[00:01]甲{nl}{nl}[00:02][00:08]乙")
            );
        }
        let mut text = String::new();
        let cursor = insert_mark(&mut text, CCursorRange::default(), "[00:01]");
        assert_eq!(text, "[00:01]");
        assert_eq!(cursor.primary.index, text.chars().count());
    }

    #[test]
    fn missing_link_falls_back_to_sidecar_then_original_embedded_lyrics() {
        use lofty::config::WriteOptions;
        use lofty::tag::{ItemKey, Tag, TagExt, TagType};
        use std::{fs, path::Path};

        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("checks/tmp");
        fs::create_dir_all(&root).unwrap();
        let dir = tempfile::tempdir_in(root).unwrap();
        let path = dir.path().join("sample.wav");
        let mut wav = b"RIFF\x64\x1f\0\0WAVEfmt \x10\0\0\0\x01\0\x01\0\x40\x1f\0\0\
            \x40\x1f\0\0\x01\0\x08\0data\x40\x1f\0\0"
            .to_vec();
        wav.resize(8044, 128);
        fs::write(&path, wav).unwrap();
        let original = "[offset:20]\n[00:01]<00:01>甲<00:02>乙";
        let mut tag = Tag::new(TagType::Id3v2);
        tag.insert_text(ItemKey::Lyrics, original.into());
        tag.save_to_path(&path, WriteOptions::default()).unwrap();
        let track = Track {
            path: path.clone(),
            lyric_file: Some(dir.path().join("missing.lrc")),
            ..Default::default()
        };
        fs::write(path.with_extension("ttml"), "<tt>").unwrap();
        fs::write(path.with_extension("lrc"), "[00:00]外置").unwrap();
        assert_eq!(load_source(&track).unwrap(), "[00:00]外置");
        fs::remove_file(path.with_extension("lrc")).unwrap();
        let mut editor = Editor::open(0, &track);
        assert_eq!(editor.text, original);
        assert_eq!(editor.original_link, track.lyric_file);
        editor.adjust(100);
        assert!(editor.dirty());
        assert!(!editor.text_changed());
    }

    #[test]
    fn stamp_rounds_minutes_and_accounts_for_both_offsets() {
        let metadata = "[offset:+200]\n";
        let mark = lrc_mark(metadata, 10., 500).unwrap();
        assert_eq!(mark, "[00:09.70]");
        let parsed = library::parse_lrc(&format!("{metadata}{mark}甲"));
        assert_eq!(lyric_clock::audio(parsed[0].time, 500), 10.);
        assert_eq!(lrc_mark("", 59.999, 0).unwrap(), "[01:00.00]");
        assert_eq!(lrc_mark("", 0., 500).unwrap(), "[00:00.00]");
        assert_eq!(lrc_mark("", 0., -500).unwrap(), "[00:00.50]");
        assert_eq!(
            lrc_mark("[offset:100]\n[offset:800]", 1., 0).unwrap(),
            "[00:01.10]"
        );
        assert!(lrc_mark("<tt/>", 3., 0).is_err());
        assert!(lrc_mark("[1,200]甲(1,200)", 3., 0).is_err());
    }

    #[test]
    fn time_adjustment_clamps_and_reset_keeps_document_unchanged() {
        let mut ed = draft();
        ed.adjust(100);
        assert_eq!(ed.delay, 100);
        assert!(ed.dirty());
        ed.adjust(i32::MAX);
        assert_eq!(ed.delay, 30_000);
        ed.adjust(i32::MIN);
        assert_eq!(ed.delay, -30_000);
        ed.adjust(-ed.delay);
        assert!(!ed.dirty());
        assert_eq!(ed.text, ed.original);
    }

    #[test]
    fn calibration_is_a_single_undoable_edit_and_cancel_is_lossless() {
        let ctx = Context::default();
        let mut ed = draft();
        reset_input(&ctx);
        ed.original = "[00:10]甲\n[00:40]乙".into();
        ed.text = ed.original.clone();
        ed.original_delay = 300;
        ed.delay = 300;
        for apply in [false, true] {
            ed.start_alignment(&ctx);
            let picker = ed.alignment.as_mut().unwrap();
            picker.mark(&ed.text, 0, 0, 11.3).unwrap();
            picker.mark(&ed.text, 1, 1, 42.3).unwrap();
            assert!(!ed.dirty());
            ed.finish_alignment(&ctx, apply);
            assert_eq!(ed.dirty(), apply);
        }
        assert_eq!(ed.text, "[00:11.000]甲\n[00:42.000]乙");
        assert_eq!(ed.delay, 300);
        ed.change(&ctx, Edit::Undo);
        assert!(!ed.dirty());
        ed.change(&ctx, Edit::Redo);
        assert_eq!(ed.text, "[00:11.000]甲\n[00:42.000]乙");
        assert_eq!(ed.original, "[00:10]甲\n[00:40]乙");
    }

    #[test]
    fn load_and_stamp_use_native_undo_without_leaking_between_sessions() {
        let ctx = Context::default();
        let mut ed = draft();
        reset_input(&ctx);
        ed.change(&ctx, Edit::Load("丙".into()));
        ed.change(&ctx, Edit::Stamp("[00:01.20]".into()));
        assert_eq!(ed.text, "[00:01.20]丙");
        ed.change(&ctx, Edit::Undo);
        assert_eq!(ed.text, "丙");
        ed.change(&ctx, Edit::Undo);
        assert!(!ed.dirty());
        ed.change(&ctx, Edit::Redo);
        assert_eq!(ed.text, "丙");
        reset_input(&ctx);
        ed.change(&ctx, Edit::Undo);
        assert_eq!(ed.text, "丙");
    }
}
