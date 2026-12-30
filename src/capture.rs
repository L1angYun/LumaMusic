//! Snapshot diagnostics. Observe natural wakeups first, then drive GPU readbacks.
use crate::{framecheck::Probe, redraw_stats};
use egui::{ColorImage, Context, Event, UserData, ViewportCommand, ViewportId};
use std::{
    collections::VecDeque,
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering::SeqCst},
    },
    time::{Duration, Instant},
};

const WARMUP: Duration = Duration::from_secs(1);
const FOCUS_TIMEOUT: Duration = Duration::from_secs(5);
const TIMEOUT: Duration = Duration::from_secs(46);
const MAX_PENDING: usize = 8;
const RESTORE_TIMEOUT: Duration = Duration::from_secs(6);
const POLL: Duration = Duration::from_millis(25);

#[derive(Default)]
struct ScrollTrial {
    // Use the offset that egui actually applied after clamping the ScrollArea.
    layout: Option<(u64, f32, f32)>,
    samples: usize,
    low: f32,
    high: f32,
    previous: f32,
    travel: f32,
}

impl ScrollTrial {
    fn offset(&self, index: u64) -> f32 {
        // A repeatable down/up sweep, at most 12 logical points per frame.
        let limit = self
            .layout
            .map_or(0., |(_, _, range)| range.clamp(0., 720.));
        let steps = (limit / 12.).ceil().max(1.) as u64;
        let step = steps - (index % (2 * steps)).abs_diff(steps);
        limit * step as f32 / steps as f32
    }

    fn observe(&mut self, frame: u64, sample: bool) -> Result<(), &'static str> {
        let Some((seen, offset, range)) = self.layout else {
            return Err("scroll_catalog_missing");
        };
        if seen != frame || !offset.is_finite() || !range.is_finite() {
            return Err("scroll_layout_missing");
        }
        if range < 4.0 {
            return Err("scroll_no_overflow");
        }
        if sample {
            if self.samples == 0 {
                self.low = offset;
                self.high = offset;
            } else {
                self.low = self.low.min(offset);
                self.high = self.high.max(offset);
                self.travel += (offset - self.previous).abs();
            }
            self.previous = offset;
            self.samples += 1;
        }
        Ok(())
    }

    fn complete(&self, target: usize) -> bool {
        self.samples == target && self.high - self.low >= 4.0
    }
}

#[derive(Default)]
struct RestoreSignals {
    minimized: AtomicBool,
    restore_sent: AtomicBool,
    focus_sent: AtomicBool,
    failed: AtomicBool,
    cancelled: AtomicBool,
}

#[derive(Default)]
struct RestoreTrial {
    began: Option<Instant>,
    restored: Option<Duration>,
    signals: Arc<RestoreSignals>,
    #[cfg(windows)]
    hwnd: Option<isize>,
}

impl Drop for RestoreTrial {
    fn drop(&mut self) {
        self.signals.cancelled.store(true, SeqCst);
    }
}

impl RestoreTrial {
    fn poll(&mut self, tick: Tick) -> Result<Option<Action>, &'static str> {
        if self.restored.is_some() {
            return Ok(None);
        }
        let Some(start) = self.began else {
            self.began = Some(tick.now);
            return Ok(Some(Action::Minimize));
        };
        if tick.minimized {
            self.signals.minimized.store(true, SeqCst);
        }
        let elapsed = tick.now.duration_since(start);
        if self.signals.failed.load(SeqCst) {
            return Err("restore_dispatch_failed");
        }
        if elapsed >= RESTORE_TIMEOUT {
            return Err(if self.signals.minimized.load(SeqCst) {
                "restore_timeout"
            } else {
                "minimize_not_observed"
            });
        }
        if self.signals.focus_sent.load(SeqCst)
            && self.signals.restore_sent.load(SeqCst)
            && tick.foreground()
        {
            if !self.signals.minimized.load(SeqCst) {
                return Err("minimize_not_observed");
            }
            self.restored = Some(elapsed);
            return Ok(None);
        }
        Ok(Some(Action::Wait(POLL)))
    }

    fn launch(&self, ctx: &Context) -> Result<(), &'static str> {
        #[cfg(windows)]
        let hwnd = self.hwnd.ok_or("restore_window_unavailable")?;
        let signals = self.signals.clone();
        let root = ctx.clone();
        // Arm the independent recovery path before minimizing. A hidden window
        // need not receive another egui frame until after the OS restores it.
        std::thread::Builder::new()
            .name("snapshot-restore".into())
            .spawn(move || {
                #[cfg(windows)]
                native::cycle(hwnd, &signals);
                #[cfg(not(windows))]
                {
                    let start = Instant::now();
                    while !signals.minimized.load(SeqCst)
                        && start.elapsed() < Duration::from_secs(2)
                    {
                        std::thread::sleep(POLL);
                    }
                    std::thread::sleep(Duration::from_millis(450));
                    if !signals.cancelled.load(SeqCst) {
                        root.send_viewport_cmd_to(
                            ViewportId::ROOT,
                            ViewportCommand::Minimized(false),
                        );
                        signals.restore_sent.store(true, SeqCst);
                        root.send_viewport_cmd_to(ViewportId::ROOT, ViewportCommand::Focus);
                        signals.focus_sent.store(true, SeqCst);
                    }
                }
                root.request_repaint_of(ViewportId::ROOT);
            })
            .map_err(|_| "restore_thread_failed")?;
        #[cfg(not(windows))]
        ctx.send_viewport_cmd_to(ViewportId::ROOT, ViewportCommand::Minimized(true));
        Ok(())
    }
}

