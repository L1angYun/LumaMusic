//! Small Win32 / shell helpers shared by the setup and uninstaller binaries.
//!
//! Everything here is plain Win32: process queries and shutdown, file system
//! helpers with retries, HKCU registry access, Known Folder lookup, Shell Links
//! and shell notifications.

use std::ffi::{OsStr, OsString};
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::{
    CloseHandle, ERROR_ACCESS_DENIED, ERROR_FILE_NOT_FOUND, ERROR_PATH_NOT_FOUND, GetLastError,
    HWND, INVALID_HANDLE_VALUE, LPARAM, SYSTEMTIME, WAIT_OBJECT_0, WAIT_TIMEOUT, WIN32_ERROR,
};
use windows_sys::Win32::Storage::FileSystem::{
    DeleteFileW, FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_READONLY, FILE_ATTRIBUTE_REPARSE_POINT,
    FindClose, FindFirstFileW, FindNextFileW, GetFileAttributesW, GetFullPathNameW,
    INVALID_FILE_ATTRIBUTES, MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH, MoveFileExW,
    RemoveDirectoryW, SetFileAttributesW, WIN32_FIND_DATAW,
};
use windows_sys::Win32::System::Com::CoTaskMemFree;
use windows_sys::Win32::System::Console::{
    GetStdHandle, STD_ERROR_HANDLE, STD_INPUT_HANDLE, STD_OUTPUT_HANDLE,
};
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
};
use windows_sys::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, REG_SZ, RRF_RT_REG_SZ, RegCloseKey, RegCreateKeyExW, RegDeleteTreeW,
    RegDeleteValueW, RegGetValueW, RegSetValueExW,
};
use windows_sys::Win32::System::SystemInformation::GetLocalTime;
use windows_sys::Win32::System::Threading::{
    CreateProcessW, GetCurrentProcessId, GetExitCodeProcess, OpenProcess,
    PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE, PROCESS_TERMINATE,
    QueryFullProcessImageNameW, STARTF_USESTDHANDLES, STARTUPINFOW, TerminateProcess,
    WaitForSingleObject,
};
use windows_sys::Win32::UI::Shell::{
    FOLDERID_Desktop, FOLDERID_LocalAppData, FOLDERID_Programs, FOLDERID_RoamingAppData,
    SHCNE_UPDATEDIR, SHCNF_FLUSHNOWAIT, SHCNF_PATHW, SHChangeNotify, SHGetKnownFolderPath,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetWindowThreadProcessId, IsWindowVisible, PostMessageW, WM_CLOSE,
};

pub const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// Converts a Rust string into a NUL-terminated UTF-16 buffer.
pub fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Converts a path into a NUL-terminated UTF-16 buffer.
pub fn path_wide(path: &Path) -> Vec<u16> {
    path.as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect()
}

/// Converts a NUL-terminated (or full) UTF-16 buffer into a `String`.
pub fn from_wide(buffer: &[u16]) -> String {
    let end = buffer
        .iter()
        .position(|&unit| unit == 0)
        .unwrap_or(buffer.len());
    String::from_utf16_lossy(&buffer[..end])
}

fn os_string_from_wide(buffer: &[u16]) -> OsString {
    let end = buffer
        .iter()
        .position(|&unit| unit == 0)
        .unwrap_or(buffer.len());
    OsString::from_wide(&buffer[..end])
}

pub fn last_error() -> u32 {
    unsafe { GetLastError() }
}

pub fn error_text(code: u32) -> String {
    let error = std::io::Error::from_raw_os_error(code as i32);
    format!("{error} (错误码 {code})")
}

fn win32_error(what: &str, code: u32) -> String {
    format!("{what}: {}", error_text(code))
}

// ---------------------------------------------------------------------------
// Processes
// ---------------------------------------------------------------------------

/// Result of scanning the process table for a running image name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunningProcess {
    pub pid: u32,
    pub name: String,
    pub path: Option<PathBuf>,
}

/// Returns the full image path of a live process, if it can be opened.
pub fn process_image_path(pid: u32) -> Option<PathBuf> {
    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if handle.is_null() {
            return None;
        }
        let mut buffer = vec![0u16; 32 * 1024];
        let mut size = buffer.len() as u32;
        let ok = QueryFullProcessImageNameW(handle, 0, buffer.as_mut_ptr(), &mut size);
        CloseHandle(handle);
        if ok == 0 || size == 0 {
            return None;
        }
        buffer.truncate(size as usize);
        Some(PathBuf::from(os_string_from_wide(&buffer)))
    }
}

