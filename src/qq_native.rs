//! Luma's typed boundary for the unmodified YAQMC/qm-api-rs client.
//! Only an explicit selection may request playback. A public catalog item
//! is never proof of entitlement. No page, player plug-in or browser session.
use crate::library::QqSong;
use base64::{Engine as _, engine::general_purpose::STANDARD as BASE64};
use qqmusic_api::{ApiTransport, ReqwestApiTransport, TransportRequest, TransportResponse};
use qqmusic_api::{
    Client, ErrorCategory, MediaSource, Platform, SongQuality as Format, TransportConfig,
};
use std::{
    sync::{Arc, OnceLock, RwLock},
    time::Duration,
};
use tokio::runtime::Runtime;
use zeroize::{Zeroize, Zeroizing};

#[path = "qq_browse.rs"]
mod browse;
#[path = "qq_charts.rs"]
mod rankings;
pub(crate) use browse::{song_search, works};
pub(crate) use rankings::{Chart, chart, charts};
#[path = "qq_catalog_native.rs"]
mod catalog;
#[path = "qq_native_words.rs"]
mod lyrics;
#[path = "qq_own_library.rs"]
mod own;
#[path = "qq_native_phone.rs"]
mod phone_data;
pub(crate) use catalog::playlist;
pub(crate) use lyrics::{join_notes, text_lines as readable_word_lines, words};
pub(crate) use own::{Directory, daily, mine};
pub(crate) use phone_data::home as phone_home;

type Shared = Arc<Client>;
// Dropping this slot on sign-out also prevents any later request from
// acquiring the old identity. Each pending UI operation owns its receiver.
static ACCOUNT: RwLock<Option<Shared>> = RwLock::new(None);
const FAILED: &str = "QQ 音乐连接初始化失败，请稍后再试";

fn runtime() -> Result<&'static Runtime, String> {
    static RT: OnceLock<Result<Runtime, ()>> = OnceLock::new();
    RT.get_or_init(|| {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .thread_name("luma-qq")
            .enable_all()
            .build()
            .map_err(|_| ())
    })
    .as_ref()
    .map_err(|_| FAILED.to_owned())
}
// The pinned SDK passes the WeChat JPEG through a UTF-8 String. Preserve
// binary image bytes across that text-only boundary. No request, redirect,
// status, authentication data or other response is changed.
struct Images(ReqwestApiTransport);
const IMAGE_PREFIX: &[u8] = b"luma-qr-image:";
fn qr_path(url: &str) -> bool {
    url.strip_prefix("https://open.weixin.qq.com/connect/qrcode/")
        .is_some_and(|id| {
            (1..=180).contains(&id.len())
                && id
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_' | b'='))
        })
}
fn encode_image(bytes: &mut Vec<u8>) {
    if bytes.len() <= 1024 * 1024
        && matches!(
            image::guess_format(bytes),
            Ok(image::ImageFormat::Jpeg | image::ImageFormat::Png | image::ImageFormat::Gif)
        )
    {
        let data = Zeroizing::new(BASE64.encode(&*bytes));
        bytes.zeroize();
        bytes.extend_from_slice(IMAGE_PREFIX);
        bytes.extend_from_slice(data.as_bytes());
    }
}
#[async_trait::async_trait]
impl ApiTransport for Images {
    async fn execute(
        &self,
        mut request: TransportRequest,
    ) -> qqmusic_api::Result<TransportResponse> {
        let picture = qr_path(&request.url);
        let limit = if picture {
            1024 * 1024
        } else {
            8 * 1024 * 1024
        };
        request.max_response_bytes =
            Some(request.max_response_bytes.map_or(limit, |n| n.min(limit)));
        let mut response = self.0.execute(request).await?;
        if picture && response.status == 200 && qr_path(&response.final_url) {
            encode_image(&mut response.body);
        }
        Ok(response)
    }
}
fn fresh() -> Result<Shared, String> {
    let config = TransportConfig {
        connect_timeout: Duration::from_secs(5),
        total_timeout: Duration::from_secs(12),
        max_redirects: 0,
        retry_max: 0,
        ..Default::default()
    };
    let http = ReqwestApiTransport::new(config).map_err(|_| FAILED)?;
    Ok(Arc::new(Client::new_with_transport(
        None,
        Some(Platform::Desktop),
        Arc::new(Images(http)),
    )))
}
fn client() -> Result<Shared, String> {
    if let Some(client) = ACCOUNT.read().map_err(|_| FAILED)?.clone() {
        return Ok(client);
    }
    fresh()
}

/// Signed-in client for personal pages such as the phone recommendations.
/// These pages never silently fall back to an anonymous account.
pub(crate) fn provided_client() -> Result<Arc<Client>, String> {
    signed_client()
}