#[cfg(windows)]
mod native {
    use super::*;
    use egui_wgpu::wgpu::rwh::{HasWindowHandle, RawWindowHandle};

    #[link(name = "user32")]
    unsafe extern "system" {
        fn GetWindowThreadProcessId(hwnd: isize, process: *mut u32) -> u32;
        fn IsIconic(hwnd: isize) -> i32;
        fn ShowWindowAsync(hwnd: isize, command: i32) -> i32;
        fn SetForegroundWindow(hwnd: isize) -> i32;
    }

    pub(super) fn handle(cc: &eframe::CreationContext<'_>) -> Option<isize> {
        match cc.window_handle().ok()?.as_raw() {
            RawWindowHandle::Win32(handle) => Some(handle.hwnd.get()),
            _ => None,
        }
    }

    pub(super) fn cycle(hwnd: isize, signals: &RestoreSignals) {
        const SW_MINIMIZE: i32 = 6;
        const SW_RESTORE: i32 = 9;
        // Only the app's own root HWND is supplied, never a foreground lookup.
        // Check ownership again after each wait in case the window was closed.
        let live = || {
            let mut pid = 0;
            !signals.cancelled.load(SeqCst)
                && unsafe { GetWindowThreadProcessId(hwnd, &mut pid) } != 0
                && pid == std::process::id()
        };
        if !live() || unsafe { ShowWindowAsync(hwnd, SW_MINIMIZE) } == 0 {
            signals.failed.store(true, SeqCst);
            return;
        }
        let start = Instant::now();
        while live() && start.elapsed() < Duration::from_secs(2) {
            if unsafe { IsIconic(hwnd) } != 0 {
                signals.minimized.store(true, SeqCst);
                break;
            }
            std::thread::sleep(POLL);
        }
        std::thread::sleep(Duration::from_millis(450));
        if !live() || unsafe { ShowWindowAsync(hwnd, SW_RESTORE) } == 0 {
            signals.failed.store(true, SeqCst);
            return;
        }
        signals.restore_sent.store(true, SeqCst);
        let start = Instant::now();
        while live() && unsafe { IsIconic(hwnd) } != 0 && start.elapsed() < Duration::from_secs(2) {
            std::thread::sleep(POLL);
        }
        if live() {
            // A request is not proof of activation. The UI must observe focus.
            unsafe { SetForegroundWindow(hwnd) };
            signals.focus_sent.store(true, SeqCst);
        }
    }
}

#[derive(Clone, Copy)]
struct Tick {
    now: Instant,
    frame: u64,
    focused: bool,
    minimized: bool,
    paced: bool,
    size: [usize; 2],
}

impl Tick {
    fn foreground(self) -> bool {
        self.focused && !self.minimized
    }
}

// eframe applies the viewport command after painting; its reply can arrive
// several updates later. The frame number identifies the request, not scanout.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Ticket(u64);

struct Pending {
    ticket: Ticket,
    sent: Instant,
    foreground: bool,
    image: Option<Arc<ColorImage>>,
}

#[derive(Debug)]
enum Action {
    Ignore,
    Focus,
    Minimize,
    Wait(Duration),
    Readback(Option<Ticket>),
    Complete(Arc<ColorImage>),
}

#[derive(Default)]
struct SceneTrial {
    ready: bool,
    seen: u16,
    blends: usize,
    frame: Option<u64>,
}

impl SceneTrial {
    fn complete(&self) -> bool {
        self.ready && self.seen.count_ones() as usize == crate::scenes::NAMES.len()
    }
}

#[derive(Default)]
struct PlayerTrial {
    banner: bool,
    frames: [usize; 5],
    last: Option<u64>,
}

impl PlayerTrial {
    fn complete(&self) -> bool {
        self.frames.iter().all(|&n| n > 0)
    }
}

#[derive(Default)]
pub(super) struct Capture {
    pub(super) out: PathBuf,
    strict: bool,
    consecutive: bool,
    scroll: Option<ScrollTrial>,
    scenes: Option<SceneTrial>,
    player: Option<PlayerTrial>,
    restore: Option<RestoreTrial>,
    observe: Duration,
    probe: Probe,
    opened: Option<Instant>,
    started: Option<Instant>,
    last_frame: Option<u64>,
    size: Option<[usize; 2]>,
    observing: Option<Instant>,
    observed: Option<Duration>,
    ticks: Vec<Instant>,
    focused: usize,
    minimized: usize,
    paced: usize,
    pending: VecDeque<Pending>,
    requested: usize,
    first_request: Option<(u64, Instant)>,
    last_request: Option<u64>,
    last_return: Option<u64>,
    skipped: u64,
    foreground_samples: usize,
    max_latency: Duration,
    finished: bool,
}

impl Capture {
    pub(super) fn new(out: PathBuf, seconds: u64, frames: usize, strict: bool) -> Self {
        Self {
            out,
            strict,
            consecutive: strict,
            observe: Duration::from_secs(seconds.min(25)),
            probe: Probe::new(frames),
            ..Self::default()
        }
    }

    // Background diagnostics can request consecutive renders without
    // taking focus. Only foreground tests control window activation.
    pub(super) fn sample_updates(mut self, enabled: bool) -> Self {
        self.consecutive = self.strict || enabled;
        self
    }

    pub(super) fn scenarios(
        mut self,
        scroll: bool,
        restore: bool,
        scenes: bool,
        _cc: &eframe::CreationContext<'_>,
    ) -> Self {
        if self.strict {
            self.scroll = scroll.then(ScrollTrial::default);
            self.scenes = (scenes && !scroll && !restore).then(SceneTrial::default);
            self.restore = restore.then(|| RestoreTrial {
                began: None,
                restored: None,
                signals: Arc::default(),
                #[cfg(windows)]
                hwnd: native::handle(_cc),
            });
        }
        self
    }