/// Lists live processes whose executable base name matches `name`
/// (case-insensitive, e.g. `"LumaMusic.exe"`), excluding the current process.
pub fn processes_named(name: &str) -> Vec<RunningProcess> {
    let mut found = Vec::new();
    let self_pid = unsafe { GetCurrentProcessId() };
    unsafe {
        let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snapshot == INVALID_HANDLE_VALUE {
            return found;
        }
        let mut entry: PROCESSENTRY32W = std::mem::zeroed();
        entry.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
        if Process32FirstW(snapshot, &mut entry) != 0 {
            loop {
                let base = from_wide(&entry.szExeFile);
                if entry.th32ProcessID != 0
                    && entry.th32ProcessID != self_pid
                    && base.eq_ignore_ascii_case(name)
                {
                    found.push(RunningProcess {
                        pid: entry.th32ProcessID,
                        name: base,
                        path: process_image_path(entry.th32ProcessID),
                    });
                }
                if Process32NextW(snapshot, &mut entry) == 0 {
                    break;
                }
            }
        }
        FindClose(snapshot);
    }
    found
}

/// True when the process is still running (waitable and not signalled).
pub fn process_alive(pid: u32) -> bool {
    unsafe {
        let handle = OpenProcess(
            PROCESS_SYNCHRONIZE | PROCESS_QUERY_LIMITED_INFORMATION,
            0,
            pid,
        );
        if handle.is_null() {
            return false;
        }
        let wait = WaitForSingleObject(handle, 0);
        CloseHandle(handle);
        wait == WAIT_TIMEOUT
    }
}

/// Waits until the process exits or the timeout elapses. Returns true when the
/// process has exited.
pub fn wait_for_process_exit(pid: u32, timeout: Duration) -> bool {
    unsafe {
        let handle = OpenProcess(PROCESS_SYNCHRONIZE, 0, pid);
        if handle.is_null() {
            return true;
        }
        let millis = timeout.as_millis().min(u32::MAX as u128) as u32;
        let wait = WaitForSingleObject(handle, millis);
        CloseHandle(handle);
        wait == WAIT_OBJECT_0
    }
}

