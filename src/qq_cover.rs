//! Public QQ playlist and album artwork. The caller limits worker concurrency.
use egui::ColorImage;
use image::{DynamicImage, ImageDecoder, ImageFormat, ImageReader, Limits};
use std::{io::Cursor, sync::LazyLock, time::Duration};
use ureq::{Agent, http::HeaderMap};

const MAX_BYTES: usize = 4 * 1024 * 1024;
const MAX_EDGE: u32 = 4096;
const MAX_PIXELS: u64 = 4 * 1024 * 1024;
const MAX_RASTER: u64 = 16 * 1024 * 1024;
const THUMB: u32 = 384;
const INVALID: &str = "封面格式或尺寸不受支持";

#[derive(Clone, Copy)]
struct Budget {
    bytes: usize,
    edge: u32,
    allocation: u64,
}

const ARTWORK: Budget = Budget {
    bytes: MAX_BYTES,
    edge: MAX_EDGE,
    allocation: 32 * 1024 * 1024,
};
const SEARCH_ROW: Budget = Budget {
    bytes: 512 * 1024,
    edge: 150,
    allocation: 2 * 1024 * 1024,
};

fn token(s: &str) -> bool {
    !s.is_empty()
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_~".contains(&b))
}

fn size(s: &str) -> bool {
    s.len() <= 4
        && s.bytes().all(|b| b.is_ascii_digit())
        && s.parse::<u32>().is_ok_and(|n| (1..=MAX_EDGE).contains(&n))
}

fn image_file(name: &str) -> bool {
    name.rsplit_once('.').is_some_and(|(stem, ext)| {
        token(stem)
            && matches!(
                ext.to_ascii_lowercase().as_str(),
                "jpg" | "jpeg" | "png" | "webp"
            )
    })
}

/// A validated, case-sensitive cache key. Numeric album IDs and arbitrary
/// URLs never enter the search queue.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) struct AlbumMid([u8; 14]);

impl AlbumMid {
    pub(crate) fn parse(mid: &str) -> Option<Self> {
        let bytes: [u8; 14] = mid.as_bytes().try_into().ok()?;
        (bytes.iter().all(u8::is_ascii_alphanumeric) && bytes.iter().any(u8::is_ascii_alphabetic))
            .then_some(Self(bytes))
    }

    fn url(self, edge: u32) -> String {
        let mid = std::str::from_utf8(&self.0).expect("validated ASCII MID");
        format!("https://y.gtimg.cn/music/photo_new/T002R{edge}x{edge}M000{mid}.jpg")
    }
}

/// Keep only a validated album MID; everything else degrades to an empty
/// string so rows show their neutral placeholder instead of requesting a
/// malformed cover URL.
pub(crate) fn clean_album_mid(value: &str) -> String {
    AlbumMid::parse(value)
        .map(|_| value.to_owned())
        .unwrap_or_default()
}

fn album_url(mid: &str) -> Option<String> {
    Some(AlbumMid::parse(mid)?.url(800))
}

pub(crate) fn public_url(input: &str) -> Option<String> {
    // Validate the raw authority and segments before any URL normalization.
    // Rebuild the request from the allowlist, never forwarding arbitrary query data.
    if input.len() > 2048 || !input.is_ascii() {
        return None;
    }
    let (scheme, rest) = input.split_once("://")?;
    let (host, tail) = rest.split_once('/')?;
    let host = host.to_ascii_lowercase();
    if !(scheme.eq_ignore_ascii_case("https")
        || host == "qpic.y.qq.com" && scheme.eq_ignore_ascii_case("http"))
    {
        return None;
    }
    let (path, query) = tail
        .split_once('?')
        .map_or((tail, None), |(p, q)| (p, Some(q)));
    let route = match host.as_str() {
        "music-file.y.qq.com" => path.strip_prefix("songlist/")?,
        "qpic.y.qq.com" => path.strip_prefix("music_cover/")?,
        "y.qq.com" => path
            .strip_prefix("music/photo_new/")
            .or_else(|| path.strip_prefix("music/common/upload/"))?,
        "y.gtimg.cn" => path.strip_prefix("music/photo_new/")?,
        _ => return None,
    };
    let mut parts = route.rsplit('/');
    let file = parts.next()?;
    let numeric_cover =
        host == "qpic.y.qq.com" && route.contains('/') && (file == "0" || size(file));
    if (!numeric_cover && !image_file(file)) || !parts.all(token) {
        return None;
    }
    if let Some(q) = query {
        let allowed = match host.as_str() {
            "music-file.y.qq.com" => q
                .strip_prefix("imageView2/4/w/")
                .and_then(|v| v.split_once("/h/"))
                .is_some_and(|(w, h)| size(w) && size(h)),
            "qpic.y.qq.com" => matches!(q, "n=0" | "n=1"),
            _ => q.split('&').all(|part| match part.split_once('=') {
                Some(("max_age", v)) => {
                    (1..=10).contains(&v.len()) && v.bytes().all(|b| b.is_ascii_digit())
                }
                Some(("n", "0" | "1")) | Some(("nowebp", "0" | "1")) => true,
                _ => false,
            }),
        };
        if !allowed {
            return None;
        }
    }
    Some(format!("https://{host}/{tail}"))
}

