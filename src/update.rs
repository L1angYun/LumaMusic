//! Stable-release updates from GitHub Releases.
//!
//! The update check, download and install hand-off run on background threads;
//! the UI only sees small state changes through a channel. Downloads are
//! verified against the release asset's SHA-256 digest before they can be
//! launched, and installation uses the same silent installer as manual updates.

use std::{
    fs,
    io::{Read, Write},
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, Sender},
    },
    thread,
    time::{Duration, Instant},
};

use egui::Context;
use ring::digest::{Context as Sha256, SHA256};
use url::Url;

const RELEASES_API: &str = "https://api.github.com/repos/L1angYun/LumaMusic/releases?per_page=15";
const RELEASE_PAGE: &str = "https://github.com/L1angYun/LumaMusic/releases/tag";
const ASSET_PREFIX: &str = "https://github.com/L1angYun/LumaMusic/releases/download/";
const USER_AGENT: &str = concat!("LumaMusic/", env!("CARGO_PKG_VERSION"));
const MAX_API_BYTES: u64 = 4 * 1024 * 1024;
const MAX_INSTALLER_BYTES: u64 = 512 * 1024 * 1024;
const MAX_NOTES_CHARS: usize = 8_000;
const REQUEST_TIMEOUT: Duration = Duration::from_secs(20);
const DOWNLOAD_CHUNK: usize = 64 * 1024;
const MAX_ASSET_REDIRECTS: usize = 6;
const CANCELLED: &str = "已取消下载";

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct Version {
    major: u64,
    minor: u64,
    patch: u64,
}

impl Version {
    fn parse(raw: &str) -> Option<Self> {
        let raw = raw.trim();
        let raw = raw
            .strip_prefix('v')
            .or_else(|| raw.strip_prefix('V'))
            .unwrap_or(raw);
        let mut parts = raw.split('.');
        let major = parts.next()?.parse().ok()?;
        let minor = parts.next()?.parse().ok()?;
        let patch = parts.next()?.parse().ok()?;
        if parts.next().is_some() {
            return None;
        }
        Some(Self {
            major,
            minor,
            patch,
        })
    }

    fn current() -> Self {
        Self::parse(env!("CARGO_PKG_VERSION")).expect("package version is semver")
    }
}

impl std::fmt::Display for Version {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}.{}.{}", self.major, self.minor, self.patch)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Available {
    pub(crate) version: String,
    pub(crate) notes: String,
    pub(crate) release_url: String,
    asset_url: String,
    file_name: String,
    size: u64,
    sha256: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Status {
    Idle,
    Checking,
    Current,
    Available,
    Downloading {
        version: String,
        received: u64,
        total: u64,
    },
    Ready {
        version: String,
    },
    Failed(String),
    Installing,
}

enum DownloadEvent {
    Progress { received: u64, total: u64 },
    Done(Result<PathBuf, String>),
}

enum Event {
    Check {
        run: u64,
        manual: bool,
        result: Result<Option<Available>, String>,
    },
    Download {
        run: u64,
        event: DownloadEvent,
    },
}

pub(crate) struct Updates {
    enabled: bool,
    auto_check: bool,
    auto_started: bool,
    tx: Sender<Event>,
    rx: Receiver<Event>,
    status: Status,
    available: Option<Available>,
    installer: Option<PathBuf>,
    check_run: u64,
    download_run: u64,
    cancel: Option<Arc<AtomicBool>>,
    notice: Option<String>,
}

impl Default for Updates {
    fn default() -> Self {
        let (tx, rx) = mpsc::channel();
        Self {
            enabled: false,
            auto_check: false,
            auto_started: false,
            tx,
            rx,
            status: Status::Idle,
            available: None,
            installer: None,
            check_run: 0,
            download_run: 0,
            cancel: None,
            notice: None,
        }
    }
}

