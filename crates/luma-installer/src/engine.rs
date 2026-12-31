//! Install engine for Luma Music.
//!
//! Per-user install into `%LOCALAPPDATA%\Programs\LumaMusic` by default. The
//! engine is UI-agnostic: the setup binary drives it from a background thread
//! (GUI) or directly (silent mode), and reports progress through a callback.

use std::env;
use std::fs;
use std::fs::File;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::thread;
use std::time::Duration;

use crate::payload::{self, EmbeddedPayload, PayloadError};
use crate::sys::{self, RunningProcess};
use crate::uninstall_core::{
    self, APP_EXE, DATA_DIR_NAME, EXIT_CANCELLED, EXIT_FAILED, EXIT_PAYLOAD, EXIT_RUNNING,
    EXIT_USAGE, SHORTCUT_DESCRIPTION, UNINSTALL_KEY, UNINSTALLER_EXE, UninstallError,
};

/// Company / publisher shown in the uninstall entry and shortcut metadata.
pub const PUBLISHER: &str = "L1angYun";
/// Project home page shown in the uninstall entry.
pub const APP_URL: &str = "https://github.com/L1angYun/LumaMusic";
/// Support / issues page shown in the uninstall entry.
pub const HELP_URL: &str = "https://github.com/L1angYun/LumaMusic/issues";

const PROGRAMS_DIR_NAME: &str = "Programs";
const APP_DIR_NAME: &str = "LumaMusic";

const REG_STRING_VALUES: [&str; 10] = [
    "DisplayName",
    "DisplayVersion",
    "Publisher",
    "InstallLocation",
    "InstallDate",
    "DisplayIcon",
    "UninstallString",
    "QuietUninstallString",
    "URLInfoAbout",
    "HelpLink",
];
const REG_DWORD_VALUES: [&str; 3] = ["EstimatedSize", "NoModify", "NoRepair"];

/// Errors raised by the install engine, with their process exit codes.
#[derive(Debug)]
pub enum InstallError {
    /// One or more Luma Music instances are running.
    Running(Vec<RunningProcess>),
    /// The embedded payload failed validation.
    Payload(PayloadError),
    /// Invalid command line or install directory.
    Usage(String),
    /// The operation was canceled.
    Cancelled,
    /// File system / registry / shortcut failure.
    Io(String),
    /// The install failed and the rollback could not fully undo the changes.
    RolledBack {
        message: String,
        failures: Vec<String>,
    },
}

impl InstallError {
    pub fn exit_code(&self) -> i32 {
        match self {
            InstallError::Running(_) => EXIT_RUNNING,
            InstallError::Payload(_) => EXIT_PAYLOAD,
            InstallError::Usage(_) => EXIT_USAGE,
            InstallError::Cancelled => EXIT_CANCELLED,
            InstallError::Io(_) | InstallError::RolledBack { .. } => EXIT_FAILED,
        }
    }

    pub fn message(&self) -> String {
        match self {
            InstallError::Running(processes) => {
                uninstall_core::RunningBlocked(processes.clone()).describe()
            }
            InstallError::Payload(error) => format!("安装包无效：{}", error.guidance()),
            InstallError::Usage(message) | InstallError::Io(message) => message.clone(),
            InstallError::Cancelled => "已取消安装。".to_string(),
            InstallError::RolledBack { message, failures } => format!(
                "{message}\n\n回滚过程中出现问题：\n- {}",
                failures.join("\n- ")
            ),
        }
    }
}

impl From<PayloadError> for InstallError {
    fn from(error: PayloadError) -> Self {
        InstallError::Payload(error)
    }
}

/// How portable LumaData should be treated.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MigrateMode {
    /// Detect a portable copy next to setup.exe and migrate its data.
    Auto,
    /// Never migrate data.
    Disabled,
    /// Migrate from an explicit LumaData directory.
    From(PathBuf),
}

