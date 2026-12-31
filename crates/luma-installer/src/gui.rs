//! Minimal native Win32 user interface used by the Luma Music setup and
//! uninstaller binaries. It is deliberately small: one fixed-size window, a
//! hand-painted header and progress bar, standard controls for the rest, and
//! Per-Monitor-V2 DPI scaling.

use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{
    BeginPaint, CreateFontW, CreateSolidBrush, DeleteObject, DrawTextW, EndPaint, FillRect,
    GetStockObject, HBRUSH, HDC, HFONT, HGDIOBJ, InvalidateRect, PAINTSTRUCT, RoundRect,
    SelectObject, SetBkMode, SetTextColor, UpdateWindow,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Threading::GetCurrentProcessId;
use windows_sys::Win32::UI::Controls::DRAWITEMSTRUCT;
use windows_sys::Win32::UI::HiDpi::GetDpiForWindow;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{EnableWindow, SetFocus};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    AdjustWindowRectEx, CREATESTRUCTW, CreateWindowExW, DefWindowProcW, DestroyWindow,
    DispatchMessageW, GetClientRect, GetDlgCtrlID, GetMessageW, GetWindowLongPtrW,
    GetWindowTextLengthW, GetWindowTextW, IDC_ARROW, LoadCursorW, LoadIconW, MSG, MessageBoxW,
    MoveWindow, PostMessageW, PostQuitMessage, RegisterClassW, SW_HIDE, SW_SHOW, SWP_NOACTIVATE,
    SWP_NOZORDER, SendMessageW, SetWindowLongPtrW, SetWindowPos, SetWindowTextW, ShowWindow,
    SystemParametersInfoW, TranslateMessage, WNDCLASSW, WS_CAPTION, WS_CHILD, WS_CLIPCHILDREN,
    WS_MINIMIZEBOX, WS_OVERLAPPED, WS_SYSMENU, WS_VISIBLE,
};

const WM_NCCREATE: u32 = 0x0081;
const WM_CREATE: u32 = 0x0001;
const WM_DESTROY: u32 = 0x0002;
const WM_PAINT: u32 = 0x000F;
const WM_CLOSE: u32 = 0x0010;
const WM_ERASEBKGND: u32 = 0x0014;
const WM_DRAWITEM: u32 = 0x002B;
const WM_SETFONT: u32 = 0x0030;
const WM_SETICON: u32 = 0x0080;
const WM_KEYDOWN: u32 = 0x0100;
const WM_COMMAND: u32 = 0x0111;
const WM_CTLCOLOREDIT: u32 = 0x0133;
const WM_CTLCOLORBTN: u32 = 0x0135;
const WM_CTLCOLORSTATIC: u32 = 0x0138;
const WM_DPICHANGED: u32 = 0x02E0;

const GWLP_USERDATA: i32 = -21;
const EN_CHANGE: u32 = 0x0300;
const VK_RETURN: usize = 0x0D;
const VK_ESCAPE: usize = 0x1B;

pub const MSG_PROGRESS: u32 = 0x8001;
pub const MSG_WORKER_DONE: u32 = 0x8002;
const CUSTOM_BASE: u32 = 0x8000;
const _: () = assert!(MSG_PROGRESS >= CUSTOM_BASE);

const WS_TABSTOP: u32 = 0x0001_0000;
const WS_BORDER: u32 = 0x0080_0000;
const ES_AUTOHSCROLL: u32 = 0x0080;
const ES_READONLY: u32 = 0x0800;
const BS_PUSHBUTTON: u32 = 0x0000_0000;
const BS_DEFPUSHBUTTON: u32 = 0x0000_0001;
const BS_AUTOCHECKBOX: u32 = 0x0000_0003;
const BS_OWNERDRAW: u32 = 0x0000_000B;
const SS_LEFT: u32 = 0x0000_0000;
const SS_NOPREFIX: u32 = 0x0000_0080;
const SS_NOTIFY: u32 = 0x0000_0100;
const SS_CENTER: u32 = 0x0000_0001;
const SS_RIGHT: u32 = 0x0000_0002;

const BM_GETCHECK: u32 = 0x00F0;
const BM_SETCHECK: u32 = 0x00F1;
const EM_SETLIMITTEXT: u32 = 0x00C5;
const BM_SETSTATE: u32 = 0x00F3;