/// Waits for a process identified by pid to exit, but only while its image path
/// still matches `expected_path` (protects against PID reuse).
pub fn wait_for_process_at_path(pid: u32, expected_path: &Path, timeout: Duration) -> bool {
    let deadline = Instant::now() + timeout;
    loop {
        match process_image_path(pid) {
            Some(path) if same_path(&path, expected_path) => {
                let remaining = deadline.saturating_duration_since(Instant::now());
                if remaining.is_zero() || wait_for_process_exit(pid, remaining) {
                    return true;
                }
                if !process_alive(pid) {
                    return true;
                }
            }
            _ => return true,
        }
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

unsafe extern "system" fn close_windows_for_pid(hwnd: HWND, lparam: LPARAM) -> i32 {
    let target = lparam as u32;
    let mut pid = 0u32;
    unsafe { GetWindowThreadProcessId(hwnd, &mut pid) };
    if pid == target && unsafe { IsWindowVisible(hwnd) } != 0 {
        unsafe { PostMessageW(hwnd, WM_CLOSE, 0, 0) };
    }
    1
}

/// Asks the main windows of a process to close (WM_CLOSE), giving the
/// application a chance to save state and shut down cleanly.
pub fn request_graceful_close(pid: u32) {
    unsafe {
        EnumWindows(Some(close_windows_for_pid), pid as LPARAM);
    }
}

/// Terminates a process forcibly (used only after the graceful timeout).
pub fn terminate_process(pid: u32) -> bool {
    unsafe {
        let handle = OpenProcess(PROCESS_TERMINATE | PROCESS_SYNCHRONIZE, 0, pid);
        if handle.is_null() {
            return false;
        }
        let ok = TerminateProcess(handle, 1) != 0;
        CloseHandle(handle);
        ok
    }
}

fn quote_arg(arg: &OsStr) -> String {
    let text = arg.to_string_lossy();
    if !text.is_empty() && !text.contains([' ', '\t', '"']) {
        return text.into_owned();
    }
    let mut quoted = String::with_capacity(text.len() + 2);
    quoted.push('"');
    let mut backslashes = 0usize;
    for ch in text.chars() {
        match ch {
            '\\' => backslashes += 1,
            '"' => {
                quoted.extend(std::iter::repeat('\\').take(backslashes * 2 + 1));
                quoted.push('"');
                backslashes = 0;
            }
            other => {
                quoted.extend(std::iter::repeat('\\').take(backslashes));
                quoted.push(other);
                backslashes = 0;
            }
        }
    }
    quoted.extend(std::iter::repeat('\\').take(backslashes * 2));
    quoted.push('"');
    quoted
}

fn build_command_line(exe: &Path, args: &[OsString]) -> Vec<u16> {
    let mut line = quote_arg(exe.as_os_str());
    for arg in args {
        line.push(' ');
        line.push_str(&quote_arg(arg));
    }
    wide(&line)
}

/// Starts a process without a console window and returns its process id.
pub fn spawn_process(exe: &Path, args: &[OsString], cwd: Option<&Path>) -> Result<u32, String> {
    let mut command_line = build_command_line(exe, args);
    let exe_wide = path_wide(exe);
    let cwd_wide = cwd.map(path_wide);
    unsafe {
        let mut info: STARTUPINFOW = std::mem::zeroed();
        info.cb = std::mem::size_of::<STARTUPINFOW>() as u32;
        let mut process_info: windows_sys::Win32::System::Threading::PROCESS_INFORMATION =
            std::mem::zeroed();
        let ok = CreateProcessW(
            exe_wide.as_ptr(),
            command_line.as_mut_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            0,
            CREATE_NO_WINDOW,
            std::ptr::null_mut(),
            cwd_wide
                .as_ref()
                .map_or(std::ptr::null(), |buffer| buffer.as_ptr()),
            &info,
            &mut process_info,
        );
        if ok == 0 {
            return Err(win32_error(
                &format!("无法启动 {}", exe.display()),
                last_error(),
            ));
        }
        CloseHandle(process_info.hThread);
        CloseHandle(process_info.hProcess);
        Ok(process_info.dwProcessId)
    }
}

/// Starts a detached application with a normal main window (used to open Luma
/// Music after installation or to open Explorer).
pub fn launch_detached(exe: &Path, args: &[OsString], cwd: Option<&Path>) -> Result<u32, String> {
    let mut command_line = build_command_line(exe, args);
    let exe_wide = path_wide(exe);
    let cwd_wide = cwd.map(path_wide);
    unsafe {
        let mut info: STARTUPINFOW = std::mem::zeroed();
        info.cb = std::mem::size_of::<STARTUPINFOW>() as u32;
        let mut process_info: windows_sys::Win32::System::Threading::PROCESS_INFORMATION =
            std::mem::zeroed();
        let ok = CreateProcessW(
            exe_wide.as_ptr(),
            command_line.as_mut_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            0,
            0,
            std::ptr::null_mut(),
            cwd_wide
                .as_ref()
                .map_or(std::ptr::null(), |buffer| buffer.as_ptr()),
            &info,
            &mut process_info,
        );
        if ok == 0 {
            return Err(win32_error(
                &format!("无法启动 {}", exe.display()),
                last_error(),
            ));
        }
        CloseHandle(process_info.hThread);
        CloseHandle(process_info.hProcess);
        Ok(process_info.dwProcessId)
    }
}

/// Waits for the process identified by `pid` while its image path matches
/// `expected_path`, with a millisecond timeout. Used by the uninstaller's
/// temporary worker to wait for its launching process.
pub fn wait_for_process_path_ms(pid: u32, expected_path: &Path, timeout_ms: u32) -> bool {
    wait_for_process_at_path(pid, expected_path, Duration::from_millis(timeout_ms as u64))
}

// ---------------------------------------------------------------------------
// Paths and file system
// ---------------------------------------------------------------------------

pub fn normalize_path(path: &Path) -> PathBuf {
    let mut raw = path.as_os_str().encode_wide().collect::<Vec<u16>>();
    // GetFullPathNameW requires a NUL-terminated input string.
    raw.push(0);
    let required =
        unsafe { GetFullPathNameW(raw.as_ptr(), 0, std::ptr::null_mut(), std::ptr::null_mut()) };
    if required == 0 {
        return path.to_path_buf();
    }
    let mut buffer = vec![0u16; required as usize];
    let written = unsafe {
        GetFullPathNameW(
            raw.as_ptr(),
            buffer.len() as u32,
            buffer.as_mut_ptr(),
            std::ptr::null_mut(),
        )
    };
    if written == 0 || written as usize >= buffer.len() {
        return path.to_path_buf();
    }
    buffer.truncate(written as usize);
    let mut normalized = PathBuf::from(os_string_from_wide(&buffer));
    // GetFullPathNameW keeps trailing separators for directories such as
    // "C:\"; strip them unless the path is a drive root.
    while normalized.as_os_str().len() > 3 {
        let text = normalized.to_string_lossy();
        if text.ends_with('\\') || text.ends_with('/') {
            normalized.pop();
        } else {
            break;
        }
    }
    normalized
}

pub fn same_path(a: &Path, b: &Path) -> bool {
    let left = normalize_path(a)
        .to_string_lossy()
        .replace('/', "\\")
        .to_lowercase();
    let right = normalize_path(b)
        .to_string_lossy()
        .replace('/', "\\")
        .to_lowercase();
    left.trim_end_matches('\\') == right.trim_end_matches('\\')
}

pub fn file_exists(path: &Path) -> bool {
    path.is_file()
}

pub fn is_reparse_point(path: &Path) -> bool {
    let wide = path_wide(path);
    let attrs = unsafe { GetFileAttributesW(wide.as_ptr()) };
    attrs != INVALID_FILE_ATTRIBUTES && attrs & FILE_ATTRIBUTE_REPARSE_POINT != 0
}

pub fn entry_is_dir(path: &Path) -> bool {
    let wide = path_wide(path);
    let attrs = unsafe { GetFileAttributesW(wide.as_ptr()) };
    attrs != INVALID_FILE_ATTRIBUTES && attrs & FILE_ATTRIBUTE_DIRECTORY != 0
}

/// Lists directory entries as `(name, is_directory)`; returns an empty list if
/// the directory cannot be read.
pub fn list_dir(path: &Path) -> Vec<(String, bool)> {
    let pattern = path.join("*");
    let mut result = Vec::new();
    unsafe {
        let mut data: WIN32_FIND_DATAW = std::mem::zeroed();
        let handle = FindFirstFileW(path_wide(&pattern).as_ptr(), &mut data);
        if handle == INVALID_HANDLE_VALUE {
            return result;
        }
        loop {
            let name = from_wide(&data.cFileName);
            if name != "." && name != ".." {
                let is_dir = data.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY != 0;
                result.push((name, is_dir));
            }
            if FindNextFileW(handle, &mut data) == 0 {
                break;
            }
        }
        FindClose(handle);
    }
    result
}

fn clear_readonly(path: &Path) {
    let wide = path_wide(path);
    unsafe {
        let attrs = GetFileAttributesW(wide.as_ptr());
        if attrs != INVALID_FILE_ATTRIBUTES && attrs & FILE_ATTRIBUTE_READONLY != 0 {
            SetFileAttributesW(wide.as_ptr(), attrs & !FILE_ATTRIBUTE_READONLY);
        }
    }
}

fn remove_file(path: &Path) -> Result<(), String> {
    clear_readonly(path);
    let wide = path_wide(path);
    for attempt in 0..6 {
        let ok = unsafe { DeleteFileW(wide.as_ptr()) };
        if ok != 0 {
            return Ok(());
        }
        let code = last_error();
        if code == ERROR_FILE_NOT_FOUND || code == ERROR_PATH_NOT_FOUND {
            return Ok(());
        }
        if attempt == 5 {
            return Err(win32_error(
                &format!("无法删除文件 {}", path.display()),
                code,
            ));
        }
        std::thread::sleep(Duration::from_millis(120));
    }
    Ok(())
}

fn remove_dir(path: &Path) -> Result<(), String> {
    let wide = path_wide(path);
    for attempt in 0..6 {
        let ok = unsafe { RemoveDirectoryW(wide.as_ptr()) };
        if ok != 0 {
            return Ok(());
        }
        let code = last_error();
        if code == ERROR_FILE_NOT_FOUND || code == ERROR_PATH_NOT_FOUND {
            return Ok(());
        }
        if attempt == 5 {
            return Err(win32_error(
                &format!("无法删除文件夹 {}", path.display()),
                code,
            ));
        }
        std::thread::sleep(Duration::from_millis(120));
    }
    Ok(())
}

/// Spawns a process hidden, waits for it to exit and returns its exit code.
pub fn spawn_and_wait(exe: &Path, args: &[OsString], cwd: Option<&Path>) -> Result<u32, String> {
    let mut command_line = build_command_line(exe, args);
    let exe_wide = path_wide(exe);
    let cwd_wide = cwd.map(path_wide);
    unsafe {
        let mut info: STARTUPINFOW = std::mem::zeroed();
        info.cb = std::mem::size_of::<STARTUPINFOW>() as u32;
        // When the launcher itself was started with redirected stdout/stderr
        // (for example `Uninstall.exe --silent > log.txt 2> err.txt` or a
        // Start-Process redirect), hand the same handles to the worker so its
        // progress and error messages reach the caller.
        let stdin = GetStdHandle(STD_INPUT_HANDLE);
        let stdout = GetStdHandle(STD_OUTPUT_HANDLE);
        let stderr = GetStdHandle(STD_ERROR_HANDLE);
        let inherit = if !stdout.is_null() || !stderr.is_null() {
            info.dwFlags |= STARTF_USESTDHANDLES;
            info.hStdInput = stdin;
            info.hStdOutput = stdout;
            info.hStdError = stderr;
            1
        } else {
            0
        };
        let mut process_info: windows_sys::Win32::System::Threading::PROCESS_INFORMATION =
            std::mem::zeroed();
        let ok = CreateProcessW(
            exe_wide.as_ptr(),
            command_line.as_mut_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            inherit,
            CREATE_NO_WINDOW,
            std::ptr::null_mut(),
            cwd_wide
                .as_ref()
                .map_or(std::ptr::null(), |buffer| buffer.as_ptr()),
            &info,
            &mut process_info,
        );
        if ok == 0 {
            return Err(win32_error(
                &format!("无法启动 {}", exe.display()),
                last_error(),
            ));
        }
        WaitForSingleObject(process_info.hProcess, u32::MAX);
        let mut code: u32 = 1;
        GetExitCodeProcess(process_info.hProcess, &mut code);
        CloseHandle(process_info.hThread);
        CloseHandle(process_info.hProcess);
        Ok(code)
    }
}

/// Local date as YYYYMMDD for the registry `InstallDate` value.
pub fn today_yyyymmdd() -> String {
    unsafe {
        let mut time: SYSTEMTIME = std::mem::zeroed();
        GetLocalTime(&mut time);
        format!("{:04}{:02}{:02}", time.wYear, time.wMonth, time.wDay)
    }
}

/// Deletes a file or a directory tree. Reparse points are removed without
/// following them. Returns the first error encountered, after attempting the
/// rest of the tree.
pub fn delete_tree(path: &Path) -> Result<(), String> {
    let wide = path_wide(path);
    let attrs = unsafe { GetFileAttributesW(wide.as_ptr()) };
    if attrs == INVALID_FILE_ATTRIBUTES {
        return Ok(());
    }
    if attrs & FILE_ATTRIBUTE_DIRECTORY == 0 {
        return remove_file(path);
    }
    if attrs & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        clear_readonly(path);
        return remove_dir(path);
    }
    let mut first_error: Option<String> = None;
    for (name, is_dir) in list_dir(path) {
        let child = path.join(&name);
        let result = if is_dir {
            delete_tree(&child)
        } else {
            remove_file(&child)
        };
        if let Err(error) = result {
            if first_error.is_none() {
                first_error = Some(error);
            }
        }
    }
    if let Some(error) = first_error {
        return Err(error);
    }
    remove_dir(path)
}

/// Writes a file atomically (temp file in the same directory + write-through
/// rename). Creates parent directories when needed.
pub fn write_file_atomic(path: &Path, data: &[u8]) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|error| format!("无法创建目录 {}: {error}", parent.display()))?;
    }
    let temp = path.with_extension(format!(
        "{}.lumatmp",
        path.extension()
            .and_then(|ext| ext.to_str())
            .unwrap_or("file")
    ));
    {
        use std::io::Write;
        let mut file = std::fs::File::create(&temp)
            .map_err(|error| format!("无法创建临时文件 {}: {error}", temp.display()))?;
        file.write_all(data)
            .map_err(|error| format!("无法写入 {}: {error}", temp.display()))?;
        file.sync_all()
            .map_err(|error| format!("无法刷新 {}: {error}", temp.display()))?;
    }
    let replaced = unsafe {
        MoveFileExW(
            path_wide(&temp).as_ptr(),
            path_wide(path).as_ptr(),
            MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
        )
    };
    if replaced == 0 {
        let code = last_error();
        let _ = std::fs::remove_file(&temp);
        return Err(win32_error(&format!("无法写入 {}", path.display()), code));
    }
    Ok(())
}