#[derive(Debug, Clone)]
pub struct InstallOptions {
    pub target_dir: PathBuf,
    pub start_menu: bool,
    pub desktop: bool,
    /// Close running Luma Music instances without asking.
    pub force_close: bool,
    pub migrate: MigrateMode,
}

#[derive(Debug, Clone)]
pub struct InstallSummary {
    pub install_dir: PathBuf,
    pub version: String,
    pub previous_version: Option<String>,
    pub migrated_from: Option<PathBuf>,
    pub migrated_files: u64,
    pub data_dir: PathBuf,
    pub start_menu_shortcut: Option<PathBuf>,
    pub desktop_shortcut: Option<PathBuf>,
    pub warnings: Vec<String>,
}

// ---------------------------------------------------------------------------
// Paths and validation
// ---------------------------------------------------------------------------

/// `%LOCALAPPDATA%\Programs\LumaMusic`.
pub fn default_install_dir() -> Result<PathBuf, InstallError> {
    if let Some(local) = env::var_os("LOCALAPPDATA").filter(|value| !value.is_empty()) {
        let path = PathBuf::from(local);
        if path.is_absolute() {
            return Ok(path.join(PROGRAMS_DIR_NAME).join(APP_DIR_NAME));
        }
    }
    if let Some(local) = sys::local_app_data_dir() {
        return Ok(local.join(PROGRAMS_DIR_NAME).join(APP_DIR_NAME));
    }
    Err(InstallError::Io(
        "无法确定当前用户的本地应用数据目录（LOCALAPPDATA）。".to_string(),
    ))
}

fn lower_normalized(path: &Path) -> String {
    sys::normalize_path(path).to_string_lossy().to_lowercase()
}

fn is_same_or_child(lower_path: &str, lower_parent: &str) -> bool {
    if lower_path == lower_parent {
        return true;
    }
    let prefix = if lower_parent.ends_with('\\') {
        lower_parent.to_string()
    } else {
        format!("{lower_parent}\\")
    };
    lower_path.starts_with(&prefix)
}

/// Validates a user-supplied install directory and returns its normalized form.
pub fn validate_install_dir(raw: &str) -> Result<PathBuf, String> {
    let trimmed = raw.trim().trim_matches('"');
    if trimmed.is_empty() {
        return Err("安装路径不能为空。".to_string());
    }
    if trimmed
        .chars()
        .any(|c| c.is_control() || matches!(c, '<' | '>' | '|' | '?' | '*' | '"'))
    {
        return Err("安装路径包含无效字符（< > | ? * \"）。".to_string());
    }
    let path = PathBuf::from(trimmed);
    if !path.is_absolute() {
        return Err(
            "请输入完整路径（例如 C:\\Users\\你\\AppData\\Local\\Programs\\LumaMusic）。"
                .to_string(),
        );
    }
    let normalized = sys::normalize_path(&path);
    let text = normalized.to_string_lossy().to_string();
    if text.starts_with("\\\\") {
        return Err("不支持网络路径或设备路径，请选择本地磁盘上的文件夹。".to_string());
    }
    if normalized.parent().is_none() {
        return Err("不能安装到磁盘根目录，请选择子文件夹。".to_string());
    }
    if text.len() > 176 {
        return Err("路径过长，请选择一个更短的安装路径。".to_string());
    }
    let lower = text.to_lowercase();
    if let Some(windir) = env::var_os("WINDIR") {
        let windir = lower_normalized(Path::new(&windir));
        if is_same_or_child(&lower, &windir) {
            return Err("不能安装到 Windows 目录，请选择其他文件夹。".to_string());
        }
    }
    for variable in ["ProgramFiles", "ProgramFiles(x86)", "ProgramW6432"] {
        if let Some(dir) = env::var_os(variable) {
            let dir = lower_normalized(Path::new(&dir));
            if is_same_or_child(&lower, &dir) {
                return Err(
                    "不能安装到 Program Files；Luma Music 按用户安装，无需管理员权限。".to_string(),
                );
            }
        }
    }
    if normalized.is_file() {
        return Err("目标路径是一个已存在的文件，请输入文件夹路径。".to_string());
    }
    Ok(normalized)
}