const DT_LEFT: u32 = 0x0000_0000;
const DT_CENTER: u32 = 0x0000_0001;
const DT_VCENTER: u32 = 0x0000_0004;
const DT_SINGLELINE: u32 = 0x0000_0020;
const DT_NOPREFIX: u32 = 0x0000_0800;

const ODS_SELECTED: u32 = 0x0001;
const ODS_DISABLED: u32 = 0x0004;

const SPI_GETWORKAREA: u32 = 0x0030;
const SW_SHOWNORMAL_CMD: u32 = SW_SHOW as u32;

pub const MB_OK: u32 = 0x0000_0000;
pub const MB_YESNO: u32 = 0x0000_0004;
pub const MB_ICONERROR: u32 = 0x0000_0010;
pub const MB_ICONWARNING: u32 = 0x0000_0030;
pub const MB_ICONINFORMATION: u32 = 0x0000_0040;
pub const MB_DEFBUTTON2: u32 = 0x0000_0100;
pub const MB_SETFOREGROUND: u32 = 0x0001_0000;
pub const IDYES: i32 = 6;

const fn rgb(r: u32, g: u32, b: u32) -> u32 {
    r | (g << 8) | (b << 16)
}

pub const TEXT_COLOR: u32 = rgb(0x1F, 0x24, 0x30);
pub const MUTED_COLOR: u32 = rgb(0x62, 0x6B, 0x80);
pub const LINK_COLOR: u32 = rgb(0x4F, 0x6B, 0xFF);
pub const ERROR_COLOR: u32 = rgb(0xB4, 0x47, 0x08);
pub const SUCCESS_COLOR: u32 = rgb(0x2F, 0x9E, 0x6E);
const BG_COLOR: u32 = rgb(0xF7, 0xF8, 0xFC);
const HEADER_COLOR: u32 = rgb(0xEE, 0xF2, 0xFF);
const WHITE_COLOR: u32 = rgb(0xFF, 0xFF, 0xFF);
const TRACK_COLOR: u32 = rgb(0xE3, 0xE7, 0xF4);
const ACCENT_COLOR: u32 = rgb(0x6F, 0x7F, 0xFF);
const ACCENT_PRESSED: u32 = rgb(0x5B, 0x6B, 0xF0);
const ACCENT_DISABLED: u32 = rgb(0xC6, 0xCA, 0xDB);
const STRIP_BLUE: u32 = rgb(0x9C, 0xB3, 0xFF);
const STRIP_VIOLET: u32 = rgb(0xB3, 0xA9, 0xFE);
const STRIP_PINK: u32 = rgb(0xE5, 0xA5, 0xD3);
const PROGRESS_DONE: u32 = rgb(0x51, 0xB9, 0x8A);

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum FontKind {
    Body,
    Bold,
    Small,
    Link,
}

struct Fonts {
    body: HFONT,
    bold: HFONT,
    title: HFONT,
    small: HFONT,
    link: HFONT,
}

struct Brushes {
    bg: HBRUSH,
    header: HBRUSH,
    white: HBRUSH,
    accent: HBRUSH,
    accent_pressed: HBRUSH,
    accent_disabled: HBRUSH,
    track: HBRUSH,
    done: HBRUSH,
    blue: HBRUSH,
    violet: HBRUSH,
    pink: HBRUSH,
}

struct Control {
    hwnd: HWND,
    id: i32,
    font: FontKind,
    color: u32,
    is_edit: bool,
    is_owner_draw: bool,
}

/// Events delivered to the application handler on the UI thread.
pub enum UiEvent {
    /// Emitted once after the window exists and before it is shown.
    Init,
    Command {
        id: i32,
        code: u32,
    },
    PathEdited,
    CloseRequested,
    Progress,
    WorkerDone,
}

pub struct Ui {
    hwnd: HWND,
    dpi: u32,
    scale: f32,
    fonts: Fonts,
    brushes: Brushes,
    controls: Vec<Control>,
    layout: Vec<(i32, i32, i32, i32, i32)>,
    progress_rect: Option<(i32, i32, i32, i32)>,
    progress_value: i32,
    header_title: String,
    header_subtitle: String,
    close_requested: bool,
    quit_code: i32,
    primary_id: i32,
    edit_id: i32,
}

pub struct Window {
    pub ui: Ui,
    pub handler: Box<dyn FnMut(&mut Ui, UiEvent)>,
}

