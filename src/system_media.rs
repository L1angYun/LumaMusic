//! Windows system media controls, attached to this player's own top-level
//! window only after playback starts. No global key hooks or background loop.

use crate::library::Track;

#[derive(Debug, Clone, Copy, PartialEq)]
#[cfg_attr(not(windows), allow(dead_code))]
pub enum Command {
    Play,
    Pause,
    Previous,
    Next,
    Seek(f32),
}

#[cfg_attr(not(windows), derive(Default))]
pub struct SystemMedia {
    #[cfg(windows)]
    session: Option<native::Session>,
    #[cfg(windows)]
    failed: bool,
    #[cfg(windows)]
    diagnostic: bool,
}

#[cfg(windows)]
impl Default for SystemMedia {
    fn default() -> Self {
        Self {
            session: None,
            failed: false,
            diagnostic: cfg!(test)
                || std::env::args_os().any(|arg| arg == "--snapshot" || arg == "--sample-window"),
        }
    }
}

impl SystemMedia {
    /// Call from the UI thread with the loaded track, or None for a stopped
    /// player, a diagnostic window, or a failed source. A restored selection
    /// alone must never activate a media session.
    #[cfg(windows)]
    pub fn sync(
        &mut self,
        ctx: &egui::Context,
        frame: &eframe::Frame,
        track: Option<&Track>,
        playing: bool,
        position: f32,
        duration: f32,
    ) -> Result<(), String> {
        let Some(track) = track else {
            self.clear();
            return Ok(());
        };
        if self.session.is_none() && !playing {
            self.failed = false;
            return Ok(());
        }
        if self.failed || self.diagnostic {
            return Ok(());
        }
        let session = match &mut self.session {
            Some(session) => Ok(session),
            slot @ None => native::Session::open(ctx, frame).map(move |new| slot.insert(new)),
        };
        let result = session.and_then(|session| session.update(track, playing, position, duration));
        result.map_err(|error| {
            // Drop a partially configured session and avoid a retry every
            // frame. A subsequent play after pause/stop can try again.
            self.session = None;
            self.failed = true;
            format!(
                "Windows 媒体控制暂不可用（0x{:08X}）",
                error.code().0 as u32
            )
        })
    }

    #[cfg(not(windows))]
    pub fn sync(
        &mut self,
        _ctx: &egui::Context,
        _frame: &eframe::Frame,
        _track: Option<&Track>,
        _playing: bool,
        _position: f32,
        _duration: f32,
    ) -> Result<(), String> {
        Ok(())
    }

    pub fn try_recv(&self) -> Option<Command> {
        #[cfg(windows)]
        {
            self.session.as_ref()?.try_recv()
        }
        #[cfg(not(windows))]
        {
            None
        }
    }

    pub fn clear(&mut self) {
        #[cfg(windows)]
        {
            self.session = None;
            self.failed = false;
        }
    }
}

#[cfg(any(windows, test))]
mod display {
    use super::Track;
    use std::time::{Duration, Instant};

    // Only the three display fields can leave the process. Never derive a
    // title from a locator or pass file/stream references to the shell.
    pub(super) fn labels(track: &Track) -> [&str; 3] {
        fn clean(raw: &str) -> &str {
            let text = raw.trim();
            if text.contains('\\')
                || text.contains(":/")
                || text.contains("../")
                || text.contains("~/")
                || text
                    .split_whitespace()
                    .any(|part| part.starts_with('/') && part.len() > 1)
                || text.chars().any(char::is_control)
            {
                ""
            } else {
                text
            }
        }
        let title = clean(&track.title);
        [
            if title.is_empty() {
                "Luma Music"
            } else {
                title
            },
            clean(&track.artist),
            clean(&track.album),
        ]
    }

    pub(super) const TICKS: f64 = 10_000_000.0;

    #[derive(Clone, Copy)]
    pub(super) struct Timeline {
        pub end: i64,
        pub position: i64,
        at: Instant,
    }

    impl Timeline {
        pub fn new(position: f32, duration: f32, at: Instant) -> Self {
            fn ticks(seconds: f32) -> i64 {
                if seconds.is_finite() && seconds > 0. {
                    (f64::from(seconds) * TICKS).round() as i64
                } else {
                    0
                }
            }
            let end = ticks(duration);
            Self {
                end,
                position: ticks(position).min(end),
                at,
            }
        }