/// Moves a file with retries on transient sharing violations.
pub fn move_file(src: &Path, dst: &Path) -> Result<(), String> {
    if let Some(parent) = dst.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|error| format!("无法创建目录 {}: {error}", parent.display()))?;
    }
    let mut last = 0u32;
    for attempt in 0..8 {
        let ok = unsafe {
            MoveFileExW(
                path_wide(src).as_ptr(),
                path_wide(dst).as_ptr(),
                MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
            )
        };
        if ok != 0 {
            return Ok(());
        }
        last = last_error();
        if attempt == 7 {
            break;
        }
        std::thread::sleep(Duration::from_millis(120));
    }
    Err(win32_error(
        &format!("无法移动 {} 到 {}", src.display(), dst.display()),
        last,
    ))
}

/// Copies a file with retries on transient sharing violations.
pub fn copy_file(src: &Path, dst: &Path) -> Result<(), String> {
    let mut last = String::new();
    for attempt in 0..8 {
        if let Some(parent) = dst.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|error| format!("无法创建目录 {}: {error}", parent.display()))?;
        }
        match std::fs::copy(src, dst) {
            Ok(_) => return Ok(()),
            Err(error) => last = format!("{error}"),
        }
        if attempt < 7 {
            std::thread::sleep(Duration::from_millis(120));
        }
    }
    Err(format!(
        "无法复制 {} 到 {}: {last}",
        src.display(),
        dst.display()
    ))
}

