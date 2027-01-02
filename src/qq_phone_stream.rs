//! Pure Rust resolver for QQ Music's phone/high-quality audio. It reuses the
//! signed-in native client to look up the track, asks the upstream vkey APIs
//! for a playable (optionally QMCv2-encrypted) stream and returns a streaming
//! source description. No helper process, Python runtime or local HTTP server
//! is involved; the bytes are fetched and decrypted by `qq_stream`.
use crate::qq_native::{self as native, CancellationToken, PlayingQuality, Quality};
use qqmusic_api::modules::song::FileTypeLike;
use qqmusic_api::{CgiOptions, Client, Platform, Song, SongFileInfo, SongQuality};
use std::{collections::BTreeSet, sync::Arc, time::Duration};
use zeroize::Zeroizing;

const REQUEST_TIMEOUT: Duration = Duration::from_secs(25);
const DEFAULT_CDN: &str = "https://isure.stream.qqmusic.qq.com/";
const NO_PLAYABLE: &str = "该曲目没有可直接播放的音质";
pub(crate) const LOGIN_EXPIRED: &str = "QQ 音乐登录已过期，请重新登录";

/// Resolved stream location. `url` and `ekey` are sensitive and are zeroized
/// when dropped; they never appear in UI text, logs or error messages.
pub(crate) struct PhoneSource {
    pub(crate) url: Zeroizing<String>,
    pub(crate) ekey: Option<Zeroizing<String>>,
    pub(crate) encrypted: bool,
    pub(crate) quality: PlayingQuality,
}

pub(crate) struct PhoneAudio {
    pub(crate) source: PhoneSource,
    pub(crate) available: Vec<Quality>,
    pub(crate) fallback_reason: String,
}

/// The pure Rust player now covers the high quality / paid tiers itself.
pub(crate) fn available() -> bool {
    true
}

fn valid_mid(mid: &str) -> bool {
    (1..=64).contains(&mid.len()) && mid.bytes().all(|b| b.is_ascii_alphanumeric())
}

fn spatial_enabled() -> bool {
    std::env::var("QQMUSIC_NATIVE_SPATIAL")
        .map(|v| v.trim() == "1")
        .unwrap_or(false)
}

/// Upstream file prefix/extension table (matches the phone-core constants).
/// `a` is the plain name and `b` the QMCv2-encrypted name.
fn spec(
    code: u16,
) -> Option<(
    &'static str,
    &'static str,
    Option<(&'static str, &'static str)>,
)> {
    Some(match code {
        24 => ("C100", ".m4a", None),
        48 => ("C200", ".m4a", None),
        96 => ("C400", ".m4a", None),
        128 => ("M500", ".mp3", None),
        160 => ("TL01", ".nac", Some(("TLM1", ".mnac"))),
        192 => ("C600", ".m4a", None),
        320 => ("M800", ".mp3", None),
        640 => ("O801", ".ogg", Some(("O8M1", ".mgg"))),
        700 => ("F000", ".flac", Some(("F0M0", ".mflac"))),
        1000 => ("O601", ".ogg", Some(("O6M1", ".mgg"))),
        2400 => ("RS01", ".flac", Some(("RSM1", ".mflac"))),
        2500 => ("V0M0", ".flac", Some(("V0M0", ".mflac"))),
        3000 => ("DT03", ".mp4", Some(("DTM3", ".mmp4"))),
        4000 => ("D008", ".mp4", Some(("D0M8", ".mmp4"))),
        4100 => ("D009", ".mp4", Some(("D0M9", ".mmp4"))),
        4200 => ("D101", ".mp4", Some(("D1M1", ".mmp4"))),
        4300 => ("D005", ".mp4", Some(("D0M5", ".mmp4"))),
        4500 => ("Q000", ".flac", Some(("Q0M0", ".mflac"))),
        5000 => ("Q001", ".flac", Some(("Q0M1", ".mflac"))),
        5200 => ("Q003", ".ogg", Some(("Q0M3", ".mgg"))),
        5300 => ("Q005", ".ogg", Some(("Q0M5", ".mgg"))),
        5500 => ("AI00", ".flac", Some(("AIM0", ".mflac"))),
        _ => return None,
    })
}

#[derive(Debug, Clone, Copy)]
struct NativeFileType {
    s: &'static str,
    e: &'static str,
    encrypted: bool,
}

impl FileTypeLike for NativeFileType {
    fn s(&self) -> &'static str {
        self.s
    }
    fn e(&self) -> &'static str {
        self.e
    }
    fn is_encrypted(&self) -> bool {
        self.encrypted
    }
}

fn variants(code: u16) -> Vec<NativeFileType> {
    let Some((plain_s, plain_e, encrypted)) = spec(code) else {
        return Vec::new();
    };
    let mut list = Vec::new();
    if let Some((s, e)) = encrypted {
        list.push(NativeFileType {
            s,
            e,
            encrypted: true,
        });
    }
    list.push(NativeFileType {
        s: plain_s,
        e: plain_e,
        encrypted: false,
    });
    list
}

fn filename(ft: &NativeFileType, media_mid: &str) -> String {
    format!("{}{}{}", ft.s, media_mid, ft.e)
}