        // Windows advances its timeline while playing. Correct seeks promptly
        // and otherwise refresh at the documented five-second cadence.
        pub fn due(self, last: Option<Self>, playing: bool, changed: bool) -> bool {
            let Some(last) = last else {
                return self.end > 0;
            };
            if self.end != last.end {
                return true;
            }
            if self.end == 0 {
                return false;
            }
            if changed {
                return true;
            }
            if self.position == last.position {
                return false;
            }
            if !playing {
                return true;
            }
            let elapsed = self.at.saturating_duration_since(last.at);
            let progress = (self.position - last.position) as f64 / TICKS;
            elapsed >= Duration::from_secs(5) || (progress - elapsed.as_secs_f64()).abs() >= 0.75
        }

        pub fn seek(self, seconds: f32) -> Option<f32> {
            (self.end > 0 && seconds.is_finite() && seconds >= 0.)
                .then(|| seconds.min((self.end as f64 / TICKS) as f32))
        }
    }
}

#[cfg(windows)]
mod native {
    use super::{
        Command, Track,
        display::{self, TICKS, Timeline},
    };
    use egui_wgpu::wgpu::rwh::{HasWindowHandle, RawWindowHandle};
    use std::{
        marker::PhantomData,
        rc::Rc,
        sync::mpsc::{Receiver, SyncSender, sync_channel},
        time::Instant,
    };
    use windows::{
        Foundation::{EventRegistrationToken, TimeSpan, TypedEventHandler},
        Media::{
            MediaPlaybackStatus as Status, MediaPlaybackType,
            PlaybackPositionChangeRequestedEventArgs as PositionArgs,
            SystemMediaTransportControls as Controls, SystemMediaTransportControlsButton as Button,
            SystemMediaTransportControlsButtonPressedEventArgs as ButtonArgs,
            SystemMediaTransportControlsTimelineProperties as TimelineProperties,
        },
        Win32::{
            Foundation::{E_HANDLE, HWND, RPC_E_CHANGED_MODE},
            System::WinRT::{
                ISystemMediaTransportControlsInterop, RO_INIT_MULTITHREADED,
                RO_INIT_SINGLETHREADED, RoInitialize, RoUninitialize,
            },
        },
        core::{Error, HSTRING, Result, factory},
    };

    // A successful RoInitialize (including S_FALSE) must be paired on this
    // thread. Keep this guard !Send and drop it after the last COM reference.
    struct Apartment(PhantomData<Rc<()>>);

    impl Apartment {
        fn enter() -> Result<Self> {
            // SAFETY: the UI thread may already have an STA or MTA. A failed
            // initialization does not increment the apartment reference count.
            unsafe {
                match RoInitialize(RO_INIT_SINGLETHREADED) {
                    Err(e) if e.code() == RPC_E_CHANGED_MODE => {
                        RoInitialize(RO_INIT_MULTITHREADED)?
                    }
                    other => other?,
                }
            }
            Ok(Self(PhantomData))
        }
    }

    impl Drop for Apartment {
        fn drop(&mut self) {
            // SAFETY: one successful initialization on this same thread.
            unsafe { RoUninitialize() }
        }
    }

    fn button_command(button: Button) -> Option<Command> {
        match button {
            Button::Play => Some(Command::Play),
            Button::Pause => Some(Command::Pause),
            Button::Previous => Some(Command::Previous),
            Button::Next => Some(Command::Next),
            _ => None,
        }
    }

    // WinRT can deliver requests off the UI thread. Neither audio nor UI
    // state is manipulated here, and a slow UI never blocks the OS callback.
    fn post(tx: &SyncSender<Command>, ctx: &egui::Context, command: Command) {
        if tx.try_send(command).is_ok() {
            ctx.request_repaint();
        }
    }

    pub(super) struct Session {
        controls: Controls,
        buttons: Option<EventRegistrationToken>,
        seek: Option<EventRegistrationToken>,
        rx: Receiver<Command>,
        labels: Option<[String; 3]>,
        playing: Option<bool>,
        timeline: Option<Timeline>,
        #[cfg(test)]
        submitted: Option<TimelineProperties>,
        _apartment: Apartment,
    }