fn make_fonts(dpi: u32) -> Fonts {
    let height = |points: f32| -((points * dpi as f32 / 72.0).round() as i32);
    let face = crate::sys::wide("Microsoft YaHei UI");
    let create = |points: f32, weight: i32, underline: bool| unsafe {
        CreateFontW(
            height(points),
            0,
            0,
            0,
            weight,
            if underline { 1 } else { 0 },
            0,
            0,
            1, // DEFAULT_CHARSET
            0,
            0,
            5, // CLEARTYPE_QUALITY
            0,
            face.as_ptr(),
        )
    };
    Fonts {
        body: create(9.0, 400, false),
        bold: create(9.0, 600, false),
        title: create(16.0, 600, false),
        small: create(8.5, 400, false),
        link: create(9.0, 400, true),
    }
}

fn make_brushes() -> Brushes {
    let make = |color: u32| unsafe { CreateSolidBrush(color) };
    Brushes {
        bg: make(BG_COLOR),
        header: make(HEADER_COLOR),
        white: make(WHITE_COLOR),
        accent: make(ACCENT_COLOR),
        accent_pressed: make(ACCENT_PRESSED),
        accent_disabled: make(ACCENT_DISABLED),
        track: make(TRACK_COLOR),
        done: make(PROGRESS_DONE),
        blue: make(STRIP_BLUE),
        violet: make(STRIP_VIOLET),
        pink: make(STRIP_PINK),
    }
}

impl Drop for Fonts {
    fn drop(&mut self) {
        for font in [self.body, self.bold, self.title, self.small, self.link] {
            unsafe { DeleteObject(font as HGDIOBJ) };
        }
    }
}

impl Drop for Brushes {
    fn drop(&mut self) {
        for brush in [
            self.bg,
            self.header,
            self.white,
            self.accent,
            self.accent_pressed,
            self.accent_disabled,
            self.track,
            self.done,
            self.blue,
            self.violet,
            self.pink,
        ] {
            unsafe { DeleteObject(brush as HGDIOBJ) };
        }
    }
}

impl Ui {
    fn new(header_title: &str, header_subtitle: &str) -> Self {
        Self {
            hwnd: std::ptr::null_mut(),
            dpi: 96,
            scale: 1.0,
            fonts: make_fonts(96),
            brushes: make_brushes(),
            controls: Vec::new(),
            layout: Vec::new(),
            progress_rect: None,
            progress_value: 0,
            header_title: header_title.to_string(),
            header_subtitle: header_subtitle.to_string(),
            close_requested: false,
            quit_code: 0,
            primary_id: 0,
            edit_id: 0,
        }
    }

    fn font(&self, kind: FontKind) -> HFONT {
        match kind {
            FontKind::Body => self.fonts.body,
            FontKind::Bold => self.fonts.bold,
            FontKind::Small => self.fonts.small,
            FontKind::Link => self.fonts.link,
        }
    }

    fn px(&self, dip: i32) -> i32 {
        (dip as f32 * self.scale).round() as i32
    }

    fn attach(&mut self, hwnd: HWND, dpi: u32) {
        self.hwnd = hwnd;
        self.set_dpi(dpi);
    }

    fn set_dpi(&mut self, dpi: u32) {
        let dpi = if dpi == 0 { 96 } else { dpi };
        if dpi == self.dpi && self.hwnd.is_null() {
            return;
        }
        self.dpi = dpi;
        self.scale = dpi as f32 / 96.0;
        let old = std::mem::replace(&mut self.fonts, make_fonts(dpi));
        drop(old);
        for control in &self.controls {
            let font = self.font(control.font);
            unsafe {
                SendMessageW(control.hwnd, WM_SETFONT, font as WPARAM, 1);
            }
        }
        self.apply_layout();
    }

    fn control(&self, id: i32) -> Option<&Control> {
        self.controls.iter().find(|control| control.id == id)
    }

    fn control_hwnd(&self, id: i32) -> HWND {
        self.control(id)
            .map(|control| control.hwnd)
            .unwrap_or(std::ptr::null_mut())
    }

    pub fn header_subtitle(&mut self, text: &str) {
        self.header_subtitle = text.to_string();
        self.invalidate();
    }

    pub fn set_primary(&mut self, id: i32) {
        self.primary_id = id;
    }