impl Updates {
    pub(crate) fn new(auto_check: bool, enabled: bool) -> Self {
        let (tx, rx) = mpsc::channel();
        if enabled {
            cleanup_stale_downloads(&updates_dir());
        }
        Self {
            enabled,
            auto_check,
            auto_started: false,
            tx,
            rx,
            status: Status::Idle,
            available: None,
            installer: None,
            check_run: 0,
            download_run: 0,
            cancel: None,
            notice: None,
        }
    }

    pub(crate) fn auto_check(&self) -> bool {
        self.auto_check
    }

    pub(crate) fn set_auto_check(&mut self, value: bool) {
        self.auto_check = value;
    }

    pub(crate) fn available(&self) -> Option<&Available> {
        self.available.as_ref()
    }

    pub(crate) fn is_enabled(&self) -> bool {
        self.enabled
    }

    fn should_auto_start(&self) -> bool {
        self.enabled && self.auto_check && !self.auto_started
    }

    pub(crate) fn start_check(&mut self, ctx: &Context, manual: bool) {
        if !self.enabled
            || matches!(
                self.status,
                Status::Checking | Status::Downloading { .. } | Status::Installing
            )
        {
            return;
        }
        self.auto_started = true;
        self.check_run = self.check_run.wrapping_add(1);
        let run = self.check_run;
        self.available = None;
        self.installer = None;
        self.cancel = None;
        self.status = Status::Checking;
        let tx = self.tx.clone();
        let repaint = ctx.clone();
        let spawned = thread::Builder::new()
            .name("Luma update check".into())
            .spawn(move || {
                let result = fetch_available(Version::current());
                let _ = tx.send(Event::Check {
                    run,
                    manual,
                    result,
                });
                repaint.request_repaint();
            });
        if spawned.is_err() {
            self.status = Status::Failed("无法启动更新检查".into());
        }
    }

    pub(crate) fn start_download(&mut self, ctx: &Context) {
        if !self.enabled || !matches!(self.status, Status::Available | Status::Failed(_)) {
            return;
        }
        let Some(available) = self.available.clone() else {
            return;
        };
        self.download_run = self.download_run.wrapping_add(1);
        let run = self.download_run;
        let cancel = Arc::new(AtomicBool::new(false));
        self.cancel = Some(cancel.clone());
        self.installer = None;
        self.status = Status::Downloading {
            version: available.version.clone(),
            received: 0,
            total: available.size,
        };
        let tx = self.tx.clone();
        let repaint = ctx.clone();
        let spawned = thread::Builder::new()
            .name("Luma update download".into())
            .spawn(move || {
                let result = download_installer(&available, run, &tx, &cancel, &repaint);
                let _ = tx.send(Event::Download {
                    run,
                    event: DownloadEvent::Done(result),
                });
                repaint.request_repaint();
            });
        if spawned.is_err() {
            self.cancel = None;
            self.status = Status::Failed("无法启动更新下载".into());
        }
    }

    pub(crate) fn cancel_download(&mut self) {
        if let Some(cancel) = self.cancel.take() {
            cancel.store(true, Ordering::Relaxed);
        }
        self.download_run = self.download_run.wrapping_add(1);
        if matches!(self.status, Status::Downloading { .. }) {
            self.status = Status::Available;
        }
    }

