//! Per-pixel-transparent desktop lyrics, outside eframe's opaque swap-chain.
//!
//! eframe's WGPU/DX12 swap-chain only exposes opaque alpha modes on Windows.
//! The desktop lyrics therefore render into an off-screen texture and are
//! presented through a Win32 layered window. The user's desktop and the main
//! window remain visible around the rounded card.
use std::{
    ffi::c_void,
    mem::size_of,
    ptr::{null, null_mut},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering::Relaxed},
    },
    time::{Duration, Instant},
};

use eframe::egui_wgpu::{self, wgpu};
use egui::{CentralPanel, Context, Event, Pos2, RawInput, Rect, Ui, Vec2, pos2};
use windows_sys::Win32::{
    Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM},
    Graphics::Gdi::{
        AC_SRC_ALPHA, AC_SRC_OVER, BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BLENDFUNCTION,
        CreateCompatibleDC, CreateDIBSection, DIB_RGB_COLORS, DeleteDC, DeleteObject, HBITMAP, HDC,
        HGDIOBJ, SelectObject,
    },
    System::LibraryLoader::GetModuleHandleW,
    UI::Controls::WM_MOUSELEAVE,
    UI::Input::KeyboardAndMouse::{
        ReleaseCapture, SetCapture, TME_LEAVE, TRACKMOUSEEVENT, TrackMouseEvent,
    },
    UI::WindowsAndMessaging::{
        CREATESTRUCTW, CreateWindowExW, DefWindowProcW, DestroyWindow, GWLP_USERDATA, GetCursorPos,
        GetWindowLongPtrW, GetWindowRect, HWND_TOPMOST, IDC_HAND, IDC_SIZEALL, LoadCursorW,
        MA_NOACTIVATE, RegisterClassExW, SW_SHOWNOACTIVATE, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE,
        SetCursor, SetWindowLongPtrW, SetWindowPos, ShowWindow, ULW_ALPHA, UpdateLayeredWindow,
        WM_CAPTURECHANGED, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEACTIVATE, WM_MOUSEMOVE,
        WM_NCCREATE, WM_SETCURSOR, WNDCLASSEXW, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW,
        WS_EX_TOPMOST, WS_POPUP,
    },
};

use crate::lyric_overlay::SIZE;

const CLASS_NAME: &str = "LumaDesktopLyrics";
const TITLE: &str = "Luma Music · 桌面歌词";
const CARD_INSET: f32 = 4.;
const CLOSE_CENTER: f32 = 27.;
const CLOSE_RADIUS: f32 = 16.5;
const DRAG_INSET: f32 = 48.;

/// State shared between the Win32 window procedure and the frame loop.
struct Shared {
    scale: f32,
    logical: Vec2,
    hover: Mutex<Option<Pos2>>,
    close_hovered: AtomicBool,
    close_requested: AtomicBool,
    dragging: AtomicBool,
    close_armed: AtomicBool,
    drag_offset: Mutex<(i32, i32)>,
    wake: Box<dyn Fn() + Send + Sync>,
}

impl Shared {
    fn close_contains(&self, x: f32, y: f32) -> bool {
        let cx = self.logical.x - CARD_INSET - CLOSE_CENTER;
        let cy = self.logical.y * 0.5;
        (x - cx).abs() <= CLOSE_RADIUS && (y - cy).abs() <= CLOSE_RADIUS
    }

    fn drag_allowed(&self, x: f32) -> bool {
        x <= self.logical.x - CARD_INSET - DRAG_INSET
    }

    fn set_hover(&self, hover: Option<Pos2>, wake: bool) {
        let changed = {
            let mut current = self.hover.lock().unwrap_or_else(|e| e.into_inner());
            if *current == hover {
                false
            } else {
                *current = hover;
                true
            }
        };
        if changed && wake {
            (self.wake)();
        }
    }

