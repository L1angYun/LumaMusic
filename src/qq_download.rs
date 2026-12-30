//! One background download of the currently selected, already-authorized QQ
//! track. The worker resolves the same upstream source the player uses,
//! decrypts QMCv2 bytes straight to a temporary file, then atomically renames
//! it into the user's Music folder. No audio bytes are kept in memory.
use super::*;
use crate::qq_native::{CancellationToken, Quality};
use std::{
    fs,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, Ordering::Relaxed},
        mpsc::{self, Receiver, TryRecvError},
    },
    thread,
};

const DOWNLOAD_DIR: &str = "LumaMusic";

/// Owns the single in-flight download, if any. Dropping this on app shutdown
/// signals the worker to stop instead of leaving it behind.
pub(super) struct Downloads {
    job: Option<Job>,
}

impl Default for Downloads {
    fn default() -> Self {
        Self { job: None }
    }
}

struct Job {
    progress: Arc<Progress>,
    cancelled: Arc<AtomicBool>,
    stop: CancellationToken,
    rx: Receiver<Result<PathBuf, String>>,
}

impl Drop for Job {
    fn drop(&mut self) {
        self.cancelled.store(true, Relaxed);
        self.stop.cancel();
    }
}

#[derive(Default)]
struct Progress {
    done: AtomicU64,
    total: AtomicU64,
}

impl Progress {
    fn label(&self) -> String {
        let total = self.total.load(Relaxed);
        if total > 0 {
            let percent = (self.done.load(Relaxed).min(total) * 100 / total) as u8;
            format!("下载中 {percent}% · 点击取消")
        } else {
            "下载中 · 点击取消".into()
        }
    }
}

impl Downloads {
    pub(super) fn active(&self) -> bool {
        self.job.is_some()
    }

    /// Label for the quality panel's download button.
    pub(super) fn label(&self) -> String {
        match &self.job {
            Some(job) => job.progress.label(),
            None => "下载当前歌曲".into(),
        }
    }

    pub(super) fn start(
        &mut self,
        mid: String,
        title: String,
        artist: String,
        quality: Quality,
    ) -> Result<(), String> {
        if self.job.is_some() {
            return Err("已有下载任务进行中".into());
        }
        let progress = Arc::new(Progress::default());
        let cancelled = Arc::new(AtomicBool::new(false));
        let stop = CancellationToken::new();
        let (tx, rx) = mpsc::channel();
        let work_progress = progress.clone();
        let work_cancelled = cancelled.clone();
        let work_stop = stop.clone();
        thread::Builder::new()
            .name("Luma QQ download".into())
            .spawn(move || {
                let result = run(
                    mid,
                    title,
                    artist,
                    quality,
                    &work_progress,
                    &work_cancelled,
                    &work_stop,
                );
                let _ = tx.send(result);
            })
            .map_err(|_| "无法启动下载任务".to_owned())?;
        self.job = Some(Job {
            progress,
            cancelled,
            stop,
            rx,
        });
        Ok(())
    }

    pub(super) fn cancel(&mut self) {
        if let Some(job) = self.job.as_ref() {
            job.cancelled.store(true, Relaxed);
            job.stop.cancel();
        }
    }

    pub(super) fn poll(&mut self) -> Option<Result<PathBuf, String>> {
        let job = self.job.as_ref()?;
        match job.rx.try_recv() {
            Ok(result) => {
                self.job = None;
                Some(result)
            }
            Err(TryRecvError::Disconnected) => {
                self.job = None;
                Some(Err("下载任务已中断".into()))
            }
            Err(TryRecvError::Empty) => None,
        }
    }
}

impl App {
    pub(super) fn toggle_download(&mut self) {
        if self.download.active() {
            self.download.cancel();
            self.say("正在取消下载…");
            self.ctx.request_repaint();
            return;
        }
        if !self.deck.active() {
            self.say("当前没有可下载的 QQ 音乐歌曲");
            return;
        }
        let Some(mid) = self.deck.current_mid().map(str::to_owned) else {
            self.say("这首歌缺少 QQ 音乐标识，无法下载");
            return;
        };
        let Some(track) = self.deck.track.as_ref() else {
            self.say("当前没有可下载的 QQ 音乐歌曲");
            return;
        };
        let (title, artist) = (track.title.clone(), track.artist.clone());
        if let Err(error) = self.download.start(mid, title, artist, self.deck.quality) {
            self.say(format!("下载失败：{error}"));
        }
        self.ctx.request_repaint();
    }

    pub(super) fn poll_download(&mut self, ctx: &Context) {
        if let Some(result) = self.download.poll() {
            match result {
                Ok(path) => self.say(format!("已下载到 {}", path.display())),
                Err(error) if error == "已取消下载" => self.say("已取消下载"),
                Err(error) => self.say(format!("下载失败：{error}")),
            }
        }
        if self.download.active() {
            ctx.request_repaint_after(std::time::Duration::from_millis(100));
        }
    }
}

