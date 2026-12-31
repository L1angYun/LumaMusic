//! Luma Music uninstaller (pure Win32 UI).
//!
//! The installed `Uninstall.exe` cannot delete itself while running, so it
//! copies itself to `%TEMP%\LumaUninstall-<pid>\` and relaunches that copy as
//! a temporary worker. The worker removes the program files, shortcuts, the
//! per-user uninstall registry entry and (optionally) `LumaData`.

#![windows_subsystem = "windows"]

#[path = "../../src/sys.rs"]
mod sys;

#[path = "../../src/gui.rs"]
mod gui;

#[path = "../../src/common/uninstall_core.rs"]
mod uninstall_core;

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use gui::{IDYES, MB_DEFBUTTON2, MB_ICONWARNING, MB_YESNO, Ui, UiEvent};
use uninstall_core::{
    APP_EXE, CoreSummary, EXIT_FAILED, EXIT_OK, EXIT_USAGE, UNINSTALLER_EXE, UninstallError,
};

#[derive(Debug, Clone, Default)]
struct Cli {
    silent: bool,
    temp_worker: bool,
    remove_data: bool,
    force_close: bool,
    install_dir: Option<PathBuf>,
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
            // Accepted for compatibility with the registry UninstallString.
            "--uninstall" | "/uninstall" => {}
            "--silent" | "/S" | "/s" => cli.silent = true,
            "--remove-data" => cli.remove_data = true,
            "--force-close" => cli.force_close = true,
            "--temp-worker" => cli.temp_worker = true,
            "--install-dir" | "--dir" => {
                cli.install_dir = Some(PathBuf::from(next_value(args, &mut index, inline, &name)?));
            }
            other => return Err(format!("未知选项：{other}")),
        }
        index += 1;
    }
    Ok(cli)
}

fn is_worker_temp_dir(dir: &Path) -> bool {
    dir.file_name()
        .map(|name| name.to_string_lossy().starts_with("LumaUninstall-"))
        .unwrap_or(false)
}

/// Resolves the installation directory from `--install-dir`, the directory of
/// the running executable, or the registry `InstallLocation` value.
fn resolve_install_dir(self_exe: &Path, cli: &Cli) -> Result<PathBuf, UninstallError> {
    if let Some(dir) = &cli.install_dir {
        return uninstall_core::validate_uninstall_dir(dir).map_err(UninstallError::Usage);
    }
    if let Some(exe_dir) = self_exe.parent() {
        let exe_dir = sys::normalize_path(exe_dir);
        if !is_worker_temp_dir(&exe_dir)
            && (exe_dir.join(UNINSTALLER_EXE).is_file()
                || exe_dir.join(APP_EXE).is_file()
                || exe_dir.join("install-manifest.json").is_file())
        {
            return uninstall_core::validate_uninstall_dir(&exe_dir).map_err(UninstallError::Usage);
        }
    }
    match uninstall_core::read_install_location() {
        Some(dir) => uninstall_core::validate_uninstall_dir(&dir).map_err(UninstallError::Usage),
        None => Err(UninstallError::Usage(
            "未找到 Luma Music 的安装位置，请使用 --install-dir <路径> 指定安装目录。".to_string(),
        )),
    }
}

fn cleanup_after_exit(self_exe: &Path, old_exe: Option<&Path>) {
    if let Some(temp_dir) = self_exe.parent() {
        if is_worker_temp_dir(temp_dir) {
            uninstall_core::schedule_temp_cleanup(temp_dir, old_exe);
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
            eprintln!("{message}");
            return EXIT_USAGE;
        }
    };
    let self_exe = match std::env::current_exe() {
        Ok(path) => sys::normalize_path(&path),
        Err(error) => {
            let message = format!("无法确定卸载程序位置：{error}");
            if cli.silent {
                eprintln!("{message}");
            } else {
                gui::error_box(&message);
            }
            return EXIT_FAILED;
        }
    };
    if cli.temp_worker {
        if cli.silent {
            run_worker_silent(&cli, &self_exe)
        } else {
            run_worker_gui(&cli, &self_exe)
        }
    } else if cli.silent {
        run_silent_launcher(&cli, &self_exe)
    } else {
        run_gui_launcher(&cli, &self_exe)
    }
}

