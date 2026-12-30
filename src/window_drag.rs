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
pub(super) use native::{attach, begin_layout, caption, exclude, moving};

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
        Graphics::Gdi::{
            GetUpdateRect, InvalidateRect, RDW_INTERNALPAINT, RedrawWindow, ScreenToClient,
        },
        UI::{
            Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass},
            WindowsAndMessaging::{
                HTCAPTION, HTCLIENT, KillTimer, SetTimer, WM_CANCELMODE, WM_DPICHANGED,
                WM_ENTERSIZEMOVE, WM_EXITSIZEMOVE, WM_MOVING, WM_NCDESTROY, WM_NCHITTEST, WM_PAINT,
                WM_SIZE, WM_SIZING, WM_TIMER,
            },
        },
    };

    const SUBCLASS: usize = 0x4c554d41;
    const PAINT_TIMER: usize = 0x4c554d50;
    const FRAME: Duration = Duration::from_millis(33);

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
        last_paint: Option<Instant>,
        paint_queued: bool,
    }
    impl State {
        const EMPTY: Self = Self {
            hwnd: ptr::null_mut(),
            layout: Layout::EMPTY,
            interactive: false,
            moving: false,
            last_paint: None,
            paint_queued: false,
        };
        fn event(&mut self, msg: u32) {
            match msg {
                WM_ENTERSIZEMOVE => {
                    self.interactive = true;
                    self.moving = false;
                    self.last_paint = None;
                }
                WM_MOVING if self.interactive => self.moving = true,
                WM_SIZING | WM_SIZE | WM_DPICHANGED => {
                    self.moving = false;
                    self.last_paint = None;
                    self.layout = Layout::EMPTY;
                }
                WM_CANCELMODE | WM_EXITSIZEMOVE => {
                    self.moving = false;
                    self.interactive = false;
                    self.last_paint = None;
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
        fn defer_paint(&mut self, now: Instant) -> bool {
            // During a native drag the outer event loop can be blocked.
            // Preserve the last suppressed frame even if the pointer stops.
            if !self.paint_queued
                && let Some(last) = self.last_paint
            {
                let wait = FRAME.saturating_sub(now.saturating_duration_since(last));
                let ms = wait.as_micros().div_ceil(1000).max(1) as u32;
                // SAFETY: called on the GUI thread during WM_PAINT.
                self.paint_queued = unsafe { SetTimer(self.hwnd, PAINT_TIMER, ms, None) != 0 };
            }
            self.paint_queued
        }
        fn coalesce_paint(&mut self, now: Instant, invalid: bool) -> bool {
            if !self.moving {
                return false;
            }
            if !invalid
                && self
                    .last_paint
                    .is_some_and(|last| now.saturating_duration_since(last) < FRAME)
            {
                return true;
            }
            self.last_paint = Some(now);
            false
        }
    }
    // One primary window per UI thread. No pointer to App is kept and
    // the separate desktop lyrics window never installs this procedure.
    thread_local! { static OWNER: Cell<State> = const { Cell::new(State::EMPTY) }; }

    pub(crate) fn attach(window: &impl HasWindowHandle) {
        let Ok(handle) = window.window_handle() else {
            return;
        };
        let RawWindowHandle::Win32(win) = handle.as_raw() else {
            return;
        };
        install(win.hwnd.get() as HWND);
    }
    fn install(hwnd: HWND) -> bool {
        if !OWNER.get().hwnd.is_null() {
            return false;
        }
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
        OWNER.get().moving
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
                        OWNER.set(state);
                        if state.moving {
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
                    // winit sends RDW_INTERNALPAINT on Moved even if there is
                    // no damage. Reuse the last frame for redundant updates.
                    // An actual damaged region must always paint immediately.
                    let invalid = GetUpdateRect(hwnd, ptr::null_mut(), 0) != 0;
                    let now = Instant::now();
                    if state.coalesce_paint(now, invalid) && state.defer_paint(now) {
                        OWNER.set(state);
                        return 0;
                    }
                    state.clear_timer();
                    OWNER.set(state);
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
        fn redundant_paints_wait_for_a_slot_but_real_damage_never_waits() {
            let mut state = State::EMPTY;
            let now = Instant::now();
            state.event(WM_MOVING);
            assert!(!state.moving);
            state.event(WM_ENTERSIZEMOVE);
            state.event(WM_MOVING);
            let mut paints = 0;
            for ms in 0..1000 {
                if !state.coalesce_paint(now + Duration::from_millis(ms), false) {
                    paints += 1;
                }
            }
            assert_eq!(paints, 31);
            assert!(state.coalesce_paint(now + Duration::from_millis(1000), false));
            assert!(!state.coalesce_paint(now + Duration::from_millis(1001), true));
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
                assert!(!state.coalesce_paint(now, false));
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
                assert!((1..512).contains(&delivered));
                eprintln!("hidden window received 512 internal paints, forwarded {delivered}");
                // Guarantee a suppressed last frame even under a slow CI VM.
                let defer = || {
                    let mut state = OWNER.get();
                    state.last_paint = Some(Instant::now() + FRAME);
                    OWNER.set(state);
                    SendMessageW(hwnd, WM_PAINT, 0, 0);
                    assert!(OWNER.get().paint_queued);
                };
                defer();
                let start = Instant::now();
                let mut msg = MSG::default();
                while PeekMessageW(&mut msg, hwnd, WM_TIMER, WM_TIMER, PM_REMOVE) == 0 {
                    assert!(start.elapsed() < Duration::from_secs(2));
                    std::thread::sleep(Duration::from_millis(1));
                }
                assert_eq!(msg.wParam, PAINT_TIMER);
                DispatchMessageW(&msg);
                assert!(!OWNER.get().paint_queued);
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