/// Detects a portable copy placed next to setup.exe: the setup directory must
/// contain `LumaMusic.exe` and a `LumaData` folder, and must not be the target.
pub fn detect_portable_source(exe_dir: &Path, target: &Path) -> Option<PathBuf> {
    let dir = sys::normalize_path(exe_dir);
    if !dir.join(APP_EXE).is_file() {
        return None;
    }
    let data = dir.join(DATA_DIR_NAME);
    if !data.is_dir() || sys::same_path(&dir, target) {
        return None;
    }
    Some(data)
}

fn validate_migrate_source(source: &Path, target: &Path) -> Result<PathBuf, InstallError> {
    let normalized = sys::normalize_path(source);
    if !normalized.is_dir() {
        return Err(InstallError::Usage(format!(
            "便携版数据目录不存在：{}",
            normalized.display()
        )));
    }
    if normalized.parent().is_none() {
        return Err(InstallError::Usage(
            "不能从磁盘根目录迁移数据。".to_string(),
        ));
    }
    if sys::same_path(&normalized, target) {
        return Err(InstallError::Usage(
            "便携版数据目录不能与安装目录相同。".to_string(),
        ));
    }
    // The install directory must not live inside the migration source.
    let source_lower = lower_normalized(&normalized);
    let target_lower = lower_normalized(target);
    if is_same_or_child(&target_lower, &source_lower) {
        return Err(InstallError::Usage(
            "安装目录不能位于要迁移的便携版数据目录之内。".to_string(),
        ));
    }
    Ok(normalized)
}

// ---------------------------------------------------------------------------
// Registry snapshot (for rollback)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
struct RegistrySnapshot {
    existed_before: bool,
    strings: Vec<(String, Option<String>)>,
    dwords: Vec<(String, Option<u32>)>,
}

impl RegistrySnapshot {
    fn capture() -> Self {
        RegistrySnapshot {
            existed_before: sys::reg_key_exists(UNINSTALL_KEY),
            strings: REG_STRING_VALUES
                .iter()
                .map(|name| {
                    (
                        (*name).to_string(),
                        sys::reg_get_string(UNINSTALL_KEY, name),
                    )
                })
                .collect(),
            dwords: REG_DWORD_VALUES
                .iter()
                .map(|name| ((*name).to_string(), sys::reg_get_dword(UNINSTALL_KEY, name)))
                .collect(),
        }
    }

    fn string(&self, name: &str) -> Option<String> {
        self.strings
            .iter()
            .find(|(key, _)| key == name)
            .and_then(|(_, value)| value.clone())
    }

    fn restore(&self) -> Vec<String> {
        let mut failures = Vec::new();
        if !self.existed_before {
            if let Err(error) = sys::reg_delete_tree(UNINSTALL_KEY) {
                failures.push(error);
            }
            return failures;
        }
        for (name, value) in &self.strings {
            match value {
                Some(text) => {
                    if let Err(error) = sys::reg_set_string(UNINSTALL_KEY, name, text) {
                        failures.push(error);
                    }
                }
                None => {
                    if let Err(error) = sys::reg_delete_value(UNINSTALL_KEY, name) {
                        failures.push(error);
                    }
                }
            }
        }
        for (name, value) in &self.dwords {
            match value {
                Some(number) => {
                    if let Err(error) = sys::reg_set_dword(UNINSTALL_KEY, name, *number) {
                        failures.push(error);
                    }
                }
                None => {
                    if let Err(error) = sys::reg_delete_value(UNINSTALL_KEY, name) {
                        failures.push(error);
                    }
                }
            }
        }
        failures
    }
}

