//! Hand off dragging to the Windows compositor without a manual position loop.
//! Other platforms and failed installations keep egui's StartDrag fallback.
use egui::Rect;
#[cfg(not(windows))]
pub(super) fn moving() -> bool {
    false
}
#[cfg(not(windows))]
pub(super) fn caption(_: Rect) {}
#[cfg(not(windows))]
pub(super) fn exclude(_: Rect) {}
#[cfg(not(windows))]
pub(super) fn begin_layout(_: f32, _: bool) {}
#[cfg(windows)]
pub(super) use native::{attach, begin_layout, caption, exclude, moving, paint_report};

#[cfg(windows)]
mod native {
    use super::*;
    use egui::pos2;
    use egui_wgpu::wgpu::rwh::{HasWindowHandle, RawWindowHandle};
    use std::{
        cell::Cell,
        ptr,
        time::{Duration, Instant},
    };
    use windows_sys::Win32::{
        Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM},
        Graphics::Dwm::{
            DWMWA_BORDER_COLOR, DWMWA_COLOR_DEFAULT, DWMWA_COLOR_NONE,
            DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND, DwmSetWindowAttribute,
        },
        Graphics::Gdi::{
            GetUpdateRect, InvalidateRect, RDW_INTERNALPAINT, RedrawWindow, ScreenToClient,
        },
        UI::{
            Accessibility::{HCF_HIGHCONTRASTON, HIGHCONTRASTW},
            Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass},
            WindowsAndMessaging::{
                HTCAPTION, HTCLIENT, KillTimer, SPI_GETHIGHCONTRAST, SetTimer,
                SystemParametersInfoW, WM_CANCELMODE, WM_DPICHANGED, WM_DWMCOMPOSITIONCHANGED,
                WM_ENTERSIZEMOVE, WM_EXITSIZEMOVE, WM_MOVING, WM_NCDESTROY, WM_NCHITTEST, WM_PAINT,
                WM_SETTINGCHANGE, WM_SIZE, WM_SIZING, WM_THEMECHANGED, WM_TIMER,
            },
        },
    };

    const SUBCLASS: usize = 0x4c554d41;
    const PAINT_TIMER: usize = 0x4c554d50;
    // Resume animation on a brief pause even while the caption is held.
    const SETTLE: Duration = Duration::from_millis(24);
    // A cheap frame can follow movement at about 60 Hz. Back off if the
    // presentation blocks the thread that also processes window movement.
    const MIN_INTERVAL: Duration = Duration::from_millis(16);
    const MAX_INTERVAL: Duration = Duration::from_millis(48);

    #[derive(Clone, Copy)]
    struct Layout {
        scale: f32,
        regions: [Rect; 3],
        excluded: [Rect; 3],
    }
    impl Layout {
        const EMPTY: Self = Self {
            scale: 0.,
            regions: [Rect::NOTHING; 3],
            excluded: [Rect::NOTHING; 3],
        };
        fn contains(self, pt: POINT) -> bool {
            if self.scale <= 0. {
                return false;
            }
            let p = pos2(pt.x as f32 / self.scale, pt.y as f32 / self.scale);
            self.regions.iter().any(|r| r.contains(p))
                && !self.excluded.iter().any(|r| r.contains(p))
        }
    }
    #[derive(Clone, Copy)]
    struct State {
        hwnd: HWND,
        layout: Layout,
        interactive: bool,
        moving: bool,
        last_motion: Option<Instant>,
        last_frame: Option<Instant>,
        paint_cost: Duration,
        rendered: u32,
        paint_queued: bool,
        moves: u32,
        deferred: u32,
        damaged: u32,
    }
    impl State {
        const EMPTY: Self = Self {
            hwnd: ptr::null_mut(),
            layout: Layout::EMPTY,
            interactive: false,
            moving: false,
            last_motion: None,
            last_frame: None,
            paint_cost: Duration::ZERO,
            rendered: 0,
            paint_queued: false,
            moves: 0,
            deferred: 0,
            damaged: 0,
        };
        fn event(&mut self, msg: u32) {
            match msg {
                WM_ENTERSIZEMOVE => {
                    self.interactive = true;
                    self.paint_cost = Duration::ZERO;
                    self.moving = false;
                    self.last_motion = None;
                    self.last_frame = None;
                }
                WM_MOVING if self.interactive => {
                    self.moving = true;
                    let now = Instant::now();
                    self.last_motion = Some(now);
                    self.last_frame.get_or_insert(now);
                    self.moves = self.moves.saturating_add(1);
                }
                WM_SIZING | WM_SIZE | WM_DPICHANGED => {
                    self.moving = false;
                    self.last_motion = None;
                    self.last_frame = None;
                    self.layout = Layout::EMPTY;
                }
                WM_CANCELMODE | WM_EXITSIZEMOVE => {
                    self.moving = false;
                    self.interactive = false;
                    self.last_motion = None;
                    self.last_frame = None;
                }
                _ => {}
            }
        }
        fn clear_timer(&mut self) {
            if self.paint_queued {
                // SAFETY: the timer belongs to our own live main window.
                unsafe {
                    KillTimer(self.hwnd, PAINT_TIMER);
                }
                self.paint_queued = false;
            }
        }
        fn quiet_delay(&self, now: Instant) -> Duration {
            self.last_motion.map_or(Duration::ZERO, |last| {
                SETTLE.saturating_sub(now.saturating_duration_since(last))
            })
        }
        fn frame_interval(&self) -> Duration {
            self.paint_cost
                .saturating_mul(3)
                .clamp(MIN_INTERVAL, MAX_INTERVAL)
        }
        fn record_paint(&mut self, elapsed: Duration) {
            // React to an expensive frame immediately. Ease back down to
            // normal cadence rather than alternating every other frame.
            self.paint_cost = elapsed.min(MAX_INTERVAL).max(self.paint_cost * 3 / 4);
            self.rendered = self.rendered.saturating_add(1);
        }
        fn frame_delay(&self, now: Instant) -> Duration {
            let remaining = self.last_frame.map_or(Duration::ZERO, |frame| {
                self.frame_interval()
                    .saturating_sub(now.saturating_duration_since(frame))
            });
            self.quiet_delay(now).min(remaining)
        }
        fn defer_paint(&mut self, now: Instant) -> bool {
            let wait = self.frame_delay(now);
            if wait.is_zero() {
                return false;
            }
            if !self.paint_queued {
                // One trailing timer. New position messages never reset it.
                let ms = wait.as_micros().div_ceil(1000).max(1) as u32;
                // SAFETY: called on the GUI thread with the attached window.
                self.paint_queued = unsafe { SetTimer(self.hwnd, PAINT_TIMER, ms, None) != 0 };
            }
            self.paint_queued
        }
    }
    // One primary window per UI thread. No pointer to App is kept and
    // the separate desktop lyrics window never installs this procedure.
    thread_local! {
        static OWNER: Cell<State> = const { Cell::new(State::EMPTY) };
        static FRAME_STYLE: Cell<Option<([i32; 2], bool)>> = const { Cell::new(None) };
    }

    pub(crate) fn attach(window: &impl HasWindowHandle) {
        let Ok(handle) = window.window_handle() else {
            return;
        };
        let RawWindowHandle::Win32(win) = handle.as_raw() else {
            return;
        };
        install(win.hwnd.get() as HWND);
    }
    fn apply_frame(hwnd: HWND) {
        // Keep the swap chain opaque and preserve winit's resize, snap and
        // DPI handling. On older systems unsupported attributes simply fail.
        let mut contrast = HIGHCONTRASTW {
            cbSize: size_of::<HIGHCONTRASTW>() as u32,
            ..Default::default()
        };
        // SAFETY: called on the owner thread with a live HWND. SPI writes only
        // to contrast. DWM reads one four-byte value synchronously per call.
        unsafe {
            let normal = SystemParametersInfoW(
                SPI_GETHIGHCONTRAST,
                contrast.cbSize,
                (&raw mut contrast).cast(),
                0,
            ) != 0
                && contrast.dwFlags & HCF_HIGHCONTRASTON == 0;
            let border = if normal {
                DWMWA_COLOR_NONE
            } else {
                DWMWA_COLOR_DEFAULT
            };
            let status = [
                (DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND as u32),
                (DWMWA_BORDER_COLOR, border),
            ]
            .map(|(attr, value)| {
                DwmSetWindowAttribute(
                    hwnd,
                    attr as u32,
                    (&raw const value).cast(),
                    size_of::<u32>() as u32,
                )
            });
            FRAME_STYLE.set(Some((status, normal)));
        }
    }
    fn install(hwnd: HWND) -> bool {
        if !OWNER.get().hwnd.is_null() {
            return false;
        }
        apply_frame(hwnd);
        // SAFETY: called on the thread that created our live main window.
        if unsafe { SetWindowSubclass(hwnd, Some(procedure), SUBCLASS, 0) } == 0 {
            return false;
        }
        OWNER.set(State {
            hwnd,
            ..State::EMPTY
        });
        true
    }

    pub(crate) fn moving() -> bool {
        let state = OWNER.get();
        state.moving && !state.quiet_delay(Instant::now()).is_zero()
    }
    pub(crate) fn paint_report() -> String {
        let state = OWNER.get();
        let style = FRAME_STYLE.get().map_or_else(
            || "frame=unset".to_owned(),
            |([corner, border], hidden)| {
                format!("corner_hr={corner} border_hr={border} hide_border={hidden}")
            },
        );
        format!(
            "{style} move_messages={} deferred_paints={} damaged_paints={} forwarded_paints={} interval_us={}",
            state.moves,
            state.deferred,
            state.damaged,
            state.rendered,
            state.frame_interval().as_micros()
        )
    }
    pub(crate) fn begin_layout(scale: f32, active: bool) {
        let mut state = OWNER.get();
        state.layout = Layout {
            scale: if active && scale.is_finite() {
                scale
            } else {
                0.
            },
            ..Layout::EMPTY
        };
        OWNER.set(state);
    }
    fn region(area: Rect, blocked: bool) {
        if !area.is_positive() {
            return;
        }
        let mut state = OWNER.get();
        if state.layout.scale <= 0. {
            return;
        }
        let slot = if blocked {
            &mut state.layout.excluded
        } else {
            &mut state.layout.regions
        };
        if let Some(space) = slot.iter_mut().find(|r| !r.is_positive()) {
            *space = area;
        } else if blocked {
            // An unrecorded control must remain clickable.
            state.layout.scale = 0.;
        }
        OWNER.set(state);
    }
    pub(crate) fn caption(area: Rect) {
        region(area, false);
    }
    pub(crate) fn exclude(area: Rect) {
        region(area, true);
    }

    unsafe extern "system" fn procedure(
        hwnd: HWND,
        msg: u32,
        w: WPARAM,
        l: LPARAM,
        id: usize,
        _: usize,
    ) -> LRESULT {
        let mut state = OWNER.get();
        // SAFETY: the window's subclass dispatcher supplies these arguments.
        // Continue the chain for all ordinary messages.
        unsafe {
            if state.hwnd != hwnd {
                return DefSubclassProc(hwnd, msg, w, l);
            }
            match msg {
                WM_THEMECHANGED | WM_DWMCOMPOSITIONCHANGED | WM_SETTINGCHANGE => {
                    let result = DefSubclassProc(hwnd, msg, w, l);
                    if OWNER.get().hwnd == hwnd {
                        apply_frame(hwnd);
                    }
                    return result;
                }
                WM_NCHITTEST => {
                    let hit = DefSubclassProc(hwnd, msg, w, l);
                    if hit != HTCLIENT as LRESULT {
                        return hit;
                    }
                    // Virtual-screen coordinates can be negative.
                    let mut pt = POINT {
                        x: l as i16 as i32,
                        y: (l >> 16) as i16 as i32,
                    };
                    if ScreenToClient(hwnd, &mut pt) != 0 && state.layout.contains(pt) {
                        return HTCAPTION as LRESULT;
                    }
                    return hit;
                }
                WM_TIMER if w == PAINT_TIMER => {
                    if state.paint_queued {
                        state.clear_timer();
                        let pending = state.moving && state.defer_paint(Instant::now());
                        OWNER.set(state);
                        if state.moving && !pending {
                            RedrawWindow(hwnd, ptr::null(), ptr::null_mut(), RDW_INTERNALPAINT);
                        }
                    }
                    // A pending timer message can outlive KillTimer.
                    return 0;
                }
                WM_NCDESTROY => {
                    state.clear_timer();
                    OWNER.set(State::EMPTY);
                    RemoveWindowSubclass(hwnd, Some(procedure), id);
                }
                WM_PAINT if state.moving => {
                    // Only a damage-free repaint requested by the app can wait.
                    // Never validate or suppress a real dirty region.
                    if GetUpdateRect(hwnd, ptr::null_mut(), 0) != 0 {
                        state.damaged = state.damaged.saturating_add(1);
                    } else if state.defer_paint(Instant::now()) {
                        state.deferred = state.deferred.saturating_add(1);
                        OWNER.set(state);
                        return 0;
                    }
                    let started = Instant::now();
                    state.last_frame = Some(started);
                    state.clear_timer();
                    OWNER.set(state);
                    let result = DefSubclassProc(hwnd, msg, w, l);
                    // Painting can dispatch more messages. Never overwrite a
                    // new layout, a nested paint or an exit from the move loop.
                    let mut latest = OWNER.get();
                    if latest.hwnd == hwnd && latest.last_frame == Some(started) {
                        latest.record_paint(started.elapsed());
                        OWNER.set(latest);
                    }
                    return result;
                }
                WM_ENTERSIZEMOVE | WM_MOVING | WM_SIZING | WM_SIZE | WM_DPICHANGED
                | WM_EXITSIZEMOVE | WM_CANCELMODE => {
                    let resume =
                        state.interactive && matches!(msg, WM_EXITSIZEMOVE | WM_CANCELMODE);
                    state.event(msg);
                    if !state.moving {
                        state.clear_timer();
                    }
                    OWNER.set(state);
                    if resume {
                        InvalidateRect(hwnd, ptr::null(), 0);
                    }
                }
                _ => {}
            }
            DefSubclassProc(hwnd, msg, w, l)
        }
    }

    #[cfg(test)]
    mod drag_tests {
        use super::*;
        use egui::vec2;
        use windows_sys::Win32::{
            Foundation::RECT,
            Graphics::Gdi::ClientToScreen,
            UI::WindowsAndMessaging::{
                CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, MSG, PM_REMOVE,
                PeekMessageW, RegisterClassW, SendMessageW, UnregisterClassW, WNDCLASSW, WS_POPUP,
            },
        };
        #[test]
        fn long_gestures_keep_playback_feedback_and_short_gestures_resume_early() {
            let mut state = State::EMPTY;
            state.event(WM_ENTERSIZEMOVE);
            state.event(WM_MOVING);
            let start = state.last_motion.unwrap();
            let mut paints = 0;
            for ms in 0..1000 {
                let now = start + Duration::from_millis(ms);
                state.last_motion = Some(now);
                if state.frame_delay(now).is_zero() {
                    paints += 1;
                    state.last_frame = Some(now);
                }
            }
            assert_eq!(paints, 62);
            assert!(
                state
                    .frame_delay(start + Duration::from_millis(1000) + SETTLE)
                    .is_zero()
            );
        }

        #[test]
        fn expensive_paints_change_the_budget_but_never_delay_a_real_pause() {
            let mut state = State::EMPTY;
            state.event(WM_ENTERSIZEMOVE);
            state.event(WM_MOVING);
            assert_eq!(state.frame_interval(), MIN_INTERVAL);
            state.record_paint(Duration::from_millis(10));
            assert_eq!(state.frame_interval(), Duration::from_millis(30));
            state.record_paint(Duration::from_millis(100));
            assert_eq!(state.frame_interval(), MAX_INTERVAL);
            let now = state.last_motion.unwrap();
            assert_eq!(state.frame_delay(now), SETTLE);
            assert_eq!(state.frame_delay(now + SETTLE), Duration::ZERO);
            for _ in 0..12 {
                state.record_paint(Duration::from_millis(1));
            }
            assert_eq!(state.frame_interval(), MIN_INTERVAL);
            state.record_paint(Duration::from_millis(25));
            state.event(WM_EXITSIZEMOVE);
            state.event(WM_ENTERSIZEMOVE);
            assert_eq!(state.frame_interval(), MIN_INTERVAL);
        }

        #[test]
        fn paint_waits_only_during_uninterrupted_translation() {
            let mut state = State::EMPTY;
            let now = Instant::now();
            state.event(WM_MOVING);
            assert!(!state.moving);
            state.event(WM_ENTERSIZEMOVE);
            for ms in 0..1000 {
                state.event(WM_MOVING);
                let at = now + Duration::from_millis(ms);
                state.last_motion = Some(at);
                assert_eq!(state.quiet_delay(at), SETTLE);
                assert!(state.quiet_delay(at + Duration::from_millis(16)) > Duration::ZERO);
            }
            assert_eq!(state.moves, 1000);
            assert!(
                state
                    .quiet_delay(now + Duration::from_millis(999) + SETTLE)
                    .is_zero()
            );
            for msg in [
                WM_SIZING,
                WM_SIZE,
                WM_DPICHANGED,
                WM_CANCELMODE,
                WM_EXITSIZEMOVE,
            ] {
                state.event(WM_ENTERSIZEMOVE);
                state.event(WM_MOVING);
                state.event(msg);
                assert!(!state.moving);
                assert!(state.quiet_delay(now).is_zero());
            }
        }

        thread_local! { static PAINTS: Cell<usize> = const { Cell::new(0) }; }
        unsafe extern "system" fn test_window(
            hwnd: HWND,
            msg: u32,
            w: WPARAM,
            l: LPARAM,
        ) -> LRESULT {
            if msg == WM_PAINT {
                PAINTS.set(PAINTS.get() + 1);
            }
            unsafe { DefWindowProcW(hwnd, msg, w, l) }
        }
        #[test]
        fn native_hidden_window_routes_only_caption_rects_and_removes_the_subclass() {
            // Create a private hidden test window on this thread. Never send
            // input to another program or the user's live player.
            let class: Vec<_> = "LumaCaptionTest\0".encode_utf16().collect();
            unsafe {
                // STATIC without SS_NOTIFY deliberately returns HTTRANSPARENT.
                // Use a top-level window with the standard client hit test.
                let wc = WNDCLASSW {
                    lpfnWndProc: Some(test_window),
                    lpszClassName: class.as_ptr(),
                    ..Default::default()
                };
                assert_ne!(RegisterClassW(&wc), 0);
                let hwnd = CreateWindowExW(
                    0,
                    class.as_ptr(),
                    ptr::null(),
                    WS_POPUP,
                    -300,
                    30,
                    1000,
                    800,
                    ptr::null_mut(),
                    ptr::null_mut(),
                    ptr::null_mut(),
                    ptr::null(),
                );
                assert!(!hwnd.is_null());
                assert!(install(hwnd));
                assert!(!install(hwnd));
                let hit = |x, y| {
                    let mut point = POINT { x, y };
                    assert_ne!(ClientToScreen(hwnd, &mut point), 0);
                    let packed = point.x as u16 as isize | ((point.y as u16 as isize) << 16);
                    SendMessageW(hwnd, WM_NCHITTEST, 0, packed)
                };
                let bar = Rect::from_min_size(pos2(6., 6.), vec2(450., 57.));
                begin_layout(1.5, true);
                caption(bar);
                exclude(Rect::from_min_size(pos2(180., 8.), vec2(140., 50.)));
                assert_eq!(hit(96, 36), HTCAPTION as isize);
                assert_eq!(hit(300, 44), HTCLIENT as isize);
                assert_eq!(hit(739, 42), HTCLIENT as isize);
                assert_eq!(hit(237, 111), HTCLIENT as isize);
                // A resize invalidates the old physical hit regions until
                // the next layout publishes the monitor's new scale.
                SendMessageW(hwnd, WM_SIZE, 0, 1000 | (800 << 16));
                assert_eq!(hit(96, 36), HTCLIENT as isize);
                begin_layout(2.0, true);
                caption(bar);
                exclude(Rect::from_min_size(pos2(180., 8.), vec2(140., 50.)));
                assert_eq!(hit(96, 36), HTCAPTION as isize);
                assert_eq!(hit(739, 42), HTCAPTION as isize);
                assert_eq!(hit(300, 44), HTCAPTION as isize);
                assert_eq!(hit(420, 44), HTCLIENT as isize);
                begin_layout(1.5, false);
                caption(bar);
                assert_eq!(hit(96, 36), HTCLIENT as isize);
                let mut bounds = RECT {
                    left: -300,
                    top: 30,
                    right: 700,
                    bottom: 830,
                };
                SendMessageW(hwnd, WM_ENTERSIZEMOVE, 0, 0);
                SendMessageW(hwnd, WM_MOVING, 0, &mut bounds as *mut _ as isize);
                assert!(moving());
                // A burst must not trigger one render per pointer update.
                PAINTS.set(0);
                for _ in 0..512 {
                    SendMessageW(hwnd, WM_PAINT, 0, 0);
                }
                let delivered = PAINTS.get();
                assert!(delivered < 512);
                assert!(OWNER.get().deferred > 0);
                eprintln!("hidden window received 512 internal paints, forwarded {delivered}");
                // Guarantee a suppressed last frame even under a slow CI VM.
                let defer = || {
                    let mut state = OWNER.get();
                    state.clear_timer();
                    state.last_motion = Some(Instant::now());
                    state.last_frame = state.last_motion;
                    OWNER.set(state);
                    SendMessageW(hwnd, WM_PAINT, 0, 0);
                    assert!(OWNER.get().paint_queued);
                };
                defer();
                // An early/stale WM_TIMER may be queued before KillTimer.
                // Dispatch until the quiet deadline, including any re-arm.
                SendMessageW(hwnd, WM_TIMER, PAINT_TIMER, 0);
                let start = Instant::now();
                let mut msg = MSG::default();
                while OWNER.get().paint_queued {
                    assert!(start.elapsed() < Duration::from_secs(2));
                    if PeekMessageW(&mut msg, hwnd, WM_TIMER, WM_TIMER, PM_REMOVE) == 0 {
                        std::thread::sleep(Duration::from_millis(1));
                    } else {
                        assert_eq!(msg.wParam, PAINT_TIMER);
                        DispatchMessageW(&msg);
                    }
                }
                assert!(OWNER.get().frame_delay(Instant::now()).is_zero());
                let before = PAINTS.get();
                SendMessageW(hwnd, WM_PAINT, 0, 0);
                assert_eq!(PAINTS.get(), before + 1);
                defer();
                SendMessageW(hwnd, WM_EXITSIZEMOVE, 0, 0);
                assert!(!moving() && !OWNER.get().paint_queued);
                SendMessageW(hwnd, WM_TIMER, PAINT_TIMER, 0);
                let count = PAINTS.get();
                SendMessageW(hwnd, WM_PAINT, 0, 0);
                assert_eq!(PAINTS.get(), count + 1);
                assert_ne!(DestroyWindow(hwnd), 0);
                assert!(OWNER.get().hwnd.is_null());
                assert_ne!(UnregisterClassW(class.as_ptr(), wc.hInstance), 0);
            }
        }
    }
}