    fn add_control(
        &mut self,
        id: i32,
        class: &str,
        text: &str,
        style: u32,
        font: FontKind,
        color: u32,
        visible: bool,
    ) -> HWND {
        let class_w = crate::sys::wide(class);
        let text_w = crate::sys::wide(text);
        let mut style = WS_CHILD | style;
        if visible {
            style |= WS_VISIBLE;
        }
        let (is_edit, is_owner_draw) = (
            class.eq_ignore_ascii_case("EDIT"),
            class.eq_ignore_ascii_case("BUTTON") && style & BS_OWNERDRAW != 0,
        );
        let hwnd = unsafe {
            CreateWindowExW(
                0,
                class_w.as_ptr(),
                text_w.as_ptr(),
                style,
                0,
                0,
                10,
                10,
                self.hwnd,
                id as usize as windows_sys::Win32::UI::WindowsAndMessaging::HMENU,
                GetModuleHandleW(std::ptr::null()),
                std::ptr::null(),
            )
        };
        if hwnd.is_null() {
            return hwnd;
        }
        let chosen = self.font(font);
        unsafe {
            SendMessageW(hwnd, WM_SETFONT, chosen as WPARAM, 1);
        }
        self.controls.push(Control {
            hwnd,
            id,
            font,
            color,
            is_edit,
            is_owner_draw,
        });
        hwnd
    }

    pub fn label(&mut self, id: i32, text: &str) -> HWND {
        self.add_control(
            id,
            "STATIC",
            text,
            SS_LEFT | SS_NOPREFIX,
            FontKind::Body,
            TEXT_COLOR,
            true,
        )
    }

    pub fn strong_label(&mut self, id: i32, text: &str) -> HWND {
        self.add_control(
            id,
            "STATIC",
            text,
            SS_LEFT | SS_NOPREFIX,
            FontKind::Bold,
            TEXT_COLOR,
            true,
        )
    }

    pub fn muted_label(&mut self, id: i32, text: &str) -> HWND {
        self.add_control(
            id,
            "STATIC",
            text,
            SS_LEFT | SS_NOPREFIX,
            FontKind::Small,
            MUTED_COLOR,
            true,
        )
    }

    pub fn colored_label(&mut self, id: i32, text: &str, color: u32) -> HWND {
        self.add_control(
            id,
            "STATIC",
            text,
            SS_LEFT | SS_NOPREFIX,
            FontKind::Body,
            color,
            true,
        )
    }

    pub fn link(&mut self, id: i32, text: &str) -> HWND {
        self.add_control(
            id,
            "STATIC",
            text,
            SS_LEFT | SS_NOPREFIX | SS_NOTIFY,
            FontKind::Link,
            LINK_COLOR,
            true,
        )
    }

    pub fn button(&mut self, id: i32, text: &str, default: bool) -> HWND {
        let style = if default {
            BS_DEFPUSHBUTTON
        } else {
            BS_PUSHBUTTON
        } | WS_TABSTOP;
        self.add_control(id, "BUTTON", text, style, FontKind::Body, TEXT_COLOR, true)
    }

    pub fn primary_button(&mut self, id: i32, text: &str) -> HWND {
        self.add_control(
            id,
            "BUTTON",
            text,
            BS_OWNERDRAW | WS_TABSTOP,
            FontKind::Bold,
            WHITE_COLOR,
            true,
        )
    }

    pub fn checkbox(&mut self, id: i32, text: &str, checked: bool) -> HWND {
        let hwnd = self.add_control(
            id,
            "BUTTON",
            text,
            BS_AUTOCHECKBOX | WS_TABSTOP,
            FontKind::Body,
            TEXT_COLOR,
            true,
        );
        unsafe {
            SendMessageW(hwnd, BM_SETCHECK, if checked { 1 } else { 0 }, 0);
        }
        hwnd
    }

    pub fn edit(&mut self, id: i32, text: &str) -> HWND {
        self.edit_id = id;
        let hwnd = self.add_control(
            id,
            "EDIT",
            text,
            ES_AUTOHSCROLL | WS_BORDER | WS_TABSTOP,
            FontKind::Body,
            TEXT_COLOR,
            true,
        );
        unsafe {
            SendMessageW(hwnd, EM_SETLIMITTEXT, 300, 0);
        }
        hwnd
    }

    /// Positions controls using (id, x, y, width, height) in 96-DPI device
    /// independent pixels. Missing ids are ignored.
    pub fn layout(&mut self, items: &[(i32, i32, i32, i32, i32)]) {
        self.layout.clear();
        self.layout.extend_from_slice(items);
        self.apply_layout();
    }