fn response_format(status: u16, headers: &HeaderMap) -> Option<ImageFormat> {
    if status != 200 || headers.contains_key("content-range") {
        return None;
    }
    for name in ["content-type", "content-length", "content-encoding"] {
        if headers.get_all(name).iter().nth(1).is_some() {
            return None;
        }
    }
    if let Some(encoding) = headers.get("content-encoding")
        && !encoding
            .to_str()
            .ok()?
            .trim()
            .eq_ignore_ascii_case("identity")
    {
        return None;
    }
    if let Some(len) = headers.get("content-length") {
        let len = len.to_str().ok()?;
        if headers.contains_key("transfer-encoding")
            || !len.bytes().all(|b| b.is_ascii_digit())
            || !(1..=MAX_BYTES).contains(&len.parse::<usize>().ok()?)
        {
            return None;
        }
    }
    let mime = headers
        .get("content-type")?
        .to_str()
        .ok()?
        .split(';')
        .next()?
        .trim();
    match mime.to_ascii_lowercase().as_str() {
        "image/jpeg" | "image/jpg" => Some(ImageFormat::Jpeg),
        "image/png" => Some(ImageFormat::Png),
        "image/webp" => Some(ImageFormat::WebP),
        _ => None,
    }
}

fn fits(width: u32, height: u32, bytes: u64) -> bool {
    (1..=MAX_EDGE).contains(&width)
        && (1..=MAX_EDGE).contains(&height)
        && u64::from(width) * u64::from(height) <= MAX_PIXELS
        && (1..=MAX_RASTER).contains(&bytes)
}

// Extended WebP has a separate canvas and bitstream size. Bound the actual
// frame as well as the canvas, and accept only a single static frame.
fn webp_frame(bytes: &[u8]) -> Option<(u32, u32)> {
    let number = |b: &[u8]| Some(u32::from_le_bytes(b.try_into().ok()?));
    if number(bytes.get(4..8)?)? as usize != bytes.len() - 8 {
        return None;
    }
    let mut chunks = bytes.get(12..)?;
    let mut frame = None;
    while !chunks.is_empty() {
        let len = number(chunks.get(4..8)?)? as usize;
        let (data, rest) = chunks.get(8..)?.split_at_checked(len)?;
        match &chunks[..4] {
            b"VP8 " if frame.is_none() => {
                let dims = number(data.get(6..10)?)?;
                frame = Some((dims & 0x3fff, (dims >> 16) & 0x3fff));
            }
            b"VP8L" if frame.is_none() => {
                let dims = number(data.get(1..5)?)?;
                frame = Some(((dims & 0x3fff) + 1, ((dims >> 14) & 0x3fff) + 1));
            }
            b"ANIM" | b"ANMF" | b"VP8 " | b"VP8L" => return None,
            _ => {}
        }
        chunks = rest.get((len & 1)..)?;
    }
    frame
}