    fn hover(&self) -> Option<Pos2> {
        *self.hover.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn take_close(&self) -> bool {
        self.close_requested.swap(false, Relaxed)
    }
}

/// A Win32 layered window with a top-down 32bpp DIB.
struct Layered {
    hwnd: HWND,
    shared: Arc<Shared>,
    dc: HDC,
    bitmap: HBITMAP,
    old: HGDIOBJ,
    bits: *mut u8,
    width: i32,
    height: i32,
    shown: bool,
}

impl Layered {
    fn new(shared: Arc<Shared>, x: i32, y: i32, width: i32, height: i32) -> Result<Self, String> {
        let dc = unsafe { CreateCompatibleDC(null_mut()) };
        if dc.is_null() {
            return Err("无法创建桌面歌词绘图上下文".into());
        }
        let mut info: BITMAPINFO = unsafe { std::mem::zeroed() };
        info.bmiHeader.biSize = size_of::<BITMAPINFOHEADER>() as u32;
        info.bmiHeader.biWidth = width;
        info.bmiHeader.biHeight = -height;
        info.bmiHeader.biPlanes = 1;
        info.bmiHeader.biBitCount = 32;
        info.bmiHeader.biCompression = BI_RGB as u32;
        let mut raw: *mut c_void = null_mut();
        let bitmap =
            unsafe { CreateDIBSection(dc, &info, DIB_RGB_COLORS, &mut raw, null_mut(), 0) };
        if bitmap.is_null() || raw.is_null() {
            unsafe {
                DeleteDC(dc);
            }
            return Err("无法创建桌面歌词位图".into());
        }
        let old = unsafe { SelectObject(dc, bitmap as HGDIOBJ) };
        let hmodule = unsafe { GetModuleHandleW(null()) };
        if hmodule.is_null() {
            unsafe {
                SelectObject(dc, old);
                DeleteObject(bitmap as HGDIOBJ);
                DeleteDC(dc);
            }
            return Err("无法获取应用模块".into());
        }
        let class = wide(CLASS_NAME);
        let title = wide(TITLE);
        let mut wc: WNDCLASSEXW = unsafe { std::mem::zeroed() };
        wc.cbSize = size_of::<WNDCLASSEXW>() as u32;
        wc.lpfnWndProc = Some(wndproc);
        wc.hInstance = hmodule;
        wc.lpszClassName = class.as_ptr();
        let registered = unsafe { RegisterClassExW(&wc) };
        if registered == 0 {
            let code = std::io::Error::last_os_error().raw_os_error().unwrap_or(0);
            // 1410 == ERROR_CLASS_ALREADY_EXISTS; the class survives a close
            // and reopen in the same process.
            if code != 1410 {
                unsafe {
                    SelectObject(dc, old);
                    DeleteObject(bitmap as HGDIOBJ);
                    DeleteDC(dc);
                }
                return Err(format!("无法注册桌面歌词窗口: 错误 {code}"));
            }
        }
        let shared_ptr = Arc::as_ptr(&shared) as *const c_void;
        let hwnd = unsafe {
            CreateWindowExW(
                WS_EX_LAYERED | WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_NOACTIVATE,
                class.as_ptr(),
                title.as_ptr(),
                WS_POPUP,
                x,
                y,
                width,
                height,
                null_mut(),
                null_mut(),
                hmodule,
                shared_ptr,
            )
        };
        if hwnd.is_null() {
            let code = std::io::Error::last_os_error().raw_os_error().unwrap_or(0);
            unsafe {
                SelectObject(dc, old);
                DeleteObject(bitmap as HGDIOBJ);
                DeleteDC(dc);
            }
            return Err(format!("无法创建桌面歌词窗口: 错误 {code}"));
        }
        Ok(Self {
            hwnd,
            shared,
            dc,
            bitmap,
            old,
            bits: raw.cast(),
            width,
            height,
            shown: false,
        })
    }

