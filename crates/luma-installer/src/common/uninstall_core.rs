//! Uninstall logic shared by the setup binary (which needs to stop a running
//! Luma Music before overwriting files) and the standalone uninstaller.
//!
//! This file is compiled into two crates through `#[path]`, so it must only
//! depend on `crate::sys` and std.

use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant};

use crate::sys::{self, RunningProcess};

/// Registry key holding the per-user uninstall entry.
pub const UNINSTALL_KEY: &str =
    "Software\\Microsoft\\Windows\\CurrentVersion\\Uninstall\\LumaMusic";
/// Main application executable.
pub const APP_EXE: &str = "LumaMusic.exe";
/// Uninstaller executable installed next to the application.
pub const UNINSTALLER_EXE: &str = "Uninstall.exe";
/// Name of the directory that stores user data (kept on uninstall by default).
pub const DATA_DIR_NAME: &str = "LumaData";
/// Files owned by the installer. The uninstaller removes exactly these.
pub const PUBLISHED_FILES: [&str; 6] = [
    "LumaMusic.exe",
    "Uninstall.exe",
    "README.md",
    "LICENSE",
    "THIRD_PARTY_NOTICES.txt",
    "install-manifest.json",
];
pub const START_MENU_FOLDER_NAME: &str = "Luma Music";
pub const SHORTCUT_FILE_NAME: &str = "Luma Music.lnk";
pub const SHORTCUT_DESCRIPTION: &str = "Luma Music 桌面音乐播放器";

pub const EXIT_OK: i32 = 0;
pub const EXIT_FAILED: i32 = 1;
pub const EXIT_USAGE: i32 = 2;
pub const EXIT_RUNNING: i32 = 10;
pub const EXIT_PAYLOAD: i32 = 11;
pub const EXIT_CANCELLED: i32 = 12;

/// Luma Music 正在运行，无法继续。
#[derive(Debug, Clone)]
pub struct RunningBlocked(pub Vec<RunningProcess>);

impl RunningBlocked {
    pub fn describe(&self) -> String {
        let list = self
            .0
            .iter()
            .map(|process| format!("PID {}", process.pid))
            .collect::<Vec<_>>()
            .join("、");
        format!("Luma Music 正在运行（{list}）。请先退出 Luma Music 再继续。")
    }
}

#[derive(Debug)]
pub enum UninstallError {
    Running(Vec<RunningProcess>),
    Io(String),
    Usage(String),
}

impl UninstallError {
    pub fn exit_code(&self) -> i32 {
        match self {
            UninstallError::Running(_) => EXIT_RUNNING,
            UninstallError::Usage(_) => EXIT_USAGE,
            UninstallError::Io(_) => EXIT_FAILED,
        }
    }

    pub fn message(&self) -> String {
        match self {
            UninstallError::Running(processes) => RunningBlocked(processes.clone()).describe(),
            UninstallError::Io(message) | UninstallError::Usage(message) => message.clone(),
        }
    }
}

/// Summary of a completed uninstall.
#[derive(Debug, Clone, Default)]
pub struct CoreSummary {
    pub data_dir: PathBuf,
    pub data_removed: bool,
    pub dir_removed: bool,
    pub warnings: Vec<String>,
    pub leftover_old_exe: Option<PathBuf>,
}

/// Reads `InstallLocation` from the uninstall registry key.
pub fn read_install_location() -> Option<PathBuf> {
    sys::reg_get_string(UNINSTALL_KEY, "InstallLocation")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
}

/// Validates that `dir` looks like a Luma Music installation directory.
pub fn validate_uninstall_dir(dir: &Path) -> Result<PathBuf, String> {
    let normalized = sys::normalize_path(dir);
    if !normalized.is_absolute() {
        return Err(format!("{} 不是完整的安装路径。", dir.display()));
    }
    if normalized.parent().is_none() {
        return Err("拒绝在磁盘根目录执行卸载。".to_string());
    }
    if !normalized.is_dir() {
        return Err(format!("未找到安装目录：{}", normalized.display()));
    }
    let has_marker = [UNINSTALLER_EXE, APP_EXE, "install-manifest.json"]
        .iter()
        .any(|name| normalized.join(name).is_file());
    if !has_marker {
        return Err(format!(
            "{} 不是 Luma Music 的安装目录（缺少 Uninstall.exe、LumaMusic.exe 或 install-manifest.json）。",
            normalized.display()
        ));
    }
    Ok(normalized)
}