// ---------------------------------------------------------------------------
// Known folders and shell links
// ---------------------------------------------------------------------------

pub fn known_folder(folder_id: &windows_sys::core::GUID) -> Option<PathBuf> {
    unsafe {
        let mut ptr: *mut u16 = std::ptr::null_mut();
        let hr = SHGetKnownFolderPath(folder_id, 0, std::ptr::null_mut(), &mut ptr);
        if hr < 0 || ptr.is_null() {
            return None;
        }
        let mut len = 0usize;
        while *ptr.add(len) != 0 {
            len += 1;
        }
        let buffer = std::slice::from_raw_parts(ptr, len);
        let result = PathBuf::from(os_string_from_wide(buffer));
        CoTaskMemFree(ptr as *const core::ffi::c_void);
        Some(result)
    }
}

pub fn start_menu_programs_dir() -> Option<PathBuf> {
    resolve_known_folder(&FOLDERID_Programs, "Programs")
}

pub fn desktop_dir() -> Option<PathBuf> {
    resolve_known_folder(&FOLDERID_Desktop, "Desktop")
}

pub fn local_app_data_dir() -> Option<PathBuf> {
    resolve_known_folder(&FOLDERID_LocalAppData, "Local AppData")
}

pub fn roaming_app_data_dir() -> Option<PathBuf> {
    resolve_known_folder(&FOLDERID_RoamingAppData, "AppData")
}

