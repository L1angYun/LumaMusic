//! Luma Music Windows setup (pure Win32 UI, no external UI framework).
//!
//! Normal launch shows a small installer window; `/S` or `--silent` installs
//! without any UI and reports the result through the process exit code.

#![windows_subsystem = "windows"]

use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use luma_installer::engine::{self, InstallError, InstallOptions, InstallSummary, MigrateMode};
use luma_installer::gui::{self, IDYES, MB_DEFBUTTON2, MB_ICONWARNING, MB_YESNO, Ui, UiEvent};
use luma_installer::payload::{self, EmbeddedPayload};
use luma_installer::sys;

const USAGE: &str = "Luma Music 安装程序\n\
\n\
用法：\n\
  LumaMusic-<版本>-windows-x64-setup.exe [选项]\n\
\n\
选项：\n\
  /S, --silent             静默安装（不显示界面）\n\
  --dir <路径>             指定安装目录（默认 %LOCALAPPDATA%\\Programs\\LumaMusic）\n\
  --desktop                创建桌面快捷方式（默认不创建）\n\
  --no-desktop             不创建桌面快捷方式\n\
  --no-start-menu          不创建开始菜单快捷方式\n\
  --no-shortcuts           不创建任何快捷方式\n\
  --migrate-from <路径>    从指定的便携版 LumaData 目录迁移数据\n\
  --no-migrate             不迁移便携版数据\n\
  --force-close            静默安装时自动关闭正在运行的 Luma Music\n\
  --relaunch               静默安装成功后启动 Luma Music\n\
  --wait-pid <PID>         开始安装前等待指定进程退出\n\
  --help                   显示此帮助\n\
  --version                显示版本\n\
\n\
退出码：\n\
  0 成功；1 失败（已回滚）；2 参数或安装目录无效；\n\
  10 Luma Music 正在运行；11 安装包无效；12 已取消\n";

#[derive(Debug)]
struct Cli {
    silent: bool,
    help: bool,
    version: bool,
    dir: Option<String>,
    start_menu: bool,
    desktop: bool,
    migrate_from: Option<String>,
    no_migrate: bool,
    force_close: bool,
    relaunch: bool,
    wait_pid: Option<u32>,
}

impl Default for Cli {
    fn default() -> Self {
        Cli {
            silent: false,
            help: false,
            version: false,
            dir: None,
            start_menu: true,
            desktop: false,
            migrate_from: None,
            no_migrate: false,
            force_close: false,
            relaunch: false,
            wait_pid: None,
        }
    }
}

fn next_value(
    args: &[String],
    index: &mut usize,
    inline: Option<&str>,
    option: &str,
) -> Result<String, String> {
    if let Some(value) = inline {
        return Ok(value.to_string());
    }
    *index += 1;
    args.get(*index)
        .cloned()
        .ok_or_else(|| format!("选项 {option} 缺少参数值。"))
}

fn parse_args(args: &[String]) -> Result<Cli, String> {
    let mut cli = Cli::default();
    let mut index = 0;
    while index < args.len() {
        let arg = args[index].clone();
        let (name, inline) = match arg.split_once('=') {
            Some((name, value)) if name.starts_with("--") => (name.to_string(), Some(value)),
            _ => (arg.clone(), None),
        };
        match name.as_str() {
            "/S" | "/s" | "--silent" | "/silent" => cli.silent = true,
            "--dir" | "/DIR" | "/D" => {
                cli.dir = Some(next_value(args, &mut index, inline, &name)?);
            }
            "--desktop" => cli.desktop = true,
            "--no-desktop" => cli.desktop = false,
            "--no-start-menu" => cli.start_menu = false,
            "--no-shortcuts" => {
                cli.start_menu = false;
                cli.desktop = false;
            }
            "--migrate-from" => {
                cli.migrate_from = Some(next_value(args, &mut index, inline, &name)?);
            }
            "--no-migrate" => cli.no_migrate = true,
            "--force-close" => cli.force_close = true,
            "--relaunch" => cli.relaunch = true,
            "--wait-pid" => {
                let raw = next_value(args, &mut index, inline, &name)?;
                let pid = raw
                    .parse::<u32>()
                    .ok()
                    .filter(|pid| *pid != 0)
                    .ok_or_else(|| "选项 --wait-pid 需要有效的进程 ID。".to_string())?;
                cli.wait_pid = Some(pid);
            }
            "--help" | "-h" | "/?" | "/h" => cli.help = true,
            "--version" | "-V" => cli.version = true,
            other => return Err(format!("未知选项：{other}")),
        }
        index += 1;
    }
    if cli.migrate_from.is_some() && cli.no_migrate {
        return Err("--migrate-from 与 --no-migrate 不能同时使用。".to_string());
    }
    Ok(cli)
}