    pub(super) fn window_trial(&self) -> bool {
        self.strict
    }

    pub(super) fn sample_player(mut self, enabled: bool, banner: bool) -> Self {
        if self.strict
            && enabled
            && self.scenes.is_none()
            && self.scroll.is_none()
            && self.restore.is_none()
        {
            self.player = Some(PlayerTrial {
                banner,
                ..Default::default()
            });
        }
        self
    }

    pub(super) fn player_request(&self) -> Option<(bool, bool)> {
        let trial = self.player.as_ref()?;
        let index = self.requested.saturating_sub(1);
        let target = self.probe.target;
        Some(((target / 6..target * 2 / 3).contains(&index), trial.banner))
    }

    pub(super) fn player_applied(&mut self, frame: u64, amount: f32, lifted: Option<bool>) {
        let Some((open, banner)) = self.player_request() else {
            return;
        };
        let Some((first, _)) = self.first_request else {
            return;
        };
        let Some(trial) = self.player.as_mut() else {
            return;
        };
        if frame <= first
            || frame > first + self.probe.target as u64
            || trial.last.replace(frame) == Some(frame)
        {
            return;
        }
        let slot = if amount == 0. && !open {
            if trial.frames[2] > 0 { 4 } else { 0 }
        } else if amount == 1. && open {
            2
        } else if amount > 0. && amount < 1. && lifted == Some(banner) {
            if open { 1 } else { 3 }
        } else {
            return;
        };
        trial.frames[slot] += 1;
    }

    // Screenshot tickets correspond to the paint *after* a request.
    pub(super) fn scene_request(&self) -> Option<usize> {
        self.scenes.as_ref()?;
        let total = self.probe.target.max(1);
        Some(self.requested.saturating_sub(1).min(total - 1) * crate::scenes::NAMES.len() / total)
    }

    pub(super) fn scene_applied(
        &mut self,
        frame: u64,
        ready: bool,
        layers: &crate::scenes::Layers,
    ) {
        let Some(trial) = self.scenes.as_mut() else {
            return;
        };
        trial.ready = ready;
        if trial.frame.replace(frame) == Some(frame)
            || self.requested == 0
            || self
                .first_request
                .is_some_and(|(first, _)| frame > first + self.probe.target as u64)
        {
            return;
        }
        if layers.previous.is_some() {
            trial.blends += 1;
        } else {
            trial.seen |= 1 << layers.mode;
        }
    }

    pub(super) fn scroll_request(&self, ctx: &Context) -> Option<(u64, f32)> {
        let scroll = self.scroll.as_ref()?;
        let frame = ctx.cumulative_frame_nr();
        let index = self.first_request.map_or(0, |(first, _)| {
            frame
                .saturating_sub(first + 1)
                .min(self.probe.target as u64 - 1)
        });
        Some((frame, scroll.offset(index)))
    }

    pub(super) fn scroll_applied(&mut self, frame: u64, offset: f32, range: f32) {
        if let Some(scroll) = &mut self.scroll {
            scroll.layout = Some((frame, offset, range));
        }
    }

    pub(super) fn update(
        &mut self,
        ctx: &Context,
        paced: bool,
        qq: bool,
    ) -> Option<([usize; 2], String)> {
        if self.finished {
            return None;
        }
        let frame = ctx.cumulative_frame_nr();
        let now = Instant::now();
        let action = ctx.input(|i| {
            if i.viewport().close_requested() {
                return Err("window_closed");
            }
            let px = i.screen_rect().size() * i.pixels_per_point();
            let tick = Tick {
                now,
                frame,
                focused: i.focused
                    && i.viewport().focused != Some(false)
                    && (self.restore.is_none()
                        || (i.viewport().focused == Some(true)
                            && i.viewport().minimized == Some(false))),
                minimized: i.viewport().minimized == Some(true),
                paced,
                size: [px.x.round() as usize, px.y.round() as usize],
            };
            self.advance(tick, qq, &i.events)
        });
        let reason = match action {
            Ok(Action::Ignore) => return None,
            Ok(Action::Focus) => {
                ctx.send_viewport_cmd(ViewportCommand::Focus);
                ctx.request_repaint_after(Duration::from_millis(50));
                return None;
            }
            Ok(Action::Minimize) => {
                let trial = self.restore.as_ref().expect("restore trial requested");
                match trial.launch(ctx) {
                    Ok(()) => {
                        ctx.request_repaint_after(POLL);
                        return None;
                    }
                    Err(reason) => reason,
                }
            }
            Ok(Action::Wait(delay)) => {
                ctx.request_repaint_after(delay);
                return None;
            }
            Ok(Action::Readback(ticket)) => {
                if let Some(ticket) = ticket {
                    ctx.send_viewport_cmd(ViewportCommand::Screenshot(UserData::new(ticket)));
                }
                ctx.request_repaint();
                return None;
            }
            Ok(Action::Complete(image)) => {
                let bytes: Vec<u8> = image.pixels.iter().flat_map(|p| p.to_array()).collect();
                match image::save_buffer(
                    &self.out,
                    &bytes,
                    image.width() as u32,
                    image.height() as u32,
                    image::ColorType::Rgba8,
                ) {
                    Ok(()) => "ok",
                    Err(error) => {
                        eprintln!("Could not save snapshot: {error}");
                        "image_write_failed"
                    }
                }
            }
            Err(reason) => reason,
        };
        self.finished = true;
        if let Some(trial) = &self.restore {
            trial.signals.cancelled.store(true, SeqCst);
        }
        self.pending.clear();
        Some((self.probe.size(), self.summary(now, reason)))
    }