    impl Session {
        pub fn open(ctx: &egui::Context, frame: &impl HasWindowHandle) -> Result<Self> {
            let handle = frame
                .window_handle()
                .map_err(|_| Error::from_hresult(E_HANDLE))?;
            let RawWindowHandle::Win32(window) = handle.as_raw() else {
                return Err(Error::from_hresult(E_HANDLE));
            };
            let apartment = Apartment::enter()?;
            let interop = factory::<Controls, ISystemMediaTransportControlsInterop>()?;
            let hwnd = HWND(window.hwnd.get() as *mut _);
            // SAFETY: eframe's borrowed top-level HWND is live during this
            // call on its owner thread. No raw window handle is retained.
            let controls: Controls = unsafe { interop.GetForWindow(hwnd)? };
            drop(interop);
            let (tx, rx) = sync_channel(32);
            let mut session = Self {
                controls,
                buttons: None,
                seek: None,
                rx,
                labels: None,
                playing: None,
                timeline: None,
                #[cfg(test)]
                submitted: None,
                _apartment: apartment,
            };
            let controls = &session.controls;
            controls.SetIsPlayEnabled(true)?;
            controls.SetIsPauseEnabled(true)?;
            controls.SetIsPreviousEnabled(true)?;
            controls.SetIsNextEnabled(true)?;
            let button_tx = tx.clone();
            let button_ctx = ctx.clone();
            let buttons = TypedEventHandler::<Controls, ButtonArgs>::new(move |_, args| {
                if let Some(args) = args
                    && let Some(command) = button_command(args.Button()?)
                {
                    post(&button_tx, &button_ctx, command);
                }
                Ok(())
            });
            session.buttons = Some(controls.ButtonPressed(&buttons)?);

            // Seeking is optional. Older shells can still route the buttons.
            let seek_ctx = ctx.clone();
            let seek = TypedEventHandler::<Controls, PositionArgs>::new(move |_, args| {
                if let Some(args) = args {
                    let ticks = args.RequestedPlaybackPosition()?.Duration;
                    if ticks >= 0 {
                        post(&tx, &seek_ctx, Command::Seek((ticks as f64 / TICKS) as f32));
                    }
                }
                Ok(())
            });
            session.seek = controls.PlaybackPositionChangeRequested(&seek).ok();
            // Even the explicit native test must stay out of the system's
            // media-key routing while it exercises the registered handlers.
            controls.SetIsEnabled(!cfg!(test))?;
            Ok(session)
        }

        pub fn try_recv(&self) -> Option<Command> {
            while let Ok(command) = self.rx.try_recv() {
                match command {
                    Command::Seek(seconds) => {
                        if let Some(position) = self.timeline.and_then(|t| t.seek(seconds)) {
                            return Some(Command::Seek(position));
                        }
                    }
                    _ => return Some(command),
                }
            }
            None
        }

        pub fn update(
            &mut self,
            track: &Track,
            playing: bool,
            position: f32,
            duration: f32,
        ) -> Result<()> {
            let labels = display::labels(track);
            let changed = self
                .labels
                .as_ref()
                .is_none_or(|old| old.each_ref().map(String::as_str) != labels);
            if changed {
                let updater = self.controls.DisplayUpdater()?;
                updater.SetType(MediaPlaybackType::Music)?;
                let music = updater.MusicProperties()?;
                music.SetTitle(&HSTRING::from(labels[0]))?;
                music.SetArtist(&HSTRING::from(labels[1]))?;
                music.SetAlbumTitle(&HSTRING::from(labels[2]))?;
                updater.Update()?;
                self.labels = Some(labels.map(str::to_owned));
            }
            let state_changed = self.playing != Some(playing);
            if state_changed {
                self.controls.SetPlaybackStatus(if playing {
                    Status::Playing
                } else {
                    Status::Paused
                })?;
                self.playing = Some(playing);
            }
            if self.seek.is_some() {
                let next = Timeline::new(position, duration, Instant::now());
                if next.due(self.timeline, playing, changed || state_changed) {
                    if self.publish_timeline(next).is_ok() {
                        self.timeline = Some(next);
                    } else {
                        self.remove_seek();
                    }
                }
            }
            Ok(())
        }

        fn publish_timeline(&mut self, next: Timeline) -> Result<()> {
            let timeline = TimelineProperties::new()?;
            let end = TimeSpan { Duration: next.end };
            timeline.SetStartTime(TimeSpan::default())?;
            timeline.SetEndTime(end)?;
            timeline.SetMinSeekTime(TimeSpan::default())?;
            timeline.SetMaxSeekTime(end)?;
            timeline.SetPosition(TimeSpan {
                Duration: next.position,
            })?;
            self.controls.UpdateTimelineProperties(&timeline)?;
            #[cfg(test)]
            {
                // The publisher has no timeline getter. Keep the exact WinRT
                // object accepted by the API without querying other sessions.
                self.submitted = Some(timeline);
            }
            Ok(())
        }