fn resolve_dir(cli: &Cli) -> Result<PathBuf, String> {
    match &cli.dir {
        Some(raw) => engine::validate_install_dir(raw),
        None => {
            let default = engine::default_install_dir().map_err(|error| error.message())?;
            engine::validate_install_dir(&default.to_string_lossy())
        }
    }
}

fn main() {
    std::process::exit(real_main());
}

fn real_main() -> i32 {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let cli = match parse_args(&args) {
        Ok(cli) => cli,
        Err(message) => {
            eprintln!("{message}\n\n{USAGE}");
            return 2;
        }
    };
    if cli.help {
        print!("{USAGE}");
        return 0;
    }
    if cli.version {
        println!("Luma Music 安装程序 {}", env!("CARGO_PKG_VERSION"));
        return 0;
    }

    let payload = match payload::parse_payload(
        include_bytes!(concat!(env!("OUT_DIR"), "/payload.bin")),
        env!("CARGO_PKG_VERSION"),
    ) {
        Ok(payload) => payload,
        Err(error) => {
            let message = format!("安装包无效：{}", error.guidance());
            if cli.silent {
                eprintln!("{message}");
            } else {
                gui::error_box(&message);
            }
            return 11;
        }
    };

    let exe_path = match std::env::current_exe() {
        Ok(path) => path,
        Err(error) => {
            let message = format!("无法确定安装程序位置：{error}");
            if cli.silent {
                eprintln!("{message}");
            } else {
                gui::error_box(&message);
            }
            return 1;
        }
    };

    if cli.silent {
        run_silent(&payload, &cli)
    } else {
        run_gui(payload, &cli, &exe_path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(values: &[&str]) -> Result<Cli, String> {
        parse_args(
            &values
                .iter()
                .map(|value| value.to_string())
                .collect::<Vec<_>>(),
        )
    }

    #[test]
    fn updater_flags_are_parsed() {
        let cli = args(&[
            "/S",
            "--dir",
            "C:\\Luma",
            "--no-migrate",
            "--no-shortcuts",
            "--force-close",
            "--relaunch",
            "--wait-pid",
            "4321",
        ])
        .unwrap();
        assert!(cli.silent);
        assert!(cli.force_close);
        assert!(cli.relaunch);
        assert!(cli.no_migrate);
        assert!(!cli.desktop && !cli.start_menu);
        assert_eq!(cli.wait_pid, Some(4321));
        assert_eq!(cli.dir.as_deref(), Some("C:\\Luma"));
        assert_eq!(args(&["--wait-pid=99"]).unwrap().wait_pid, Some(99));
        assert!(args(&["--wait-pid", "0"]).is_err());
        assert!(args(&["--wait-pid", "abc"]).is_err());
        assert!(args(&["--wait-pid"]).is_err());
    }
}

fn run_silent(payload: &EmbeddedPayload, cli: &Cli) -> i32 {
    let target = match resolve_dir(cli) {
        Ok(target) => target,
        Err(message) => {
            eprintln!("安装失败：{message}");
            return 2;
        }
    };
    let migrate = if let Some(raw) = &cli.migrate_from {
        MigrateMode::From(PathBuf::from(raw))
    } else if cli.no_migrate {
        MigrateMode::Disabled
    } else {
        MigrateMode::Auto
    };
    if let Some(pid) = cli.wait_pid {
        // The updater starts setup before closing Luma, then exits. Wait for
        // that exact installed executable so its data is saved before files
        // are replaced; force_close below still handles a slow shutdown.
        let exe = target.join(luma_installer::uninstall_core::APP_EXE);
        sys::wait_for_process_at_path(pid, &exe, Duration::from_secs(15));
    }
    let options = InstallOptions {
        target_dir: target,
        start_menu: cli.start_menu,
        desktop: cli.desktop,
        force_close: cli.force_close,
        migrate,
    };
    let mut report = |permille: i32, stage: &str| {
        println!("[{:3}%] {}", permille / 10, stage);
    };
    match engine::run_install(payload, &options, &mut report) {
        Ok(summary) => {
            println!(
                "Luma Music {} 已安装到 {}",
                summary.version,
                summary.install_dir.display()
            );
            for warning in &summary.warnings {
                eprintln!("提示：{warning}");
            }
            if cli.relaunch {
                let exe = summary
                    .install_dir
                    .join(luma_installer::uninstall_core::APP_EXE);
                if let Err(error) = sys::launch_detached(&exe, &[], Some(&summary.install_dir)) {
                    eprintln!("安装成功，但无法启动 Luma Music：{error}");
                    return 1;
                }
            }
            0
        }
        Err(error) => {
            eprintln!("安装失败：{}", error.message());
            error.exit_code()
        }
    }
}

// ---------------------------------------------------------------------------
// GUI
// ---------------------------------------------------------------------------

const BTN_PRIMARY: i32 = 1;
const BTN_SECONDARY: i32 = 2;
const ID_DIR_LABEL: i32 = 100;
const EDIT_DIR: i32 = 101;
const BTN_BROWSE: i32 = 102;
const CHK_DESKTOP: i32 = 103;
const CHK_MIGRATE: i32 = 105;
const LBL_NOTE: i32 = 106;
const LBL_ERROR: i32 = 107;
const LBL_STAGE: i32 = 201;
const LBL_DONE_TITLE: i32 = 301;
const LBL_DONE_INFO: i32 = 302;
const LBL_FAIL_TITLE: i32 = 311;
const LBL_FAIL_INFO: i32 = 312;

const CLIENT_WIDTH: i32 = 600;
const CLIENT_HEIGHT: i32 = 420;
const PROGRESS_RECT: (i32, i32, i32, i32) = (32, 190, 536, 10);

const LAYOUT: &[(i32, i32, i32, i32, i32)] = &[
    (ID_DIR_LABEL, 32, 112, 536, 20),
    (EDIT_DIR, 32, 134, 404, 26),
    (BTN_BROWSE, 446, 134, 90, 26),
    (CHK_DESKTOP, 32, 176, 420, 22),
    (LBL_NOTE, 32, 206, 536, 40),
    (CHK_MIGRATE, 32, 252, 536, 22),
    (LBL_ERROR, 32, 286, 536, 44),
    (BTN_PRIMARY, 368, 360, 104, 34),
    (BTN_SECONDARY, 484, 360, 92, 34),
    (LBL_STAGE, 32, 150, 536, 24),
    (LBL_DONE_TITLE, 32, 124, 536, 26),
    (LBL_DONE_INFO, 32, 162, 536, 160),
    (LBL_FAIL_TITLE, 32, 124, 536, 26),
    (LBL_FAIL_INFO, 32, 162, 536, 160),
];

#[derive(Clone, Copy, PartialEq, Eq)]
enum Page {
    Options,
    Progress,
    Done,
    Failed,
}

struct Shared {
    progress: (i32, String),
    outcome: Option<Result<InstallSummary, InstallError>>,
}

struct App {
    payload: Arc<EmbeddedPayload>,
    default_dir: PathBuf,
    desktop: bool,
    detected_data: Option<PathBuf>,
    page: Page,
    force_attempted: bool,
    shared: Arc<Mutex<Shared>>,
    exit_code: i32,
}

fn hide_options(ui: &mut Ui) {
    for id in [
        ID_DIR_LABEL,
        EDIT_DIR,
        BTN_BROWSE,
        CHK_DESKTOP,
        LBL_NOTE,
        CHK_MIGRATE,
        LBL_ERROR,
    ] {
        ui.show(id, false);
    }
}

fn hide_pages(ui: &mut Ui) {
    for id in [
        LBL_STAGE,
        LBL_DONE_TITLE,
        LBL_DONE_INFO,
        LBL_FAIL_TITLE,
        LBL_FAIL_INFO,
    ] {
        ui.show(id, false);
    }
}

fn show_failure(ui: &mut Ui, app: &mut App, message: &str) {
    app.page = Page::Failed;
    app.exit_code = 1;
    hide_pages(ui);
    ui.set_progress_rect(None);
    ui.show(BTN_PRIMARY, false);
    ui.show(BTN_SECONDARY, true);
    ui.set_text(BTN_SECONDARY, "关闭");
    ui.set_primary(BTN_SECONDARY);
    ui.show(LBL_FAIL_TITLE, true);
    ui.set_text(LBL_FAIL_TITLE, "安装失败");
    ui.show(LBL_FAIL_INFO, true);
    ui.set_text(LBL_FAIL_INFO, message);
    ui.header_subtitle("安装未完成。");
    ui.focus(BTN_SECONDARY);
}

fn show_done(ui: &mut Ui, app: &mut App, summary: &InstallSummary) {
    app.page = Page::Done;
    app.exit_code = 0;
    hide_pages(ui);
    ui.set_progress_rect(None);
    ui.show(BTN_SECONDARY, false);
    ui.show(BTN_PRIMARY, true);
    ui.set_text(BTN_PRIMARY, "完成");
    ui.set_primary(BTN_PRIMARY);
    ui.show(LBL_DONE_TITLE, true);
    ui.set_text(
        LBL_DONE_TITLE,
        &format!("Luma Music {} 安装完成", summary.version),
    );
    let mut info = format!("安装位置：{}\n", summary.install_dir.display());
    if let Some(source) = &summary.migrated_from {
        info.push_str(&format!(
            "已从便携版迁移 {} 个文件到 LumaData（来源：{}）。\n",
            summary.migrated_files,
            source.display()
        ));
    } else if summary.data_dir.is_dir() {
        info.push_str(&format!(
            "已保留现有的 LumaData 数据目录：{}\n",
            summary.data_dir.display()
        ));
    } else {
        info.push_str("尚未创建 LumaData 数据目录（首次启动 Luma Music 时会在程序目录下创建）。\n");
    }
    match (&summary.start_menu_shortcut, &summary.desktop_shortcut) {
        (Some(_), Some(_)) => info.push_str("已创建开始菜单和桌面快捷方式。\n"),
        (Some(_), None) => info.push_str("已创建开始菜单快捷方式。\n"),
        (None, Some(_)) => info.push_str("已创建桌面快捷方式。\n"),
        (None, None) => info.push_str("未创建快捷方式。\n"),
    }
    if !summary.warnings.is_empty() {
        info.push('\n');
        for warning in &summary.warnings {
            info.push_str("提示：");
            info.push_str(warning);
            info.push('\n');
        }
    }
    ui.show(LBL_DONE_INFO, true);
    ui.set_text(LBL_DONE_INFO, info.trim_end());
    ui.header_subtitle("安装成功，可直接开始使用。");
    ui.focus(BTN_PRIMARY);
    ui.invalidate();
}

fn start_install(ui: &mut Ui, app: &mut App, force_close: bool) {
    let raw = ui.text(EDIT_DIR);
    let target = match engine::validate_install_dir(&raw) {
        Ok(target) => target,
        Err(message) => {
            ui.set_text(LBL_ERROR, &format!("无法安装：{message}"));
            ui.show(LBL_ERROR, true);
            ui.focus(EDIT_DIR);
            return;
        }
    };
    let migrate = match &app.detected_data {
        Some(source) if ui.checked(CHK_MIGRATE) => MigrateMode::From(source.clone()),
        _ => MigrateMode::Disabled,
    };
    let options = InstallOptions {
        target_dir: target,
        start_menu: true,
        desktop: ui.checked(CHK_DESKTOP),
        force_close,
        migrate,
    };
    app.page = Page::Progress;
    let handle = ui.window_handle();
    hide_options(ui);
    ui.show(LBL_ERROR, false);
    hide_pages(ui);
    ui.show(BTN_PRIMARY, false);
    ui.show(BTN_SECONDARY, false);
    ui.set_primary(0);
    ui.set_progress(0);
    ui.set_progress_rect(Some(PROGRESS_RECT));
    ui.show(LBL_STAGE, true);
    ui.set_text(LBL_STAGE, "正在准备安装…");
    ui.header_subtitle("正在安装，请稍候…");
    ui.focus(0);

    let shared = app.shared.clone();
    let payload = app.payload.clone();
    let worker_shared = shared.clone();
    let spawned = std::thread::Builder::new()
        .name("luma-install".to_string())
        .spawn(move || {
            let mut report = |permille: i32, stage: &str| {
                if let Ok(mut guard) = worker_shared.lock() {
                    guard.progress = (permille, stage.to_string());
                }
                Ui::post_to(handle, gui::MSG_PROGRESS);
            };
            let result = engine::run_install(&payload, &options, &mut report);
            if let Ok(mut guard) = shared.lock() {
                guard.outcome = Some(result);
            }
            Ui::post_to(handle, gui::MSG_WORKER_DONE);
        });
    if spawned.is_err() {
        show_failure(ui, app, "无法启动安装线程，请重试。");
    }
}

fn browse_for_folder(owner: isize, initial: &str) -> Option<PathBuf> {
    use windows_sys::Win32::System::Com::CoTaskMemFree;
    use windows_sys::Win32::UI::Shell::{
        BFFM_INITIALIZED, BFFM_SETSELECTIONW, BROWSEINFOW, SHBrowseForFolderW, SHGetPathFromIDListW,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::SendMessageW;

    unsafe extern "system" fn callback(
        hwnd: windows_sys::Win32::Foundation::HWND,
        message: u32,
        _wparam: isize,
        lparam: windows_sys::Win32::Foundation::LPARAM,
    ) -> i32 {
        if message == BFFM_INITIALIZED {
            // Select the current install directory in the tree.
            unsafe {
                SendMessageW(hwnd, BFFM_SETSELECTIONW, 1, lparam);
            }
        }
        0
    }

    let initial_w = sys::wide(initial);
    let title_w = sys::wide("选择 Luma Music 的安装位置");
    let mut display = [0u16; 260];
    let mut info: BROWSEINFOW = unsafe { std::mem::zeroed() };
    info.hwndOwner = owner as windows_sys::Win32::Foundation::HWND;
    info.pszDisplayName = display.as_mut_ptr();
    info.lpszTitle = title_w.as_ptr();
    // BIF_RETURNONLYFSDIRS | BIF_EDITBOX | BIF_NEWDIALOGSTYLE
    info.ulFlags = 0x0000_0001 | 0x0000_0010 | 0x0000_0040;
    info.lpfn = Some(callback);
    info.lParam = initial_w.as_ptr() as isize;
    unsafe {
        let pidl = SHBrowseForFolderW(&info);
        if pidl.is_null() {
            return None;
        }
        let mut path = [0u16; 260];
        let ok = SHGetPathFromIDListW(pidl, path.as_mut_ptr());
        CoTaskMemFree(pidl as *const core::ffi::c_void);
        if ok == 0 {
            return None;
        }
        let text = sys::from_wide(&path);
        if text.is_empty() {
            None
        } else {
            Some(PathBuf::from(text))
        }
    }
}

fn run_gui(payload: EmbeddedPayload, cli: &Cli, exe_path: &std::path::Path) -> i32 {
    let default_dir = match resolve_dir(cli) {
        Ok(dir) => dir,
        Err(message) => {
            gui::error_box(&format!("无法确定默认安装位置：{message}"));
            return 2;
        }
    };
    let exe_dir = exe_path.parent().unwrap_or(std::path::Path::new("."));
    let detected_data = engine::detect_portable_source(exe_dir, &default_dir);
    let migrate_text = detected_data
        .as_ref()
        .map(|source| format!("从便携版迁移 LumaData 数据（{}）", source.display()))
        .unwrap_or_else(|| "从便携版迁移 LumaData 数据".to_string());
    let app = App {
        payload: Arc::new(payload),
        default_dir,
        desktop: cli.desktop,
        detected_data,
        page: Page::Options,
        force_attempted: cli.force_close,
        shared: Arc::new(Mutex::new(Shared {
            progress: (0, String::new()),
            outcome: None,
        })),
        exit_code: 0,
    };
    let mut app = app;
    let handler = Box::new(move |ui: &mut Ui, event: UiEvent| {
        handle_event(ui, &mut app, &event, &migrate_text);
    });
    gui::run_ui(
        "安装 Luma Music",
        CLIENT_WIDTH,
        CLIENT_HEIGHT,
        "安装 Luma Music",
        "选择安装位置，几秒钟即可完成。",
        handler,
    )
}

fn handle_event(ui: &mut Ui, app: &mut App, event: &UiEvent, migrate_text: &str) {
    match event {
        UiEvent::Init => {
            ui.label(ID_DIR_LABEL, "安装位置（按当前用户安装，无需管理员权限）");
            ui.edit(EDIT_DIR, &app.default_dir.to_string_lossy());
            ui.button(BTN_BROWSE, "浏览…", false);
            ui.checkbox(CHK_DESKTOP, "创建桌面快捷方式", app.desktop);
            ui.muted_label(
                LBL_NOTE,
                "安装后在开始菜单创建“Luma Music”快捷方式，并在“应用和功能”中注册卸载项。\n不会修改系统目录，也不需要管理员权限。",
            );
            ui.checkbox(CHK_MIGRATE, migrate_text, true);
            ui.show(CHK_MIGRATE, app.detected_data.is_some());
            ui.colored_label(LBL_ERROR, "", gui::ERROR_COLOR);
            ui.show(LBL_ERROR, false);
            ui.primary_button(BTN_PRIMARY, "安装");
            ui.button(BTN_SECONDARY, "取消", false);
            ui.label(LBL_STAGE, "");
            ui.show(LBL_STAGE, false);
            ui.strong_label(LBL_DONE_TITLE, "");
            ui.show(LBL_DONE_TITLE, false);
            ui.label(LBL_DONE_INFO, "");
            ui.show(LBL_DONE_INFO, false);
            ui.colored_label(LBL_FAIL_TITLE, "", gui::ERROR_COLOR);
            ui.show(LBL_FAIL_TITLE, false);
            ui.label(LBL_FAIL_INFO, "");
            ui.show(LBL_FAIL_INFO, false);
            ui.layout(LAYOUT);
            ui.set_progress_rect(None);
            ui.focus(EDIT_DIR);
        }
        UiEvent::PathEdited => {
            if app.page == Page::Options {
                ui.show(LBL_ERROR, false);
            }
        }
        UiEvent::Command { id, .. } => match (app.page, *id) {
            (Page::Options, BTN_PRIMARY) | (Page::Done, BTN_PRIMARY) => {
                if app.page == Page::Options {
                    start_install(ui, app, false);
                } else {
                    ui.quit(app.exit_code);
                }
            }
            (Page::Options, BTN_SECONDARY) => ui.quit(0),
            (Page::Failed, BTN_SECONDARY) | (Page::Failed, BTN_PRIMARY) => ui.quit(app.exit_code),
            (Page::Done, BTN_SECONDARY) => ui.quit(app.exit_code),
            (Page::Options, BTN_BROWSE) => {
                let current = ui.text(EDIT_DIR);
                if let Some(folder) = browse_for_folder(ui.window_handle(), &current) {
                    ui.set_text(EDIT_DIR, &folder.to_string_lossy());
                    ui.show(LBL_ERROR, false);
                }
            }
            _ => {}
        },
        UiEvent::CloseRequested => {
            if app.page != Page::Progress {
                ui.quit(app.exit_code);
            }
        }
        UiEvent::Progress => {
            let progress = app
                .shared
                .lock()
                .map(|guard| guard.progress.clone())
                .unwrap_or((0, String::new()));
            ui.set_progress(progress.0);
            ui.set_text(LBL_STAGE, &progress.1);
            ui.invalidate();
        }
        UiEvent::WorkerDone => {
            let outcome = app
                .shared
                .lock()
                .ok()
                .and_then(|mut guard| guard.outcome.take());
            let Some(outcome) = outcome else { return };
            match outcome {
                Ok(summary) => show_done(ui, app, &summary),
                Err(InstallError::Running(processes)) if !app.force_attempted => {
                    app.force_attempted = true;
                    let message = format!(
                        "Luma Music 正在运行。\n\n是否关闭正在运行的 Luma Music 并继续安装？\n（{}）",
                        luma_installer::uninstall_core::RunningBlocked(processes).describe()
                    );
                    let answer =
                        ui.message_box(&message, MB_YESNO | MB_ICONWARNING | MB_DEFBUTTON2);
                    if answer == IDYES {
                        start_install(ui, app, true);
                    } else {
                        let messages = "已取消安装：请先退出 Luma Music。".to_string();
                        show_failure(ui, app, &messages);
                    }
                }
                Err(error) => {
                    let message = error.message();
                    show_failure(ui, app, &message);
                }
            }
        }
    }
}