fn guid_to_wide(guid: &windows_sys::core::GUID) -> Vec<u16> {
    wide(&format!(
        "{{{:08X}-{:04X}-{:04X}-{:02X}{:02X}-{:02X}{:02X}{:02X}{:02X}{:02X}{:02X}}}",
        guid.data1,
        guid.data2,
        guid.data3,
        guid.data4[0],
        guid.data4[1],
        guid.data4[2],
        guid.data4[3],
        guid.data4[4],
        guid.data4[5],
        guid.data4[6],
        guid.data4[7],
    ))
}

/// Reads a REG_SZ or REG_EXPAND_SZ value under `HKCU\<subkey>` and expands
/// environment variables.
fn registry_folder_value(subkey: &str, value_name: &str) -> Option<PathBuf> {
    let key = wide(subkey);
    let name = wide(value_name);
    let flags = 0x0000_0001 | 0x0000_0002; // RRF_RT_REG_SZ | RRF_RT_REG_EXPAND_SZ
    let mut size: u32 = 0;
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            key.as_ptr(),
            name.as_ptr(),
            flags,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            &mut size,
        )
    };
    if status != 0 || size == 0 {
        return None;
    }
    let mut buffer = vec![0u16; (size as usize / 2) + 2];
    let mut actual = (buffer.len() * 2) as u32;
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            key.as_ptr(),
            name.as_ptr(),
            flags,
            std::ptr::null_mut(),
            buffer.as_mut_ptr() as *mut core::ffi::c_void,
            &mut actual,
        )
    };
    if status != 0 {
        return None;
    }
    let text = from_wide(&buffer);
    if text.is_empty() {
        return None;
    }
    let expanded = expand_environment(&text);
    let candidate = PathBuf::from(expanded);
    if candidate.is_absolute() {
        Some(candidate)
    } else {
        None
    }
}