fn decode_image(bytes: &[u8], format: ImageFormat, budget: Budget) -> Option<DynamicImage> {
    if bytes.len() > budget.bytes
        || !matches!(
            format,
            ImageFormat::Jpeg | ImageFormat::Png | ImageFormat::WebP
        )
        || image::guess_format(bytes).ok()? != format
    {
        return None;
    }
    let frame = if format == ImageFormat::WebP {
        Some(webp_frame(bytes)?)
    } else {
        None
    };
    let mut limits = Limits::default();
    limits.max_image_width = Some(budget.edge);
    limits.max_image_height = Some(budget.edge);
    limits.max_alloc = Some(budget.allocation);
    let mut reader = ImageReader::with_format(Cursor::new(bytes), format);
    reader.limits(limits.clone());
    let mut decoder = reader.into_decoder().ok()?;
    let (w, h) = decoder.dimensions();
    // max_alloc is best-effort for some codecs. Enforce hard pixel and output
    // buffer bounds independently before asking for a decoded image.
    if w.max(h) > budget.edge
        || !fits(w, h, decoder.total_bytes())
        || frame.is_some_and(|dims| dims != (w, h))
    {
        return None;
    }
    limits.reserve(decoder.total_bytes()).ok()?;
    decoder.set_limits(limits).ok()?;
    DynamicImage::from_decoder(decoder).ok()
}

fn as_thumbnail(image: DynamicImage) -> ColorImage {
    let thumb = if image.width().max(image.height()) > THUMB {
        image.thumbnail(THUMB, THUMB)
    } else {
        image
    };
    let pixels = thumb.into_rgba8();
    ColorImage::from_rgba_unmultiplied(
        [pixels.width() as usize, pixels.height() as usize],
        pixels.as_raw(),
    )
}

fn fetch(url: &str, budget: Budget) -> Result<DynamicImage, String> {
    static AGENT: LazyLock<Agent> = LazyLock::new(|| {
        Agent::config_builder()
            .https_only(true)
            .proxy(None)
            .max_redirects(0)
            .http_status_as_error(false)
            .timeout_resolve(Some(Duration::from_secs(4)))
            .timeout_connect(Some(Duration::from_secs(5)))
            .timeout_global(Some(Duration::from_secs(12)))
            .max_response_header_size(16 * 1024)
            .build()
            .into()
    });
    let url = public_url(url).ok_or("不支持此封面地址")?;
    let mut response = AGENT
        .get(url.as_str())
        .header("Accept", "image/jpeg, image/png, image/webp")
        .header("Accept-Encoding", "identity")
        .call()
        .map_err(|_| "无法连接封面服务")?;
    let format = response_format(response.status().as_u16(), response.headers()).ok_or(INVALID)?;
    let bytes = response
        .body_mut()
        .with_config()
        .limit(budget.bytes as u64)
        .read_to_vec()
        .map_err(|_| "封面过大或读取失败")?;
    decode_image(&bytes, format, budget).ok_or_else(|| INVALID.to_owned())
}

pub(crate) fn thumbnail(url: &str) -> Result<ColorImage, String> {
    fetch(url, ARTWORK).map(as_thumbnail)
}

/// Request the public 800px album image and retain the CDN's original pixels.
pub(crate) fn album_art(mid: &str) -> Result<DynamicImage, String> {
    let url = album_url(mid).ok_or("无效的 QQ 音乐专辑标识")?;
    fetch(&url, ARTWORK)
}