    fn apply_layout(&self) {
        for &(id, x, y, width, height) in &self.layout {
            if let Some(control) = self.control(id) {
                unsafe {
                    MoveWindow(
                        control.hwnd,
                        self.px(x),
                        self.px(y),
                        self.px(width),
                        self.px(height),
                        1,
                    );
                }
            }
        }
    }

    pub fn set_progress_rect(&mut self, rect: Option<(i32, i32, i32, i32)>) {
        self.progress_rect = rect;
        self.invalidate();
    }

    pub fn set_progress(&mut self, permille: i32) {
        self.progress_value = permille.clamp(0, 1000);
        self.invalidate();
    }

    pub fn progress(&self) -> i32 {
        self.progress_value
    }

    pub fn set_text(&mut self, id: i32, text: &str) {
        let hwnd = self.control_hwnd(id);
        if !hwnd.is_null() {
            let wide = crate::sys::wide(text);
            unsafe {
                SetWindowTextW(hwnd, wide.as_ptr());
            }
        }
    }

    pub fn text(&self, id: i32) -> String {
        let hwnd = self.control_hwnd(id);
        if hwnd.is_null() {
            return String::new();
        }
        unsafe {
            let len = GetWindowTextLengthW(hwnd);
            let mut buffer = vec![0u16; len as usize + 1];
            let copied = GetWindowTextW(hwnd, buffer.as_mut_ptr(), buffer.len() as i32);
            crate::sys::from_wide(&buffer[..copied as usize])
        }
    }

    pub fn checked(&self, id: i32) -> bool {
        let hwnd = self.control_hwnd(id);
        if hwnd.is_null() {
            return false;
        }
        unsafe { SendMessageW(hwnd, BM_GETCHECK, 0, 0) == 1 }
    }

    pub fn set_checked(&mut self, id: i32, checked: bool) {
        let hwnd = self.control_hwnd(id);
        if !hwnd.is_null() {
            unsafe {
                SendMessageW(hwnd, BM_SETCHECK, if checked { 1 } else { 0 }, 0);
            }
        }
    }

    pub fn set_enabled(&mut self, id: i32, enabled: bool) {
        let hwnd = self.control_hwnd(id);
        if !hwnd.is_null() {
            unsafe {
                EnableWindow(hwnd, if enabled { 1 } else { 0 });
            }
        }
    }

    pub fn show(&mut self, id: i32, visible: bool) {
        let hwnd = self.control_hwnd(id);
        if !hwnd.is_null() {
            unsafe {
                ShowWindow(hwnd, if visible { SW_SHOW } else { SW_HIDE });
            }
        }
    }

    pub fn focus(&self, id: i32) {
        let hwnd = self.control_hwnd(id);
        if !hwnd.is_null() {
            unsafe {
                SetFocus(hwnd);
            }
        }
    }

    pub fn invalidate(&self) {
        if !self.hwnd.is_null() {
            unsafe {
                InvalidateRect(self.hwnd, std::ptr::null(), 0);
            }
        }
    }

    /// Posts a window message from a worker thread.
    pub fn post(&self, msg: u32) {
        if !self.hwnd.is_null() {
            unsafe {
                PostMessageW(self.hwnd, msg, 0, 0);
            }
        }
    }

    /// Raw window handle, for posting progress messages from a worker thread.
    pub fn window_handle(&self) -> isize {
        self.hwnd as isize
    }

    /// Posts a message to a window handle captured with [`Ui::window_handle`].
    pub fn post_to(handle: isize, msg: u32) {
        if handle != 0 {
            unsafe {
                PostMessageW(handle as HWND, msg, 0, 0);
            }
        }
    }

    /// Requests window closure by the window procedure.
    pub fn close(&mut self) {
        self.close_requested = true;
    }

    /// Requests closure and records the process exit code.
    pub fn quit(&mut self, code: i32) {
        self.quit_code = code;
        self.close_requested = true;
    }

    pub fn message_box(&self, text: &str, flags: u32) -> i32 {
        let text_w = crate::sys::wide(text);
        let caption = crate::sys::wide("Luma Music");
        unsafe { MessageBoxW(self.hwnd, text_w.as_ptr(), caption.as_ptr(), flags) }
    }