    pub(crate) fn install(&mut self, ctx: &Context) -> Result<(), String> {
        if !self.enabled || !matches!(self.status, Status::Ready { .. }) {
            return Err("更新尚未准备好".into());
        }
        let Some(available) = self.available.clone() else {
            return Err("更新信息缺失".into());
        };
        let Some(path) = self.installer.clone() else {
            return Err("安装包不存在，请重新下载".into());
        };
        if !verify_installer(&path, &available) {
            let _ = fs::remove_file(&path);
            self.installer = None;
            self.status = Status::Failed("安装包校验失败，请重新下载".into());
            return Err("安装包校验失败，请重新下载".into());
        }
        let install_dir = std::env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(local_path))
            .ok_or_else(|| "无法确定 Luma Music 安装位置".to_string())?;
        let args: Vec<std::ffi::OsString> = vec![
            "/S".into(),
            "--dir".into(),
            install_dir.into_os_string(),
            "--no-migrate".into(),
            "--no-shortcuts".into(),
            "--force-close".into(),
            "--relaunch".into(),
            "--wait-pid".into(),
            std::process::id().to_string().into(),
        ];
        #[cfg(not(windows))]
        {
            let _ = &args;
            return Err("当前系统不支持自动安装".into());
        }
        let mut command = std::process::Command::new(&path);
        command.args(&args);
        #[cfg(windows)]
        {
            use std::{os::windows::process::CommandExt, process::Stdio};
            command.creation_flags(0x0000_0008 | 0x0000_0200);
            if let Some(log) = updates_dir().join("install.log").to_str() {
                if let Ok(file) = fs::File::create(log) {
                    if let Ok(stderr) = file.try_clone() {
                        command.stdout(Stdio::from(file));
                        command.stderr(Stdio::from(stderr));
                    }
                }
            }
        }
        match command.spawn() {
            Ok(_) => {
                self.status = Status::Installing;
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                Ok(())
            }
            Err(_) => {
                self.status = Status::Ready {
                    version: available.version,
                };
                Err("无法启动安装程序，请稍后重试".into())
            }
        }
    }

    pub(crate) fn poll(&mut self) {
        while let Ok(event) = self.rx.try_recv() {
            match event {
                Event::Check {
                    run,
                    manual,
                    result,
                } if run == self.check_run => {
                    if !matches!(self.status, Status::Checking) {
                        continue;
                    }
                    match result {
                        Ok(Some(available)) => {
                            self.notice = Some(format!("发现新版本 {}", available.version));
                            self.available = Some(available);
                            self.status = Status::Available;
                        }
                        Ok(None) => {
                            self.available = None;
                            self.status = Status::Current;
                            if manual {
                                self.notice = Some("已是最新版本".into());
                            }
                        }
                        Err(message) => {
                            self.available = None;
                            self.status = Status::Failed(message);
                        }
                    }
                }
                Event::Download { run, event } if run == self.download_run => match event {
                    DownloadEvent::Progress { received, total } => {
                        if let Status::Downloading {
                            version,
                            received: current,
                            total: current_total,
                        } = &mut self.status
                        {
                            *current = received;
                            *current_total = total;
                            let _ = version;
                        }
                    }
                    DownloadEvent::Done(result) => match result {
                        Ok(path) => {
                            let version = self
                                .available
                                .as_ref()
                                .map(|a| a.version.clone())
                                .unwrap_or_default();
                            self.installer = Some(path);
                            self.cancel = None;
                            self.status = Status::Ready { version };
                            self.notice = Some("更新已下载，可在设置中安装".into());
                        }
                        Err(message) if message == CANCELLED => {
                            self.cancel = None;
                            self.status = Status::Available;
                        }
                        Err(message) => {
                            self.cancel = None;
                            self.status = Status::Failed(message);
                        }
                    },
                },
                _ => {}
            }
        }
    }

    pub(crate) fn take_notice(&mut self) -> Option<String> {
        self.notice.take()
    }

    pub(crate) fn summary(&self) -> String {
        match &self.status {
            Status::Idle => "从 GitHub Releases 获取安装包并校验 SHA-256".into(),
            Status::Checking => "正在检查更新…".into(),
            Status::Current => "已是最新版本".into(),
            Status::Available => self
                .available
                .as_ref()
                .map(|a| {
                    format!(
                        "发现新版本 {}（{:.1} MB），保留曲库后安装",
                        a.version,
                        a.size as f64 / (1024. * 1024.)
                    )
                })
                .unwrap_or_else(|| "发现新版本".into()),
            Status::Downloading {
                received, total, ..
            } => {
                let percent = if *total == 0 {
                    0
                } else {
                    (*received * 100 / *total).min(100)
                };
                format!("正在下载更新… {percent}%")
            }
            Status::Ready { version } => {
                format!("已下载版本 {version}，安装时 Luma 会退出并自动重启")
            }
            Status::Failed(message) => message.clone(),
            Status::Installing => "正在启动安装程序…".into(),
        }
    }

    pub(crate) fn action_label(&self) -> &'static str {
        match &self.status {
            Status::Checking => "检查中",
            Status::Available => "下载更新",
            Status::Downloading { .. } => "取消",
            Status::Ready { .. } => "安装并重启",
            Status::Failed(_) if self.available.is_some() => "重试下载",
            Status::Failed(_) => "重试检查",
            Status::Installing => "安装中",
            Status::Idle | Status::Current => "检查更新",
        }
    }

    pub(crate) fn can_action(&self) -> bool {
        !matches!(self.status, Status::Checking | Status::Installing)
    }
}