/// Shared Tokio runtime used by the native QQ Music modules.
pub(crate) fn runtime_ref() -> Result<&'static Runtime, String> {
    runtime()
}
fn signed_client() -> Result<Shared, String> {
    ACCOUNT
        .read()
        .map_err(|_| FAILED)?
        .clone()
        .ok_or_else(|| "请先登录 QQ 音乐".to_owned())
}
#[cfg(windows)]
pub(crate) fn remember_login() -> Result<(), String> {
    let current = signed_client()?;
    crate::qq_grant::LoginStore::default().remember(&current.credential())
}
#[cfg(windows)]
pub(crate) fn restore_login(stop: &CancellationToken) -> Result<Authenticated, String> {
    let grant = crate::qq_grant::LoginStore::default().load()?;
    let session = fresh()?;
    runtime()?.block_on(async {
        tokio::select! {
            biased;
            _=stop.cancelled()=>Err("已取消登录".to_owned()),
            result=validated(session,grant,stop,false)=>result,
        }
    })
}
pub(crate) fn disconnect() {
    if let Ok(mut saved) = ACCOUNT.write() {
        *saved = None;
    }
}
pub(crate) struct Authenticated {
    pub(crate) name: String,
    session: Shared,
}
impl Authenticated {
    pub(crate) fn connect(self) -> Result<String, String> {
        *ACCOUNT.write().map_err(|_| FAILED)? = Some(self.session);
        Ok(self.name)
    }
}
fn message(category: ErrorCategory) -> String {
    match category {
        ErrorCategory::Network => "暂时无法连接 QQ 音乐，请检查网络后重试",
        ErrorCategory::Auth => "登录状态不可用，请重新登录 QQ 音乐",
        ErrorCategory::Permission => "当前账号没有此项权限",
        ErrorCategory::RateLimit => "请求过于频繁，请稍后重试",
        ErrorCategory::NotFound => "这首歌已下架或暂时不可用",
        ErrorCategory::Server => "QQ 音乐服务暂时不可用，请稍后重试",
        _ => "QQ 音乐没有返回可用信息，请稍后再试",
    }
    .to_owned()
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Quality {
    #[default]
    Auto,
    Standard,
    High,
    Nac,
    Lossless,
    HiRes,
    FiveOne,
    Virtuoso,
    Galaxy,
    Master,
    Dolby,
    Vinyl,
    Spatial360,
    Dts,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Membership {
    Vip,
    Svip,
}
impl Membership {
    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Vip => "会员",
            Self::Svip => "超级会员",
        }
    }
    pub(crate) fn badge(self) -> &'static str {
        match self {
            Self::Vip => "VIP",
            Self::Svip => "SVIP",
        }
    }
}
impl Quality {
    pub(crate) const ALL: [Self; 14] = [
        Self::Auto,
        Self::Standard,
        Self::High,
        Self::Nac,
        Self::Lossless,
        Self::HiRes,
        Self::FiveOne,
        Self::Virtuoso,
        Self::Galaxy,
        Self::Master,
        Self::Dolby,
        Self::Vinyl,
        Self::Spatial360,
        Self::Dts,
    ];
    pub(crate) fn key(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Standard => "standard",
            Self::High => "high",
            Self::Nac => "nac",
            Self::Lossless => "lossless",
            Self::HiRes => "hires",
            Self::FiveOne => "5.1",
            Self::Virtuoso => "virtuoso",
            Self::Galaxy => "galaxy",
            Self::Master => "master",
            Self::Dolby => "dolby",
            Self::Vinyl => "vinyl",
            Self::Spatial360 => "spatial360",
            Self::Dts => "dts",
        }
    }
    pub(crate) fn from_key(s: Option<&str>) -> Self {
        match s {
            // Older builds persisted one key per internal bitrate.  Keep
            // those settings working by folding them into the user-facing
            // tier they belong to.
            Some("smooth") => Self::Standard,
            Some("ogg640") | Some("multi1000") => Self::High,
            Some("galaxy51") => Self::FiveOne,
            Some("spatial714") | Some("spatial916") => Self::Galaxy,
            Some("dolby448") | Some("dolby1500") | Some("dolby_eac3") => Self::Dolby,
            _ => Self::ALL
                .into_iter()
                .find(|q| Some(q.key()) == s)
                .unwrap_or_default(),
        }
    }
    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Auto => "自动",
            Self::Standard => "标准品质",
            Self::High => "HQ高品质",
            Self::Nac => "NAC品质",
            Self::Lossless => "SQ无损品质",
            Self::HiRes => "Hi-Res无损品质",
            Self::FiveOne => "5.1声道",
            Self::Virtuoso => "臻品音质2.0",
            Self::Galaxy => "臻品全景声",
            Self::Master => "臻品母带",
            Self::Dolby => "杜比全景声",
            Self::Vinyl => "黑胶音质",
            Self::Spatial360 => "360 Reality Audio",
            Self::Dts => "DTS:X",
        }
    }
    /// Compact name for the now-playing pill.
    pub(crate) fn short(self) -> &'static str {
        match self {
            Self::Auto => "自动",
            Self::Standard => "标准",
            Self::High => "HQ",
            Self::Nac => "NAC",
            Self::Lossless => "SQ",
            Self::HiRes => "Hi-Res",
            Self::FiveOne => "5.1",
            Self::Virtuoso => "臻品音质",
            Self::Galaxy => "全景声",
            Self::Master => "母带",
            Self::Dolby => "杜比",
            Self::Vinyl => "黑胶",
            Self::Spatial360 => "360RA",
            Self::Dts => "DTS",
        }
    }
    pub(crate) fn detail(self) -> &'static str {
        match self {
            Self::Auto => "最高可用",
            Self::Standard => "MP3 · 128K",
            Self::High => "MP3 / Ogg",
            Self::Nac => "自研 AICodec",
            Self::Lossless => "FLAC · SQ",
            Self::HiRes => "FLAC · 高解析",
            Self::FiveOne => "FLAC · 5.1",
            Self::Virtuoso => "AI 音质",
            Self::Galaxy => "FLAC / Vorbis",
            Self::Master => "FLAC · 192K",
            Self::Dolby => "AC-4 / E-AC-3",
            Self::Vinyl => "FLAC · 黑胶",
            Self::Spatial360 => "360RA",
            Self::Dts => "DTS",
        }
    }
    /// QQ Music entitlement that unlocks this tier, if any. The labels come
    /// from the privilege page: 无损 needs VIP, the spatial/lossless-plus
    /// tiers need 超级会员.
    pub(crate) fn membership(self) -> Option<Membership> {
        match self {
            Self::Auto | Self::Standard | Self::High => None,
            Self::Lossless | Self::HiRes => Some(Membership::Vip),
            Self::Nac
            | Self::FiveOne
            | Self::Virtuoso
            | Self::Galaxy
            | Self::Master
            | Self::Dolby
            | Self::Vinyl
            | Self::Spatial360
            | Self::Dts => Some(Membership::Svip),
        }
    }
    pub(crate) fn native_supported(self) -> bool {
        self == Self::Auto || !self.formats().is_empty()
    }
    /// Map one raw bitrate code from the upstream into a user-facing tier.
    /// Several codes belong to the same tier (for example Dolby
    /// 4000/4100/4200/4300 and Galaxy 4500/5200/5300).
    pub(crate) fn covers_code(self, code: u16) -> bool {
        match self {
            Self::Auto => true,
            Self::Standard => matches!(code, 24 | 48 | 96 | 128),
            Self::High => matches!(code, 192 | 320 | 640),
            Self::Nac => matches!(code, 32 | 66 | 160),
            Self::Lossless => code == 700,
            Self::HiRes => code == 2400,
            Self::FiveOne => code == 5000,
            Self::Virtuoso => code == 330,
            Self::Galaxy => matches!(code, 4500 | 5200 | 5300),
            Self::Master => code == 5500,
            Self::Dolby => matches!(code, 4000 | 4100 | 4200 | 4300),
            Self::Vinyl => code == 2500,
            Self::Spatial360 => code == 3500,
            Self::Dts => code == 3000,
        }
    }
    pub(crate) fn available_from_codes(codes: &[u16]) -> Vec<Self> {
        Self::ALL
            .into_iter()
            .filter(|q| *q == Self::Auto || codes.iter().any(|c| q.covers_code(*c)))
            .collect()
    }
    fn formats(self) -> &'static [Format] {
        use Format::*;
        match self {
            Self::Auto => &[
                Flac, Ogg640, Mp3_320, Ogg320, Ogg192, Acc192, Mp3_128, Acc96, Ogg96, Acc48,
            ],
            Self::Standard => &[Mp3_128, Acc96, Ogg96, Acc48],
            Self::High => &[Ogg640, Mp3_320, Ogg320, Ogg192, Acc192],
            Self::Lossless => &[Flac],
            _ => &[],
        }
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct PlayingQuality {
    pub(crate) tier: Quality,
    pub(crate) codec: &'static str,
    pub(crate) containers: &'static [&'static str],
}
fn actual(format: Format) -> Option<PlayingQuality> {
    let (tier, codec, containers): (_, _, &'static [&'static str]) = match format {
        Format::Mp3_128 => (Quality::Standard, "MP3 · 128 kbps", &["mp3"]),
        Format::Mp3_320 => (Quality::High, "MP3 · 320 kbps", &["mp3"]),
        Format::Ogg640 => (Quality::High, "Ogg · 640 kbps", &["ogg"]),
        Format::Ogg320 => (Quality::High, "Ogg · 320 kbps", &["ogg"]),
        Format::Ogg192 => (Quality::High, "Ogg · 192 kbps", &["ogg"]),
        Format::Acc192 => (Quality::High, "AAC · 192 kbps", &["m4a", "aac"]),
        Format::Acc96 => (Quality::Standard, "AAC · 96 kbps", &["m4a", "aac"]),
        Format::Acc48 => (Quality::Standard, "AAC · 48 kbps", &["m4a", "aac"]),
        Format::Ogg96 => (Quality::Standard, "Ogg · 96 kbps", &["ogg"]),
        Format::Flac => (Quality::Lossless, "FLAC", &["flac"]),
        _ => return None,
    };
    Some(PlayingQuality {
        tier,
        codec,
        containers,
    })
}
fn valid_mid(mid: &str) -> bool {
    (1..=64).contains(&mid.len()) && mid.bytes().all(|c| c.is_ascii_alphanumeric())
}
pub(crate) struct Recording {
    pub(crate) song: QqSong,
    pub(crate) album_mid: String,
    pub(crate) available: Vec<Quality>,
    pub(crate) song_id: i64,
    pub(crate) singer_id: i64,
    pub(crate) co_singer: String,
    pub(crate) song_type: i32,
}
pub(crate) struct Source {
    pub(crate) url: Zeroizing<String>,
    pub(crate) quality: PlayingQuality,
}
fn recording(api: &Client, row: &qqmusic_api::Song, mid: &str) -> Result<Recording, String> {
    if row.mid != mid || !valid_mid(mid) {
        return Err("平台返回了不同的歌曲，已停止加载".into());
    }
    let song = catalog::song(row).ok_or("曲目信息不完整")?;
    let album_mid = if valid_mid(&row.album.mid) {
        row.album.mid.clone()
    } else {
        String::new()
    };
    // Derive the list from the raw quality codes instead of the SDK's
    // `available_qualities` alone: several tiers (notably DTS:X, whose
    // legacy `size_dts` field is often 0 even though `size_new[9]`/`vs[30]`
    // carry the stream) are otherwise missing from the picker.
    let codes = crate::qq_phone_stream::available_codes(api, row);
    let available = Quality::available_from_codes(&codes);
    let co_singer = row
        .singer
        .iter()
        .map(|singer| singer.name.trim())
        .filter(|name| !name.is_empty())
        .collect::<Vec<_>>()
        .join(",");
    Ok(Recording {
        song,
        album_mid,
        available,
        song_id: row.id,
        singer_id: row.singer.first().map_or(0, |singer| singer.id),
        co_singer,
        song_type: row.r#type.clamp(0, i32::MAX as i64) as i32,
    })
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Unavailable {
    Permission,
    Status(i64),
    Empty,
    Protected,
    Mismatch,
    Address,
}

impl Unavailable {
    fn describe(self, requested: Quality, signed_in: bool) -> String {
        let name = if requested == Quality::Auto {
            "可播".to_owned()
        } else {
            requested.label().to_owned()
        };
        let detail = match self {
            Self::Protected => "该音源需要受保护的播放环境，当前解码器不支持".to_owned(),
            Self::Address => "音源地址不符合安全要求，已停止加载".to_owned(),
            Self::Mismatch => "曲目或格式与所选版本不符，已停止加载".to_owned(),
            Self::Permission if !signed_in => "请先登录 QQ 音乐，再试此音质".to_owned(),
            Self::Permission => format!("平台未授权这首歌的{name}音源"),
            Self::Status(code) => format!("平台未返回{name}音源（代码 {code}）"),
            Self::Empty => format!("平台没有返回{name}音源地址"),
        };
        if requested == Quality::Lossless {
            format!("无损 FLAC · {detail}")
        } else {
            detail
        }
    }
}

fn accept(mut source: MediaSource, mid: &str, wanted: Format) -> Result<Source, Unavailable> {
    let protected = source.encrypted || !source.ekey.is_empty();
    source.ekey.zeroize();
    let url = Zeroizing::new(std::mem::take(&mut source.url));
    if source.song_mid != mid || source.quality != wanted {
        return Err(Unavailable::Mismatch);
    }
    if protected {
        return Err(Unavailable::Protected);
    }
    if source.result != 0 {
        return Err(Unavailable::Status(source.result));
    }
    if url.trim().is_empty() {
        return Err(Unavailable::Empty);
    }
    if !url.starts_with("https://") || url.len() > 8192 {
        return Err(Unavailable::Address);
    }
    Ok(Source {
        url,
        quality: actual(wanted).ok_or(Unavailable::Mismatch)?,
    })
}

// query_song keeps the desktop client's platform and current account. The
// SDK's get_detail shortcut explicitly forces a web-only metadata request.
async fn desktop_track(api: &Client, mid: &str) -> Result<qqmusic_api::Song, String> {
    use qqmusic_api::modules::song::SongQueryInfo;
    let query = SongQueryInfo::by_mid(mid);
    let tracks = api
        .song
        .query_song(&[query])
        .await
        .map_err(|e| format!("读取歌曲信息 · {}", message(e.category())))?
        .tracks;
    tracks
        .into_iter()
        .find(|s| s.mid == mid)
        .ok_or_else(|| "未查到所选的 QQ 音乐版本，请重新搜索".to_owned())
}

/// Same typed track lookup used by native playback, for sibling modules that
/// need the full file/vs metadata rather than the display-only recording.
pub(crate) async fn query_track(api: &Client, mid: &str) -> Result<qqmusic_api::Song, String> {
    desktop_track(api, mid).await
}

pub(crate) use qqmusic_api::CancellationToken;

/// Load the same typed track information used by native playback.  The
/// phone stream uses this only for display metadata; its Rust resolver
/// remains responsible for resolving and decrypting the actual audio.
pub(crate) fn details(mid: &str, stop: &CancellationToken) -> Result<Recording, String> {
    if !valid_mid(mid) {
        return Err("此歌曲缺少有效的 QQ 音乐标识".into());
    }
    let active = ACCOUNT.read().map_err(|_| FAILED)?.clone();
    let api = match active {
        Some(session) => session,
        None => fresh()?,
    };
    runtime()?.block_on(async {
        let request = async {
            let row = desktop_track(&api, mid).await?;
            recording(&api, &row, mid)
        };
        tokio::select! {
            biased;
            _ = stop.cancelled() => Err("已取消".into()),
            answer = tokio::time::timeout(Duration::from_secs(25), request) =>
                answer.unwrap_or_else(|_| Err("连接 QQ 音乐超时，请重试".into())),
        }
    })
}

pub(crate) fn resolve(
    mid: &str,
    quality: Quality,
    stop: &CancellationToken,
    details: impl FnOnce(Recording),
) -> Result<Source, String> {
    if !valid_mid(mid) {
        return Err("此歌曲缺少有效的 QQ 音乐标识".into());
    }
    let active = ACCOUNT.read().map_err(|_| FAILED)?.clone();
    let (api, signed_in) = match active {
        Some(session) => (session, true),
        None => (fresh()?, false),
    };
    runtime()?.block_on(async {
        let request = resolve_with_client(api, signed_in, mid, quality, details);
        tokio::select! {
            biased;
            _ = stop.cancelled() => Err("已取消".into()),
            answer = tokio::time::timeout(Duration::from_secs(25), request) =>
                answer.unwrap_or_else(|_| Err("连接 QQ 音乐超时，请重试".into())),
        }
    })
}

async fn resolve_with_client(
    api: Shared,
    signed_in: bool,
    mid: &str,
    quality: Quality,
    details: impl FnOnce(Recording),
) -> Result<Source, String> {
    let row = desktop_track(&api, mid).await?;
    let info = recording(&api, &row, mid)?;
    let available = api.song.available_qualities(&row);
    details(info);
    // Pass only the current SDK client's own verified account. Never import
    // an identity from another process or change it while trying a tier.
    let current = signed_in.then(|| api.credential());
    let mut problem = None;
    for &format in quality.formats() {
        if !available.contains(&format) {
            continue;
        }
        let result = MediaSource::resolve(&api.song, &row, format, current.as_ref(), false).await;
        let reason = match result {
            Ok(source) => match accept(source, mid, format) {
                Ok(ready) => return Ok(ready),
                Err(reason) => reason,
            },
            Err(e) if e.category() == ErrorCategory::Permission => Unavailable::Permission,
            Err(e) => return Err(format!("请求播放音质 · {}", message(e.category()))),
        };
        problem.get_or_insert(reason);
    }
    if let Some(issue) = problem {
        Err(issue.describe(quality, signed_in))
    } else if quality != Quality::Auto {
        Err(format!("该曲目没有{}音质，请选择其他音质", quality.label()))
    } else {
        Err("该曲目没有可直接播放的音质".to_owned())
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum LoginMethod {
    Music,
    Qq,
    Wechat,
}
pub(crate) enum Stage {
    Code(image::RgbaImage),
    Confirm,
    Exchange,
    Profile,
}
fn qr_image(bytes: &[u8]) -> Result<image::RgbaImage, String> {
    use image::ImageReader;
    const INVALID: &str = "无法读取登录二维码，请重试";
    let decoded;
    let bytes = if let Some(raw) = bytes.strip_prefix(IMAGE_PREFIX) {
        if raw.len() > 1_400_000 {
            return Err(INVALID.into());
        }
        decoded = Zeroizing::new(BASE64.decode(raw).map_err(|_| INVALID)?);
        decoded.as_slice()
    } else {
        bytes
    };
    if !(32..=1024 * 1024).contains(&bytes.len()) {
        return Err(INVALID.into());
    }
    let mut decoder = ImageReader::new(std::io::Cursor::new(bytes))
        .with_guessed_format()
        .map_err(|_| INVALID)?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(1280);
    limits.max_image_height = Some(1280);
    limits.max_alloc = Some(16 * 1024 * 1024);
    decoder.limits(limits);
    let image = decoder.decode().map_err(|_| INVALID)?;
    if image.width() < 64 || image.width() != image.height() {
        return Err(INVALID.into());
    }
    Ok(image.into_rgba8())
}
pub(crate) const FALLBACK_NAME: &str = "我的 QQ 音乐";

// The SDK groups service errors, incomplete data and identity checks together.
// We only display a static stage, a bounded numeric code and curated text.
// Never forward the SDK message, HTTP body, account ID or URL.
fn login_error(stage: &str, error: &qqmusic_api::QmError) -> String {
    use qqmusic_api::{QmError as E, QrLoginReason as R};
    let part = match error {
        E::Http { status, .. } => format!("服务响应异常（HTTP {status}）"),
        E::GlobalApi { code, .. } => format!("服务返回错误（G {code}）"),
        E::CgiApi { code, .. } => format!("请求未完成（C {code}）"),
        E::Login { code, .. } => format!("登录未完成（L {code}）"),
        E::QrLogin { reason: R::Refused } => "已在手机上取消".into(),
        E::QrLogin { reason: R::Timeout } => "二维码已过期，请重新获取".into(),
        E::QrLogin { .. } => "未收到完整的登录结果，请重新扫码".into(),
        E::ApiData(info) if info == "profile account identity mismatch" => {
            "账号信息不一致，请重新登录".into()
        }
        E::ApiData(info) if info == "profile nickname missing" => "未收到账号昵称".into(),
        E::ApiData(_) => "服务返回的信息不完整，请重试".into(),
        E::Deserialize(_) | E::Protocol { .. } => "暂时无法识别返回结果".into(),
        E::SignatureRequired => "当前登录方式不可用，请更换扫码方式".into(),
        _ => match error.category() {
            ErrorCategory::NotFound => "登录入口不可用".into(),
            category => message(category),
        },
    };
    format!("{stage} · {part}")
}

fn profile_unavailable(error: &qqmusic_api::QmError) -> bool {
    use qqmusic_api::QmError as E;
    match error {
        E::ApiData(note) => note == "profile nickname missing",
        E::Http { status, .. } => *status >= 500,
        E::Network(_) => error.is_retryable(),
        _ => false,
    }
}

async fn validated(
    session: Shared,
    grant: qqmusic_api::Credential,
    stop: &CancellationToken,
    just_authorized: bool,
) -> Result<Authenticated, String> {
    // Operate on an isolated SDK client until this attempt is confirmed in
    // the UI. No other catalog request can see this candidate account.
    if stop.is_cancelled() {
        return Err("已取消登录".into());
    }
    session.set_credential(grant.clone());
    let profile = session.user.get_current_profile(&grant, stop.clone());
    let result = tokio::time::timeout(Duration::from_secs(8), profile).await;
    let name = match result {
        Ok(Ok(profile)) => profile
            .nickname
            .trim()
            .chars()
            .filter(|c| !c.is_control())
            .take(48)
            .collect::<String>(),
        Ok(Err(e)) if !just_authorized || !profile_unavailable(&e) => {
            return Err(login_error("读取账号资料", &e));
        }
        Err(_) if !just_authorized => return Err("验证已保存登录超时，请稍后重试".into()),
        _ => {
            // A freshly completed scan can survive loss of nickname data,
            // but only if the SDK's separate account check confirms it.
            // Never do this on a mismatch, rejection or restored session.
            if stop.is_cancelled() {
                return Err("已取消登录".into());
            }
            let expired = tokio::time::timeout(
                Duration::from_secs(7),
                session.login.check_expired(Some(&grant)),
            )
            .await
            .map_err(|_| "核验登录超时，请稍后重试")?
            .map_err(|e| login_error("核验登录", &e))?;
            if expired {
                return Err("登录已过期，请重新扫码".into());
            }
            FALLBACK_NAME.into()
        }
    };
    if stop.is_cancelled() {
        return Err("已取消登录".into());
    }
    let name = if name.is_empty() {
        FALLBACK_NAME.into()
    } else {
        name
    };
    Ok(Authenticated { name, session })
}

fn login_mode(method: LoginMethod) -> qqmusic_api::models::login::QRLoginType {
    use qqmusic_api::models::login::QRLoginType;
    match method {
        // Use the mobile QR entry so the account's device list records this
        // client as a phone rather than the PC web session ("电脑版").
        LoginMethod::Music => QRLoginType::Mobile,
        LoginMethod::Qq => QRLoginType::Qq,
        LoginMethod::Wechat => QRLoginType::Wx,
    }
}

fn login_feedback(event: qqmusic_api::modules::login::MobileLoginEvent) -> Option<Stage> {
    use qqmusic_api::modules::login::MobileLoginEvent as E;
    match event {
        E::Scanned => Some(Stage::Confirm),
        E::Exchanging => Some(Stage::Exchange),
        _ => None,
    }
}

// The music-app scan uses a single SDK-managed push subscription, unlike the
// ordinary QQ and WeChat polling API. Only typed progress reaches the UI.
async fn wait_for_music(
    session: &Client,
    qr: &qqmusic_api::models::login::QR,
    update: &impl Fn(Stage),
) -> Result<qqmusic_api::models::login::QRLoginResult, String> {
    use qqmusic_api::models::login::QRCodeLoginEvents as Event;
    let (tx, mut rx) = tokio::sync::mpsc::channel(6);
    let observer = Arc::new(move |event| {
        if let Some(stage) = login_feedback(event) {
            let _ = tx.try_send(stage);
        }
    });
    let wait =
        session
            .login
            .checking_mobile_qrcode_observed(qr, Duration::from_secs(115), observer);
    tokio::pin!(wait);
    loop {
        tokio::select! {
            biased;
            Some(stage) = rx.recv() => update(stage),
            result = &mut wait => {
                let events = result.map_err(|e| login_error("QQ 音乐扫码确认",&e))?;
                return events.into_iter().rev()
                    .find(|event| matches!(event.event, Event::Done | Event::Timeout | Event::Refuse))
                    .ok_or_else(||"QQ 音乐扫码未完成，请重新获取二维码".to_owned());
            }
        }
    }
}

/// The QR and grant are scoped to this consent attempt only. No attempt
/// is started by opening the library, a link, a song or a screenshot.
pub(crate) fn login(
    method: LoginMethod,
    stop: &CancellationToken,
    update: impl Fn(Stage),
) -> Result<Authenticated, String> {
    runtime()?.block_on(async {
        let flow = async {
            let session = fresh()?;
            let response = tokio::time::timeout(
                Duration::from_secs(120),
                login_attempt(&session, method, stop, &update),
            )
            .await
            .map_err(|_| "本次登录已超时，请重新获取二维码")??;
            use qqmusic_api::models::login::QRCodeLoginEvents as Event;
            match response.event {
                Event::Done => {
                    let grant = response
                        .credential
                        .ok_or("未收到完整的登录结果，请重新扫码")?;
                    if stop.is_cancelled() {
                        return Err("已取消登录".into());
                    }
                    update(Stage::Profile);
                    validated(session, grant, stop, true).await
                }
                Event::Refuse => Err("已取消本次登录".into()),
                Event::Timeout => Err("二维码已过期，请重新获取".into()),
                _ => Err("登录未完成，请重新扫码".into()),
            }
        };
        tokio::select! {
            biased;
            _ = stop.cancelled() => Err("已取消登录".to_owned()),
            answer = flow => answer,
        }
    })
}
async fn login_attempt(
    session: &Client,
    method: LoginMethod,
    stop: &CancellationToken,
    update: &impl Fn(Stage),
) -> Result<qqmusic_api::models::login::QRLoginResult, String> {
    use qqmusic_api::models::login::QRCodeLoginEvents as Event;
    let mut qr = session
        .login
        .get_qrcode(login_mode(method))
        .await
        .map_err(|e| login_error("获取二维码", &e))?;
    let code = qr_image(&qr.data);
    qr.data.zeroize();
    update(Stage::Code(code?));
    if stop.is_cancelled() {
        return Err("已取消登录".into());
    }
    if method == LoginMethod::Music {
        return wait_for_music(session, &qr, update).await;
    }
    let mut scanned = false;
    loop {
        tokio::time::sleep(Duration::from_millis(2500)).await;
        let reply = session.login.check_qrcode(&qr).await.map_err(|e| {
            login_error(
                if method == LoginMethod::Qq {
                    "QQ 扫码确认"
                } else {
                    "微信扫码确认"
                },
                &e,
            )
        })?;
        match reply.event {
            Event::Scan => {}
            Event::Conf => {
                if !scanned {
                    update(Stage::Confirm);
                    scanned = true;
                }
            }
            _ => return Ok(reply),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mobile_scan_uses_the_phone_entry_and_requires_an_sdk_completion() {
        use qqmusic_api::models::login::QRLoginType;
        use qqmusic_api::modules::login::MobileLoginEvent as E;
        assert_eq!(login_mode(LoginMethod::Music), QRLoginType::Mobile);
        assert_eq!(login_mode(LoginMethod::Qq), QRLoginType::Qq);
        assert_eq!(login_mode(LoginMethod::Wechat), QRLoginType::Wx);
        assert!(matches!(login_feedback(E::Scanned), Some(Stage::Confirm)));
        assert!(matches!(
            login_feedback(E::Exchanging),
            Some(Stage::Exchange)
        ));
        for state in [
            E::Connected,
            E::Subscribed,
            E::Refused,
            E::Expired,
            E::Exchanged,
        ] {
            assert!(login_feedback(state).is_none());
        }
    }

    #[test]
    fn login_messages_distinguish_stages_without_leaking_error_payloads() {
        use qqmusic_api::QmError as E;
        let private = "private diagnostic text";
        for (error, safe) in [
            (
                E::Http {
                    status: 503,
                    body: private.into(),
                },
                "HTTP 503",
            ),
            (
                E::Login {
                    code: 123,
                    message: private.into(),
                },
                "L 123",
            ),
            (
                E::GlobalApi {
                    code: 21,
                    data: private.into(),
                },
                "G 21",
            ),
            (
                E::CgiApi {
                    code: 2001,
                    data: private.into(),
                },
                "C 2001",
            ),
            (E::ApiData(private.into()), "信息不完整"),
        ] {
            let message = login_error("QQ 扫码确认", &error);
            assert!(message.starts_with("QQ 扫码确认") && message.contains(safe));
            assert!(!message.contains(private));
            assert_ne!(message, login_error("读取账号资料", &error));
        }
        for fatal in [
            E::CredentialInvalid(private.into()),
            E::ApiData("profile account identity mismatch".into()),
            E::ApiData(private.into()),
            E::Http {
                status: 401,
                body: private.into(),
            },
            E::Http {
                status: 429,
                body: private.into(),
            },
            E::RateLimited,
        ] {
            assert!(!profile_unavailable(&fatal));
        }
        assert!(profile_unavailable(&E::ApiData(
            "profile nickname missing".into()
        )));
        assert!(profile_unavailable(&E::Http {
            status: 503,
            body: private.into()
        }));
    }

    fn source() -> MediaSource {
        MediaSource {
            song_id: 1,
            song_mid: "Track1".into(),
            quality: Format::Flac,
            url: "https://test.invalid/audio".into(),
            ekey: String::new(),
            encrypted: false,
            file_ext: "flac".into(),
            result: 0,
            expires_in_secs: 180,
            resolved_at: std::time::Instant::now(),
        }
    }

    #[test]
    fn only_ordinary_entitled_responses_for_the_selected_recording_can_reach_playback() {
        assert!(accept(source(), "Track1", Format::Flac).is_ok());
        assert!(accept(source(), "Other", Format::Flac).is_err());
        assert!(accept(source(), "Track1", Format::Mp3_320).is_err());
        for s in [
            MediaSource {
                encrypted: true,
                ..source()
            },
            MediaSource {
                ekey: "unusable".into(),
                ..source()
            },
            MediaSource {
                url: "http://test.invalid/a".into(),
                ..source()
            },
            MediaSource {
                url: String::new(),
                ..source()
            },
            MediaSource {
                result: 5,
                ..source()
            },
        ] {
            assert!(accept(s, "Track1", Format::Flac).is_err());
        }
    }
    #[test]
    fn quality_failure_distinguishes_account_and_format_without_exposing_urls() {
        for (candidate, expected) in [
            (
                MediaSource {
                    encrypted: true,
                    ..source()
                },
                Unavailable::Protected,
            ),
            (
                MediaSource {
                    ekey: "not-a-real-key".into(),
                    ..source()
                },
                Unavailable::Protected,
            ),
            (
                MediaSource {
                    result: 12345,
                    ..source()
                },
                Unavailable::Status(12345),
            ),
            (
                MediaSource {
                    url: String::new(),
                    ..source()
                },
                Unavailable::Empty,
            ),
            (
                MediaSource {
                    url: "http://test.invalid/A".into(),
                    ..source()
                },
                Unavailable::Address,
            ),
        ] {
            let problem = accept(candidate, "Track1", Format::Flac).err().unwrap();
            assert_eq!(problem, expected);
            let line = problem.describe(Quality::Lossless, true);
            assert!(!line.contains("test.invalid") && !line.contains("not-a-real-key"));
            assert!(line.contains("FLAC") && !line.contains("当前账号无法播放"));
        }
        assert!(
            Unavailable::Permission
                .describe(Quality::High, false)
                .contains("请先登录")
        );
        assert!(
            Unavailable::Status(12345)
                .describe(Quality::High, true)
                .contains("12345")
        );
    }

    #[test]
    fn image_adapter_preserves_binary_jpegs_without_changing_text() {
        let mut bytes = std::io::Cursor::new(Vec::new());
        image::DynamicImage::new_rgb8(80, 80)
            .write_to(&mut bytes, image::ImageFormat::Jpeg)
            .unwrap();
        let mut bytes = bytes.into_inner();
        let original = qr_image(&bytes).unwrap();
        assert!(std::str::from_utf8(&bytes).is_err());
        encode_image(&mut bytes);
        assert!(std::str::from_utf8(&bytes).is_ok());
        assert_eq!(qr_image(&bytes).unwrap(), original);
        let mut text = b"not a QR".to_vec();
        encode_image(&mut text);
        assert_eq!(text, b"not a QR");
        assert!(!qr_path("https://other.invalid/connect/qrcode/x"));
        assert!(!qr_path(
            "https://open.weixin.qq.com/connect/qrcode/foo/bar"
        ));
    }
    #[test]
    fn manual_quality_never_includes_another_tier() {
        for q in Quality::ALL {
            assert_eq!(Quality::from_key(Some(q.key())), q);
            for &f in q.formats() {
                assert!(q == Quality::Auto || actual(f).unwrap().tier == q);
            }
        }
        assert_eq!(Quality::from_key(None), Quality::Auto);
        assert_eq!(Quality::from_key(Some("arbitrary")), Quality::Auto);
    }

    #[test]
    fn memberships_mark_the_entitled_quality_tiers() {
        for q in Quality::ALL {
            assert_eq!(
                q.membership().is_some(),
                !matches!(q, Quality::Auto | Quality::Standard | Quality::High),
                "{:?}",
                q
            );
        }
        assert_eq!(Quality::Lossless.membership(), Some(Membership::Vip));
        assert_eq!(Quality::HiRes.membership(), Some(Membership::Vip));
        for q in [
            Quality::Nac,
            Quality::FiveOne,
            Quality::Virtuoso,
            Quality::Galaxy,
            Quality::Master,
            Quality::Dolby,
            Quality::Vinyl,
            Quality::Spatial360,
            Quality::Dts,
        ] {
            assert_eq!(q.membership(), Some(Membership::Svip), "{:?}", q);
        }
        assert_eq!(Membership::Vip.name(), "会员");
        assert_eq!(Membership::Svip.name(), "超级会员");
        assert_eq!(Membership::Vip.badge(), "VIP");
        assert_eq!(Membership::Svip.badge(), "SVIP");
    }

    #[test]
    fn legacy_keys_and_upstream_codes_collapse_to_user_facing_tiers() {
        assert_eq!(Quality::from_key(Some("smooth")), Quality::Standard);
        assert_eq!(Quality::from_key(Some("ogg640")), Quality::High);
        assert_eq!(Quality::from_key(Some("galaxy51")), Quality::FiveOne);
        assert_eq!(Quality::from_key(Some("spatial714")), Quality::Galaxy);
        assert_eq!(Quality::from_key(Some("dolby_eac3")), Quality::Dolby);
        assert_eq!(Quality::available_from_codes(&[]), vec![Quality::Auto]);
        assert_eq!(
            Quality::available_from_codes(&[128]),
            vec![Quality::Auto, Quality::Standard]
        );
        assert_eq!(
            Quality::available_from_codes(&[640]),
            vec![Quality::Auto, Quality::High]
        );
        assert_eq!(
            Quality::available_from_codes(&[4100, 4200, 4300]),
            vec![Quality::Auto, Quality::Dolby]
        );
        assert_eq!(
            Quality::available_from_codes(&[48, 96, 128, 192, 320, 700, 4000, 4500, 5000, 5500]),
            vec![
                Quality::Auto,
                Quality::Standard,
                Quality::High,
                Quality::Lossless,
                Quality::FiveOne,
                Quality::Galaxy,
                Quality::Master,
                Quality::Dolby,
            ]
        );
    }

    #[test]
    fn no_sign_in_from_invalid_inputs_or_cancelled_activity() {
        let stop = CancellationToken::new();
        stop.cancel();
        assert!(resolve("Track1", Quality::Auto, &stop, |_| panic!()).is_err());
        assert!(qr_image(&[2; 100]).is_err());
        assert!(qr_image(&[]).is_err());
        assert!(qr_image(&vec![0; 1024 * 1024 + 1]).is_err());
        assert!(signed_client().is_err());
    }

    #[test]
    #[ignore = "explicit diagnostic only, discards unscanned image in memory before polling"]
    fn sign_in_entry_image() {
        if std::env::var("LUMA_QR_ENTRY_TEST").as_deref() != Ok("1") {
            return;
        }
        for method in [LoginMethod::Music, LoginMethod::Qq, LoginMethod::Wechat] {
            let stop = CancellationToken::new();
            let seen = std::cell::Cell::new(false);
            let outcome = login(method, &stop, |stage| match stage {
                Stage::Code(mut image) => {
                    seen.set(image.width() > 0 && image.height() == image.width());
                    image.as_mut().zeroize();
                    stop.cancel();
                }
                _ => panic!("no confirmation is expected"),
            });
            assert!(outcome.is_err());
            if !seen.get() {
                panic!(
                    "provider {method:?} failed to return an image: {}",
                    outcome.err().unwrap()
                );
            }
            assert!(stop.is_cancelled() && signed_client().is_err());
            println!("native {method:?} entry image validated and discarded before polling");
        }
    }

    #[test]
    #[ignore = "read-only guest playlist and catalog metadata, no audio or account requests"]
    fn native_public_catalog() {
        let cards = crate::qq_discovery::playlists().unwrap();
        let card = cards
            .iter()
            .find(|card| card.count > 100 && card.count <= 400)
            .or_else(|| cards.first())
            .unwrap();
        let list = playlist(card.id, |_| {}).unwrap();
        assert_eq!(list.source_id, Some(card.id));
        assert!(!list.songs.is_empty());
        let song = list.songs.iter().find(|s| !s.mid.is_empty()).unwrap();
        let api = fresh().unwrap();
        assert_eq!(api.platform(), Platform::Desktop);
        let row = runtime()
            .unwrap()
            .block_on(desktop_track(&api, &song.mid))
            .unwrap();
        let meta = recording(&api, &row, &song.mid).unwrap();
        assert_eq!(meta.song.mid, song.mid);
        println!(
            "native metadata rows={} announced={} partial={} quality_tiers={} album_id={}",
            list.songs.len(),
            card.count,
            list.partial,
            meta.available.len() - 1,
            !meta.album_mid.is_empty()
        );
        assert!(meta.available.len() > 1);
    }
}