    fn present(&mut self, pixels: &[u8]) -> Result<(), String> {
        let want = self.width as usize * self.height as usize * 4;
        if pixels.len() != want {
            return Err(format!(
                "桌面歌词像素数量不匹配: {} != {want}",
                pixels.len()
            ));
        }
        unsafe {
            std::ptr::copy_nonoverlapping(pixels.as_ptr(), self.bits, want);
            let blend = BLENDFUNCTION {
                BlendOp: AC_SRC_OVER as u8,
                BlendFlags: 0,
                SourceConstantAlpha: 255,
                AlphaFormat: AC_SRC_ALPHA as u8,
            };
            let src = POINT { x: 0, y: 0 };
            // Always pass the destination position and size explicitly. On this
            // Windows build UpdateLayeredWindow with ppDst/psize == NULL returns
            // success but leaves the layered surface unset (blank window), and
            // later NULL calls keep it blank. The window is moved by the drag
            // handler, so read the live rectangle every frame.
            let mut rect = RECT {
                left: 0,
                top: 0,
                right: 0,
                bottom: 0,
            };
            GetWindowRect(self.hwnd, &mut rect);
            let dst = POINT {
                x: rect.left,
                y: rect.top,
            };
            let size = SIZE {
                cx: rect.right - rect.left,
                cy: rect.bottom - rect.top,
            };
            let ok = UpdateLayeredWindow(
                self.hwnd,
                null_mut(),
                &dst,
                &size,
                self.dc,
                &src,
                0,
                &blend,
                ULW_ALPHA,
            );
            if ok == 0 {
                let code = std::io::Error::last_os_error().raw_os_error().unwrap_or(0);
                return Err(format!("无法更新桌面歌词画面: 错误 {code}"));
            }
            if !self.shown {
                ShowWindow(self.hwnd, SW_SHOWNOACTIVATE);
                SetWindowPos(
                    self.hwnd,
                    HWND_TOPMOST,
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
                );
                self.shown = true;
            }
        }
        Ok(())
    }
}

impl Drop for Layered {
    fn drop(&mut self) {
        unsafe {
            if !self.hwnd.is_null() {
                DestroyWindow(self.hwnd);
            }
            if !self.old.is_null() {
                SelectObject(self.dc, self.old);
            }
            if !self.bitmap.is_null() {
                DeleteObject(self.bitmap as HGDIOBJ);
            }
            if !self.dc.is_null() {
                DeleteDC(self.dc);
            }
        }
    }
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    unsafe {
        if msg == WM_NCCREATE {
            let create = &*(lparam as *const CREATESTRUCTW);
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, create.lpCreateParams as isize);
            return DefWindowProcW(hwnd, msg, wparam, lparam);
        }
        let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const Shared;
        if ptr.is_null() {
            return DefWindowProcW(hwnd, msg, wparam, lparam);
        }
        let state = &*ptr;
        match msg {
            WM_MOUSEACTIVATE => MA_NOACTIVATE as LRESULT,
            WM_SETCURSOR => {
                let cursor = if state.close_hovered.load(Relaxed) {
                    LoadCursorW(null_mut(), IDC_HAND)
                } else {
                    LoadCursorW(null_mut(), IDC_SIZEALL)
                };
                SetCursor(cursor);
                1
            }
            WM_MOUSEMOVE => {
                let pos = mouse_logical(lparam, state.scale);
                state.set_hover(Some(pos), true);
                let close = state.close_contains(pos.x, pos.y);
                state.close_hovered.store(close, Relaxed);
                let mut track = TRACKMOUSEEVENT {
                    cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                    dwFlags: TME_LEAVE,
                    hwndTrack: hwnd,
                    dwHoverTime: 0,
                };
                TrackMouseEvent(&mut track);
                if state.dragging.load(Relaxed) {
                    let mut cursor = POINT { x: 0, y: 0 };
                    GetCursorPos(&mut cursor);
                    let (dx, dy) = *state.drag_offset.lock().unwrap_or_else(|e| e.into_inner());
                    SetWindowPos(
                        hwnd,
                        HWND_TOPMOST,
                        cursor.x - dx,
                        cursor.y - dy,
                        0,
                        0,
                        SWP_NOSIZE | SWP_NOACTIVATE,
                    );
                }
                0
            }
            WM_MOUSELEAVE => {
                state.set_hover(None, true);
                state.close_hovered.store(false, Relaxed);
                0
            }
            WM_LBUTTONDOWN => {
                let pos = mouse_logical(lparam, state.scale);
                if state.close_contains(pos.x, pos.y) {
                    state.close_armed.store(true, Relaxed);
                    SetCapture(hwnd);
                } else if state.drag_allowed(pos.x) {
                    let mut cursor = POINT { x: 0, y: 0 };
                    GetCursorPos(&mut cursor);
                    let mut rect = RECT {
                        left: 0,
                        top: 0,
                        right: 0,
                        bottom: 0,
                    };
                    GetWindowRect(hwnd, &mut rect);
                    *state.drag_offset.lock().unwrap_or_else(|e| e.into_inner()) =
                        (cursor.x - rect.left, cursor.y - rect.top);
                    state.dragging.store(true, Relaxed);
                    SetCapture(hwnd);
                }
                0
            }
            WM_LBUTTONUP => {
                let pos = mouse_logical(lparam, state.scale);
                let close = state.close_armed.load(Relaxed) && state.close_contains(pos.x, pos.y);
                state.dragging.store(false, Relaxed);
                state.close_armed.store(false, Relaxed);
                ReleaseCapture();
                if close {
                    state.close_requested.store(true, Relaxed);
                    (state.wake)();
                }
                0
            }
            WM_CAPTURECHANGED => {
                state.dragging.store(false, Relaxed);
                state.close_armed.store(false, Relaxed);
                0
            }
            _ => DefWindowProcW(hwnd, msg, wparam, lparam),
        }
    }
}