fn run(
    mid: String,
    title: String,
    artist: String,
    quality: Quality,
    progress: &Progress,
    cancelled: &AtomicBool,
    stop: &CancellationToken,
) -> Result<PathBuf, String> {
    let audio = crate::qq_phone_stream::resolve(&mid, quality, stop)?;
    if cancelled.load(Relaxed) {
        return Err("已取消下载".into());
    }
    let dir = downloads_dir()?;
    let tmp = dir.join(format!(
        ".luma-{}-{}.part",
        std::process::id(),
        fastrand::u64(..)
    ));
    let mut report = |done: u64, total: Option<u64>| {
        progress.done.store(done, Relaxed);
        if let Some(total) = total {
            progress.total.store(total, Relaxed);
        }
    };
    let ext = match crate::qq_stream::save_phone(audio.source, &tmp, cancelled, &mut report) {
        Ok(ext) => ext,
        Err(error) => {
            let _ = fs::remove_file(&tmp);
            if cancelled.load(Relaxed) {
                return Err("已取消下载".into());
            }
            return Err(error);
        }
    };
    if cancelled.load(Relaxed) {
        let _ = fs::remove_file(&tmp);
        return Err("已取消下载".into());
    }
    let stem = file_stem(&artist, &title);
    let target = unique_path(&dir, &stem, ext);
    if fs::rename(&tmp, &target).is_err() {
        let _ = fs::remove_file(&tmp);
        return Err("无法保存下载文件，请检查磁盘空间和写入权限".into());
    }
    Ok(target)
}

fn downloads_dir() -> Result<PathBuf, String> {
    let primary = music_dir().join(DOWNLOAD_DIR);
    if fs::create_dir_all(&primary).is_ok() {
        return Ok(primary);
    }
    // Some managed or protected Windows profiles deny writes to Music even
    // though the portable app owns its working directory. Keep downloads
    // usable there instead of failing the feature outright.
    let fallback = crate::library::data_dir().join("Downloads");
    if fs::create_dir_all(&fallback).is_ok() {
        return Ok(fallback);
    }
    Err("无法创建下载目录，请检查磁盘空间和写入权限".into())
}

#[cfg(windows)]
fn music_dir() -> PathBuf {
    use std::{ffi::OsString, os::windows::ffi::OsStringExt, ptr};
    use windows_sys::Win32::{
        System::Com::CoTaskMemFree,
        UI::Shell::{FOLDERID_Music, SHGetKnownFolderPath},
    };
    unsafe {
        let mut raw: *mut u16 = ptr::null_mut();
        let hr = SHGetKnownFolderPath(&FOLDERID_Music, 0, ptr::null_mut(), &mut raw);
        if !raw.is_null() {
            let mut len = 0usize;
            while *raw.add(len) != 0 {
                len += 1;
            }
            let path = OsString::from_wide(std::slice::from_raw_parts(raw, len));
            CoTaskMemFree(raw.cast());
            if hr >= 0 {
                return PathBuf::from(path);
            }
        }
    }
    fallback_music_dir()
}

#[cfg(not(windows))]
fn music_dir() -> PathBuf {
    fallback_music_dir()
}

fn fallback_music_dir() -> PathBuf {
    std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .map(PathBuf::from)
        .unwrap_or_default()
        .join("Music")
}

/// Pick a new name only after the download has completed, stepping around any
/// file another process created meanwhile instead of overwriting it.
fn unique_path(dir: &Path, stem: &str, ext: &str) -> PathBuf {
    let first = dir.join(format!("{stem}.{ext}"));
    if !first.exists() {
        return first;
    }
    for n in 2..=999u32 {
        let candidate = dir.join(format!("{stem} ({n}).{ext}"));
        if !candidate.exists() {
            return candidate;
        }
    }
    dir.join(format!("{stem} (1000).{ext}"))
}

fn file_stem(artist: &str, title: &str) -> String {
    let title = title.trim();
    let artist = artist.trim();
    let base = match (artist.is_empty(), title.is_empty()) {
        (true, true) => "未命名歌曲".to_owned(),
        (true, false) => title.to_owned(),
        (false, true) => artist.to_owned(),
        (false, false) => format!("{artist} - {title}"),
    };
    safe_stem(&base)
}

fn safe_stem(base: &str) -> String {
    let mut stem = String::new();
    for ch in base.trim().chars().take(96) {
        if ch.is_control() || matches!(ch, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*') {
            stem.push('_');
        } else {
            stem.push(ch);
        }
    }
    let stem = stem.trim().trim_matches('.').trim();
    if stem.is_empty() {
        return "未命名歌曲".into();
    }
    let head = stem.split('.').next().unwrap_or(stem).to_ascii_uppercase();
    let reserved = matches!(head.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || (head.len() == 4
            && (head.starts_with("COM") || head.starts_with("LPT"))
            && head.as_bytes()[3].is_ascii_digit());
    if reserved {
        format!("_{stem}")
    } else {
        stem.to_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn download_names_are_windows_safe_and_keep_a_readable_title() {
        assert_eq!(file_stem("Artist", "A/B:C*D?"), "Artist - A_B_C_D_");
        assert_eq!(file_stem("", "  .  "), "未命名歌曲");
        assert_eq!(safe_stem("CON"), "_CON");
        assert_eq!(safe_stem("com1.mix"), "_com1.mix");
        assert_eq!(safe_stem(&"x".repeat(200)).chars().count(), 96);
    }

    #[test]
    fn downloads_folder_is_absolute_or_reports_a_clear_error() {
        let dir = downloads_dir().unwrap();
        assert!(dir.is_absolute());
    }
}