// ---------------------------------------------------------------------------
// Silent mode
// ---------------------------------------------------------------------------

fn run_silent_launcher(cli: &Cli, self_exe: &Path) -> i32 {
    let dir = match resolve_install_dir(self_exe, cli) {
        Ok(dir) => dir,
        Err(error) => {
            eprintln!("{}", error.message());
            return error.exit_code();
        }
    };
    let mut report = |_permille: i32, _stage: &str| {};
    if let Err(error) = uninstall_core::stop_luma(cli.force_close, &mut report) {
        eprintln!("{}", error.message());
        return error.exit_code();
    }
    let (temp_dir, worker) = match uninstall_core::copy_self_to_temp(self_exe) {
        Ok(pair) => pair,
        Err(message) => {
            eprintln!("{message}");
            return EXIT_FAILED;
        }
    };
    let mut worker_args: Vec<OsString> = vec![
        OsString::from("--temp-worker"),
        OsString::from("--silent"),
        OsString::from("--install-dir"),
        dir.clone().into_os_string(),
    ];
    if cli.remove_data {
        worker_args.push(OsString::from("--remove-data"));
    }
    if cli.force_close {
        worker_args.push(OsString::from("--force-close"));
    }
    let cwd = uninstall_core::temp_base_dir();
    match sys::spawn_and_wait(&worker, &worker_args, cwd.as_deref()) {
        Ok(code) => code as i32,
        Err(message) => {
            eprintln!("{message}");
            let _ = sys::delete_tree(&temp_dir);
            EXIT_FAILED
        }
    }
}

fn run_worker_silent(cli: &Cli, self_exe: &Path) -> i32 {
    let dir = match resolve_install_dir(self_exe, cli) {
        Ok(dir) => dir,
        Err(error) => {
            eprintln!("{}", error.message());
            cleanup_after_exit(self_exe, None);
            return error.exit_code();
        }
    };
    let mut report = |_permille: i32, _stage: &str| {};
    if let Err(error) = uninstall_core::stop_luma(cli.force_close, &mut report) {
        eprintln!("{}", error.message());
        cleanup_after_exit(self_exe, None);
        return error.exit_code();
    }
    match uninstall_core::uninstall_core(&dir, cli.remove_data, &mut report) {
        Ok(summary) => {
            for warning in &summary.warnings {
                eprintln!("提示：{warning}");
            }
            println!("Luma Music 已卸载。");
            cleanup_after_exit(self_exe, summary.leftover_old_exe.as_deref());
            EXIT_OK
        }
        Err(error) => {
            eprintln!("卸载失败：{}", error.message());
            cleanup_after_exit(self_exe, None);
            error.exit_code()
        }
    }
}

// ---------------------------------------------------------------------------
// GUI
// ---------------------------------------------------------------------------

const BTN_PRIMARY: i32 = 1;
const BTN_SECONDARY: i32 = 2;
const CHK_REMOVE_DATA: i32 = 101;
const LBL_LOCATION: i32 = 102;
const LBL_WARN: i32 = 103;
const LBL_STAGE: i32 = 201;
const LBL_DONE_TITLE: i32 = 301;
const LBL_DONE_INFO: i32 = 302;
const LBL_FAIL_TITLE: i32 = 311;
const LBL_FAIL_INFO: i32 = 312;

const CLIENT_WIDTH: i32 = 600;
const CLIENT_HEIGHT: i32 = 400;
const PROGRESS_RECT: (i32, i32, i32, i32) = (32, 190, 536, 10);

const LAYOUT: &[(i32, i32, i32, i32, i32)] = &[
    (LBL_LOCATION, 32, 116, 536, 44),
    (CHK_REMOVE_DATA, 32, 176, 536, 24),
    (LBL_WARN, 32, 212, 536, 48),
    (BTN_PRIMARY, 368, 336, 104, 34),
    (BTN_SECONDARY, 484, 336, 92, 34),
    (LBL_STAGE, 32, 150, 536, 24),
    (LBL_DONE_TITLE, 32, 124, 536, 26),
    (LBL_DONE_INFO, 32, 162, 536, 140),
    (LBL_FAIL_TITLE, 32, 124, 536, 26),
    (LBL_FAIL_INFO, 32, 162, 536, 140),
];