/// `vs` slot index for qualities that carry a dedicated media mid.
///
/// Matches the QQ Music 21.0.7.8 APK: `e.A(SongInfo, bitrate)` dispatches
/// 4000->`V1` (vs[35]), 4500->`t2` (vs[29]), 5000->`o2` (vs[4]),
/// 5500->`W2` (vs[3]), 640->`k5` (vs[9]); the dynamic bitrate table maps
/// 3000->vs[30], 5200->vs[24] and 5300->vs[29]. The 640 OGG stream is a
/// four-channel file carrying two stereo mixes (vocals and accompaniment),
/// which `audio` sums down to stereo; do not drop Ogg640 from playback.
fn media_slot(code: u16) -> usize {
    match code {
        5500 => 3,
        5200 => 24,
        3000 => 30,
        4500 => 29,
        5000 => 4,
        640 => 9,
        4000 | 4100 | 4200 | 4300 => 35,
        5300 => 29,
        _ => 0,
    }
}

/// `vs` slots used by the phone client for specific qualities.
fn media_mid(song: &Song, mid: &str, code: u16) -> String {
    let index = media_slot(code);
    if index > 0
        && let Some(value) = song.vs.get(index)
        && !value.trim().is_empty()
    {
        return value.trim().to_owned();
    }
    let file_mid = song.file.media_mid.trim();
    if !file_mid.is_empty() {
        file_mid.to_owned()
    } else {
        mid.to_owned()
    }
}

fn song_quality_code(quality: SongQuality) -> Option<u16> {
    Some(match quality {
        SongQuality::Master => 5500,
        SongQuality::AtmosDb => 4000,
        SongQuality::Atmos2 => 4500,
        SongQuality::Atmos51 => 5000,
        SongQuality::Atmos71 => 5200,
        SongQuality::Nac => 160,
        SongQuality::Flac => 700,
        SongQuality::Ogg640 => 640,
        SongQuality::Ogg320 | SongQuality::Mp3_320 => 320,
        SongQuality::Ogg192 | SongQuality::Acc192 => 192,
        SongQuality::Ogg96 | SongQuality::Acc96 => 96,
        SongQuality::Mp3_128 => 128,
        SongQuality::Acc48 => 48,
        SongQuality::DtsX => 3000,
    })
}

const VS_CODES: &[(usize, u16)] = &[
    (3, 5500),
    (24, 5200),
    (29, 4500),
    (4, 5000),
    (35, 4000),
    (35, 4300),
    (30, 3000),
];

/// Raw upstream bitrates the provider actually reports for this song.
fn merge_available(
    sdk: impl IntoIterator<Item = SongQuality>,
    vs: &[String],
    size_dts: i64,
    size_new: &[i64],
) -> Vec<u16> {
    let mut set = BTreeSet::new();
    for quality in sdk {
        if let Some(code) = song_quality_code(quality) {
            set.insert(code);
        }
    }
    for &(index, code) in VS_CODES {
        if vs.get(index).is_some_and(|s| !s.trim().is_empty()) {
            set.insert(code);
        }
    }
    // The SDK only reports DTS:X when the legacy `size_dts` field is set,
    // which is 0 for many tracks that still ship a DTS:X variant. The
    // DTS:X stream size lives in `size_new[9]` and its media mid in `vs[30]`
    // (already handled by VS_CODES above).
    if size_dts > 0 || size_new.get(9).is_some_and(|size| *size > 0) {
        set.insert(3000);
    }
    set.into_iter().collect()
}

/// Raw upstream bitrates the provider actually reports for this song.
pub(crate) fn available_codes(api: &Client, song: &Song) -> Vec<u16> {
    merge_available(
        api.song.available_qualities(song),
        &song.vs,
        song.file.size_dts,
        &song.file.size_new,
    )
}

/// Requested tier's raw codes, in upstream preference order.
fn tier_codes(tier: Quality) -> &'static [u16] {
    match tier {
        Quality::Standard => &[128, 96, 48, 24],
        Quality::High => &[640, 320, 192],
        Quality::Nac => &[160, 66, 32],
        Quality::Lossless => &[700],
        Quality::HiRes => &[2400],
        Quality::FiveOne => &[5000],
        Quality::Virtuoso => &[330],
        Quality::Galaxy => &[5200, 4500, 5300],
        Quality::Master => &[5500],
        Quality::Dolby => &[4000, 4300, 4100, 4200],
        Quality::Vinyl => &[2500],
        Quality::Spatial360 => &[3500],
        Quality::Dts => &[3000],
        Quality::Auto => &[],
    }
}

/// Decoder-compatibility fallbacks for formats the player cannot decode.
fn compatibility(code: u16) -> Option<&'static [u16]> {
    match code {
        5200 | 5300 => Some(&[5000, 5500, 4500, 700]),
        4100 | 4200 | 4300 => Some(&[5500, 4500, 700]),
        _ => None,
    }
}