pub(crate) fn album_thumbnail(mid: AlbumMid) -> Option<ColorImage> {
    fetch(&mid.url(SEARCH_ROW.edge), SEARCH_ROW)
        .ok()
        .map(as_thumbnail)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn decode(bytes: &[u8], format: ImageFormat) -> Option<DynamicImage> {
        decode_image(bytes, format, ARTWORK)
    }

    #[test]
    fn album_mid_selects_only_the_fixed_public_album_image() {
        let url = album_url("001aBcDe02FGhi").unwrap();
        assert_eq!(
            url,
            "https://y.gtimg.cn/music/photo_new/T002R800x800M000001aBcDe02FGhi.jpg"
        );
        assert_eq!(public_url(&url).as_deref(), Some(url.as_str()));
        let mid = AlbumMid::parse("001aBcDe02FGhi").unwrap();
        let small = mid.url(SEARCH_ROW.edge);
        assert_eq!(
            small,
            "https://y.gtimg.cn/music/photo_new/T002R150x150M000001aBcDe02FGhi.jpg"
        );
        assert_eq!(public_url(&small).as_deref(), Some(small.as_str()));
        assert_ne!(AlbumMid::parse("001abcde02fghi"), Some(mid));
        for invalid in [
            "",
            "001aBcDe02FGh",
            "001aBcDe02FGhij",
            "12345678901234",
            "001aBcDe02FGh ",
            "001aBcDe02FGé",
            "001aBcDe02FG/h",
            "001aBcDe02FG?h",
            "001aBcDe02FG#h",
            "001aBcDe02F%2F",
            "https://y.gtimg.cn/music/photo_new/a.jpg",
        ] {
            assert!(album_url(invalid).is_none(), "{invalid}");
            assert!(AlbumMid::parse(invalid).is_none(), "{invalid}");
        }
    }

    #[test]
    fn only_known_cdn_routes_and_image_parameters_are_forwarded() {
        for url in [
            "https://music-file.y.qq.com/songlist/u/id-1/ab/c_d.jpg?imageView2/4/w/600/h/600",
            "https://music-file.y.qq.com/songlist/user/abc/123/xyz.jpeg",
            "https://qpic.y.qq.com/music_cover/Example/0",
            "https://y.qq.com/music/photo_new/T002R300x300M000abc.jpg?max_age=2592000",
            "https://y.gtimg.cn/music/photo_new/abc.webp",
            "https://y.qq.com/music/common/upload/t_cm3_photo_publish/10193611.png",
            "https://y.qq.com/music/common/upload/recommend_config/5651673.png",
            "https://y.qq.com/music/common/upload/ocs/e2c14f284a45818977f710d8693ba282.jpg?max_age=2592000&n=1",
            "https://y.qq.com/music/common/upload/recommend_config/7169429.jpg?nowebp=1",
        ] {
            assert_eq!(public_url(url).as_deref(), Some(url));
        }
        assert_eq!(
            public_url("http://qpic.y.qq.com/music_cover/sample/600?n=1").as_deref(),
            Some("https://qpic.y.qq.com/music_cover/sample/600?n=1")
        );
    }

    #[test]
    fn refuses_other_origins_ambiguous_paths_audio_and_credentials_before_io() {
        for url in [
            "http://music-file.y.qq.com/songlist/a.jpg",
            "https://qpic.y.qq.com.evil.invalid/music_cover/key/600",
            "https://user:pass@qpic.y.qq.com/music_cover/key/600",
            "https://qpic.y.qq.com:443/music_cover/key/600",
            "https://qpic.y.qq.com/songlist/a.jpg",
            "https://qpic.y.qq.com/music_cover/key/600?n=1&token=foo",
            "https://qpic.y.qq.com/music_cover/key/600#fragment",
            "https://music-file.y.qq.com/songlist/../a.png",
            "https://music-file.y.qq.com/songlist/%2e%2e/a.png",
            "https://music-file.y.qq.com/songlist//a.png",
            "https://music-file.y.qq.com/songlist/a.jpg?imageView2/4/w/9999/h/600",
            "https://music-file.y.qq.com/songlist/a.jpg?url=https://other.invalid",
            "https://music-file.y.qq.com/songlist/a.mp3",
            "https://qpic.y.qq.com/music_cover/song.flac/600",
            "https://y.qq.com/music/photo_new/track.m4a.jpg",
            r"https://y.gtimg.cn/music/photo_new/id\a.png",
            "https://y.qq.com/music/photo_new/a.png\r\n",
            "https://y.qq.com/music/common/upload/../a.png",
            "https://y.qq.com/music/common/upload/a.jpg?nowebp=2",
            "https://y.qq.com/music/common/upload/a.jpg?n=1&token=foo",
        ] {
            assert!(public_url(url).is_none(), "{url}");
        }
    }

    #[test]
    fn rejects_redirects_non_images_and_large_or_encoded_bodies() {
        let mut headers = HeaderMap::new();
        headers.insert(
            "content-type",
            "image/jpeg; charset=binary".parse().unwrap(),
        );
        assert_eq!(response_format(200, &headers), Some(ImageFormat::Jpeg));
        headers.append("content-type", "image/png".parse().unwrap());
        assert!(response_format(200, &headers).is_none());
        headers.insert("content-type", "image/jpeg".parse().unwrap());
        for status in [206, 301, 302, 307, 308, 404] {
            assert!(response_format(status, &headers).is_none());
        }
        headers.insert("content-length", (MAX_BYTES + 1).into());
        assert!(response_format(200, &headers).is_none());
        headers.remove("content-length");
        headers.insert("content-encoding", "gzip".parse().unwrap());
        assert!(response_format(200, &headers).is_none());
        headers.remove("content-encoding");
        headers.insert("content-type", "audio/mpeg".parse().unwrap());
        assert!(response_format(200, &headers).is_none());
        assert!(decode(b"ID3\x04\x00", ImageFormat::Jpeg).is_none());
    }

    // In-memory codec fixtures only. No network, media files or gallery assets.
    fn fixture(w: u32, h: u32, format: ImageFormat) -> Vec<u8> {
        let mut sink = Cursor::new(Vec::new());
        DynamicImage::new_rgb8(w, h)
            .write_to(&mut sink, format)
            .unwrap();
        sink.into_inner()
    }

    #[test]
    fn search_rows_bound_both_encoded_and_decoded_images() {
        let bytes = fixture(150, 150, ImageFormat::Jpeg);
        let cover = decode_image(&bytes, ImageFormat::Jpeg, SEARCH_ROW).unwrap();
        assert_eq!(as_thumbnail(cover).size, [150, 150]);
        let larger = fixture(151, 150, ImageFormat::Png);
        assert!(decode_image(&larger, ImageFormat::Png, SEARCH_ROW).is_none());
        assert!(decode(&larger, ImageFormat::Png).is_some());
        let mut padded = bytes;
        padded.resize(SEARCH_ROW.bytes + 1, 0);
        assert!(decode_image(&padded, ImageFormat::Jpeg, SEARCH_ROW).is_none());
    }

    #[test]
    fn rejects_multiple_webp_frames_and_mismatched_canvas() {
        let bytes = fixture(8, 16, ImageFormat::WebP);
        assert_eq!(webp_frame(&bytes), Some((8, 16)));
        let mut duplicate = bytes.clone();
        duplicate.extend_from_slice(&bytes[12..]);
        let size = (duplicate.len() - 8) as u32;
        duplicate[4..8].copy_from_slice(&size.to_le_bytes());
        assert!(webp_frame(&duplicate).is_none());

        let mut extended = bytes[..12].to_vec();
        // VP8X with a 1x1 canvas followed by the original 8x16 frame.
        extended.extend_from_slice(b"VP8X\x0a\0\0\0");
        extended.extend_from_slice(&[0; 10]);
        extended.extend_from_slice(&bytes[12..]);
        let size = (extended.len() - 8) as u32;
        extended[4..8].copy_from_slice(&size.to_le_bytes());
        assert_eq!(webp_frame(&extended), Some((8, 16)));
        assert!(decode(&extended, ImageFormat::WebP).is_none());
    }

    #[test]
    fn bounds_decoding_and_preserves_aspect_ratio_without_upscaling() {
        for format in [ImageFormat::Jpeg, ImageFormat::Png, ImageFormat::WebP] {
            let bytes = fixture(768, 384, format);
            let image = as_thumbnail(decode(&bytes, format).unwrap());
            assert_eq!(image.size, [384, 192]);
            assert_eq!(image.pixels.len(), 384 * 192);
        }
        let png = fixture(8, 16, ImageFormat::Png);
        let small = as_thumbnail(decode(&png, ImageFormat::Png).unwrap());
        assert_eq!(small.size, [8, 16]);
        assert!(decode(&png, ImageFormat::Jpeg).is_none());
        assert!(
            decode(
                &fixture(MAX_EDGE + 1, 1, ImageFormat::Png),
                ImageFormat::Png
            )
            .is_none()
        );
        assert!(decode(&vec![0; MAX_BYTES + 1], ImageFormat::Png).is_none());
        assert!(fits(2048, 2048, MAX_RASTER));
        assert!(!fits(2048, 2049, 1));
        assert!(!fits(2048, 2048, MAX_RASTER + 1));
        assert!(!fits(0, 1, 1));
    }

    #[test]
    fn only_the_thumbnail_path_reduces_an_album_image() {
        let jpeg = fixture(800, 800, ImageFormat::Jpeg);
        let album = decode(&jpeg, ImageFormat::Jpeg).unwrap();
        assert_eq!((album.width(), album.height()), (800, 800));
        assert_eq!(as_thumbnail(album).size, [384, 384]);
    }
}