#[derive(Clone, Copy, PartialEq, Eq)]
enum Page {
    Confirm,
    Progress,
    Done,
    Failed,
}

struct Shared {
    progress: (i32, String),
    outcome: Option<Result<CoreSummary, String>>,
    leftover: Option<PathBuf>,
}

struct App {
    dir: PathBuf,
    self_exe: PathBuf,
    remove_data: bool,
    force_close: bool,
    /// True when this GUI process is the temporary worker performing the
    /// uninstall; false for the installed launcher (confirmation page).
    worker: bool,
    page: Page,
    shared: Arc<Mutex<Shared>>,
    exit_code: i32,
}

fn page_controls() -> [i32; 9] {
    [
        LBL_LOCATION,
        CHK_REMOVE_DATA,
        LBL_WARN,
        LBL_STAGE,
        LBL_DONE_TITLE,
        LBL_DONE_INFO,
        LBL_FAIL_TITLE,
        LBL_FAIL_INFO,
        BTN_SECONDARY,
    ]
}

fn hide_all(ui: &mut Ui) {
    for id in page_controls() {
        ui.show(id, false);
    }
    ui.show(BTN_PRIMARY, false);
    ui.show(BTN_SECONDARY, false);
}

fn show_failure(ui: &mut Ui, app: &mut App, message: &str) {
    app.page = Page::Failed;
    app.exit_code = 1;
    hide_all(ui);
    ui.set_progress_rect(None);
    ui.colored_label(LBL_FAIL_TITLE, "", gui::ERROR_COLOR);
    ui.show(LBL_FAIL_TITLE, true);
    ui.set_text(LBL_FAIL_TITLE, "卸载未完成");
    ui.show(LBL_FAIL_INFO, true);
    ui.set_text(LBL_FAIL_INFO, message);
    ui.show(BTN_SECONDARY, true);
    ui.set_text(BTN_SECONDARY, "关闭");
    ui.set_primary(BTN_SECONDARY);
    ui.header_subtitle("卸载未完成。");
    ui.focus(BTN_SECONDARY);
}

fn show_done(ui: &mut Ui, app: &mut App, summary: &CoreSummary) {
    app.page = Page::Done;
    app.exit_code = 0;
    hide_all(ui);
    ui.set_progress_rect(None);
    ui.show(LBL_DONE_TITLE, true);
    ui.set_text(LBL_DONE_TITLE, "Luma Music 已卸载");
    let mut info = String::from("程序文件、快捷方式和“应用和功能”中的卸载项已移除。\n");
    if summary.data_removed {
        info.push_str("已删除 LumaData 用户数据。\n");
    } else if summary.data_dir.is_dir() {
        info.push_str(&format!(
            "已保留 LumaData 用户数据：{}\n",
            summary.data_dir.display()
        ));
    } else {
        info.push_str("未发现 LumaData 用户数据。\n");
    }
    if summary.leftover_old_exe.is_some() {
        info.push_str("卸载程序副本将在后台自动清理。\n");
    }
    for warning in &summary.warnings {
        info.push_str("提示：");
        info.push_str(warning);
        info.push('\n');
    }
    ui.show(LBL_DONE_INFO, true);
    ui.set_text(LBL_DONE_INFO, info.trim_end());
    ui.show(BTN_SECONDARY, true);
    ui.set_text(BTN_SECONDARY, "关闭");
    ui.set_primary(BTN_SECONDARY);
    ui.header_subtitle("卸载完成。");
    ui.focus(BTN_SECONDARY);
    ui.invalidate();
}