    fn paint(&self) {
        unsafe {
            let mut ps: PAINTSTRUCT = std::mem::zeroed();
            let hdc = BeginPaint(self.hwnd, &mut ps);
            let mut client: RECT = std::mem::zeroed();
            GetClientRect(self.hwnd, &mut client);

            // Body background.
            FillRect(hdc, &client, self.brushes.bg);

            // Header band with a tri-colour accent strip (referencing the
            // Luma Music brand gradient: blue -> violet -> pink).
            let header_h = self.px(88);
            let header = RECT {
                left: 0,
                top: 0,
                right: client.right,
                bottom: header_h,
            };
            FillRect(hdc, &header, self.brushes.header);
            let strip = self.px(3).max(2);
            let width = client.right;
            let first = RECT {
                left: 0,
                top: header_h - strip,
                right: width * 40 / 100,
                bottom: header_h,
            };
            let second = RECT {
                left: width * 40 / 100,
                top: header_h - strip,
                right: width * 70 / 100,
                bottom: header_h,
            };
            let third = RECT {
                left: width * 70 / 100,
                top: header_h - strip,
                right: width,
                bottom: header_h,
            };
            FillRect(hdc, &first, self.brushes.blue);
            FillRect(hdc, &second, self.brushes.violet);
            FillRect(hdc, &third, self.brushes.pink);

            SetBkMode(hdc, 1);
            let previous = SelectObject(hdc, self.fonts.title as HGDIOBJ);
            SetTextColor(hdc, TEXT_COLOR);
            let title = crate::sys::wide(&self.header_title);
            let mut title_rect = RECT {
                left: self.px(24),
                top: self.px(14),
                right: client.right - self.px(24),
                bottom: self.px(48),
            };
            DrawTextW(
                hdc,
                title.as_ptr(),
                -1,
                &mut title_rect,
                DT_LEFT | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX,
            );

            SelectObject(hdc, self.fonts.small as HGDIOBJ);
            SetTextColor(hdc, MUTED_COLOR);
            let subtitle = crate::sys::wide(&self.header_subtitle);
            let mut subtitle_rect = RECT {
                left: self.px(25),
                top: self.px(52),
                right: client.right - self.px(24),
                bottom: self.px(74),
            };
            DrawTextW(
                hdc,
                subtitle.as_ptr(),
                -1,
                &mut subtitle_rect,
                DT_LEFT | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX,
            );
            SelectObject(hdc, previous);

            // Custom progress bar.
            if let Some((x, y, width, height)) = self.progress_rect {
                let (x, y, w, h) = (self.px(x), self.px(y), self.px(width), self.px(height));
                let radius = h;
                let null_pen = GetStockObject(8); // NULL_PEN
                let old_pen = SelectObject(hdc, null_pen);
                SelectObject(hdc, self.brushes.track as HGDIOBJ);
                RoundRect(hdc, x, y, x + w, y + h, radius, radius);
                if self.progress_value > 0 {
                    let value = self.progress_value as i64;
                    let fill = ((w as i64 * value) / 1000).clamp(h as i64, w as i64) as i32;
                    let fill_brush = if self.progress_value >= 1000 {
                        self.brushes.done
                    } else {
                        self.brushes.accent
                    };
                    SelectObject(hdc, fill_brush as HGDIOBJ);
                    RoundRect(hdc, x, y, x + fill, y + h, radius, radius);
                }
                SelectObject(hdc, old_pen);
            }
            EndPaint(self.hwnd, &ps);
        }
    }

    fn color_control(&self, msg: u32, hdc: HDC, ctrl: HWND) -> LRESULT {
        let id = unsafe { GetDlgCtrlID(ctrl) };
        let color = self
            .control(id)
            .map(|control| control.color)
            .unwrap_or(TEXT_COLOR);
        let brush = if msg == WM_CTLCOLOREDIT {
            self.brushes.white
        } else {
            self.brushes.bg
        };
        unsafe {
            SetBkMode(hdc, 1);
            SetTextColor(hdc, color);
        }
        brush as LRESULT
    }