/// Relative quality rank used to order fallback candidates.
fn rank(code: u16) -> u16 {
    match code {
        5500 => 140,
        5000 => 135,
        4500 => 130,
        5200 => 125,
        5300 => 124,
        4000 => 120,
        4100 => 119,
        4200 => 118,
        4300 => 117,
        2500 => 110,
        2400 => 105,
        700 => 100,
        1000 => 90,
        640 => 85,
        320 => 80,
        192 => 75,
        160 => 70,
        128 => 65,
        96 => 60,
        66 => 58,
        48 => 55,
        32 => 52,
        24 => 50,
        3000 => 45,
        3500 => 44,
        330 => 43,
        _ => 0,
    }
}

/// Build the ordered raw-code candidate list from real availability.
fn candidate_codes(requested: Quality, available: &[u16]) -> Vec<u16> {
    let has = |code: u16| available.contains(&code);
    let mut candidates: Vec<u16> = Vec::new();
    let add = |code: u16, candidates: &mut Vec<u16>| {
        if has(code) && spec(code).is_some() && !candidates.contains(&code) {
            candidates.push(code);
        }
    };
    if requested == Quality::Auto {
        let mut sorted: Vec<u16> = available
            .iter()
            .copied()
            .filter(|code| spec(*code).is_some())
            .collect();
        sorted.sort_by_key(|code| std::cmp::Reverse(rank(*code)));
        if let Some(&first) = sorted.first()
            && !spatial_enabled()
            && let Some(fallback) = compatibility(first)
        {
            for code in fallback {
                add(*code, &mut candidates);
            }
        }
        for code in sorted {
            if !candidates.contains(&code) {
                candidates.push(code);
            }
        }
        if candidates.is_empty() {
            // No availability metadata at all: the classic safe ladder.
            candidates.extend([320, 192, 128, 96, 48, 24]);
        }
        return candidates;
    }
    let group = tier_codes(requested);
    let priority = group.first().copied().map_or(0, rank);
    let primary = group
        .iter()
        .copied()
        .find(|code| has(*code) && spec(*code).is_some());
    if let Some(code) = primary {
        if !spatial_enabled()
            && let Some(fallback) = compatibility(code)
        {
            for &item in fallback {
                add(item, &mut candidates);
            }
        }
    }
    if primary.is_some() {
        for &code in group {
            add(code, &mut candidates);
        }
    }
    let mut rest: Vec<u16> = available
        .iter()
        .copied()
        .filter(|code| {
            spec(*code).is_some() && !candidates.contains(code) && rank(*code) < priority
        })
        .collect();
    rest.sort_by_key(|code| std::cmp::Reverse(rank(*code)));
    candidates.extend(rest);
    if candidates.is_empty() && (requested == Quality::Auto || available.is_empty()) {
        candidates.extend([320, 192, 128, 96, 48, 24]);
    }
    candidates
}

/// Validate and canonicalize a QQ CDN URL. Only https, default port, no
/// credentials and QQ CDN hosts are accepted by `normalize_cdn_url`.
fn build_url(base: Option<&str>, purl: &str) -> Option<String> {
    let purl = purl.trim();
    if purl.is_empty() {
        return None;
    }
    let mut bases: Vec<String> = Vec::new();
    if let Some(base) = base.map(str::trim).filter(|s| !s.is_empty()) {
        let base = base
            .strip_prefix("http://")
            .map(|rest| format!("https://{rest}"))
            .unwrap_or_else(|| base.to_owned());
        bases.push(base);
    }
    bases.push(DEFAULT_CDN.to_owned());
    for base in bases {
        if !base.ends_with('/') {
            continue;
        }
        if let Ok(url) = qqmusic_api::playback::normalize_cdn_url(&base, purl) {
            return Some(url);
        }
    }
    None
}

struct Vkey {
    url: String,
    ekey: Option<String>,
}

async fn desktop(
    api: &Client,
    mid: &str,
    song_type: i64,
    ft: NativeFileType,
    media: &str,
    expired: &mut bool,
) -> Option<Vkey> {
    let info = SongFileInfo::new(mid)
        .with_song_type(song_type)
        .with_media_mid(media)
        .with_type(ft);
    let credential = api.credential();
    let response = match api
        .song
        .get_song_urls(&[info], &ft, Some(&credential))
        .await
    {
        Ok(response) => response,
        Err(error) => {
            if matches!(
                error,
                qqmusic_api::QmError::CredentialExpired(_)
                    | qqmusic_api::QmError::CredentialInvalid(_)
            ) {
                *expired = true;
            }
            return None;
        }
    };
    let item = response.data.first()?;
    if item.result != 0 {
        return None;
    }
    let purl = item.purl.trim();
    if purl.is_empty() {
        return None;
    }
    let ekey = item.ekey.trim();
    if ft.encrypted && ekey.is_empty() {
        return None;
    }
    let url = build_url(None, purl)?;
    Some(Vkey {
        url,
        ekey: (ft.encrypted && !ekey.is_empty()).then(|| ekey.to_owned()),
    })
}