fn updates_dir() -> PathBuf {
    crate::library::data_dir().join("updates")
}

fn cleanup_stale_downloads(dir: &Path) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        // Staged updates live for this session only; a setup left from an
        // earlier run can always be downloaded again with a fresh digest.
        if name.ends_with(".part")
            || (name.starts_with("LumaMusic-") && name.ends_with("-windows-x64-setup.exe"))
        {
            let _ = fs::remove_file(path);
        }
    }
}

fn api_agent() -> ureq::Agent {
    ureq::Agent::config_builder()
        .https_only(true)
        .max_redirects(0)
        .http_status_as_error(false)
        .timeout_connect(Some(Duration::from_secs(8)))
        .timeout_global(Some(REQUEST_TIMEOUT))
        .max_response_header_size(64 * 1024)
        .build()
        .into()
}

fn download_agent() -> ureq::Agent {
    ureq::Agent::config_builder()
        .https_only(true)
        .max_redirects(0)
        .http_status_as_error(false)
        .timeout_connect(Some(Duration::from_secs(10)))
        .timeout_per_read(Some(Duration::from_secs(30)))
        .max_response_header_size(64 * 1024)
        .build()
        .into()
}

/// A download hop may only stay on GitHub or its release CDN. The initial
/// asset URL already matched the release prefix; redirects must stay HTTPS.
fn trusted_asset_url(raw: &str, initial: Option<&str>) -> Result<Url, String> {
    if initial.is_some_and(|initial| initial != raw) {
        return Err("更新下载地址不受信任".into());
    }
    let url = Url::parse(raw).map_err(|_| "更新下载地址无效".to_string())?;
    if url.scheme() != "https"
        || url.port_or_known_default() != Some(443)
        || !url.username().is_empty()
        || url.password().is_some()
        || url.fragment().is_some()
    {
        return Err("更新下载地址不受信任".into());
    }
    let host = url.host_str().unwrap_or_default().to_ascii_lowercase();
    let trusted = host == "release-assets.githubusercontent.com"
        || (host == "github.com"
            && url
                .path()
                .starts_with("/L1angYun/LumaMusic/releases/download/"));
    if !trusted {
        return Err("更新下载地址不受信任".into());
    }
    Ok(url)
}

fn download_response(
    available: &Available,
    cancel: &AtomicBool,
) -> Result<ureq::http::Response<ureq::Body>, String> {
    let agent = download_agent();
    let mut current = available.asset_url.clone();
    for hop in 0..=MAX_ASSET_REDIRECTS {
        let url = trusted_asset_url(
            &current,
            if hop == 0 {
                Some(available.asset_url.as_str())
            } else {
                None
            },
        )?;
        if cancel.load(Ordering::Relaxed) {
            return Err(CANCELLED.into());
        }
        let response = agent
            .get(url.as_str())
            .header("User-Agent", USER_AGENT)
            .header("Accept", "application/octet-stream")
            .header("Accept-Encoding", "identity")
            .call()
            .map_err(|error| match error {
                ureq::Error::Timeout(_) => "下载更新超时，请稍后重试".to_string(),
                _ => "无法连接更新服务器，请检查网络".to_string(),
            })?;
        let status = response.status().as_u16();
        if matches!(status, 301 | 302 | 303 | 307 | 308) {
            if hop == MAX_ASSET_REDIRECTS {
                return Err("更新下载重定向过多".into());
            }
            let Some(location) = response
                .headers()
                .get("location")
                .and_then(|value| value.to_str().ok())
            else {
                return Err("更新下载重定向无效".into());
            };
            current = url
                .join(location)
                .map_err(|_| "更新下载重定向无效".to_string())?
                .to_string();
            continue;
        }
        if status != 200 {
            return Err(format!("下载更新失败（HTTP {status}）"));
        }
        return Ok(response);
    }
    Err("更新下载重定向过多".into())
}