/// Resolves a Known Folder by GUID, trying the per-user registry redirection
/// first (so redirected Desktop / Start Menu folders are respected), then the
/// friendly registry value name, then `SHGetKnownFolderPath`.
pub fn resolve_known_folder(
    guid: &windows_sys::core::GUID,
    friendly_name: &str,
) -> Option<PathBuf> {
    let subkey = "Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\User Shell Folders";
    let guid_name = guid_to_wide(guid);
    if let Some(path) = registry_folder_value(subkey, &from_wide(&guid_name)) {
        return Some(path);
    }
    if !friendly_name.is_empty() {
        if let Some(path) = registry_folder_value(subkey, friendly_name) {
            return Some(path);
        }
    }
    known_folder(guid)
}

/// Expands `%VAR%` references in a registry string (e.g. `%USERPROFILE%`).
fn expand_environment(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '%' {
            let mut name = String::new();
            let mut closed = false;
            while let Some(next) = chars.peek().copied() {
                chars.next();
                if next == '%' {
                    closed = true;
                    break;
                }
                name.push(next);
            }
            if closed {
                if let Ok(value) = std::env::var(&name) {
                    out.push_str(&value);
                    continue;
                }
            }
            out.push('%');
            out.push_str(&name);
            if closed {
                out.push('%');
            }
        } else {
            out.push(ch);
        }
    }
    out
}

pub fn notify_dir_updated(path: &Path) {
    let wide_path = path_wide(path);
    unsafe {
        SHChangeNotify(
            SHCNE_UPDATEDIR as i32,
            SHCNF_PATHW | SHCNF_FLUSHNOWAIT,
            wide_path.as_ptr() as *const core::ffi::c_void,
            std::ptr::null(),
        );
    }
}

// ---------------------------------------------------------------------------
// HKCU registry helpers
// ---------------------------------------------------------------------------

fn open_or_create_key(subkey: &str) -> Result<HKEY, String> {
    let wide_subkey = wide(subkey);
    let mut key: HKEY = std::ptr::null_mut();
    let status = unsafe {
        RegCreateKeyExW(
            HKEY_CURRENT_USER,
            wide_subkey.as_ptr(),
            0,
            std::ptr::null_mut(),
            0,
            0x0001 | 0x0002 | 0x0004, // KEY_QUERY_VALUE | KEY_SET_VALUE | KEY_CREATE_SUB_KEY
            std::ptr::null(),
            &mut key,
            std::ptr::null_mut(),
        )
    };
    if status != 0 {
        return Err(win32_error(
            &format!("无法打开注册表项 HKCU\\{subkey}"),
            status as u32,
        ));
    }
    Ok(key)
}

pub fn reg_set_string(subkey: &str, name: &str, value: &str) -> Result<(), String> {
    let key = open_or_create_key(subkey)?;
    let wide_name = wide(name);
    let wide_value = wide(value);
    let bytes = &wide_value[..wide_value.len() - 1];
    let status = unsafe {
        RegSetValueExW(
            key,
            wide_name.as_ptr(),
            0,
            REG_SZ,
            bytes.as_ptr() as *const u8,
            (bytes.len() * 2) as u32,
        )
    };
    unsafe { RegCloseKey(key) };
    if status != 0 {
        return Err(win32_error(
            &format!("无法写入注册表值 HKCU\\{subkey}\\{name}"),
            status as u32,
        ));
    }
    Ok(())
}