async fn android(
    api: &Client,
    mid: &str,
    ft: NativeFileType,
    media: &str,
    expired: &mut bool,
) -> Option<Vkey> {
    let file = filename(&ft, media);
    let param = serde_json::json!({
        "uin": api.credential().str_musicid(),
        "guid": qqmusic_api::get_guid(),
        "songmid": [mid],
        "songtype": [0],
        "filename": [file],
        "ctx": 0,
    });
    let (module, method) = if ft.encrypted {
        ("music.vkey.GetEVkey", "CgiGetEVkey")
    } else {
        ("music.vkey.GetVkey", "UrlGetVkey")
    };
    let options = CgiOptions {
        platform: Some(Platform::Android),
        credential: Some(api.credential()),
        require_login: true,
        ..Default::default()
    };
    let reply = match api.request_cgi(module, method, param, &options).await {
        Ok(reply) => reply,
        Err(error) => {
            if matches!(
                error,
                qqmusic_api::QmError::CredentialExpired(_)
                    | qqmusic_api::QmError::CredentialInvalid(_)
            ) {
                *expired = true;
            }
            return None;
        }
    };
    if reply.code != 0 {
        *expired |= matches!(reply.code, 1000 | 104400 | 104401);
        return None;
    }
    let data = &reply.data;
    let info = data.get("info").unwrap_or(data);
    let entry = info
        .get("midurlinfo")
        .and_then(serde_json::Value::as_array)
        .and_then(|items| items.first())
        .or_else(|| {
            data.get("midurlinfo")
                .and_then(serde_json::Value::as_array)
                .and_then(|items| items.first())
        })?;
    let purl = entry
        .get("purl")
        .and_then(serde_json::Value::as_str)
        .unwrap_or_default()
        .trim();
    if purl.is_empty() {
        return None;
    }
    let error = entry
        .get("errtype")
        .or_else(|| entry.get("result"))
        .and_then(serde_json::Value::as_i64)
        .unwrap_or(0);
    let ekey = entry
        .get("ekey")
        .and_then(serde_json::Value::as_str)
        .unwrap_or_default()
        .trim();
    if error != 0 || (ft.encrypted && ekey.is_empty()) {
        return None;
    }
    let base = info
        .get("sip")
        .and_then(serde_json::Value::as_array)
        .and_then(|hosts| hosts.iter().find_map(serde_json::Value::as_str));
    let url = build_url(base, purl)?;
    Some(Vkey {
        url,
        ekey: (ft.encrypted && !ekey.is_empty()).then(|| ekey.to_owned()),
    })
}

fn fallback_reason(
    requested: Quality,
    chosen: PlayingQuality,
    available_codes: &[u16],
    code: u16,
) -> String {
    if requested == Quality::Auto || requested.covers_code(code) {
        return String::new();
    }
    let had_requested = advertises_requested(requested, available_codes);
    if had_requested {
        if let Some(membership) = requested.membership() {
            format!(
                "{}为{}专享，已使用{}",
                requested.label(),
                membership.name(),
                chosen.tier.label()
            )
        } else {
            format!(
                "当前账号暂时无法播放{}，已使用{}",
                requested.label(),
                chosen.tier.label()
            )
        }
    } else {
        format!(
            "当前曲目没有{}音质，已使用{}",
            requested.label(),
            chosen.tier.label()
        )
    }
}

fn advertises_requested(requested: Quality, available_codes: &[u16]) -> bool {
    requested != Quality::Auto
        && available_codes
            .iter()
            .any(|candidate| requested.covers_code(*candidate))
}

fn unavailable_reason(requested: Quality, available_codes: &[u16], exhausted: bool) -> String {
    if requested == Quality::Auto {
        return NO_PLAYABLE.to_owned();
    }
    let had_requested = advertises_requested(requested, available_codes);
    if !had_requested {
        return format!("当前曲目没有{}音质，请选择其他音质", requested.label());
    }
    if !exhausted {
        return format!("{}音质不可用，请选择其他音质", requested.label());
    }
    if let Some(membership) = requested.membership() {
        return format!(
            "{}为{}专享，当前账号无法播放，请选择其他音质",
            requested.label(),
            membership.name()
        );
    }
    format!("当前账号暂时无法播放{}，请选择其他音质", requested.label())
}

async fn login_expired(api: &Client) -> bool {
    const CHECK_TIMEOUT: Duration = Duration::from_secs(4);
    let credential = api.credential();
    matches!(
        tokio::time::timeout(CHECK_TIMEOUT, api.login.check_expired(Some(&credential))).await,
        Ok(Ok(true))
    )
}