        fn remove_seek(&mut self) {
            self.timeline = None;
            if let Some(token) = self.seek.take() {
                let _ = self.controls.RemovePlaybackPositionChangeRequested(token);
            }
        }
    }

    impl Drop for Session {
        fn drop(&mut self) {
            if let Some(token) = self.buttons.take() {
                let _ = self.controls.RemoveButtonPressed(token);
            }
            self.remove_seek();
            let _ = self.controls.SetPlaybackStatus(Status::Closed);
            let _ = self.controls.SetIsEnabled(false);
            if let Ok(updater) = self.controls.DisplayUpdater() {
                let _ = updater.ClearAll();
                let _ = updater.Update();
            }
        }
    }

    #[test]
    fn missing_window_handle_fails_before_initializing_winrt() {
        let frame = eframe::Frame::_new_kittest();
        let Err(error) = Session::open(&egui::Context::default(), &frame) else {
            panic!("the mock frame has no HWND");
        };
        assert_eq!(error.code(), E_HANDLE);
    }

    #[test]
    #[ignore = "requires a Windows desktop and the native SMTC timeline API"]
    fn smtc_hidden_window_smoke() -> Result<()> {
        use egui_wgpu::wgpu::rwh::{Win32WindowHandle, WindowHandle};
        use std::num::NonZeroIsize;
        use windows::{
            Win32::UI::WindowsAndMessaging::{
                CreateWindowExW, DestroyWindow, IsWindowVisible, WS_EX_NOACTIVATE, WS_OVERLAPPED,
            },
            core::w,
        };

        struct HiddenWindow(HWND);

        impl Drop for HiddenWindow {
            fn drop(&mut self) {
                // SAFETY: owned by this test, on the creating thread, including
                // unwinding or an early return after a failed WinRT call.
                let _ = unsafe { DestroyWindow(self.0) };
            }
        }

        // Keep the apartment alive while verifying the controls after the
        // session has unregistered its callbacks and released its own guard.
        let _apartment = Apartment::enter()?;
        // SAFETY: built-in class, static strings, no parent or creation data.
        // No WS_VISIBLE, WS_CHILD, message injection or foreground activation.
        let window = HiddenWindow(unsafe {
            CreateWindowExW(
                WS_EX_NOACTIVATE,
                w!("STATIC"),
                w!("Luma SMTC smoke test"),
                WS_OVERLAPPED,
                0,
                0,
                8,
                8,
                None,
                None,
                None,
                None,
            )?
        });
        // SAFETY: the only HWND inspected is the one we just created.
        assert!(!unsafe { IsWindowVisible(window.0) }.as_bool());
        let hwnd = NonZeroIsize::new((window.0).0 as isize).expect("valid window");
        let raw = RawWindowHandle::Win32(Win32WindowHandle::new(hwnd));
        // SAFETY: window outlives this handle, the session, and all readbacks.
        let handle = unsafe { WindowHandle::borrow_raw(raw) };
        let mut session = Session::open(&egui::Context::default(), &handle)?;
        let controls = session.controls.clone();
        assert!(!controls.IsEnabled()?);
        assert!(controls.IsPlayEnabled()? && controls.IsPauseEnabled()?);
        assert!(controls.IsPreviousEnabled()? && controls.IsNextEnabled()?);
        assert!(session.buttons.is_some() && session.seek.is_some());

        let track = Track {
            title: "Luma · 合成测试曲".into(),
            artist: "测试歌手".into(),
            album: "测试专辑".into(),
            ..Track::default()
        };
        session.update(&track, true, 3., 90.5)?;
        assert_eq!(controls.PlaybackStatus()?, Status::Playing);
        let updater = controls.DisplayUpdater()?;
        assert_eq!(updater.Type()?, MediaPlaybackType::Music);
        let music = updater.MusicProperties()?;
        assert_eq!(music.Title()?, HSTRING::from(track.title.as_str()));
        assert_eq!(music.Artist()?, HSTRING::from(track.artist.as_str()));
        assert_eq!(music.AlbumTitle()?, HSTRING::from(track.album.as_str()));
        session.update(&track, false, 12.25, 90.5)?;
        assert_eq!(controls.PlaybackStatus()?, Status::Paused);
        let timeline = session
            .submitted
            .as_ref()
            .expect("SMTC accepted the timeline");
        assert_eq!(timeline.StartTime()?.Duration, 0);
        assert_eq!(timeline.MinSeekTime()?.Duration, 0);
        assert_eq!(timeline.Position()?.Duration, 122_500_000);
        assert_eq!(timeline.EndTime()?.Duration, 905_000_000);
        assert_eq!(timeline.MaxSeekTime()?.Duration, 905_000_000);
        assert_eq!(session.try_recv(), None);
        drop(session);
        assert_eq!(controls.PlaybackStatus()?, Status::Closed);
        assert!(!controls.IsEnabled()?);
        Ok(())
    }