// ---------------------------------------------------------------------------
// Rollback state
// ---------------------------------------------------------------------------

struct RollbackState {
    target: PathBuf,
    staging: PathBuf,
    created_target: bool,
    backup_dir: PathBuf,
    data_staging: Option<PathBuf>,
    backed_up: Vec<String>,
    installed: Vec<String>,
    registry_snapshot: Option<RegistrySnapshot>,
    registry_touched: bool,
    start_menu_shortcut: Option<PathBuf>,
    desktop_shortcut: Option<PathBuf>,
    start_menu_folder: Option<PathBuf>,
    migrated_data_dir: bool,
}

fn rollback(state: &mut RollbackState) -> Vec<String> {
    let mut failures = Vec::new();
    if let Some(path) = state.desktop_shortcut.take() {
        if path.exists() {
            if let Err(error) = fs::remove_file(&path) {
                failures.push(format!("无法移除快捷方式 {}：{error}", path.display()));
            }
        }
    }
    if let Some(path) = state.start_menu_shortcut.take() {
        if path.exists() {
            if let Err(error) = fs::remove_file(&path) {
                failures.push(format!("无法移除快捷方式 {}：{error}", path.display()));
            }
        }
        if let Some(folder) = state.start_menu_folder.take() {
            let _ = fs::remove_dir(&folder);
        }
    }
    if state.registry_touched {
        if let Some(snapshot) = state.registry_snapshot.take() {
            failures.extend(snapshot.restore());
        }
    }
    for name in state.installed.drain(..) {
        let path = state.target.join(&name);
        if sys::file_exists(&path) {
            if let Err(error) = fs::remove_file(&path) {
                failures.push(format!("无法移除 {}：{error}", path.display()));
            }
        }
    }
    for name in state.backed_up.drain(..) {
        let backup = state.backup_dir.join(&name);
        let dest = state.target.join(&name);
        if sys::file_exists(&backup) {
            if let Err(error) = sys::move_file(&backup, &dest) {
                failures.push(format!("无法恢复原有文件 {}：{error}", dest.display()));
            }
        }
    }
    if let Some(temp) = state.data_staging.take() {
        if temp.exists() {
            let _ = sys::delete_tree(&temp);
        }
    }
    if state.migrated_data_dir {
        let data = state.target.join(DATA_DIR_NAME);
        if data.exists() {
            if let Err(error) = sys::delete_tree(&data) {
                failures.push(format!(
                    "无法移除已迁移的数据目录 {}：{error}",
                    data.display()
                ));
            }
        }
    }
    if state.staging.exists() {
        if let Err(error) = sys::delete_tree(&state.staging) {
            failures.push(format!(
                "无法清理临时文件 {}：{error}",
                state.staging.display()
            ));
        }
    }
    if state.created_target {
        let _ = fs::remove_dir(&state.target);
    }
    failures
}

// ---------------------------------------------------------------------------
// File helpers
// ---------------------------------------------------------------------------

fn write_synced(path: &Path, data: &[u8]) -> std::io::Result<()> {
    let mut file = File::create(path)?;
    file.write_all(data)?;
    file.sync_all()
}

