//! Keep timed text scoped to a single playback. The desktop never binds
//! material to a local file when the user is listening to an online row.
use super::{CancellationToken, Line, Track, library, native, read_lines, word_timing};
use egui::Context;

pub(super) struct Delivery {
    pub(super) rows: Vec<Line>,
    pub(super) source: &'static str,
}

struct Held {
    rows: Vec<Line>,
    source: &'static str,
    from: f32,
    until: f32,
}

pub(super) fn has_words(rows: &[Line]) -> bool {
    rows.iter().any(word_timing::timed)
}

use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};

struct Lookup {
    rx: Receiver<Delivery>,
    stop: CancellationToken,
}
impl Drop for Lookup {
    fn drop(&mut self) {
        self.stop.cancel();
    }
}
impl Lookup {
    fn channel() -> (Self, Sender<Delivery>) {
        let (tx, rx) = mpsc::channel();
        (
            Self {
                rx,
                stop: CancellationToken::new(),
            },
            tx,
        )
    }
}

// Lyrics are tied to the selected recording, not to one audio quality.
// Give the UI usable local lines without waiting on a network round trip.
fn read(local: Option<Track>, mid: &str) -> Vec<Line> {
    let linked = local
        .as_ref()
        .map(|t| {
            t.lyric_file
                .as_deref()
                .map(library::lyric_file)
                .filter(|v| !v.is_empty())
                .unwrap_or_else(|| read_lines(&t.path))
        })
        .unwrap_or_default();
    if has_words(&linked) {
        return linked;
    }
    let Some(exact) = crate::qq_text_import::for_recording(&library::data_dir(), mid) else {
        return linked;
    };
    if linked.is_empty() {
        return exact;
    }
    if has_words(&exact) {
        return word_timing::merge(linked.clone(), exact).unwrap_or(linked);
    }
    linked
}
fn load_with(rows: Vec<Line>, fetch: impl FnOnce() -> Vec<Line>, send: impl Fn(Delivery) -> bool) {
    if rows.is_empty() {
        send(Delivery {
            rows: fetch(),
            source: "QQ 音乐",
        });
        return;
    }
    if has_words(&rows) || !rows.iter().any(|l| l.time >= 0.) {
        send(Delivery {
            rows,
            source: "本地",
        });
        return;
    }
    if !send(Delivery {
        rows: rows.clone(),
        source: "本地",
    }) {
        return;
    }
    let qq = fetch();
    if has_words(&qq)
        && let Ok(rows) = word_timing::merge(rows, qq)
    {
        send(Delivery {
            rows,
            source: "本地 · QQ 音乐逐字",
        });
    }
}