/// Checks whether Luma Music is running. With `force` set, asks running
/// instances to close gracefully and terminates them if they do not exit.
pub fn stop_luma(force: bool, report: &mut dyn FnMut(i32, &str)) -> Result<(), UninstallError> {
    let running = sys::processes_named(APP_EXE);
    if running.is_empty() {
        return Ok(());
    }
    if !force {
        return Err(UninstallError::Running(running));
    }
    if running
        .iter()
        .any(|process| sys::process_needs_elevation(process.pid))
    {
        return Err(UninstallError::Running(running));
    }
    report(40, "正在请求 Luma Music 退出…");
    for process in &running {
        sys::request_graceful_close(process.pid);
    }
    let deadline = Instant::now() + Duration::from_secs(6);
    loop {
        if running
            .iter()
            .all(|process| !sys::process_alive(process.pid))
        {
            return Ok(());
        }
        if Instant::now() >= deadline {
            break;
        }
        thread::sleep(Duration::from_millis(100));
    }
    report(60, "正在结束未退出的 Luma Music 进程…");
    for process in &running {
        if sys::process_alive(process.pid) {
            if sys::process_needs_elevation(process.pid) {
                return Err(UninstallError::Running(running));
            }
            sys::terminate_process(process.pid);
        }
    }
    let deadline = Instant::now() + Duration::from_secs(4);
    loop {
        if running
            .iter()
            .all(|process| !sys::process_alive(process.pid))
        {
            return Ok(());
        }
        if Instant::now() >= deadline {
            break;
        }
        thread::sleep(Duration::from_millis(100));
    }
    let alive = running
        .into_iter()
        .filter(|process| sys::process_alive(process.pid))
        .collect();
    Err(UninstallError::Running(alive))
}

/// Start menu folder and shortcut path, e.g.
/// `%APPDATA%\Microsoft\Windows\Start Menu\Programs\Luma Music\Luma Music.lnk`.
pub fn start_menu_shortcut_path() -> Option<PathBuf> {
    sys::start_menu_programs_dir().map(|directory| {
        directory
            .join(START_MENU_FOLDER_NAME)
            .join(SHORTCUT_FILE_NAME)
    })
}

pub fn desktop_shortcut_path() -> Option<PathBuf> {
    sys::desktop_dir().map(|directory| directory.join(SHORTCUT_FILE_NAME))
}

/// Deletes both shortcuts if they exist. Returns warnings for failures.
pub fn remove_shortcuts() -> Vec<String> {
    let mut warnings = Vec::new();
    for (path, folder) in [
        (start_menu_shortcut_path(), true),
        (desktop_shortcut_path(), false),
    ] {
        let Some(path) = path else { continue };
        if !path.exists() {
            continue;
        }
        match fs::remove_file(&path) {
            Ok(()) => {
                if folder {
                    if let Some(parent) = path.parent() {
                        let _ = fs::remove_dir(parent);
                        if let Some(grandparent) = parent.parent() {
                            sys::notify_dir_updated(grandparent);
                        }
                    }
                } else if let Some(parent) = path.parent() {
                    sys::notify_dir_updated(parent);
                }
            }
            Err(error) => warnings.push(format!("无法删除快捷方式 {}：{error}", path.display())),
        }
    }
    warnings
}