fn fetch_available(current: Version) -> Result<Option<Available>, String> {
    let mut response = api_agent()
        .get(RELEASES_API)
        .header("User-Agent", USER_AGENT)
        .header("Accept", "application/vnd.github+json")
        .header("Accept-Encoding", "identity")
        .call()
        .map_err(|error| match error {
            ureq::Error::Timeout(_) => "检查更新超时，请稍后重试".to_string(),
            _ => "无法连接更新服务器，请检查网络".to_string(),
        })?;
    let status = response.status().as_u16();
    if status != 200 {
        return Err(match status {
            403 | 429 => "更新服务器暂时限制了请求，请稍后再试".into(),
            404 => "尚未找到可用的发布版本".into(),
            code => format!("检查更新失败（HTTP {code}）"),
        });
    }
    let body = response
        .body_mut()
        .with_config()
        .limit(MAX_API_BYTES)
        .read_to_vec()
        .map_err(|_| "更新信息过大或读取失败".to_string())?;
    parse_available(&body, current)
}

fn parse_available(raw: &[u8], current: Version) -> Result<Option<Available>, String> {
    let releases: serde_json::Value = serde_json::from_slice(raw)
        .map_err(|_| "更新服务器返回了无法识别的版本信息".to_string())?;
    let releases = releases
        .as_array()
        .ok_or_else(|| "更新服务器返回了无法识别的版本信息".to_string())?;
    let mut best: Option<(Version, Available)> = None;
    for release in releases {
        let Some(release) = release.as_object() else {
            continue;
        };
        if release.get("draft").and_then(serde_json::Value::as_bool) != Some(false)
            || release
                .get("prerelease")
                .and_then(serde_json::Value::as_bool)
                != Some(false)
        {
            continue;
        }
        let Some(tag) = release.get("tag_name").and_then(serde_json::Value::as_str) else {
            continue;
        };
        if !tag
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'))
        {
            continue;
        }
        let Some(version) = Version::parse(tag) else {
            continue;
        };
        let file_name = format!("LumaMusic-{version}-windows-x64-setup.exe");
        let Some(assets) = release.get("assets").and_then(serde_json::Value::as_array) else {
            continue;
        };
        let Some(asset) = assets.iter().find_map(|asset| {
            let asset = asset.as_object()?;
            (asset.get("name")?.as_str()? == file_name).then_some(asset)
        }) else {
            continue;
        };
        let Some(size) = asset.get("size").and_then(serde_json::Value::as_u64) else {
            continue;
        };
        if !(1..=MAX_INSTALLER_BYTES).contains(&size) {
            continue;
        }
        let Some(digest) = asset.get("digest").and_then(serde_json::Value::as_str) else {
            continue;
        };
        let Some(sha256) = digest.strip_prefix("sha256:") else {
            continue;
        };
        if sha256.len() != 64 || !sha256.bytes().all(|b| b.is_ascii_hexdigit()) {
            continue;
        }
        let Some(asset_url) = asset
            .get("browser_download_url")
            .and_then(serde_json::Value::as_str)
        else {
            continue;
        };
        if !asset_url.starts_with(ASSET_PREFIX)
            || !asset_url.ends_with(&format!("/{file_name}"))
            || asset_url
                .chars()
                .any(|c| c.is_control() || c.is_whitespace())
        {
            continue;
        }
        let notes = truncate_notes(
            release
                .get("body")
                .and_then(serde_json::Value::as_str)
                .unwrap_or(""),
        );
        let available = Available {
            version: version.to_string(),
            notes,
            release_url: format!("{RELEASE_PAGE}/{tag}"),
            asset_url: asset_url.to_owned(),
            file_name,
            size,
            sha256: sha256.to_ascii_lowercase(),
        };
        if best.as_ref().is_none_or(|(best, _)| version > *best) {
            best = Some((version, available));
        }
    }
    Ok(best
        .filter(|(version, _)| *version > current)
        .map(|(_, available)| available))
}