    fn draw_item(&self, ptr: *const DRAWITEMSTRUCT) -> LRESULT {
        if ptr.is_null() {
            return 0;
        }
        let item = unsafe { &*ptr };
        let Some(control) = self.control(item.CtlID as i32) else {
            return 0;
        };
        if !control.is_owner_draw {
            return 0;
        }
        unsafe {
            let disabled = item.itemState & ODS_DISABLED != 0;
            let pressed = item.itemState & ODS_SELECTED != 0;
            let brush = if disabled {
                self.brushes.accent_disabled
            } else if pressed {
                self.brushes.accent_pressed
            } else {
                self.brushes.accent
            };
            let null_pen = GetStockObject(8);
            let old_pen = SelectObject(item.hDC, null_pen);
            SelectObject(item.hDC, brush as HGDIOBJ);
            let radius = self.px(10);
            RoundRect(
                item.hDC,
                item.rcItem.left,
                item.rcItem.top,
                item.rcItem.right,
                item.rcItem.bottom,
                radius,
                radius,
            );
            SelectObject(item.hDC, old_pen);

            let mut text = vec![0u16; 160];
            let len = GetWindowTextW(item.hwndItem, text.as_mut_ptr(), text.len() as i32);
            let old_font = SelectObject(item.hDC, self.fonts.bold as HGDIOBJ);
            SetBkMode(item.hDC, 1);
            SetTextColor(
                item.hDC,
                if disabled {
                    rgb(0xF5, 0xF6, 0xFA)
                } else {
                    WHITE_COLOR
                },
            );
            let mut rect = item.rcItem;
            DrawTextW(
                item.hDC,
                text.as_ptr(),
                len,
                &mut rect,
                DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
            );
            SelectObject(item.hDC, old_font);
        }
        1
    }
}

fn dispatch(window: &mut Window, event: UiEvent) {
    let Window { ui, handler } = window;
    handler(ui, event);
}

unsafe extern "system" fn window_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if msg == WM_NCCREATE {
        let create = lparam as *const CREATESTRUCTW;
        let param = unsafe { (*create).lpCreateParams };
        unsafe {
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, param as isize);
        }
        return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
    }
    let ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *mut Window;
    if ptr.is_null() {
        return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
    }
    let mut result: LRESULT = 0;
    let mut destroy = false;
    let mut handled = true;
    {
        let window = unsafe { &mut *ptr };
        match msg {
            WM_CREATE => {
                let icon =
                    unsafe { LoadIconW(GetModuleHandleW(std::ptr::null()), 1 as *const u16) };
                if !icon.is_null() {
                    unsafe {
                        SendMessageW(hwnd, WM_SETICON, 0, icon as isize);
                        SendMessageW(hwnd, WM_SETICON, 1, icon as isize);
                    }
                }
                result = 0;
            }
            WM_PAINT => {
                window.ui.paint();
                result = 0;
            }
            WM_ERASEBKGND => {
                result = 1;
            }
            WM_CTLCOLORSTATIC | WM_CTLCOLORBTN | WM_CTLCOLOREDIT => {
                result = window.ui.color_control(msg, wparam as HDC, lparam as HWND);
            }
            WM_COMMAND => {
                let id = (wparam & 0xFFFF) as i32;
                let code = ((wparam >> 16) & 0xFFFF) as u32;
                let is_edit = window
                    .ui
                    .control(id)
                    .map(|control| control.is_edit)
                    .unwrap_or(false);
                if is_edit {
                    if code == EN_CHANGE {
                        dispatch(window, UiEvent::PathEdited);
                    }
                } else {
                    dispatch(window, UiEvent::Command { id, code });
                }
                destroy = window.ui.close_requested;
                result = 0;
            }
            WM_DRAWITEM => {
                result = window.ui.draw_item(lparam as *const DRAWITEMSTRUCT);
            }
            WM_DPICHANGED => {
                let new_dpi = ((wparam >> 16) & 0xFFFF) as u32;
                let suggested = lparam as *const RECT;
                if !suggested.is_null() {
                    let rect = unsafe { *suggested };
                    unsafe {
                        SetWindowPos(
                            hwnd,
                            std::ptr::null_mut(),
                            rect.left,
                            rect.top,
                            rect.right - rect.left,
                            rect.bottom - rect.top,
                            SWP_NOZORDER | SWP_NOACTIVATE,
                        );
                    }
                }
                window.ui.set_dpi(new_dpi);
                window.ui.invalidate();
                result = 0;
            }
            WM_KEYDOWN => {
                match wparam {
                    VK_ESCAPE => {
                        dispatch(window, UiEvent::CloseRequested);
                    }
                    VK_RETURN => {
                        let primary = window.ui.primary_id;
                        if primary != 0 {
                            dispatch(
                                window,
                                UiEvent::Command {
                                    id: primary,
                                    code: 0,
                                },
                            );
                        }
                    }
                    _ => {}
                }
                destroy = window.ui.close_requested;
                result = 0;
            }
            WM_CLOSE => {
                dispatch(window, UiEvent::CloseRequested);
                destroy = window.ui.close_requested;
                result = 0;
            }
            MSG_PROGRESS => {
                dispatch(window, UiEvent::Progress);
                destroy = window.ui.close_requested;
                result = 0;
            }
            MSG_WORKER_DONE => {
                dispatch(window, UiEvent::WorkerDone);
                destroy = window.ui.close_requested;
                result = 0;
            }
            WM_DESTROY => {
                unsafe { PostQuitMessage(0) };
                result = 0;
            }
            _ => {
                handled = false;
            }
        }
    }
    if !handled {
        return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
    }
    if destroy {
        unsafe {
            DestroyWindow(hwnd);
        }
    }
    result
}