fn copy_tree(source: &Path, destination: &Path, files: &mut u64) -> Result<(), String> {
    fs::create_dir_all(destination)
        .map_err(|error| format!("无法创建目录 {}：{error}", destination.display()))?;
    for (name, is_dir) in sys::list_dir(source) {
        let from = source.join(&name);
        let to = destination.join(&name);
        if is_dir {
            if sys::is_reparse_point(&from) {
                continue;
            }
            copy_tree(&from, &to, files)?;
        } else {
            fs::copy(&from, &to)
                .map_err(|error| format!("无法复制 {}：{error}", from.display()))?;
            *files += 1;
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Install
// ---------------------------------------------------------------------------

/// Runs the install with a single attempt. When Luma Music is running and
/// `options.force_close` is false, returns `InstallError::Running` so the
/// caller can prompt and retry with `force_close = true`.
pub fn run_install(
    payload: &EmbeddedPayload,
    options: &InstallOptions,
    report: &mut dyn FnMut(i32, &str),
) -> Result<InstallSummary, InstallError> {
    let target =
        validate_install_dir(&options.target_dir.to_string_lossy()).map_err(InstallError::Usage)?;

    report(10, "正在检查 Luma Music 进程…");
    uninstall_core::stop_luma(options.force_close, report).map_err(|error| match error {
        UninstallError::Running(processes) => InstallError::Running(processes),
        other => InstallError::Io(other.message()),
    })?;

    report(80, "正在读取现有安装信息…");
    let registry_before = RegistrySnapshot::capture();
    let previous_version = registry_before.string("DisplayVersion");
    if let Some(install_location) = registry_before
        .string("InstallLocation")
        .filter(|value| !value.is_empty())
    {
        let other = PathBuf::from(&install_location);
        if !sys::same_path(&other, &target) && other.join(APP_EXE).is_file() {
            return Err(InstallError::Io(format!(
                "检测到另一个位置的 Luma Music 安装：{}\n请先运行该位置的 Uninstall.exe 卸载，或选择原安装位置进行升级。",
                other.display()
            )));
        }
    }

    let exe_dir = env::current_exe()
        .ok()
        .and_then(|path| path.parent().map(Path::to_path_buf));
    let migrate_source: Option<PathBuf> = match &options.migrate {
        MigrateMode::Disabled => None,
        MigrateMode::From(path) => Some(validate_migrate_source(path, &target)?),
        MigrateMode::Auto => exe_dir
            .as_deref()
            .and_then(|dir| detect_portable_source(dir, &target)),
    };

    let target_preexisted = target.is_dir();
    report(100, "正在创建安装目录…");
    if !target_preexisted {
        if let Err(error) = fs::create_dir_all(&target) {
            return Err(InstallError::Io(format!(
                "无法创建安装目录 {}：{error}",
                target.display()
            )));
        }
    }
    let staging = target.join(format!(".luma-staging-{}", std::process::id()));
    if staging.exists() {
        let _ = sys::delete_tree(&staging);
    }
    let backup_dir = staging.join("backup");
    if let Err(error) = fs::create_dir_all(&backup_dir) {
        let _ = sys::delete_tree(&staging);
        if !target_preexisted {
            let _ = fs::remove_dir(&target);
        }
        return Err(InstallError::Io(format!(
            "无法创建临时目录 {}：{error}",
            staging.display()
        )));
    }

    let mut state = RollbackState {
        target: target.clone(),
        staging: staging.clone(),
        created_target: !target_preexisted,
        backup_dir: backup_dir.clone(),
        data_staging: None,
        backed_up: Vec::new(),
        installed: Vec::new(),
        registry_snapshot: None,
        registry_touched: false,
        start_menu_shortcut: None,
        desktop_shortcut: None,
        start_menu_folder: None,
        migrated_data_dir: false,
    };
    let mut warnings: Vec<String> = Vec::new();
    let mut migrated_from: Option<PathBuf> = None;
    let mut migrated_files = 0u64;
    let mut start_menu_shortcut: Option<PathBuf> = None;
    let mut desktop_shortcut: Option<PathBuf> = None;

    let work = (|| -> Result<InstallSummary, InstallError> {
        // 1. Extract the embedded payload into the staging directory.
        let file_count = payload.files.len().max(1) as i32;
        for (index, entry) in payload.files.iter().enumerate() {
            let path = staging.join(&entry.name);
            write_synced(&path, &entry.data).map_err(|error| {
                InstallError::Io(format!("无法写入临时文件 {}：{error}", path.display()))
            })?;
            report(
                120 + ((index as i32 + 1) * 240 / file_count),
                &format!("正在展开 {}…", entry.name),
            );
        }

        // 2. Re-read and verify what was written to disk.
        report(380, "正在校验安装文件…");
        for entry in &payload.files {
            // The manifest is checked by the payload parser (its own hash is
            // stored in the archive header), and it does not list itself.
            if entry.name == payload::MANIFEST_NAME {
                continue;
            }
            let staged = staging.join(&entry.name);
            let data = fs::read(&staged).map_err(|error| {
                InstallError::Io(format!("无法读取临时文件 {}：{error}", staged.display()))
            })?;
            let expected = payload
                .manifest
                .file(&entry.name)
                .map(|file| file.sha256.as_str())
                .unwrap_or_default();
            if payload::sha256_hex(&data) != expected {
                return Err(InstallError::Io(format!(
                    "安装文件校验失败：{}",
                    entry.name
                )));
            }
        }

        // 3. Move existing files (old version) into the backup directory.
        report(430, "正在备份现有文件…");
        for entry in &payload.files {
            let existing = target.join(&entry.name);
            if sys::file_exists(&existing) {
                let backup_path = backup_dir.join(&entry.name);
                sys::move_file(&existing, &backup_path).map_err(|error| {
                    InstallError::Io(format!("无法备份现有文件 {}：{error}", existing.display()))
                })?;
                state.backed_up.push(entry.name.clone());
            }
        }

        // 4. Move staged files into the install directory.
        report(500, "正在安装文件…");
        for entry in &payload.files {
            let from = staging.join(&entry.name);
            let to = target.join(&entry.name);
            sys::move_file(&from, &to).map_err(|error| {
                InstallError::Io(format!("无法写入安装文件 {}：{error}", to.display()))
            })?;
            state.installed.push(entry.name.clone());
        }

        // 5. Shortcuts.
        report(600, "正在创建快捷方式…");
        let app_path = target.join(APP_EXE);
        if options.start_menu {
            if let Some(path) = uninstall_core::start_menu_shortcut_path() {
                match crate::shell::create_shortcut(
                    &path,
                    &app_path,
                    "",
                    &target,
                    SHORTCUT_DESCRIPTION,
                ) {
                    Ok(()) => {
                        state.start_menu_folder = path.parent().map(Path::to_path_buf);
                        state.start_menu_shortcut = Some(path.clone());
                        start_menu_shortcut = Some(path);
                    }
                    Err(error) => warnings.push(format!("未创建开始菜单快捷方式：{error}")),
                }
            } else {
                warnings.push("无法确定开始菜单目录，未创建开始菜单快捷方式。".to_string());
            }
        }
        if options.desktop {
            if let Some(path) = uninstall_core::desktop_shortcut_path() {
                match crate::shell::create_shortcut(
                    &path,
                    &app_path,
                    "",
                    &target,
                    SHORTCUT_DESCRIPTION,
                ) {
                    Ok(()) => {
                        state.desktop_shortcut = Some(path.clone());
                        desktop_shortcut = Some(path);
                    }
                    Err(error) => warnings.push(format!("未创建桌面快捷方式：{error}")),
                }
            } else {
                warnings.push("无法确定桌面目录，未创建桌面快捷方式。".to_string());
            }
        }

        // 6. Registry uninstall entry.
        report(680, "正在写入卸载信息…");
        let total_size: u64 = payload
            .files
            .iter()
            .map(|entry| entry.data.len() as u64)
            .sum();
        let estimated_kb = ((total_size + 1023) / 1024).max(1) as u32;
        let uninstaller = target.join(UNINSTALLER_EXE);
        let display_icon = format!("{},0", app_path.display());
        let uninstall_string = format!("\"{}\" --uninstall", uninstaller.display());
        let quiet_uninstall_string = format!("{} --silent", uninstall_string);
        let install_date = sys::today_yyyymmdd();
        state.registry_snapshot = Some(registry_before.clone());
        state.registry_touched = true;
        let string_values: [(&str, String); 10] = [
            ("DisplayName", "Luma Music".to_string()),
            ("DisplayVersion", payload.manifest.version.clone()),
            ("Publisher", PUBLISHER.to_string()),
            ("InstallLocation", target.to_string_lossy().to_string()),
            ("InstallDate", install_date),
            ("DisplayIcon", display_icon),
            ("UninstallString", uninstall_string),
            ("QuietUninstallString", quiet_uninstall_string),
            ("URLInfoAbout", APP_URL.to_string()),
            ("HelpLink", HELP_URL.to_string()),
        ];
        for (name, value) in &string_values {
            sys::reg_set_string(UNINSTALL_KEY, name, value).map_err(InstallError::Io)?;
        }
        for (name, value) in [
            ("EstimatedSize", estimated_kb),
            ("NoModify", 1u32),
            ("NoRepair", 1u32),
        ] {
            sys::reg_set_dword(UNINSTALL_KEY, name, value).map_err(InstallError::Io)?;
        }

        // 7. Migrate portable LumaData (if any), via a temporary directory
        //    that is renamed into place so a failure never leaves half data.
        if let Some(source) = &migrate_source {
            let target_data = target.join(DATA_DIR_NAME);
            if sys::same_path(source, &target_data) {
                // Installing into the portable folder itself: data is already
                // in place.
            } else if target_data.exists() {
                if options.migrate != MigrateMode::Auto {
                    warnings.push(format!(
                        "安装位置已存在 LumaData，已跳过从 {} 的迁移。",
                        source.display()
                    ));
                }
            } else {
                report(760, "正在迁移便携版数据…");
                let temp_data = target.join(format!(".luma-data-migrate-{}", std::process::id()));
                if temp_data.exists() {
                    let _ = sys::delete_tree(&temp_data);
                }
                state.data_staging = Some(temp_data.clone());
                let mut files = 0u64;
                if let Err(error) = copy_tree(source, &temp_data, &mut files) {
                    return Err(InstallError::Io(format!("迁移便携版数据失败：{error}")));
                }
                if let Err(error) = fs::rename(&temp_data, &target_data) {
                    return Err(InstallError::Io(format!(
                        "无法启用迁移后的数据目录：{error}"
                    )));
                }
                state.data_staging = None;
                state.migrated_data_dir = true;
                migrated_from = Some(source.clone());
                migrated_files = files;
            }
        }

        report(900, "正在完成安装…");
        Ok(InstallSummary {
            install_dir: target.clone(),
            version: payload.manifest.version.clone(),
            previous_version: previous_version.clone(),
            migrated_from: migrated_from.clone(),
            migrated_files,
            data_dir: target.join(DATA_DIR_NAME),
            start_menu_shortcut: start_menu_shortcut.clone(),
            desktop_shortcut: desktop_shortcut.clone(),
            warnings: Vec::new(),
        })
    })();

    match work {
        Ok(mut summary) => {
            report(1000, "安装完成");
            summary.warnings = warnings;
            if let Err(error) = sys::delete_tree(&staging) {
                summary
                    .warnings
                    .push(format!("未能清理临时文件 {}：{error}", staging.display()));
            }
            Ok(summary)
        }
        Err(error) => {
            let failures = rollback(&mut state);
            let _ = &mut warnings;
            if failures.is_empty() {
                match error {
                    InstallError::Io(message) => Err(InstallError::Io(format!(
                        "{message}\n\n已回滚本次安装的改动。"
                    ))),
                    other => Err(other),
                }
            } else {
                Err(InstallError::RolledBack {
                    message: error.message(),
                    failures,
                })
            }
        }
    }
}

/// Best-effort sleep used by tests/tools that need to wait for a process to
/// exit; exposed so binaries do not need to import `std::thread` directly.
pub fn pause(milliseconds: u64) {
    thread::sleep(Duration::from_millis(milliseconds));
}