fn start_worker_uninstall(ui: &mut Ui, app: &mut App) {
    app.page = Page::Progress;
    hide_all(ui);
    ui.set_progress(0);
    ui.set_progress_rect(Some(PROGRESS_RECT));
    ui.show(LBL_STAGE, true);
    ui.set_text(LBL_STAGE, "正在准备卸载…");
    ui.set_primary(0);
    ui.header_subtitle("正在卸载，请稍候…");
    ui.focus(0);

    let handle = ui.window_handle();
    let shared = app.shared.clone();
    let worker_shared = shared.clone();
    let dir = app.dir.clone();
    let remove_data = app.remove_data;
    let force_close = app.force_close;
    let spawned = std::thread::Builder::new()
        .name("luma-uninstall".to_string())
        .spawn(move || {
            let mut report = |permille: i32, stage: &str| {
                if let Ok(mut guard) = worker_shared.lock() {
                    guard.progress = (permille, stage.to_string());
                }
                Ui::post_to(handle, gui::MSG_PROGRESS);
            };
            let result = match uninstall_core::stop_luma(force_close, &mut report) {
                Ok(()) => uninstall_core::uninstall_core(&dir, remove_data, &mut report)
                    .map_err(|error| error.message()),
                Err(error) => Err(error.message()),
            };
            if let Ok(mut guard) = shared.lock() {
                guard.outcome = Some(result);
            }
            Ui::post_to(handle, gui::MSG_WORKER_DONE);
        });
    if spawned.is_err() {
        show_failure(ui, app, "无法启动卸载线程，请重试。");
    }
}

fn handle_event(ui: &mut Ui, app: &mut App, event: &UiEvent) {
    match event {
        UiEvent::Init => {
            ui.label(LBL_LOCATION, "");
            ui.checkbox(
                CHK_REMOVE_DATA,
                "同时删除 LumaData（音乐缓存与用户数据，删除后不可恢复）",
                false,
            );
            ui.muted_label(
                LBL_WARN,
                "卸载将移除程序文件、快捷方式和“应用和功能”中的卸载项。\n若 Luma Music 正在运行，会先请求关闭。",
            );
            ui.primary_button(BTN_PRIMARY, "卸载");
            ui.button(BTN_SECONDARY, "取消", false);
            ui.label(LBL_STAGE, "");
            ui.strong_label(LBL_DONE_TITLE, "");
            ui.label(LBL_DONE_INFO, "");
            ui.colored_label(LBL_FAIL_TITLE, "", gui::ERROR_COLOR);
            ui.label(LBL_FAIL_INFO, "");
            ui.layout(LAYOUT);
            ui.set_progress_rect(None);
            hide_all(ui);
            if app.worker {
                start_worker_uninstall(ui, app);
            } else {
                app.page = Page::Confirm;
                ui.show(LBL_LOCATION, true);
                ui.set_text(LBL_LOCATION, &format!("安装位置：\n{}", app.dir.display()));
                ui.show(CHK_REMOVE_DATA, true);
                ui.show(LBL_WARN, true);
                ui.show(BTN_PRIMARY, true);
                ui.show(BTN_SECONDARY, true);
                ui.set_primary(BTN_PRIMARY);
                ui.focus(BTN_PRIMARY);
            }
        }
        UiEvent::PathEdited => {}
        UiEvent::Command { id, .. } => match (app.page, *id) {
            (Page::Confirm, BTN_PRIMARY) => uninstall_clicked(ui, app),
            (Page::Confirm, BTN_SECONDARY) => ui.quit(0),
            (Page::Done, BTN_SECONDARY) | (Page::Failed, BTN_SECONDARY) => ui.quit(app.exit_code),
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
            let outcome = {
                let mut guard = match app.shared.lock() {
                    Ok(guard) => guard,
                    Err(_) => return,
                };
                let outcome = guard.outcome.take();
                if let Some(Ok(summary)) = &outcome {
                    guard.leftover = summary.leftover_old_exe.clone();
                }
                outcome
            };
            let Some(outcome) = outcome else { return };
            match outcome {
                Ok(summary) => show_done(ui, app, &summary),
                Err(message) => show_failure(ui, app, &message),
            }
        }
    }
}