#[derive(Default)]
pub(super) struct State {
    mid: String,
    automatic: Option<Lookup>,
    interrupted: bool,
    manual: bool,
    held: Option<Held>,
    pub(super) pending: Option<word_timing::Job>,
    pub(super) undo: Option<Vec<Line>>,
    kind: &'static str,
    source: &'static str,
}
impl State {
    pub(super) fn select(&mut self, mid: &str) -> bool {
        if self.mid == mid {
            return false;
        }
        *self = Self {
            mid: mid.to_owned(),
            ..Default::default()
        };
        true
    }
    pub(super) fn loading(&self) -> bool {
        self.automatic.is_some()
    }
    pub(super) fn should_load(&self) -> bool {
        !self.loading()
            && !self.manual
            && self.pending.is_none()
            && self.undo.is_none()
            && (self.kind.is_empty() || self.interrupted)
    }
    pub(super) fn cancel_automatic(&mut self) {
        self.interrupted |= self.automatic.take().is_some();
    }
    pub(super) fn read(&mut self, ctx: &Context, local: Option<Track>) {
        let (job, tx) = Lookup::channel();
        let stop = job.stop.clone();
        let mid = self.mid.clone();
        let ctx = ctx.clone();
        if std::thread::Builder::new()
            .name("Luma QQ lyrics".into())
            .spawn(move || {
                if !stop.is_cancelled() {
                    load_with(
                        read(local, &mid),
                        || native::words(&mid, &stop).unwrap_or_default(),
                        |delivery| {
                            if stop.is_cancelled() || tx.send(delivery).is_err() {
                                return false;
                            }
                            ctx.request_repaint();
                            true
                        },
                    );
                    drop(tx);
                    if !stop.is_cancelled() {
                        ctx.request_repaint();
                    }
                }
            })
            .is_ok()
        {
            self.interrupted = false;
            self.automatic = Some(job);
        }
    }
    #[cfg(test)]
    pub(super) fn fixture(&mut self) -> (CancellationToken, Sender<Delivery>) {
        let (job, tx) = Lookup::channel();
        let stop = job.stop.clone();
        self.automatic = Some(job);
        (stop, tx)
    }
    pub(super) fn take_automatic(&mut self) -> Option<Delivery> {
        let mut latest = None;
        let job = self.automatic.as_ref()?;
        loop {
            match job.rx.try_recv() {
                Ok(result) => latest = Some(result),
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    self.automatic = None;
                    break;
                }
            }
        }
        latest
    }
    /// Keep a richer delivery aside so it can be applied at a line boundary.
    pub(super) fn hold(&mut self, rows: Vec<Line>, source: &'static str, from: f32, until: f32) {
        self.held = Some(Held {
            rows,
            source,
            from,
            until,
        });
    }
    pub(super) fn take_held(&mut self, position: f32) -> Option<Vec<Line>> {
        let ready = self
            .held
            .as_ref()
            .is_some_and(|held| position < held.from || position >= held.until);
        if !ready {
            return None;
        }
        let held = self.held.take()?;
        self.describe(&held.rows, held.source);
        Some(held.rows)
    }
    pub(super) fn adopt(&mut self, rows: &[Line], source: &'static str) {
        self.describe(rows, source);
    }
    pub(super) fn clear_held(&mut self) {
        self.held = None;
    }
    fn describe(&mut self, rows: &[Line], source: &'static str) {
        self.source = source;
        self.kind = if rows.is_empty() {
            ""
        } else if has_words(rows) {
            "逐字"
        } else if rows.iter().any(|row| row.time >= 0.) {
            "逐行"
        } else {
            "纯文本"
        };
    }
    pub(super) fn set(&mut self, rows: &[Line], source: &'static str, manual: bool) {
        *self = Self {
            mid: std::mem::take(&mut self.mid),
            manual,
            ..Default::default()
        };
        self.describe(rows, source);
    }
    pub(super) fn label(&self) -> String {
        if self.loading() {
            return if self.kind.is_empty() {
                "正在读取歌词…".into()
            } else {
                format!("{} · 正在查找逐字时间…", self.kind)
            };
        }
        if self.pending.is_some() {
            return "正在查找逐字时间…".into();
        }
        if self.undo.is_some() {
            return if self.kind.is_empty() {
                "逐字 · AMLL".into()
            } else {
                format!("{} · AMLL 逐字", self.source)
            };
        }
        if self.kind.is_empty() {
            return "暂无同步歌词".into();
        }
        if self.source == "本地 · QQ 音乐逐字" {
            return self.source.to_owned();
        }
        format!("{} · {}", self.kind, self.source)
    }
    pub(super) fn action(&self) -> Option<&'static str> {
        if self.loading() {
            return None;
        }
        if self.pending.is_some() {
            return Some("取消查找");
        }
        if self.undo.is_some() {
            return Some("还原歌词");
        }
        (!matches!(self.kind, "逐字" | "纯文本")).then_some("查找逐字 · AMLL")
    }
    pub(super) fn start(&mut self, ctx: &Context, mid: &str, rows: &[Line]) -> Result<(), String> {
        self.pending = Some(word_timing::Job::start(ctx, mid, rows)?);
        Ok(())
    }
    pub(super) fn poll(&mut self) -> Option<Result<Vec<Line>, String>> {
        let answer = self.pending.as_ref()?.poll()?;
        self.pending = None;
        Some(answer)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn row(text: &str, time: f32) -> Line {
        Line {
            text: text.to_owned(),
            time,
            ..Default::default()
        }
    }
    fn timed() -> Line {
        Line {
            words: vec![(2.0, "样".into()), (2.3, "本".into())],
            word_ends: vec![Some(2.1), Some(2.8)],
            ..row("样本", 2.)
        }
    }
    fn combine(local: Vec<Line>, qq: Vec<Line>) -> Delivery {
        let (tx, rx) = mpsc::channel::<Delivery>();
        load_with(
            local,
            || {
                assert_eq!(rx.try_recv().unwrap().source, "本地");
                qq
            },
            |delivery| tx.send(delivery).is_ok(),
        );
        rx.try_recv()
            .unwrap_or_else(|_| panic!("expected a timing upgrade"))
    }
    #[test]
    fn matching_local_lines_get_genuine_marks_without_losing_the_translation() {
        let local = Line {
            translation: "示例翻译".into(),
            ..row("样本", 1.95)
        };
        let combined = combine(vec![local], vec![timed()]);
        assert!(has_words(&combined.rows));
        assert_eq!(combined.rows[0].translation, "示例翻译");
        assert_eq!(combined.rows[0].word_ends, [Some(2.1), Some(2.8)]);
        let (tx, rx) = mpsc::channel();
        load_with(
            vec![row("版本不同", 2.)],
            || vec![timed()],
            |delivery| tx.send(delivery).is_ok(),
        );
        let wrong = rx.try_recv().unwrap();
        assert!(rx.try_recv().is_err());
        assert_eq!(wrong.rows[0].text, "版本不同");
        assert!(!has_words(&wrong.rows));
    }
    #[test]
    fn selected_song_preserves_manual_or_pending_text_for_retries_only() {
        let mut state = State::default();
        assert!(state.select("fixtureA"));
        let (stop, tx) = state.fixture();
        assert!(!state.select("fixtureA"));
        assert!(!stop.is_cancelled() && !state.should_load());
        assert!(state.select("fixtureB"));
        assert!(stop.is_cancelled() && state.should_load());
        assert!(
            tx.send(Delivery {
                rows: vec![timed()],
                source: "本地"
            })
            .is_err()
        );
        state.set(&[timed()], "所选文件", true);
        assert!(!state.select("fixtureB") && !state.should_load());
        assert_eq!(state.label(), "逐字 · 所选文件");
        assert!(state.select("fixtureC") && state.should_load());
    }
    #[test]
    fn local_words_and_plain_text_do_not_launch_redundant_queries() {
        for rows in [vec![timed()], vec![row("样本", -1.)]] {
            let (tx, rx) = mpsc::channel();
            load_with(
                rows,
                || panic!("unnecessary query"),
                |delivery| tx.send(delivery).is_ok(),
            );
            assert_eq!(rx.try_recv().unwrap().source, "本地");
        }
    }
    #[test]
    fn manual_files_drop_temporary_timing_and_keep_origin() {
        let mut state = State::default();
        state.set(&[row("示例", 1.)], "QQ 音乐", false);
        assert_eq!(state.label(), "逐行 · QQ 音乐");
        assert_eq!(state.action(), Some("查找逐字 · AMLL"));
        state.undo = Some(vec![]);
        assert_eq!(state.action(), Some("还原歌词"));
        state.set(&[timed()], "所选文件", true);
        assert!(state.manual && state.undo.is_none());
        assert_eq!(state.label(), "逐字 · 所选文件");
        assert_eq!(state.action(), None);
    }
    #[test]
    fn held_words_wait_for_their_line_boundary_or_a_seek() {
        let mut state = State::default();
        state.set(&[row("样本", 2.)], "本地", false);
        state.hold(vec![timed()], "本地 · QQ 音乐逐字", 2.5, 5.);
        assert!(state.take_held(3.).is_none());
        assert_eq!(state.label(), "逐行 · 本地");
        assert!(state.take_held(5.).is_some());
        assert_eq!(state.label(), "本地 · QQ 音乐逐字");
        state.set(&[row("样本", 2.)], "本地", false);
        state.hold(vec![timed()], "本地 · QQ 音乐逐字", 6., 9.);
        assert!(state.take_held(1.).is_some());
        state.set(&[row("样本", 2.)], "本地", false);
        state.hold(vec![timed()], "本地 · QQ 音乐逐字", 6., 9.);
        state.set(&[row("样本", 2.)], "QQ 音乐", false);
        assert!(state.take_held(10.).is_none());
    }
}