/// Removes a file with a few retries (antivirus / indexer may briefly hold it).
fn remove_file_with_retry(path: &Path) -> Result<(), String> {
    if !path.exists() && !sys::file_exists(path) {
        return Ok(());
    }
    let mut last = String::new();
    for attempt in 0..6 {
        match fs::remove_file(path) {
            Ok(()) => return Ok(()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(error) => {
                last = error.to_string();
                if attempt < 5 {
                    thread::sleep(Duration::from_millis(150));
                }
            }
        }
    }
    Err(format!("无法删除 {}：{last}", path.display()))
}

/// Uninstalls the program files, shortcuts, registry entry and optionally the
/// user data directory. Running instances must already have been stopped.
pub fn uninstall_core(
    dir: &Path,
    remove_data: bool,
    report: &mut dyn FnMut(i32, &str),
) -> Result<CoreSummary, UninstallError> {
    let dir = sys::normalize_path(dir);
    let data_dir = dir.join(DATA_DIR_NAME);
    let mut summary = CoreSummary {
        data_dir: data_dir.clone(),
        ..CoreSummary::default()
    };
    let mut failures: Vec<String> = Vec::new();

    report(120, "正在删除程序文件…");
    for name in PUBLISHED_FILES {
        let path = dir.join(name);
        if name == UNINSTALLER_EXE && path.exists() {
            // The installed uninstaller may be the process that launched us.
            // A running executable can be renamed (but not deleted), so move
            // it aside and let the cleanup helper remove the renamed copy.
            let current = std::env::current_exe()
                .ok()
                .map(|exe| sys::normalize_path(&exe));
            if current.as_deref() == Some(path.as_path()) {
                summary.leftover_old_exe = Some(path.clone());
                continue;
            }
            if names::rename_aside(&path, &dir, &mut summary).is_ok() {
                continue;
            }
        }
        if let Err(error) = remove_file_with_retry(&path) {
            // A missing Uninstall.exe is fine if it was already moved aside;
            // otherwise report the failure.
            failures.push(error);
        }
    }

    report(450, "正在删除快捷方式…");
    summary.warnings.extend(remove_shortcuts());

    report(550, "正在删除注册表卸载项…");
    if let Err(error) = sys::reg_delete_tree(UNINSTALL_KEY) {
        failures.push(error);
    }

    if remove_data {
        report(650, "正在删除 LumaData 用户数据…");
        if data_dir.exists() {
            match sys::delete_tree(&data_dir) {
                Ok(()) => summary.data_removed = true,
                Err(error) => failures.push(format!("无法删除 LumaData：{error}")),
            }
        } else {
            summary.data_removed = true;
        }
    }

    report(850, "正在清理安装目录…");
    // Only remove the install directory when it is empty: unknown user files
    // and (unless requested) LumaData are never deleted.
    match fs::remove_dir(&dir) {
        Ok(()) => summary.dir_removed = true,
        Err(error) => {
            if dir.exists() {
                if remove_data {
                    summary.warnings.push(format!(
                        "安装目录中仍有未识别的文件，已保留：{}（{error}）",
                        dir.display()
                    ));
                } else {
                    summary
                        .warnings
                        .push(format!("已保留用户数据目录：{}", data_dir.display()));
                }
            }
        }
    }

    if !failures.is_empty() {
        return Err(UninstallError::Io(failures.join("\n")));
    }
    report(950, "卸载完成");
    Ok(summary)
}

/// Helpers for moving a running uninstaller aside.
pub mod names {
    use super::*;

    /// Tries to rename `Uninstall.exe` so it can be deleted by the cleanup
    /// helper. Returns the renamed path when the moving is still pending.
    pub fn rename_aside(
        path: &Path,
        dir: &Path,
        summary: &mut CoreSummary,
    ) -> Result<PathBuf, String> {
        let pid = std::process::id();
        for candidate in [
            temp_base_dir().map(|base| base.join(format!("luma-old-uninstaller-{pid}.exe"))),
            Some(dir.join(format!(".luma-old-uninstaller-{pid}.exe"))),
        ]
        .into_iter()
        .flatten()
        {
            match fs::rename(path, &candidate) {
                Ok(()) => {
                    summary.leftover_old_exe = Some(candidate);
                    return Ok(path.to_path_buf());
                }
                Err(_) => continue,
            }
        }
        Err(format!("无法移动正在运行的 {}", path.display()))
    }
}

/// Directory used for temporary files (worker copy, old uninstaller, batch).
pub fn temp_base_dir() -> Option<PathBuf> {
    for variable in ["TEMP", "TMP"] {
        if let Some(value) = std::env::var_os(variable) {
            if !value.is_empty() {
                let path = PathBuf::from(value);
                if path.is_dir() {
                    return Some(path);
                }
            }
        }
    }
    sys::local_app_data_dir()
        .map(|directory| directory.join("Temp"))
        .filter(|directory| directory.is_dir())
}

/// Copies the current executable into a fresh directory under `%TEMP%` so the
/// installed `Uninstall.exe` can be removed while the copy keeps running.
/// Returns `(temp_dir, worker_exe)`.
pub fn copy_self_to_temp(self_exe: &Path) -> Result<(PathBuf, PathBuf), String> {
    let base = temp_base_dir().ok_or_else(|| "无法确定临时目录（TEMP/TMP）。".to_string())?;
    let dir = base.join(format!("LumaUninstall-{}", std::process::id()));
    if dir.exists() {
        let _ = sys::delete_tree(&dir);
    }
    fs::create_dir_all(&dir)
        .map_err(|error| format!("无法创建临时目录 {}：{error}", dir.display()))?;
    let worker = dir.join("luma-uninstall-worker.exe");
    fs::copy(self_exe, &worker).map_err(|error| {
        let _ = sys::delete_tree(&dir);
        format!("无法复制卸载程序到临时目录：{error}")
    })?;
    Ok((dir, worker))
}

/// Schedules background removal of the worker's temp directory (and an old
/// uninstaller moved aside to another location) after this process exits.
/// A short-lived hidden `cmd.exe` helper runs a batch file; the batch
/// re-locates itself so the directory can be removed.
pub fn schedule_temp_cleanup(temp_dir: &Path, old_exe: Option<&Path>) -> bool {
    let Some(base) = temp_base_dir() else {
        return false;
    };
    let batch = temp_dir.join("cleanup.bat");
    let mut script = String::from("@echo off\r\n");
    script.push_str(&format!(
        "cd /d \"{}\" >nul 2>&1\r\n",
        base.display().to_string().replace('"', "")
    ));
    script.push_str("ping -n 3 127.0.0.1 >nul\r\n");
    if let Some(old) = old_exe {
        let normalized = sys::normalize_path(old);
        if !normalized.starts_with(temp_dir) {
            script.push_str(&format!(
                "del /f /q \"{}\" >nul 2>&1\r\n",
                normalized.display().to_string().replace('"', "")
            ));
        }
    }
    script.push_str(&format!(
        "(goto) 2>nul & rd /s /q \"{}\"\r\n",
        temp_dir.display().to_string().replace('"', "")
    ));
    if fs::write(&batch, script).is_err() {
        return false;
    }
    let comspec = std::env::var_os("ComSpec")
        .map(PathBuf::from)
        .filter(|path| path.is_file())
        .unwrap_or_else(|| PathBuf::from("C:\\Windows\\System32\\cmd.exe"));
    let args = [
        OsString::from("/d"),
        OsString::from("/q"),
        OsString::from("/c"),
        OsString::from("cleanup.bat"),
    ];
    sys::launch_detached(&comspec, &args, Some(temp_dir)).is_ok()
}