    #[test]
    fn maps_only_supported_media_buttons_without_registering_controls() {
        for (button, command) in [
            (Button::Play, Command::Play),
            (Button::Pause, Command::Pause),
            (Button::Previous, Command::Previous),
            (Button::Next, Command::Next),
        ] {
            assert_eq!(button_command(button), Some(command));
        }
        assert_eq!(button_command(Button::Record), None);
    }
}

#[cfg(test)]
mod tests {
    use super::{
        SystemMedia, Track,
        display::{Timeline, labels},
    };
    use std::time::{Duration, Instant};

    #[test]
    fn metadata_uses_only_display_fields_and_rejects_locators() {
        let mut track = Track {
            path: r"E:\Private\example.flac".into(),
            lyric_file: Some(r"E:\Private\example.lrc".into()),
            title: "  测试曲  ".into(),
            artist: "AC/DC / 甲".into(),
            album: "合辑".into(),
            ..Track::default()
        };
        assert_eq!(labels(&track), ["测试曲", "AC/DC / 甲", "合辑"]);
        for raw in [
            r"C:\Users\example\file.ogg",
            r"\\share\a.flac",
            "E:/folder/a.flac",
            "/tmp/file",
            "file:///tmp/song",
            "https://example.invalid/?token=example",
            "换\n行",
            "嵌入\0字符",
            "../sample.ogg",
        ] {
            track.title = raw.into();
            track.artist = raw.into();
            track.album = raw.into();
            assert_eq!(labels(&track), ["Luma Music", "", ""]);
        }
    }

    #[test]
    fn timeline_updates_on_changes_and_seek_but_not_every_frame() {
        let now = Instant::now();
        let previous = Timeline::new(10., 120., now);
        let at = |seconds: u64, position| {
            Timeline::new(position, 120., now + Duration::from_secs(seconds))
        };
        assert!(previous.due(None, true, true));
        assert!(!at(1, 11.).due(Some(previous), true, false));
        assert!(!at(4, 14.).due(Some(previous), true, false));
        assert!(at(5, 15.).due(Some(previous), true, false));
        assert!(at(1, 11.).due(Some(previous), true, true));
        assert!(at(1, 40.).due(Some(previous), true, false));
        assert!(at(1, 1.).due(Some(previous), true, false));
        assert!(!at(6, 10.).due(Some(previous), true, false));
        assert!(!at(20, 10.).due(Some(previous), false, false));
        assert!(at(20, 13.).due(Some(previous), false, false));
        let cleared = Timeline::new(0., 0., now);
        assert!(cleared.due(Some(previous), true, false));
        assert!(!cleared.due(Some(cleared), true, false));
    }

    #[test]
    fn timeline_uses_winrt_ticks_and_checks_seek_range() {
        let now = Instant::now();
        let timeline = Timeline::new(50., 35.25, now);
        assert_eq!(timeline.end, 352_500_000);
        assert_eq!(timeline.position, timeline.end);
        assert_eq!(timeline.seek(100.), Some(35.25));
        assert_eq!(timeline.seek(3.5), Some(3.5));
        for invalid in [f32::NAN, f32::INFINITY, -1.] {
            assert_eq!(timeline.seek(invalid), None);
            assert_eq!(Timeline::new(invalid, 60., now).position, 0);
            assert_eq!(Timeline::new(1., invalid, now).seek(1.), None);
        }
    }

    #[test]
    fn idle_controller_never_posts_commands() {
        let mut media = SystemMedia::default();
        let ctx = egui::Context::default();
        let frame = eframe::Frame::_new_kittest();
        let track = Track::default();
        media.sync(&ctx, &frame, None, false, 0., 0.).unwrap();
        media
            .sync(&ctx, &frame, Some(&track), false, 2., 100.)
            .unwrap();
        // Test runs must stay inert even if a simulated source is playing.
        media
            .sync(&ctx, &frame, Some(&track), true, 3., 100.)
            .unwrap();
        assert_eq!(media.try_recv(), None);
        media.clear();
        media.clear();
        assert_eq!(media.try_recv(), None);
    }
}