fn truncate_notes(raw: &str) -> String {
    let mut text: String = raw
        .chars()
        .filter(|c| *c == '\n' || *c == '\r' || *c == '\t' || !c.is_control())
        .collect();
    if text.chars().count() > MAX_NOTES_CHARS {
        text = text.chars().take(MAX_NOTES_CHARS).collect();
        text.push('…');
    }
    text.trim().to_owned()
}

fn download_installer(
    available: &Available,
    run: u64,
    tx: &Sender<Event>,
    cancel: &AtomicBool,
    ctx: &Context,
) -> Result<PathBuf, String> {
    let dir = updates_dir();
    fs::create_dir_all(&dir).map_err(|_| "无法创建更新下载目录".to_string())?;
    let _ = tx.send(Event::Download {
        run,
        event: DownloadEvent::Progress {
            received: 0,
            total: available.size,
        },
    });
    ctx.request_repaint();
    // A unique part name keeps a cancelled worker from touching the file of a
    // newer download started immediately afterwards.
    let part = dir.join(format!("{}.{run}.part", available.file_name));
    let outcome = fetch_installer(&part, available, run, tx, cancel, ctx);
    if outcome.is_err() {
        let _ = fs::remove_file(&part);
    }
    outcome?;
    if cancel.load(Ordering::Relaxed) {
        let _ = fs::remove_file(&part);
        return Err(CANCELLED.into());
    }
    let destination = dir.join(&available.file_name);
    let _ = fs::remove_file(&destination);
    fs::rename(&part, &destination).map_err(|_| "无法保存更新安装包".to_string())?;
    Ok(destination)
}

fn fetch_installer(
    part: &Path,
    available: &Available,
    run: u64,
    tx: &Sender<Event>,
    cancel: &AtomicBool,
    ctx: &Context,
) -> Result<(), String> {
    let response = download_response(available, cancel)?;
    if let Some(length) = response
        .headers()
        .get("content-length")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.parse::<u64>().ok())
        && length != available.size
    {
        return Err("安装包大小与发布信息不一致".into());
    }
    let mut reader = response.into_body().into_reader();
    let mut file = fs::File::create(part).map_err(|_| "无法写入更新安装包".to_string())?;
    let mut digest = Sha256::new(&SHA256);
    let mut buffer = [0u8; DOWNLOAD_CHUNK];
    let mut received = 0u64;
    let mut last_report = Instant::now();
    loop {
        if cancel.load(Ordering::Relaxed) {
            return Err(CANCELLED.into());
        }
        let read = match reader.read(&mut buffer) {
            Ok(read) => read,
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => return Err("下载更新中断，请检查网络".into()),
        };
        if read == 0 {
            break;
        }
        received = received
            .checked_add(read as u64)
            .ok_or_else(|| "安装包大小与发布信息不一致".to_string())?;
        if received > available.size {
            return Err("安装包大小与发布信息不一致".into());
        }
        digest.update(&buffer[..read]);
        file.write_all(&buffer[..read])
            .map_err(|_| "无法写入更新安装包".to_string())?;
        if last_report.elapsed() >= Duration::from_millis(100) {
            let _ = tx.send(Event::Download {
                run,
                event: DownloadEvent::Progress {
                    received,
                    total: available.size,
                },
            });
            ctx.request_repaint();
            last_report = Instant::now();
        }
    }
    if cancel.load(Ordering::Relaxed) {
        return Err(CANCELLED.into());
    }
    file.flush().map_err(|_| "无法写入更新安装包".to_string())?;
    if received != available.size {
        return Err("安装包大小与发布信息不一致".into());
    }
    let actual = hex(digest.finish().as_ref());
    if actual != available.sha256 {
        return Err("安装包校验失败，已删除下载文件".into());
    }
    Ok(())
}