/// Creates the window, runs the message loop and returns the exit code set by
/// the handler through `Ui::quit` (0 by default).
pub fn run_ui(
    title: &str,
    client_width: i32,
    client_height: i32,
    header_title: &str,
    header_subtitle: &str,
    handler: Box<dyn FnMut(&mut Ui, UiEvent)>,
) -> i32 {
    unsafe {
        let instance = GetModuleHandleW(std::ptr::null());
        let class_name = crate::sys::wide("LumaInstallerWindow");
        let class = WNDCLASSW {
            style: 0x0003,
            lpfnWndProc: Some(window_proc),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: instance,
            hIcon: std::ptr::null_mut(),
            hCursor: LoadCursorW(std::ptr::null_mut(), IDC_ARROW),
            hbrBackground: std::ptr::null_mut(),
            lpszMenuName: std::ptr::null(),
            lpszClassName: class_name.as_ptr(),
        };
        RegisterClassW(&class);

        let mut window: Box<Window> = Box::new(Window {
            ui: Ui::new(header_title, header_subtitle),
            handler,
        });
        let style = WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX | WS_CLIPCHILDREN;
        let title_w = crate::sys::wide(title);
        let hwnd = CreateWindowExW(
            0,
            class_name.as_ptr(),
            title_w.as_ptr(),
            style,
            0,
            0,
            120,
            120,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            instance,
            &*window as *const Window as *const core::ffi::c_void,
        );
        if hwnd.is_null() {
            return 1;
        }
        let dpi = {
            let value = GetDpiForWindow(hwnd);
            if value == 0 { 96 } else { value }
        };
        window.ui.attach(hwnd, dpi);

        let mut rect = RECT {
            left: 0,
            top: 0,
            right: window.ui.px(client_width),
            bottom: window.ui.px(client_height),
        };
        AdjustWindowRectEx(&mut rect, style, 0, 0);
        let win_width = rect.right - rect.left;
        let win_height = rect.bottom - rect.top;
        let mut work: RECT = std::mem::zeroed();
        SystemParametersInfoW(
            SPI_GETWORKAREA,
            0,
            &mut work as *mut RECT as *mut core::ffi::c_void,
            0,
        );
        let work_width = (work.right - work.left).max(win_width);
        let work_height = (work.bottom - work.top).max(win_height);
        let x = work.left + (work_width - win_width) / 2;
        let y = work.top + (work_height - win_height) / 2;
        SetWindowPos(
            hwnd,
            std::ptr::null_mut(),
            x,
            y,
            win_width,
            win_height,
            SWP_NOZORDER | SWP_NOACTIVATE,
        );

        dispatch(&mut window, UiEvent::Init);
        let _ = SW_SHOWNORMAL_CMD;
        ShowWindow(hwnd, SW_SHOW);
        UpdateWindow(hwnd);

        let mut message: MSG = std::mem::zeroed();
        loop {
            let ret = GetMessageW(&mut message, std::ptr::null_mut(), 0, 0);
            if ret <= 0 {
                break;
            }
            TranslateMessage(&message);
            DispatchMessageW(&message);
        }
        window.ui.quit_code
    }
}

/// Small error dialog for failures before the main window exists.
pub fn error_box(text: &str) {
    let text_w = crate::sys::wide(text);
    let caption = crate::sys::wide("Luma Music");
    unsafe {
        MessageBoxW(
            std::ptr::null_mut(),
            text_w.as_ptr(),
            caption.as_ptr(),
            MB_OK | MB_ICONERROR | MB_SETFOREGROUND,
        );
    }
}

/// Keeps the compiler honest about `GetCurrentProcessId` being part of the
/// intended Win32 surface (used by callers in sibling modules).
pub fn current_pid() -> u32 {
    unsafe { GetCurrentProcessId() }
}