pub fn reg_set_dword(subkey: &str, name: &str, value: u32) -> Result<(), String> {
    let key = open_or_create_key(subkey)?;
    let wide_name = wide(name);
    let bytes = value.to_le_bytes();
    let status = unsafe {
        RegSetValueExW(
            key,
            wide_name.as_ptr(),
            0,
            windows_sys::Win32::System::Registry::REG_DWORD,
            bytes.as_ptr(),
            bytes.len() as u32,
        )
    };
    unsafe { RegCloseKey(key) };
    if status != 0 {
        return Err(win32_error(
            &format!("无法写入注册表值 HKCU\\{subkey}\\{name}"),
            status as u32,
        ));
    }
    Ok(())
}

pub fn reg_get_string(subkey: &str, name: &str) -> Option<String> {
    let wide_subkey = wide(subkey);
    let wide_name = wide(name);
    let mut size: u32 = 0;
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            wide_subkey.as_ptr(),
            wide_name.as_ptr(),
            RRF_RT_REG_SZ,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            &mut size,
        )
    };
    if status != 0 || size == 0 {
        return None;
    }
    let mut buffer = vec![0u16; (size as usize / 2) + 2];
    let mut actual = (buffer.len() * 2) as u32;
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            wide_subkey.as_ptr(),
            wide_name.as_ptr(),
            RRF_RT_REG_SZ,
            std::ptr::null_mut(),
            buffer.as_mut_ptr() as *mut core::ffi::c_void,
            &mut actual,
        )
    };
    if status != 0 {
        return None;
    }
    Some(from_wide(&buffer))
}

pub fn reg_get_dword(subkey: &str, name: &str) -> Option<u32> {
    let wide_subkey = wide(subkey);
    let wide_name = wide(name);
    let mut value: u32 = 0;
    let mut size = std::mem::size_of::<u32>() as u32;
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            wide_subkey.as_ptr(),
            wide_name.as_ptr(),
            windows_sys::Win32::System::Registry::RRF_RT_REG_DWORD,
            std::ptr::null_mut(),
            &mut value as *mut u32 as *mut core::ffi::c_void,
            &mut size,
        )
    };
    if status != 0 {
        return None;
    }
    Some(value)
}

pub fn reg_delete_value(subkey: &str, name: &str) -> Result<(), String> {
    let wide_subkey = wide(subkey);
    let wide_name = wide(name);
    let mut key: HKEY = std::ptr::null_mut();
    let status = unsafe {
        windows_sys::Win32::System::Registry::RegOpenKeyExW(
            HKEY_CURRENT_USER,
            wide_subkey.as_ptr(),
            0,
            windows_sys::Win32::System::Registry::KEY_SET_VALUE,
            &mut key,
        )
    };
    if status != 0 {
        return Ok(());
    }
    let status = unsafe { RegDeleteValueW(key, wide_name.as_ptr()) };
    unsafe { RegCloseKey(key) };
    if status == 0 || status == ERROR_FILE_NOT_FOUND as WIN32_ERROR {
        Ok(())
    } else {
        Err(win32_error(
            &format!("无法删除注册表值 HKCU\\{subkey}\\{name}"),
            status as u32,
        ))
    }
}

pub fn reg_delete_tree(subkey: &str) -> Result<(), String> {
    let wide_subkey = wide(subkey);
    let status = unsafe { RegDeleteTreeW(HKEY_CURRENT_USER, wide_subkey.as_ptr()) };
    if status == 0 || status == ERROR_FILE_NOT_FOUND as WIN32_ERROR {
        return Ok(());
    }
    Err(win32_error(
        &format!("无法删除注册表项 HKCU\\{subkey}"),
        status as u32,
    ))
}

/// True when an HKCU uninstall key exists (read probe).
pub fn reg_key_exists(subkey: &str) -> bool {
    let wide_subkey = wide(subkey);
    let mut key: HKEY = std::ptr::null_mut();
    let status = unsafe {
        windows_sys::Win32::System::Registry::RegOpenKeyExW(
            HKEY_CURRENT_USER,
            wide_subkey.as_ptr(),
            0,
            windows_sys::Win32::System::Registry::KEY_READ,
            &mut key,
        )
    };
    if status == 0 {
        unsafe { RegCloseKey(key) };
        true
    } else {
        false
    }
}

/// Checks whether a process can be opened with the given access mask; used to
/// give an actionable message when another instance is running elevated.
pub fn process_needs_elevation(pid: u32) -> bool {
    unsafe {
        let handle = OpenProcess(
            PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_TERMINATE,
            0,
            pid,
        );
        if handle.is_null() {
            last_error() == ERROR_ACCESS_DENIED
        } else {
            CloseHandle(handle);
            false
        }
    }
}