fn verify_installer(path: &Path, available: &Available) -> bool {
    let Ok(metadata) = fs::metadata(path) else {
        return false;
    };
    if metadata.len() != available.size {
        return false;
    }
    let Ok(mut file) = fs::File::open(path) else {
        return false;
    };
    let mut digest = Sha256::new(&SHA256);
    let mut buffer = [0u8; DOWNLOAD_CHUNK];
    loop {
        match file.read(&mut buffer) {
            Ok(0) => break,
            Ok(read) => digest.update(&buffer[..read]),
            Err(_) => return false,
        }
    }
    hex(digest.finish().as_ref()) == available.sha256
}

fn hex(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push(DIGITS[(byte >> 4) as usize] as char);
        out.push(DIGITS[(byte & 0x0f) as usize] as char);
    }
    out
}

/// Windows executable paths may use the verbatim `\\?\` form. The installer
/// rejects paths beginning with `\\` as network/device paths, so hand it the
/// same local path in its ordinary spelling.
fn local_path(path: &Path) -> PathBuf {
    let text = path.to_string_lossy();
    if let Some(rest) = text.strip_prefix(r"\\?\UNC\") {
        return PathBuf::from(format!(r"\\{rest}"));
    }
    if let Some(rest) = text.strip_prefix(r"\\?\")
        && rest.as_bytes().get(1) == Some(&b':')
        && rest.as_bytes().get(2) == Some(&b'\\')
    {
        return PathBuf::from(rest);
    }
    path.to_path_buf()
}

/// Starts the optional automatic check once per session.
pub(crate) fn maybe_auto_start(ctx: &Context, updates: &mut Updates) {
    if updates.should_auto_start() {
        updates.start_check(ctx, false);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn release(version: &str, prerelease: bool, digest: &str) -> serde_json::Value {
        let file = format!("LumaMusic-{version}-windows-x64-setup.exe");
        serde_json::json!({
            "tag_name": format!("v{version}"),
            "draft": false,
            "prerelease": prerelease,
            "body": "修复若干问题\n新增更新器",
            "assets": [{
                "name": file,
                "size": 1024u64,
                "digest": digest,
                "browser_download_url": format!("https://github.com/L1angYun/LumaMusic/releases/download/v{version}/{file}")
            }]
        })
    }

    fn good_digest() -> String {
        format!("sha256:{}", "a".repeat(64))
    }

    #[test]
    fn versions_parse_order_and_reject_suffixes() {
        assert_eq!(Version::parse("v0.11.6"), Version::parse("0.11.6"));
        assert!(Version::parse("0.11.6") < Version::parse("0.11.10"));
        assert!(Version::parse("0.11.6") > Version::parse("0.9.9"));
        assert!(Version::parse("0.11.6-beta").is_none());
        assert!(Version::parse("0.11").is_none());
        assert!(Version::parse("0.11.6.1").is_none());
    }

    #[test]
    fn picks_the_newest_stable_release_with_a_matching_asset() {
        let list = vec![
            release("0.11.8", true, &good_digest()),
            release("0.11.7", false, "sha256:bad"),
            release("0.11.6", false, &good_digest()),
            release("0.11.5", false, &good_digest()),
        ];
        let picked = parse_available(
            serde_json::to_vec(&list).unwrap().as_slice(),
            Version::parse("0.11.5").unwrap(),
        )
        .unwrap()
        .unwrap();
        assert_eq!(picked.version, "0.11.6");
        assert_eq!(picked.file_name, "LumaMusic-0.11.6-windows-x64-setup.exe");
        assert_eq!(
            picked.release_url,
            "https://github.com/L1angYun/LumaMusic/releases/tag/v0.11.6"
        );
        assert!(picked.notes.contains("修复若干问题"));
        assert!(
            parse_available(
                serde_json::to_vec(&list[2..]).unwrap().as_slice(),
                Version::parse("0.11.6").unwrap()
            )
            .unwrap()
            .is_none()
        );
    }

    #[test]
    fn malformed_release_lists_are_rejected() {
        assert!(parse_available(b"not json", Version::parse("0.11.5").unwrap()).is_err());
        assert!(
            parse_available(
                serde_json::json!({"releases": []}).to_string().as_bytes(),
                Version::parse("0.11.5").unwrap()
            )
            .is_err()
        );
        let list = serde_json::json!([release("0.11.6", false, &good_digest())]);
        let mut object = list.as_array().unwrap()[0].clone();
        object["assets"][0]["browser_download_url"] =
            serde_json::json!("https://example.com/setup.exe");
        assert!(
            parse_available(
                serde_json::to_vec(&vec![object]).unwrap().as_slice(),
                Version::parse("0.11.5").unwrap()
            )
            .unwrap()
            .is_none()
        );
    }

    #[test]
    fn notes_drop_control_characters_and_are_bounded() {
        let notes = truncate_notes(&format!(
            "\u{1b}[31mhello\u{0}\u{1b}\n{}",
            "长".repeat(9000)
        ));
        assert!(notes.starts_with("hello") || notes.starts_with("[31mhello"));
        assert!(notes.chars().count() <= MAX_NOTES_CHARS + 1);
        assert!(notes.ends_with('…'));
    }

    #[test]
    fn digest_helpers_match_known_sha256() {
        assert_eq!(
            hex(ring::digest::digest(&SHA256, b"abc").as_ref()),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    #[test]
    fn asset_redirects_stay_on_github_over_https() {
        let asset = "https://github.com/L1angYun/LumaMusic/releases/download/v0.11.6/LumaMusic-0.11.6-windows-x64-setup.exe";
        assert!(trusted_asset_url(asset, Some(asset)).is_ok());
        assert!(
            trusted_asset_url(
                "https://release-assets.githubusercontent.com/github-production-release-asset/1?token=x",
                None
            )
            .is_ok()
        );
        assert!(trusted_asset_url(asset, Some("https://example.com/x")).is_err());
        assert!(
            trusted_asset_url(
                "http://github.com/L1angYun/LumaMusic/releases/download/v0.11.6/x.exe",
                None
            )
            .is_err()
        );
        assert!(
            trusted_asset_url(
                "https://github.com/L1angYun/Other/releases/download/v0.11.6/x.exe",
                None
            )
            .is_err()
        );
        assert!(
            trusted_asset_url(
                "https://user@github.com/L1angYun/LumaMusic/releases/download/v0.11.6/x.exe",
                None
            )
            .is_err()
        );
        assert!(
            trusted_asset_url(
                "https://github.com:8443/L1angYun/LumaMusic/releases/download/v0.11.6/x.exe",
                None
            )
            .is_err()
        );
        assert!(trusted_asset_url("https://example.com/update.exe", None).is_err());
        assert!(trusted_asset_url("https://objects.githubusercontent.com/asset", None).is_err());
    }

    #[test]
    fn verbatim_windows_paths_lose_only_the_device_prefix() {
        assert_eq!(
            local_path(Path::new(r"\\?\C:\Users\me\LumaMusic")),
            PathBuf::from(r"C:\Users\me\LumaMusic")
        );
        assert_eq!(
            local_path(Path::new(r"\\?\UNC\server\share\Luma")),
            PathBuf::from(r"\\server\share\Luma")
        );
        assert_eq!(
            local_path(Path::new(r"C:\Users\me\LumaMusic")),
            PathBuf::from(r"C:\Users\me\LumaMusic")
        );
    }
}