    fn advance(&mut self, tick: Tick, qq: bool, events: &[Event]) -> Result<Action, &'static str> {
        // A discarded layout pass can call App::update again in the same frame.
        if self.last_frame.replace(tick.frame) == Some(tick.frame) {
            return Ok(Action::Ignore);
        }
        let first = self.opened.is_none();
        let wall = tick
            .now
            .duration_since(*self.opened.get_or_insert(tick.now));
        let budget = if self.restore.is_some() {
            TIMEOUT + RESTORE_TIMEOUT
        } else {
            TIMEOUT
        };
        if wall >= budget {
            return Err("timeout");
        }
        if self.strict {
            if first {
                return Ok(Action::Focus);
            }
            if self.started.is_none()
                && self.restore.as_ref().is_none_or(|r| r.began.is_none())
                && !tick.foreground()
            {
                if wall >= FOCUS_TIMEOUT {
                    return Err("focus_timeout");
                }
                return Ok(Action::Wait(Duration::from_millis(100)));
            }
            if let Some(trial) = &mut self.restore
                && let Some(action) = trial.poll(tick)?
            {
                return Ok(action);
            }
            if tick.minimized {
                return Err("minimized");
            }
            if !tick.focused
                || (self.started.is_some()
                    && events
                        .iter()
                        .any(|e| matches!(e, Event::WindowFocused(false))))
            {
                return Err("focus_lost");
            }
        }
        let elapsed = tick
            .now
            .duration_since(*self.started.get_or_insert(tick.now));
        if elapsed < WARMUP {
            return Ok(Action::Wait(WARMUP - elapsed));
        }
        if self.consecutive && *self.size.get_or_insert(tick.size) != tick.size {
            return Err("resized");
        }
        if let Some(scenes) = &self.scenes {
            if self.probe.target < crate::scenes::NAMES.len() {
                return Err("scene_needs_more_frames");
            }
            if !scenes.ready {
                return Ok(Action::Wait(POLL));
            }
        }
        if !self.observe.is_zero() && self.observed.is_none() {
            let span = tick
                .now
                .duration_since(*self.observing.get_or_insert(tick.now));
            if span < self.observe {
                if self.ticks.len() >= 24_000 {
                    return Err("update_limit");
                }
                self.focused += usize::from(tick.focused);
                self.minimized += usize::from(tick.minimized);
                self.paced += usize::from(tick.paced);
                self.ticks.push(tick.now);
                return Ok(Action::Wait(self.observe - span));
            }
            self.observed = Some(span);
        }
        let settle = Duration::from_millis(if qq { 6000 } else { 1550 });
        if elapsed < settle {
            return Ok(Action::Wait(settle - elapsed));
        }

        if let Some(scroll) = &mut self.scroll {
            if self.probe.target < 2 {
                return Err("scroll_needs_multiple_frames");
            }
            // eframe applies each screenshot command on the following paint.
            // Count actual offsets on those paints, never the callback tail.
            if self.first_request.is_none() || scroll.samples < self.probe.target {
                scroll.observe(tick.frame, self.first_request.is_some())?;
            }
        }