fn uninstall_clicked(ui: &mut Ui, app: &mut App) {
    let mut force_close = app.force_close;
    let running = sys::processes_named(APP_EXE);
    if !running.is_empty() && !force_close {
        let answer = ui.message_box(
            "Luma Music 正在运行。\n\n是否关闭正在运行的 Luma Music 并继续卸载？",
            MB_YESNO | MB_ICONWARNING | MB_DEFBUTTON2,
        );
        if answer != IDYES {
            return;
        }
        force_close = true;
    }
    if force_close
        && running
            .iter()
            .any(|process| sys::process_needs_elevation(process.pid))
    {
        ui.message_box(
            "Luma Music 正在以无法关闭的方式运行，请先手动退出 Luma Music 后再卸载。",
            gui::MB_OK | gui::MB_ICONERROR,
        );
        return;
    }
    let (temp_dir, worker) = match uninstall_core::copy_self_to_temp(&app.self_exe) {
        Ok(pair) => pair,
        Err(message) => {
            ui.message_box(
                &format!("无法启动卸载：{message}"),
                gui::MB_OK | gui::MB_ICONERROR,
            );
            return;
        }
    };
    let mut worker_args: Vec<OsString> = vec![
        OsString::from("--temp-worker"),
        OsString::from("--install-dir"),
        app.dir.clone().into_os_string(),
    ];
    if ui.checked(CHK_REMOVE_DATA) || app.remove_data {
        worker_args.push(OsString::from("--remove-data"));
    }
    if force_close {
        worker_args.push(OsString::from("--force-close"));
    }
    let cwd = uninstall_core::temp_base_dir();
    match sys::launch_detached(&worker, &worker_args, cwd.as_deref()) {
        Ok(_pid) => ui.quit(0),
        Err(message) => {
            let _ = sys::delete_tree(&temp_dir);
            ui.message_box(
                &format!("无法启动卸载：{message}"),
                gui::MB_OK | gui::MB_ICONERROR,
            );
        }
    }
}

fn run_gui_launcher(cli: &Cli, self_exe: &Path) -> i32 {
    let dir = match resolve_install_dir(self_exe, cli) {
        Ok(dir) => dir,
        Err(error) => {
            gui::error_box(&format!("无法卸载：{}", error.message()));
            return error.exit_code();
        }
    };
    let mut app = App {
        dir,
        self_exe: self_exe.to_path_buf(),
        remove_data: cli.remove_data,
        force_close: cli.force_close,
        worker: false,
        page: Page::Confirm,
        shared: Arc::new(Mutex::new(Shared {
            progress: (0, String::new()),
            outcome: None,
            leftover: None,
        })),
        exit_code: 0,
    };
    let handler = Box::new(move |ui: &mut Ui, event: UiEvent| {
        handle_event(ui, &mut app, &event);
    });
    gui::run_ui(
        "卸载 Luma Music",
        CLIENT_WIDTH,
        CLIENT_HEIGHT,
        "卸载 Luma Music",
        "将移除程序文件；默认保留 LumaData 用户数据。",
        handler,
    )
}

fn run_worker_gui(cli: &Cli, self_exe: &Path) -> i32 {
    let dir = match resolve_install_dir(self_exe, cli) {
        Ok(dir) => dir,
        Err(error) => {
            gui::error_box(&format!("无法卸载：{}", error.message()));
            cleanup_after_exit(self_exe, None);
            return error.exit_code();
        }
    };
    let shared = Arc::new(Mutex::new(Shared {
        progress: (0, String::new()),
        outcome: None,
        leftover: None,
    }));
    let app = App {
        dir,
        self_exe: self_exe.to_path_buf(),
        remove_data: cli.remove_data,
        force_close: cli.force_close,
        worker: true,
        page: Page::Progress,
        shared: shared.clone(),
        exit_code: 0,
    };
    let mut app = app;
    let handler = Box::new(move |ui: &mut Ui, event: UiEvent| {
        handle_event(ui, &mut app, &event);
    });
    let code = gui::run_ui(
        "卸载 Luma Music",
        CLIENT_WIDTH,
        CLIENT_HEIGHT,
        "卸载 Luma Music",
        "正在卸载，请稍候…",
        handler,
    );
    let leftover = shared.lock().ok().and_then(|guard| guard.leftover.clone());
    cleanup_after_exit(self_exe, leftover.as_deref());
    code
}