fn mouse_logical(lparam: LPARAM, scale: f32) -> Pos2 {
    let x = (lparam & 0xffff) as i16 as f32 / scale;
    let y = ((lparam >> 16) & 0xffff) as i16 as f32 / scale;
    pos2(x, y)
}

/// Off-screen egui renderer plus the layered window.
pub(crate) struct LyricLayer {
    window: Layered,
    engine: Engine,
}

impl LyricLayer {
    fn new(
        main_ctx: &Context,
        state: &egui_wgpu::RenderState,
        start: Option<Pos2>,
        scale: f32,
    ) -> Result<Self, String> {
        let logical = SIZE;
        let width = (logical.x * scale).round().max(1.) as i32;
        let height = (logical.y * scale).round().max(1.) as i32;
        let at = start.unwrap_or_else(|| pos2(0., 0.));
        let x = (at.x * scale).round() as i32;
        let y = (at.y * scale).round() as i32;
        let wake_ctx = main_ctx.clone();
        let shared = Arc::new(Shared {
            scale,
            logical,
            hover: Mutex::new(None),
            close_hovered: AtomicBool::new(false),
            close_requested: AtomicBool::new(false),
            dragging: AtomicBool::new(false),
            close_armed: AtomicBool::new(false),
            drag_offset: Mutex::new((0, 0)),
            wake: Box::new(move || wake_ctx.request_repaint()),
        });
        let window = Layered::new(shared, x, y, width, height)?;
        let engine = Engine::new(state, scale, logical, width, height)?;
        Ok(Self { window, engine })
    }

    /// Last pointer position reported by the layered window, in logical points.
    pub(crate) fn hover(&self) -> Option<Pos2> {
        self.window.shared.hover()
    }
}

/// The desktop lyrics repaint at their own 30 Hz beat even when the main
/// window runs at the display refresh rate.
const FRAME_INTERVAL: Duration = Duration::from_millis(crate::design::OVERLAY_FRAME_MS);
/// A readback that has not come back after this long means the device is gone.
const READBACK_TIMEOUT: Duration = Duration::from_secs(1);
/// Come back soon to collect an in-flight readback without waiting on it.
const PENDING_POLL: Duration = Duration::from_millis(4);

/// One readback in flight. The map callback resolves on a later device poll;
/// until then the staging buffer stays mapped and cannot take a new copy.
struct Pending {
    rx: std::sync::mpsc::Receiver<Result<(), wgpu::BufferAsyncError>>,
    free: Vec<egui::TextureId>,
    since: Instant,
}

struct Engine {
    ctx: Context,
    renderer: egui_wgpu::Renderer,
    texture: wgpu::Texture,
    view: wgpu::TextureView,
    staging: wgpu::Buffer,
    width: u32,
    height: u32,
    padded_row: u32,
    scale: f32,
    logical: Vec2,
    pixels: Vec<u8>,
    started: Instant,
    pending: Option<Pending>,
    submitted: Option<Instant>,
    rendered: Option<u64>,
}