async fn resolve_async(
    api: Arc<Client>,
    mid: &str,
    requested: Quality,
) -> Result<PhoneAudio, String> {
    let song = native::query_track(&api, mid).await?;
    if song.mid != mid {
        return Err("平台返回了不同的歌曲，已停止加载".into());
    }
    let codes = available_codes(&api, &song);
    let available = Quality::available_from_codes(&codes);
    let candidates = candidate_codes(requested, &codes);
    if candidates.is_empty() {
        return Err(unavailable_reason(requested, &codes, false));
    }
    let mut auth_expired = false;
    for code in candidates {
        let Some(quality) = playing_code(code) else {
            continue;
        };
        let media = media_mid(&song, mid, code);
        for ft in variants(code) {
            let found = match desktop(&api, mid, song.r#type, ft, &media, &mut auth_expired).await {
                Some(found) => Some(found),
                None => android(&api, mid, ft, &media, &mut auth_expired).await,
            };
            let Some(found) = found else {
                continue;
            };
            let encrypted = ft.encrypted;
            let ekey = if encrypted {
                found.ekey.filter(|key| !key.is_empty())
            } else {
                None
            };
            if encrypted && ekey.is_none() {
                continue;
            }
            let mut reason = fallback_reason(requested, quality, &codes, code);
            if auth_expired && !reason.is_empty() && advertises_requested(requested, &codes) {
                reason = format!("{LOGIN_EXPIRED}，已使用{}", quality.tier.label());
            }
            return Ok(PhoneAudio {
                source: PhoneSource {
                    url: Zeroizing::new(found.url),
                    ekey: ekey.map(Zeroizing::new),
                    encrypted,
                    quality,
                },
                available,
                fallback_reason: reason,
            });
        }
    }
    let relevant = requested == Quality::Auto || advertises_requested(requested, &codes);
    if relevant && (auth_expired || login_expired(&api).await) {
        return Err(LOGIN_EXPIRED.to_owned());
    }
    Err(unavailable_reason(requested, &codes, true))
}

/// Resolve a streamable source for the requested tier. Network work runs on
/// the shared native runtime and is cancellable through `stop`; no helper
/// process or UI-thread network wait is involved.
pub(crate) fn resolve(
    mid: &str,
    quality: Quality,
    stop: &CancellationToken,
) -> Result<PhoneAudio, String> {
    if !valid_mid(mid) {
        return Err("此歌曲缺少有效的 QQ 音乐标识".into());
    }
    let api = native::provided_client()?;
    let runtime = native::runtime_ref()?;
    runtime.block_on(async {
        let request = resolve_async(api, mid, quality);
        tokio::select! {
            biased;
            _ = stop.cancelled() => Err("已取消".into()),
            answer = tokio::time::timeout(REQUEST_TIMEOUT, request) =>
                answer.unwrap_or_else(|_| Err("连接 QQ 音乐超时，请重试".into())),
        }
    })
}