        // Match all replies, including out-of-order batches, then compare only
        // the contiguous prefix. Ignore unrelated, duplicate and stale events.
        for event in events {
            if let Event::Screenshot {
                viewport_id,
                user_data,
                image,
            } = event
                && *viewport_id == ViewportId::ROOT
                && let Some(ticket) = user_data
                    .data
                    .as_ref()
                    .and_then(|d| d.downcast_ref::<Ticket>())
                && let Some(p) = self.pending.iter_mut().find(|p| p.ticket == *ticket)
                && p.image.is_none()
            {
                p.image = Some(image.clone());
                p.foreground &= tick.foreground();
                self.max_latency = self.max_latency.max(tick.now.duration_since(p.sent));
                self.last_return = Some(tick.frame);
            }
        }
        while let Some(p) = self.pending.front_mut()
            && let Some(image) = p.image.take()
        {
            let foreground = p.foreground;
            self.pending.pop_front();
            if self.strict && self.probe.frames > 0 && self.probe.size() != image.size {
                return Err("resized");
            }
            let before = self.probe.frames;
            let done = self.probe.sample(&image);
            if self.probe.frames == before {
                return Err("invalid_image");
            }
            self.foreground_samples += usize::from(foreground);
            if done {
                if self
                    .scroll
                    .as_ref()
                    .is_some_and(|s| !s.complete(self.probe.target))
                {
                    return Err("scroll_not_observed");
                }
                if self.scenes.as_ref().is_some_and(|s| !s.complete()) {
                    return Err("scenes_not_observed");
                }
                if self.player.as_ref().is_some_and(|p| !p.complete()) {
                    return Err("player_transition_not_observed");
                }
                return Ok(Action::Complete(image));
            }
        }
        if self.requested >= self.probe.target || (!self.consecutive && !self.pending.is_empty()) {
            return Ok(Action::Readback(None));
        }
        // Keep the backlog bounded even if the GPU stops returning screenshots.
        if self.pending.len() >= MAX_PENDING {
            return Err("readback_backlog");
        }
        if let Some(previous) = self.last_request {
            self.skipped += tick.frame.saturating_sub(previous + 1);
            if self.consecutive && self.skipped > 0 {
                return Err("skipped_update");
            }
        }
        let ticket = Ticket(tick.frame);
        self.first_request.get_or_insert((tick.frame, tick.now));
        self.last_request = Some(tick.frame);
        self.requested += 1;
        self.pending.push_back(Pending {
            ticket,
            sent: tick.now,
            foreground: tick.foreground(),
            image: None,
        });
        Ok(Action::Readback(Some(ticket)))
    }

    fn summary(&self, now: Instant, reason: &str) -> String {
        let stats = redraw_stats::summarize(
            !self.observe.is_zero(),
            Duration::from_micros(700),
            self.ticks.iter().copied(),
        );
        let span = self.observed.unwrap_or_else(|| {
            self.observing
                .map_or(Duration::ZERO, |t| now.duration_since(t))
        });
        let valid = reason == "ok"
            && self.probe.frames == self.probe.target
            && self.scenes.as_ref().is_none_or(SceneTrial::complete)
            && self.player.as_ref().is_none_or(PlayerTrial::complete)
            && (!self.strict || self.foreground_samples == self.probe.target)
            && self
                .scroll
                .as_ref()
                .is_none_or(|s| s.complete(self.probe.target))
            && self.restore.as_ref().is_none_or(|r| r.restored.is_some());
        let mut report = format!(
            concat!(
                "{}\nupdates {:?} window={}s focused={} minimized={} paced={}",
                " raw_updates={} observed_ms={}\nvalid={} reason={} sample_window={}",
                " target={} requested={} received={} foreground_samples={} skipped_updates={}",
                " first_request_frame={:?} last_request_frame={:?} last_return_frame={:?}",
                " readback_ms={} max_readback_ms={:.3} consecutive={}"
            ),
            self.probe.stats(),
            stats,
            self.observe.as_secs(),
            self.focused,
            self.minimized,
            self.paced,
            self.ticks.len(),
            span.as_millis(),
            valid,
            reason,
            self.strict,
            self.probe.target,
            self.requested,
            self.probe.frames,
            self.foreground_samples,
            self.skipped,
            self.first_request.map(|r| r.0),
            self.last_request,
            self.last_return,
            self.first_request
                .map_or(0, |r| now.duration_since(r.1).as_millis()),
            self.max_latency.as_secs_f64() * 1000.0,
            self.consecutive,
        );
        if let Some(s) = &self.scenes {
            report.push_str(&format!(
                "\nsample_scenes=true ready={} visited={} blended_frames={}",
                s.ready,
                s.seen.count_ones(),
                s.blends
            ));
        }
        if let Some(p) = &self.player {
            let [before, enter, during, exit, after] = p.frames;
            report.push_str(&format!("\nsample_player=true banner={} before={before} enter_frames={enter} shown={during} exit_frames={exit} returned={after}",p.banner));
        }
        if let Some(s) = &self.scroll {
            report.push_str(&format!(
                concat!(
                    "\nsample_scroll=true scroll_frames={} scroll_min_pt={:.2} scroll_max_pt={:.2}",
                    " scroll_span_pt={:.2} scroll_travel_pt={:.2} scroll_range_pt={:.2}"
                ),
                s.samples,
                s.low,
                s.high,
                s.high - s.low,
                s.travel,
                s.layout.map_or(0., |(_, _, range)| range)
            ));
        }
        if let Some(r) = &self.restore {
            report.push_str(&format!(
                concat!(
                    "\nsample_restore=true minimize_observed={} restore_sent={} focus_sent={}",
                    " restore_observed={} restore_ms={}"
                ),
                r.signals.minimized.load(SeqCst),
                r.signals.restore_sent.load(SeqCst),
                r.signals.focus_sent.load(SeqCst),
                r.restored.is_some(),
                r.restored
                    .or_else(|| r.began.map(|t| now.duration_since(t)))
                    .map_or(0, |elapsed| elapsed.as_millis()),
            ));
        }
        report
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tick(start: Instant, frame: u64, ms: u64) -> Tick {
        Tick {
            now: start + Duration::from_millis(ms),
            frame,
            focused: true,
            minimized: false,
            paced: true,
            size: [16, 16],
        }
    }

    fn reply(frame: u64, gray: u8) -> Event {
        Event::Screenshot {
            viewport_id: ViewportId::ROOT,
            user_data: UserData::new(Ticket(frame)),
            image: Arc::new(ColorImage::filled([16, 16], egui::Color32::from_gray(gray))),
        }
    }

    fn foreground(start: Instant, frames: usize) -> Capture {
        let mut c = Capture::new(PathBuf::new(), 0, frames, true);
        assert!(matches!(
            c.advance(tick(start, 0, 0), false, &[]),
            Ok(Action::Focus)
        ));
        assert!(matches!(
            c.advance(tick(start, 1, 50), false, &[]),
            Ok(Action::Wait(WARMUP))
        ));
        assert!(matches!(
            c.advance(tick(start, 2, 1600), false, &[]),
            Ok(Action::Readback(Some(Ticket(2))))
        ));
        c
    }

    fn scenario(strict: bool, scroll: bool, restore: bool, frames: usize) -> Capture {
        let cc = eframe::CreationContext::_new_kittest(Context::default());
        Capture::new(PathBuf::new(), 0, frames, strict).scenarios(scroll, restore, false, &cc)
    }

    #[test]
    fn scenarios_require_explicit_foreground_sampling() {
        let c = scenario(false, true, true, 3);
        assert!(c.scroll.is_none() && c.restore.is_none());
    }

    #[test]
    fn player_evidence_requires_both_directions_and_the_selected_source() {
        for banner in [false, true] {
            let mut c = scenario(true, false, false, 60).sample_player(true, banner);
            c.first_request = Some((80, Instant::now()));
            for (i, a, source) in [
                (1, 0., None),
                (11, 0.4, Some(banner)),
                (19, 1., None),
                (41, 0.3, Some(!banner)),
                (52, 0., None),
            ] {
                c.requested = i;
                c.player_applied(80 + i as u64, a, source);
            }
            let trial = c.player.as_mut().unwrap();
            assert!(!trial.complete());
            assert_eq!(trial.frames, [1, 1, 1, 0, 1]);
            c.requested = 53;
            c.player_applied(133, 0.1, Some(banner));
            c.player_applied(133, 0.1, Some(banner));
            let trial = c.player.as_ref().unwrap();
            assert_eq!(trial.frames, [1; 5]);
            assert!(trial.complete());
        }
        for (strict, scroll, restore) in [
            (false, false, false),
            (true, true, false),
            (true, false, true),
        ] {
            assert!(
                scenario(strict, scroll, restore, 60)
                    .sample_player(true, true)
                    .player
                    .is_none()
            );
        }
    }

    #[test]
    fn scene_evidence_requires_ready_fully_drawn_choices_and_unique_frames() {
        let mut c = scenario(true, false, false, 600);
        assert_eq!(c.scene_request(), None);
        c.scenes = Some(SceneTrial::default());
        c.first_request = Some((100, Instant::now()));
        let mut fx = crate::scenes::Transition::default();
        for requested in 1..=600 {
            c.requested = requested;
            let mode = c.scene_request().unwrap();
            assert_eq!(mode, (requested - 1) / 60);
            let layers = fx.tick(mode, true, false, 1. / 60.);
            let frame = 100 + requested as u64;
            c.scene_applied(frame, true, &layers);
            c.scene_applied(frame, true, &layers);
        }
        let trial = c.scenes.as_mut().unwrap();
        assert!(trial.complete());
        assert_eq!(trial.blends, 19 * 9);
        trial.ready = false;
        assert!(!trial.complete());
        trial.ready = true;
        trial.seen &= !(1 << 4);
        assert!(!trial.complete());
    }

    #[test]
    fn scene_sweep_is_exclusive_and_off_by_default() {
        let cc = eframe::CreationContext::_new_kittest(Context::default());
        for (strict, scroll, restore) in [
            (false, false, false),
            (true, true, false),
            (true, false, true),
        ] {
            let c =
                Capture::new(PathBuf::new(), 0, 600, strict).scenarios(scroll, restore, true, &cc);
            assert!(c.scene_request().is_none());
        }
    }

    #[test]
    fn headless_scroll_area_applies_the_requested_sweep() {
        let ctx = Context::default();
        let mut c = scenario(true, true, false, 5);
        c.first_request = Some((0, Instant::now()));
        for _ in 0..5 {
            let _ = ctx.run(Default::default(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    let (frame, offset) = c.scroll_request(ctx).unwrap();
                    ui.spacing_mut().item_spacing.y = 0.;
                    let area = egui::ScrollArea::vertical()
                        .max_height(120.)
                        .auto_shrink([false, false])
                        .vertical_scroll_offset(offset)
                        .show_rows(ui, 58., 80, |ui, rows| {
                            for _ in rows {
                                ui.allocate_space(egui::vec2(160., 58.));
                            }
                        });
                    let range = (area.content_size.y - area.inner_rect.height()).max(0.);
                    c.scroll_applied(frame, area.state.offset.y, range);
                });
            });
        }
        let (_, offset, range) = c.scroll.as_ref().unwrap().layout.unwrap();
        assert!(range > 720. && offset >= 24.);
    }

    #[test]
    fn scroll_measures_only_the_paints_between_request_and_callback_tail() {
        let start = Instant::now();
        let mut c = scenario(true, true, false, 4);
        c.advance(tick(start, 0, 0), false, &[]).unwrap();
        c.advance(tick(start, 1, 50), false, &[]).unwrap();
        c.scroll_applied(2, 0., 24.);
        c.advance(tick(start, 2, 1600), false, &[]).unwrap();
        for (index, expected) in [0., 12., 24., 12.].into_iter().enumerate() {
            let frame = 3 + index as u64;
            let offset = c.scroll.as_ref().unwrap().offset(index as u64);
            assert_eq!(offset, expected);
            c.scroll_applied(frame, offset, 24.);
            let events = if frame == 3 {
                vec![]
            } else {
                vec![reply(frame - 2, 30)]
            };
            c.advance(tick(start, frame, 1600 + frame * 16), false, &events)
                .unwrap();
        }
        let last = tick(start, 7, 1720);
        assert!(matches!(
            c.advance(last, false, &[reply(5, 30)]),
            Ok(Action::Complete(_))
        ));
        let report = c.summary(last.now, "ok");
        assert!(report.contains("valid=true"));
        assert!(report.contains("sample_scroll=true scroll_frames=4"));
        assert!(report.contains("scroll_span_pt=24.00 scroll_travel_pt=36.00"));
    }

    #[test]
    fn scroll_fails_on_missing_short_or_stationary_lists() {
        let start = Instant::now();
        for (range, reason) in [
            (None, "scroll_catalog_missing"),
            (Some(0.), "scroll_no_overflow"),
        ] {
            let mut c = scenario(true, true, false, 2);
            c.advance(tick(start, 0, 0), false, &[]).unwrap();
            c.advance(tick(start, 1, 50), false, &[]).unwrap();
            if let Some(range) = range {
                c.scroll_applied(2, 0., range);
            }
            assert_eq!(
                c.advance(tick(start, 2, 1600), false, &[]).unwrap_err(),
                reason
            );
        }
        let mut c = foreground(start, 2);
        c.scroll = Some(ScrollTrial::default());
        c.scroll_applied(3, 0., 400.);
        c.advance(tick(start, 3, 1616), false, &[reply(2, 30)])
            .unwrap();
        c.scroll_applied(4, 0., 400.);
        let last = tick(start, 4, 1632);
        let reason = c.advance(last, false, &[reply(3, 30)]).unwrap_err();
        assert_eq!(reason, "scroll_not_observed");
        assert!(c.summary(last.now, reason).contains("valid=false"));
    }

    fn restoring(start: Instant) -> Capture {
        let mut c = scenario(true, false, true, 1);
        c.advance(tick(start, 0, 0), false, &[]).unwrap();
        assert!(matches!(
            c.advance(tick(start, 1, 50), false, &[]),
            Ok(Action::Minimize)
        ));
        c
    }

    #[test]
    fn restore_needs_real_minimization_and_focus_before_starting_warmup() {
        let start = Instant::now();
        let mut c = restoring(start);
        c.observe = Duration::from_secs(1);
        let minimized = Tick {
            minimized: true,
            focused: false,
            ..tick(start, 2, 100)
        };
        assert!(matches!(
            c.advance(minimized, false, &[]),
            Ok(Action::Wait(_))
        ));
        let signals = c.restore.as_ref().unwrap().signals.clone();
        signals.restore_sent.store(true, SeqCst);
        signals.focus_sent.store(true, SeqCst);
        let unfocused = Tick {
            focused: false,
            ..tick(start, 3, 550)
        };
        assert!(matches!(
            c.advance(unfocused, false, &[]),
            Ok(Action::Wait(_))
        ));
        assert!(c.started.is_none() && c.ticks.is_empty() && c.requested == 0);
        assert!(matches!(
            c.advance(tick(start, 4, 600), false, &[]),
            Ok(Action::Wait(WARMUP))
        ));
        c.advance(tick(start, 5, 1600), false, &[]).unwrap();
        c.advance(tick(start, 6, 2600), false, &[]).unwrap();
        let last = tick(start, 7, 2616);
        assert!(matches!(
            c.advance(last, false, &[reply(6, 30)]),
            Ok(Action::Complete(_))
        ));
        let report = c.summary(last.now, "ok");
        assert!(report.contains("valid=true"));
        assert!(report.contains("minimize_observed=true restore_sent=true focus_sent=true"));
        assert!(report.contains("restore_observed=true restore_ms=550"));
        assert_eq!(c.ticks.len(), 1);
        drop(c);
        assert!(signals.cancelled.load(SeqCst));
    }

    #[test]
    fn restore_rejects_dispatch_without_observation_and_times_out_when_still_minimized() {
        let start = Instant::now();
        let mut c = restoring(start);
        let signals = &c.restore.as_ref().unwrap().signals;
        signals.restore_sent.store(true, SeqCst);
        signals.focus_sent.store(true, SeqCst);
        assert_eq!(
            c.advance(tick(start, 2, 550), false, &[]).unwrap_err(),
            "minimize_not_observed"
        );
        let mut c = restoring(start);
        let late = Tick {
            minimized: true,
            ..tick(start, 2, 6050)
        };
        let reason = c.advance(late, false, &[]).unwrap_err();
        assert_eq!(reason, "restore_timeout");
        assert!(
            c.summary(late.now, reason)
                .contains("valid=false reason=restore_timeout")
        );
        assert!(c.started.is_none());
    }

    #[test]
    fn focus_is_requested_once_and_waiting_is_bounded() {
        let start = Instant::now();
        let mut c = Capture::new(PathBuf::new(), 1, 2, true);
        let background = |n, ms| Tick {
            focused: false,
            ..tick(start, n, ms)
        };
        assert!(matches!(
            c.advance(background(0, 0), false, &[]),
            Ok(Action::Focus)
        ));
        for n in 1..5 {
            assert!(matches!(
                c.advance(background(n, n * 1000), false, &[]),
                Ok(Action::Wait(_))
            ));
        }
        assert_eq!(
            c.advance(background(5, 5000), false, &[]).unwrap_err(),
            "focus_timeout"
        );
        assert!(c.started.is_none() && c.ticks.is_empty() && c.requested == 0);
    }

    #[test]
    fn natural_observation_excludes_wait_warmup_and_forced_readbacks() {
        let start = Instant::now();
        let mut c = Capture::new(PathBuf::new(), 1, 1, true);
        let mut background = tick(start, 0, 0);
        background.focused = false;
        c.advance(background, false, &[]).unwrap();
        c.advance(tick(start, 1, 2000), false, &[]).unwrap();
        assert!(matches!(
            c.advance(tick(start, 2, 3000), false, &[]),
            Ok(Action::Wait(d)) if d == Duration::from_secs(1)
        ));
        assert!(matches!(
            c.advance(tick(start, 2, 3000), false, &[]),
            Ok(Action::Ignore)
        ));
        c.advance(tick(start, 3, 3016), false, &[]).unwrap();
        assert_eq!(c.requested, 0);
        c.advance(tick(start, 4, 4000), false, &[]).unwrap();
        let last = tick(start, 5, 4016);
        assert!(matches!(
            c.advance(last, false, &[reply(4, 10)]),
            Ok(Action::Complete(_))
        ));
        let report = c.summary(last.now, "ok");
        assert!(report.contains("focused=2 minimized=0 paced=2 raw_updates=2 observed_ms=1000"));
        assert!(report.contains("valid=true reason=ok sample_window=true"));
        assert!(report.contains("target=1 requested=1 received=1 foreground_samples=1"));
    }

    #[test]
    fn consecutive_requests_reorder_replies_and_ignore_duplicates() {
        let start = Instant::now();
        let mut c = foreground(start, 3);
        assert!(matches!(
            c.advance(tick(start, 3, 1616), false, &[]),
            Ok(Action::Readback(Some(Ticket(3))))
        ));
        let events = [reply(3, 26), reply(3, 255), reply(98, 255)];
        assert!(matches!(
            c.advance(tick(start, 4, 1632), false, &events),
            Ok(Action::Readback(Some(Ticket(4))))
        ));
        assert_eq!(c.probe.frames, 0);
        let events = [reply(4, 20), reply(2, 20)];
        assert!(matches!(
            c.advance(tick(start, 5, 1648), false, &events),
            Ok(Action::Complete(_))
        ));
        assert_eq!(c.probe.frames, 3);
        assert!(c.probe.stats().contains("brightness_pulses=1"));
        assert_eq!(c.foreground_samples, 3);
        assert_eq!(c.skipped, 0);
        assert!(c.pending.is_empty());
    }

    #[test]
    fn focus_loss_minimize_or_resize_invalidates_even_a_complete_reply() {
        let start = Instant::now();
        let regular = tick(start, 3, 1616);
        for (changed, reason) in [
            (
                Tick {
                    focused: false,
                    ..regular
                },
                "focus_lost",
            ),
            (
                Tick {
                    minimized: true,
                    ..regular
                },
                "minimized",
            ),
            (
                Tick {
                    size: [18, 16],
                    ..regular
                },
                "resized",
            ),
        ] {
            let mut c = foreground(start, 1);
            assert_eq!(
                c.advance(changed, false, &[reply(2, 20)]).unwrap_err(),
                reason
            );
            assert_eq!(c.probe.frames, 0);
        }
        let mut c = foreground(start, 1);
        let events = [
            Event::WindowFocused(false),
            Event::WindowFocused(true),
            reply(2, 20),
        ];
        assert_eq!(
            c.advance(regular, false, &events).unwrap_err(),
            "focus_lost"
        );
    }

    #[test]
    fn incomplete_runs_cannot_report_success() {
        let start = Instant::now();
        let mut c = foreground(start, 2);
        c.advance(tick(start, 3, 1616), false, &[reply(2, 40)])
            .unwrap();
        let late = tick(start, 4, 46000);
        let reason = c.advance(late, false, &[]).unwrap_err();
        assert_eq!(reason, "timeout");
        let report = c.summary(late.now, reason);
        assert!(report.contains("valid=false reason=timeout"));
        assert!(report.contains("target=2 requested=2 received=1"));
        let mut c = foreground(start, 3);
        assert_eq!(
            c.advance(tick(start, 4, 1632), false, &[]).unwrap_err(),
            "skipped_update"
        );
        let mut c = foreground(start, MAX_PENDING + 1);
        for n in 3..2 + MAX_PENDING as u64 {
            c.advance(tick(start, n, 1600 + n * 16), false, &[])
                .unwrap();
        }
        let next = tick(start, 2 + MAX_PENDING as u64, 2000);
        assert_eq!(c.advance(next, false, &[]).unwrap_err(), "readback_backlog");
    }

    #[test]
    fn consecutive_background_samples_reject_gaps_without_requesting_focus() {
        let start = Instant::now();
        let background = |frame, ms| Tick {
            focused: false,
            ..tick(start, frame, ms)
        };
        let first = || {
            let mut c = Capture::new(PathBuf::new(), 0, 2, false).sample_updates(true);
            assert!(matches!(
                c.advance(background(0, 0), false, &[]),
                Ok(Action::Wait(_))
            ));
            assert!(matches!(
                c.advance(background(1, 1550), false, &[]),
                Ok(Action::Readback(Some(_)))
            ));
            c
        };
        let mut c = first();
        assert!(matches!(
            c.advance(background(2, 1566), false, &[]),
            Ok(Action::Readback(Some(_)))
        ));
        let end = background(3, 1582);
        assert!(matches!(
            c.advance(end, false, &[reply(2, 30), reply(1, 30)]),
            Ok(Action::Complete(_))
        ));
        let report = c.summary(end.now, "ok");
        assert!(report.contains("valid=true reason=ok sample_window=false"));
        assert!(report.contains("foreground_samples=0 skipped_updates=0"));
        assert!(report.contains("consecutive=true"));
        assert_eq!(
            first().advance(end, false, &[]).unwrap_err(),
            "skipped_update"
        );
    }

    #[test]
    fn ordinary_background_snapshots_do_not_request_focus_or_pipeline() {
        let start = Instant::now();
        let mut c = Capture::new(PathBuf::new(), 0, 2, false);
        let background = |frame, ms| Tick {
            focused: false,
            ..tick(start, frame, ms)
        };
        assert!(matches!(
            c.advance(background(0, 0), false, &[]),
            Ok(Action::Wait(_))
        ));
        c.advance(background(1, 1550), false, &[]).unwrap();
        assert!(matches!(
            c.advance(background(2, 1566), false, &[]),
            Ok(Action::Readback(None))
        ));
        c.advance(background(3, 1582), false, &[reply(1, 30)])
            .unwrap();
        let last = background(4, 1598);
        assert!(matches!(
            c.advance(last, false, &[reply(3, 30)]),
            Ok(Action::Complete(_))
        ));
        assert_eq!(c.foreground_samples, 0);
        assert!(
            c.summary(last.now, "ok")
                .contains("valid=true reason=ok sample_window=false")
        );
    }
}