impl Engine {
    fn new(
        state: &egui_wgpu::RenderState,
        scale: f32,
        logical: Vec2,
        width: i32,
        height: i32,
    ) -> Result<Self, String> {
        let ctx = Context::default();
        crate::design::setup(&ctx);
        ctx.set_pixels_per_point(scale);
        let mut renderer = egui_wgpu::Renderer::new(
            &state.device,
            wgpu::TextureFormat::Bgra8Unorm,
            None,
            1,
            false,
        );
        crate::glass_gpu::init_offscreen(
            &ctx,
            &mut renderer,
            state,
            wgpu::TextureFormat::Bgra8Unorm,
        );
        let (width, height) = (width as u32, height as u32);
        let texture = state.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("luma-desktop-lyrics"),
            size: wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Bgra8Unorm,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        let padded_row = (width * 4).div_ceil(256) * 256;
        let staging = state.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("luma-desktop-lyrics-readback"),
            size: u64::from(padded_row) * u64::from(height),
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        Ok(Self {
            ctx,
            renderer,
            texture,
            view,
            staging,
            width,
            height,
            padded_row,
            scale,
            logical,
            pixels: vec![0; width as usize * height as usize * 4],
            started: Instant::now(),
            pending: None,
            submitted: None,
            rendered: None,
        })
    }

    /// Polls the device once without waiting and copies a finished readback
    /// into the CPU pixels. Returns whether a fresh frame is ready to present.
    fn collect(&mut self, state: &egui_wgpu::RenderState) -> Result<bool, String> {
        let Some(pending) = self.pending.as_ref() else {
            return Ok(false);
        };
        let overdue = pending.since.elapsed() >= READBACK_TIMEOUT;
        state
            .device
            .poll(wgpu::PollType::Poll)
            .map_err(|e| format!("无法轮询桌面歌词渲染: {e:?}"))?;
        let received = pending.rx.try_recv();
        let outcome = match received {
            Ok(result) => result,
            Err(std::sync::mpsc::TryRecvError::Empty) if !overdue => return Ok(false),
            Err(std::sync::mpsc::TryRecvError::Empty) => {
                self.pending = None;
                self.staging.unmap();
                return Err("桌面歌词 GPU 读取超时".into());
            }
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                self.pending = None;
                return Err("桌面歌词 GPU 回调丢失".to_owned());
            }
        };
        let pending = self.pending.take().expect("pending was checked above");
        if let Err(e) = outcome {
            self.staging.unmap();
            for id in pending.free {
                self.renderer.free_texture(&id);
            }
            return Err(format!("无法读取桌面歌词画面: {e:?}"));
        }
        {
            let data = self.staging.slice(..).get_mapped_range();
            let row = self.width as usize * 4;
            let padded = self.padded_row as usize;
            for y in 0..self.height as usize {
                let from = y * padded;
                let to = y * row;
                self.pixels[to..to + row].copy_from_slice(&data[from..from + row]);
            }
        }
        self.staging.unmap();
        for id in pending.free {
            self.renderer.free_texture(&id);
        }
        Ok(true)
    }

    /// Runs egui and the off-screen pass, then submits the readback to the
    /// device without waiting for it. The next frame presents the pixels.
    fn submit(
        &mut self,
        state: &egui_wgpu::RenderState,
        hover: Option<Pos2>,
        revision: u64,
        paint: impl FnOnce(&mut Ui),
    ) -> Result<(), String> {
        let input = RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, self.logical)),
            time: Some(self.started.elapsed().as_secs_f64()),
            focused: true,
            events: match hover {
                Some(pos) => vec![Event::PointerMoved(pos)],
                None => vec![Event::PointerGone],
            },
            ..Default::default()
        };
        let mut once = Some(paint);
        let output = self.ctx.run(input, |ctx| {
            CentralPanel::default()
                .frame(egui::Frame::NONE)
                .show(ctx, |ui| {
                    if let Some(paint) = once.take() {
                        paint(ui);
                    }
                });
        });
        let jobs = self.ctx.tessellate(output.shapes, output.pixels_per_point);
        for (id, delta) in &output.textures_delta.set {
            self.renderer
                .update_texture(&state.device, &state.queue, *id, delta);
        }
        let screen = egui_wgpu::ScreenDescriptor {
            size_in_pixels: [self.width, self.height],
            pixels_per_point: self.scale,
        };
        let mut encoder = state
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("luma-desktop-lyrics-encoder"),
            });
        let mut commands =
            self.renderer
                .update_buffers(&state.device, &state.queue, &mut encoder, &jobs, &screen);
        {
            let pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("luma-desktop-lyrics"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &self.view,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
            });
            let mut pass = pass.forget_lifetime();
            self.renderer.render(&mut pass, &jobs, &screen);
        }
        encoder.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo {
                texture: &self.texture,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::TexelCopyBufferInfo {
                buffer: &self.staging,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(self.padded_row),
                    rows_per_image: Some(self.height),
                },
            },
            wgpu::Extent3d {
                width: self.width,
                height: self.height,
                depth_or_array_layers: 1,
            },
        );
        commands.push(encoder.finish());
        state.queue.submit(commands);
        let (tx, rx) = std::sync::mpsc::channel();
        self.staging
            .slice(..)
            .map_async(wgpu::MapMode::Read, move |result| {
                let _ = tx.send(result);
            });
        self.pending = Some(Pending {
            rx,
            free: output.textures_delta.free,
            since: Instant::now(),
        });
        self.submitted = Some(Instant::now());
        self.rendered = Some(revision);
        Ok(())
    }
}