/// Map the actual numeric quality returned by the upstream APIs to the display
/// tier and the container hints accepted by `qq_stream`.
fn playing_code(code: u16) -> Option<PlayingQuality> {
    let (tier, codec, containers): (_, _, &'static [&'static str]) = match code {
        24 | 48 | 66 | 96 => (Quality::Standard, "AAC / Ogg", &["m4a"]),
        128 => (Quality::Standard, "MP3 · 128 kbps", &["mp3"]),
        192 => (Quality::High, "AAC · 192 kbps", &["m4a"]),
        320 => (Quality::High, "MP3 · 320 kbps", &["mp3"]),
        640 => (Quality::High, "Ogg · 640 kbps", &["ogg"]),
        32 | 160 => (Quality::Nac, "AICodec", &["nac"]),
        700 => (Quality::Lossless, "FLAC", &["flac"]),
        1000 => (Quality::High, "Ogg · 1000 kbps", &["ogg"]),
        2400 => (Quality::HiRes, "FLAC · Hi-Res", &["flac"]),
        2500 => (Quality::Vinyl, "FLAC · 黑胶", &["flac"]),
        330 => (Quality::Virtuoso, "AI 音质", &["flac", "m4a", "ogg", "mp3"]),
        4000 => (Quality::Dolby, "Dolby Atmos AC-4", &["m4a"]),
        4100 => (Quality::Dolby, "Dolby Atmos 448", &["m4a"]),
        4200 => (Quality::Dolby, "Dolby Atmos 1500", &["m4a"]),
        4300 => (Quality::Dolby, "Dolby Atmos E-AC-3", &["m4a"]),
        4500 => (Quality::Galaxy, "FLAC · 空间音频", &["flac"]),
        5000 => (Quality::FiveOne, "FLAC · 5.1", &["flac"]),
        5200 => (Quality::Galaxy, "Vorbis · 714", &["ogg"]),
        5300 => (Quality::Galaxy, "Vorbis · 916", &["ogg"]),
        5500 => (Quality::Master, "FLAC", &["flac"]),
        3000 => (Quality::Dts, "DTS:X", &["m4a"]),
        3500 => (Quality::Spatial360, "360RA", &["ogg", "m4a"]),
        _ => return None,
    };
    Some(PlayingQuality {
        tier,
        codec,
        containers,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use qqmusic_api::qmc::{Qmc2Map, Qmc2Rc4};

    #[test]
    fn raw_codes_map_to_display_tiers() {
        assert_eq!(playing_code(5500).unwrap().tier, Quality::Master);
        assert_eq!(playing_code(700).unwrap().tier, Quality::Lossless);
        assert_eq!(playing_code(5000).unwrap().tier, Quality::FiveOne);
        for code in [4500, 5200, 5300] {
            assert_eq!(playing_code(code).unwrap().tier, Quality::Galaxy);
        }
        for code in [4000, 4100, 4200, 4300] {
            assert_eq!(playing_code(code).unwrap().tier, Quality::Dolby);
        }
        assert_eq!(playing_code(640).unwrap().tier, Quality::High);
        assert_eq!(playing_code(320).unwrap().tier, Quality::High);
        assert_eq!(playing_code(128).unwrap().tier, Quality::Standard);
        assert_eq!(playing_code(160).unwrap().tier, Quality::Nac);
        assert_eq!(playing_code(2400).unwrap().tier, Quality::HiRes);
        assert_eq!(playing_code(2500).unwrap().tier, Quality::Vinyl);
        assert_eq!(playing_code(3000).unwrap().tier, Quality::Dts);
        assert!(playing_code(9999).is_none());
    }

    #[test]
    fn available_tiers_only_include_reported_codes() {
        let tiers = Quality::available_from_codes(&[5500, 700, 128]);
        assert_eq!(
            tiers,
            vec![
                Quality::Auto,
                Quality::Standard,
                Quality::Lossless,
                Quality::Master
            ]
        );
        assert!(!tiers.contains(&Quality::HiRes));
        assert!(!tiers.contains(&Quality::FiveOne));
        assert!(!tiers.contains(&Quality::Dolby));
        let empty = Quality::available_from_codes(&[]);
        assert_eq!(empty, vec![Quality::Auto]);
    }

    #[test]
    fn candidates_prefer_requested_availability_and_compatibility() {
        // Galaxy: 5.1 / master / lossless compatibility first, then the raw tier.
        let codes = candidate_codes(Quality::Galaxy, &[5200, 5000, 700, 128]);
        assert_eq!(&codes[..4], &[5000, 700, 5200, 128]);
        // Master falls back only through really available lower tiers.
        let codes = candidate_codes(Quality::Master, &[700, 5500, 128]);
        assert_eq!(codes, vec![5500, 700, 128]);
        let codes = candidate_codes(Quality::Master, &[700, 128]);
        assert_eq!(codes, vec![700, 128]);
        // AC-4 stereo is playable directly. Other Dolby tiers keep the fallback.
        let codes = candidate_codes(Quality::Dolby, &[4000, 5500, 4500, 700]);
        assert_eq!(codes, [4000, 700]);
        for code in [4100, 4200, 4300] {
            let codes = candidate_codes(Quality::Dolby, &[code, 5500, 4500, 700]);
            assert_eq!(codes, [5500, 4500, 700, code]);
        }
        // High keeps MP3/AAC ladder order, without inventing absent tiers.
        let codes = candidate_codes(Quality::High, &[320, 128, 96]);
        assert_eq!(codes, vec![320, 128, 96]);
        // Auto orders by real quality and avoids un-decodable Vorbis first.
        let codes = candidate_codes(Quality::Auto, &[700, 5200, 320]);
        assert_eq!(codes, vec![700, 5200, 320]);
        let codes = candidate_codes(Quality::Auto, &[5200, 700]);
        assert_eq!(codes, vec![700, 5200]);
    }

    #[test]
    fn high_quality_keeps_the_reported_ogg640_stream() {
        assert!(Quality::High.covers_code(640));
        assert_eq!(
            candidate_codes(Quality::High, &[640, 320, 128, 96]),
            vec![640, 320, 128, 96]
        );
        assert_eq!(candidate_codes(Quality::High, &[640]), vec![640]);
        assert_eq!(
            candidate_codes(Quality::High, &[320, 128, 96]),
            vec![320, 128, 96]
        );
    }

    #[test]
    fn fallbacks_name_membership_instead_of_blaming_the_decoder() {
        let hq = playing_code(640).unwrap();
        assert_eq!(fallback_reason(Quality::High, hq, &[640], 640), "");
        assert_eq!(
            fallback_reason(Quality::Master, hq, &[5500, 640], 640),
            "臻品母带为超级会员专享，已使用HQ高品质"
        );
        assert_eq!(
            fallback_reason(Quality::Lossless, hq, &[700, 640], 640),
            "SQ无损品质为会员专享，已使用HQ高品质"
        );
        assert_eq!(
            fallback_reason(Quality::Lossless, hq, &[640], 640),
            "当前曲目没有SQ无损品质音质，已使用HQ高品质"
        );
        let standard = playing_code(128).unwrap();
        assert_eq!(
            fallback_reason(Quality::High, standard, &[640], 128),
            "当前账号暂时无法播放HQ高品质，已使用标准品质"
        );
    }

    #[test]
    fn missing_quality_messages_explain_account_and_membership() {
        assert_eq!(
            unavailable_reason(Quality::Dts, &[700, 320], false),
            "当前曲目没有DTS:X音质，请选择其他音质"
        );
        assert_eq!(
            unavailable_reason(Quality::Dts, &[3000, 700], false),
            "DTS:X音质不可用，请选择其他音质"
        );
        assert_eq!(
            unavailable_reason(Quality::Dts, &[3000, 700], true),
            "DTS:X为超级会员专享，当前账号无法播放，请选择其他音质"
        );
        assert_eq!(
            unavailable_reason(Quality::Master, &[5500, 700], true),
            "臻品母带为超级会员专享，当前账号无法播放，请选择其他音质"
        );
        assert_eq!(
            unavailable_reason(Quality::High, &[640, 320], true),
            "当前账号暂时无法播放HQ高品质，请选择其他音质"
        );
        assert_eq!(
            unavailable_reason(Quality::Master, &[700], true),
            "当前曲目没有臻品母带音质，请选择其他音质"
        );
        assert_eq!(unavailable_reason(Quality::Auto, &[640], true), NO_PLAYABLE);
        assert_eq!(
            unavailable_reason(Quality::Lossless, &[700, 640], true),
            "SQ无损品质为会员专享，当前账号无法播放，请选择其他音质"
        );
    }

    #[test]
    fn filenames_and_encrypted_variants_follow_upstream_specs() {
        assert_eq!(filename(&variants(700)[0], "abc"), "F0M0abc.mflac");
        assert_eq!(filename(&variants(700)[1], "abc"), "F000abc.flac");
        assert_eq!(filename(&variants(5500)[0], "abc"), "AIM0abc.mflac");
        assert_eq!(filename(&variants(320)[0], "abc"), "M800abc.mp3");
        assert!(variants(320)[0].is_encrypted() == false);
        assert!(variants(700)[0].is_encrypted());
        assert!(spec(9999).is_none());
    }

    #[test]
    fn ogg640_uses_the_upstream_media_mid_slot() {
        // QQ Music 21.0.7.8: `e.A(SongInfo, 640)` -> `SongInfo.k5()` ->
        // `BasicSongPro.v2()` -> field P <- `vs[9]` (parser/c.java). The OGG
        // stream at that slot carries both stereo mixes and is summed in
        // audio.rs, so the slot itself is the release media mid.
        let mut vs = vec![String::new(); 36];
        vs[9] = "000kTAKD4YVBzO".into();
        vs[29] = "003r0aes2XTrMH".into();
        let song: Song = serde_json::from_value(serde_json::json!({
            "mid": "000hOggT4BFKgZ",
            "file": { "media_mid": "000hOggT4BFKgZ" },
            "vs": vs,
        }))
        .expect("song");
        assert_eq!(media_slot(640), 9);
        assert_eq!(media_mid(&song, "000hOggT4BFKgZ", 640), "000kTAKD4YVBzO");
        assert_eq!(media_slot(5300), 29);
        assert_eq!(media_mid(&song, "000hOggT4BFKgZ", 5300), "003r0aes2XTrMH");
        // The media mid alone does not advertise a 640 kbps release stream;
        // availability still comes from the reported quality code.
        assert!(!merge_available([], &vs, 0, &[]).contains(&640));
        assert!(merge_available([SongQuality::Ogg640], &vs, 0, &[]).contains(&640));

        // Without a release media mid the song mid is the safe fallback.
        let bare: Song = serde_json::from_value(serde_json::json!({
            "mid": "000hOggT4BFKgZ",
            "vs": Vec::<String>::new(),
        }))
        .expect("bare song");
        assert_eq!(media_mid(&bare, "000hOggT4BFKgZ", 640), "000hOggT4BFKgZ");
    }

    #[test]
    fn urls_are_restricted_to_the_qq_cdn() {
        assert!(build_url(None, "http://isure.stream.qqmusic.qq.com/C400x.m4a?vkey=1").is_none());
        assert!(build_url(None, "https://example.invalid/x.flac").is_none());
        assert!(
            build_url(
                Some("http://isure.stream.qqmusic.qq.com/"),
                "C400abc.m4a?vkey=abc"
            )
            .unwrap()
            .starts_with("https://isure.stream.qqmusic.qq.com/C400abc.m4a")
        );
        // A host that fails CDN validation never reaches the stream; the
        // request falls back to the official CDN base instead.
        let fallback = build_url(Some("https://evil.invalid/"), "C400abc.m4a").unwrap();
        assert!(fallback.starts_with("https://isure.stream.qqmusic.qq.com/"));
        assert!(!fallback.contains("evil.invalid"));
    }

    #[test]
    fn dtsx_is_detected_from_raw_fields_when_sdk_size_is_missing() {
        // Mirrors the live Dua Lipa "Break My Heart" detail: `size_dts` is 0
        // but `size_new[9]` and `vs[30]` carry the DTS:X 5.1 stream.
        let mut size_new = vec![0i64; 16];
        size_new[9] = 6_249_726;
        let mut vs = vec![String::new(); 36];
        vs[9] = "002qFkSk3B1YG9".into();
        vs[30] = "004dbaIB1XtmrL".into();
        let codes = merge_available(
            [SongQuality::Ogg640, SongQuality::Mp3_128],
            &vs,
            0,
            &size_new,
        );
        assert!(codes.contains(&3000));
        assert!(codes.contains(&640));
        assert!(codes.contains(&128));
        assert!(Quality::available_from_codes(&codes).contains(&Quality::Dts));

        // Either the media-mid slot or the legacy size field is sufficient.
        let mut only_vs = vec![String::new(); 36];
        only_vs[30] = "004dbaIB1XtmrL".into();
        assert!(merge_available([], &only_vs, 0, &[]).contains(&3000));
        assert!(merge_available([], &[], 6_249_726, &[]).contains(&3000));

        // A plain FLAC-only track never reports DTS:X.
        let codes = merge_available([SongQuality::Flac], &[], 0, &[0; 16]);
        assert!(!codes.contains(&3000));
        assert!(!Quality::available_from_codes(&codes).contains(&Quality::Dts));
    }

    #[test]
    fn dtsx_selects_its_own_media_mid_even_with_other_spatial_tiers() {
        let mut vs = vec![String::new(); 36];
        vs[9] = "ogg640".into();
        vs[30] = "dts".into();
        vs[35] = "dolby".into();
        let song: Song = serde_json::from_value(serde_json::json!({
            "mid": "song",
            "file": { "media_mid": "release" },
            "vs": vs,
        }))
        .unwrap();
        let codes = merge_available(
            [SongQuality::Master, SongQuality::Atmos2, SongQuality::Flac],
            &song.vs,
            0,
            &[],
        );
        assert_eq!(compatibility(3000), None);
        assert_eq!(candidate_codes(Quality::Dts, &codes), [3000]);
        assert_eq!(media_mid(&song, "song", 3000), "dts");
        assert_eq!(media_mid(&song, "song", 4000), "dolby");
        assert_eq!(media_mid(&song, "song", 640), "ogg640");
    }

    #[test]
    fn dtsx_candidates_slots_and_filenames_never_fall_back_silently() {
        // Requested DTS:X only tries the DTS:X code; when no link exists
        // nothing lower is silently substituted.
        assert_eq!(candidate_codes(Quality::Dts, &[3000, 700, 320]), vec![3000]);
        assert!(candidate_codes(Quality::Dts, &[700, 320]).is_empty());
        assert_eq!(candidate_codes(Quality::Auto, &[3000]), vec![3000]);
        // vs[30] slot and the DT03/DTM3 container names.
        assert_eq!(media_slot(3000), 30);
        let dt = variants(3000);
        assert_eq!(dt.len(), 2);
        assert!(dt[0].is_encrypted());
        assert_eq!(
            filename(&dt[0], "004dbaIB1XtmrL"),
            "DTM3004dbaIB1XtmrL.mmp4"
        );
        assert_eq!(filename(&dt[1], "004dbaIB1XtmrL"), "DT03004dbaIB1XtmrL.mp4");
        let playing = playing_code(3000).unwrap();
        assert_eq!(playing.tier, Quality::Dts);
        assert_eq!(playing.codec, "DTS:X");
        assert_eq!(playing.containers, ["m4a"]);
        let url = build_url(None, "DTM3004dbaIB1XtmrL.mmp4?vkey=abc").unwrap();
        assert_eq!(
            url,
            "https://isure.stream.qqmusic.qq.com/DTM3004dbaIB1XtmrL.mmp4?vkey=abc"
        );
    }

    #[test]
    fn nac_uses_its_own_container_and_qmc_variant() {
        let nac = variants(160);
        assert_eq!(nac.len(), 2);
        assert!(nac[0].is_encrypted());
        assert_eq!(filename(&nac[0], "abc"), "TLM1abc.mnac");
        assert_eq!(filename(&nac[1], "abc"), "TL01abc.nac");
        let playing = playing_code(160).unwrap();
        assert_eq!(playing.tier, Quality::Nac);
        assert_eq!(playing.containers, ["nac"]);
        // NAC availability comes from the SDK (size_new[7]); the raw-field
        // DTS:X fallback must not invent a NAC entry on its own.
        assert!(merge_available([], &[], 0, &[0, 0, 0, 0, 0, 0, 0, 2_108_087]).is_empty());
        assert!(merge_available([SongQuality::Nac], &[], 0, &[]).contains(&160));
    }

    #[test]
    fn qmc_map_decryption_is_offset_stable() {
        let key = b"0123456789abcdef";
        let cipher = Qmc2Map::new(key).unwrap();
        let data: Vec<u8> = (0..40000).map(|i| (i * 37 % 251) as u8).collect();
        let plain = cipher.decrypt(&data, 0);
        let encrypted = cipher.decrypt(&plain, 0);
        assert_eq!(encrypted, data);
        // Chunked decryption must equal the same slice of one-shot decryption.
        let chunked = cipher.decrypt(&encrypted[1000..1500], 1000);
        assert_eq!(chunked, plain[1000..1500]);
        let crossing = cipher.decrypt(&encrypted[32700..33000], 32700);
        assert_eq!(crossing, plain[32700..33000]);
    }

    #[test]
    fn qmc_rc4_decryption_is_offset_stable() {
        let key: Vec<u8> = (0..400).map(|i| (i * 7 % 256) as u8).collect();
        let cipher = Qmc2Rc4::new(&key).unwrap();
        let data: Vec<u8> = (0..3000).map(|i| (i * 13 % 251) as u8).collect();
        let once = cipher.decrypt(&data, 0);
        assert_eq!(cipher.decrypt(&once, 0), data);
        let slice = cipher.decrypt(&once[120..200], 120);
        assert_eq!(slice, data[120..200]);
    }
}