/// Draw one desktop-lyrics frame through the layered window.
///
/// `revision` identifies what the frame would show (caption, sweep, hover).
/// A frame is submitted only when that changes and the overlay's 30 Hz beat is
/// due; its readback is collected on a later pass instead of blocking this
/// one. `Ok(true)` asks the caller to close the overlay; `Err` means the caller
/// should drop its `LyricLayer` and can fall back to the old child viewport.
pub(crate) fn show(
    slot: &mut Option<LyricLayer>,
    main_ctx: &Context,
    state: &egui_wgpu::RenderState,
    start: Option<Pos2>,
    revision: u64,
    paint: impl FnOnce(&mut Ui),
) -> Result<bool, String> {
    let scale = main_ctx.pixels_per_point().max(1.);
    if slot
        .as_ref()
        .is_some_and(|layer| (layer.engine.scale - scale).abs() > 0.01)
    {
        *slot = None;
    }
    if slot.is_none() {
        *slot = Some(LyricLayer::new(main_ctx, state, start, scale)?);
    }
    let Some(layer) = slot.as_mut() else {
        return Err("无法创建桌面歌词".into());
    };
    if layer.window.shared.take_close() {
        return Ok(true);
    }
    let layer = layer;
    if layer.engine.collect(state)? {
        layer.window.present(&layer.engine.pixels)?;
        if layer.window.shared.take_close() {
            return Ok(true);
        }
    }
    if layer.engine.rendered == Some(revision) {
        if layer.engine.pending.is_some() {
            // Come back for the in-flight readback without waiting for it.
            main_ctx.request_repaint_after(PENDING_POLL);
        }
        return Ok(false);
    }
    let elapsed = layer
        .engine
        .submitted
        .map_or(FRAME_INTERVAL, |at| at.elapsed());
    if elapsed < FRAME_INTERVAL {
        main_ctx.request_repaint_after(FRAME_INTERVAL - elapsed);
        return Ok(false);
    }
    if layer.engine.pending.is_some() {
        // Still mapping the previous frame; collection schedules the next one.
        main_ctx.request_repaint_after(PENDING_POLL);
        return Ok(false);
    }
    let hover = layer.window.shared.hover();
    layer.engine.submit(state, hover, revision, paint)?;
    // Collect the mapped readback on a following pass; do not wait for the GPU.
    main_ctx.request_repaint_after(PENDING_POLL);
    if layer.window.shared.take_close() {
        return Ok(true);
    }
    Ok(false)
}
