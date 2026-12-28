use url::Url;

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Share {
    Song(String),
    Album(String),
    Singer(String),
    Playlist(i64),
}

const BASE: &str = "https://y.qq.com/n/ryqq";

fn valid_mid(mid: &str) -> bool {
    (1..=64).contains(&mid.len()) && mid.bytes().all(|b| b.is_ascii_alphanumeric())
}

fn is_separator(c: char) -> bool {
    c.is_whitespace() || "，。！？；：、…“”‘’（）【】《》〈〉「」『』〔〕［］".contains(c)
}

fn playlist(id: &str) -> Option<Share> {
    if !id.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    id.parse::<i64>()
        .ok()
        .filter(|&value| value > 0)
        .map(Share::Playlist)
}

// 仅指定的移动详情页从查询串读取标识。重复键、转义键均不猜测，
// 也不解码值或从嵌套链接中继续查找。
fn detail_id<'a>(query: &'a str, key: &str) -> Option<&'a str> {
    let mut found = None;
    for field in query.split('&') {
        let (name, value) = field.split_once('=').unwrap_or((field, ""));
        if name.contains('%') {
            return None;
        }
        if name.eq_ignore_ascii_case(key) && found.replace(value).is_some() {
            return None;
        }
    }
    found
}

fn parse_candidate(candidate: &str) -> Option<Share> {
    // 支持从聊天记录或 Markdown 复制的链接。只处理链接外的排版字符。
    let candidate = candidate.trim_matches(['\u{feff}', '\u{200b}', '`']);
    let candidate = candidate
        .strip_prefix('[')
        .and_then(|s| s.split_once("]("))
        .filter(|(label, _)| !label.contains("://"))
        .map_or(candidate, |(_, link)| link);
    let candidate = candidate
        .strip_suffix("(来自@QQ音乐)")
        .unwrap_or(candidate)
        .trim_start_matches(|c: char| {
            matches!(c, '\u{3400}'..='\u{9fff}') || "([{<\"':".contains(c)
        })
        .trim_end_matches(|c: char| ")]}>\"'.,!;:".contains(c));

    let candidate = candidate.split('#').next()?;
    let (raw, query) = candidate.split_once('?').unwrap_or((candidate, ""));
    let (scheme, rest) = raw.split_once("://")?;

    if !scheme.eq_ignore_ascii_case("https") {
        return None;
    }

    let (authority, raw_path) = rest.split_once('/')?;
    let parsed = Url::parse(raw).ok()?;
    let host = parsed.host_str()?;

    // 对照原始文本，拒绝用户信息、显式端口、主机转义及路径规范化。
    if !authority.eq_ignore_ascii_case(host)
        || parsed.path().strip_prefix('/')? != raw_path
        || raw_path.contains(['%', '\\'])
    {
        return None;
    }

    // 歌曲的数字 songid 与 MID 属于不同的标识，不能互相替代。
    match (host, parsed.path()) {
        ("i.y.qq.com", "/v8/playsong.html" | "/n2/m/share/details/song.html")
        | ("i2.y.qq.com", "/n3/qqmusic-page/song/index.html")
        | ("y.qq.com", "/n/m/detail/song/index.html") => {
            let mid = detail_id(query, "songmid")?;
            return valid_mid(mid).then(|| Share::Song(mid.to_owned()));
        }
        ("i.y.qq.com", "/n2/m/share/details/taoge.html")
        | ("i2.y.qq.com", "/n3/qqmusic-page/playlist/index.html")
        | ("y.qq.com", "/n/m/detail/taoge/index.html") => {
            return playlist(detail_id(query, "id")?);
        }
        _ => {}
    }

    // 直达路径只使用路径中的标识，忽略所有附带参数。
    let (route, id) = parsed.path().rsplit_once('/')?;
    match (host, route) {
        ("y.qq.com", "/n/ryqq/songDetail" | "/n/ryqq_v2/songDetail")
        | ("i2.y.qq.com", "/a/song") => valid_mid(id).then(|| Share::Song(id.to_owned())),
        ("y.qq.com", "/n/ryqq/albumDetail" | "/n/ryqq_v2/albumDetail")
        | ("i2.y.qq.com", "/a/album") => valid_mid(id).then(|| Share::Album(id.to_owned())),
        ("y.qq.com", "/n/ryqq/singer" | "/n/ryqq_v2/singer") | ("i2.y.qq.com", "/a/singer") => {
            valid_mid(id).then(|| Share::Singer(id.to_owned()))
        }
        ("y.qq.com", "/n/ryqq/playlist" | "/n/ryqq_v2/playlist")
        | ("i2.y.qq.com", "/a/playlist") => playlist(id),
        ("y.qq.com", "/n/yqq/song") => {
            let mid = id.strip_suffix(".html")?;
            valid_mid(mid).then(|| Share::Song(mid.to_owned()))
        }
        ("y.qq.com", "/n/yqq/playlist") => playlist(id.strip_suffix(".html")?),
        _ => None,
    }
}

/// 以第一个官方链接确定资源类型。允许附带其他类型的链接或重复分享，
/// 同一类型指向多个不同资源时不擅自选择。
pub fn parse(input: &str) -> Option<Share> {
    let mut links = input.split(is_separator).filter_map(parse_candidate);
    let first = links.next()?;
    for other in links {
        if std::mem::discriminant(&first) == std::mem::discriminant(&other) && first != other {
            return None;
        }
    }
    Some(first)
}

impl Share {
    pub fn parse(input: &str) -> Option<Self> {
        parse(input)
    }

    /// 生成不含跟踪参数的官方链接。
    /// 手动构造的无效标识返回空字符串。
    pub fn url(&self) -> String {
        match self {
            Self::Song(mid) if valid_mid(mid) => {
                format!("{BASE}/songDetail/{mid}")
            }
            Self::Album(mid) if valid_mid(mid) => {
                format!("{BASE}/albumDetail/{mid}")
            }
            Self::Singer(mid) if valid_mid(mid) => {
                format!("{BASE}/singer/{mid}")
            }
            Self::Playlist(id) if *id > 0 => {
                format!("{BASE}/playlist/{id}")
            }
            _ => String::new(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MID: &str = "0039MnYb0qxYhV";

    #[test]
    fn accepts_all_official_routes() {
        let cases = [
            ("songDetail", "song", Share::Song(MID.into())),
            ("albumDetail", "album", Share::Album(MID.into())),
            ("singer", "singer", Share::Singer(MID.into())),
            ("playlist", "playlist", Share::Playlist(123456)),
        ];

        for (web, h5, expected) in cases {
            let id = if web == "playlist" { "123456" } else { MID };
            let canonical = format!("{BASE}/{web}/{id}");
            let mobile = format!("https://i2.y.qq.com/a/{h5}/{id}");

            assert_eq!(parse(&canonical), Some(expected.clone()));
            assert_eq!(
                parse(&format!("{BASE}_v2/{web}/{id}")),
                Some(expected.clone())
            );
            assert_eq!(parse(&mobile), Some(expected.clone()));
            assert_eq!(expected.url(), canonical);
            assert_eq!(Share::parse(&expected.url()), Some(expected));
        }
    }

    #[test]
    fn accepts_chinese_share_text_and_punctuation() {
        let cases = [
            "分享歌曲：https://y.qq.com/n/ryqq/songDetail/Ab123，快来听听！",
            "推荐这首歌（https://i2.y.qq.com/a/song/Ab123）。",
            "《歌曲》“https://i2.y.qq.com/a/song/Ab123”",
            "分享给你https://y.qq.com/n/ryqq/songDetail/Ab123！",
            "  (https://i2.y.qq.com/a/song/Ab123).  ",
            "【分享】\nhttps://i2.y.qq.com/a/song/Ab123",
            "\u{feff}`https://i2.y.qq.com/a/song/Ab123`\u{200b}",
            "[QQ音乐](https://i2.y.qq.com/a/song/Ab123)",
            "分享歌曲:https://i2.y.qq.com/a/song/Ab123(来自@QQ音乐)",
            "HTTPS://Y.QQ.COM/n/ryqq/songDetail/Ab123",
        ];

        for input in cases {
            assert_eq!(parse(input), Some(Share::Song("Ab123".into())), "{input}");
        }
    }

    #[test]
    fn canonicalizes_mobile_and_legacy_links_without_mixing_id_types() {
        for input in [
            "https://i.y.qq.com/v8/playsong.html?songid=123&songmid=00Ab3",
            "https://i.y.qq.com/n2/m/share/details/song.html?songmid=00Ab3#player",
            "https://i2.y.qq.com/n3/qqmusic-page/song/index.html?songmid=00Ab3&songid=42",
            "https://y.qq.com/n/m/detail/song/index.html?from=share&songMid=00Ab3",
            "https://y.qq.com/n/yqq/song/00Ab3.html?from=share",
        ] {
            assert_eq!(
                parse(input).unwrap().url(),
                format!("{BASE}/songDetail/00Ab3")
            );
        }
        for input in [
            "https://i.y.qq.com/n2/m/share/details/taoge.html?id=0042&from=share",
            "https://i2.y.qq.com/n3/qqmusic-page/playlist/index.html?from=share&id=42",
            "歌单：https://y.qq.com/n/m/detail/taoge/index.html?id=42#list",
            "https://y.qq.com/n/yqq/playlist/42.html",
        ] {
            assert_eq!(parse(input), Some(Share::Playlist(42)), "{input}");
        }
    }

    #[test]
    fn rejects_missing_ambiguous_and_nested_mobile_ids() {
        for input in [
            "https://i.y.qq.com/v8/playsong.html?songid=123",
            "https://i.y.qq.com/v8/playsong.html?songmid=A&songMid=B",
            "https://i.y.qq.com/v8/playsong.html?songmid=A&%73ongmid=B",
            "https://i.y.qq.com/v8/playsong.html?songmid=%41",
            "https://i.y.qq.com/v8/playsong.html#?songmid=A",
            "https://i.y.qq.com/v8/playsong.html?next=https://y.qq.com/?songmid=A",
            "https://i.y.qq.com/n2/m/share/details/taoge.html?id=Ab3",
            "https://y.qq.com/n/m/detail/taoge/index.html?id=42&id=84",
            "https://y.qq.com/n/m/detail/taoge/index.html?id=+42",
            "https://i.y.qq.com/other?songmid=A",
            "https://c.y.qq.com/base/fcgi-bin/u?__=short&songmid=A",
            "https://i.y.qq.com:443/v8/playsong.html?songmid=A",
            "https://i2.y.qq.com/a/song/Ab\u{200b}123",
        ] {
            assert_eq!(parse(input), None, "{input}");
        }
    }

    #[test]
    fn removes_tracking_parameters_and_fragments() {
        let input = "https://i2.y.qq.com/a/song/Ab123?source=share&from=test%20x#player";
        let share = parse(input).unwrap();

        assert_eq!(share, Share::Song("Ab123".into()));
        assert_eq!(share.url(), "https://y.qq.com/n/ryqq/songDetail/Ab123");

        assert_eq!(
            parse("https://y.qq.com/n/ryqq/playlist/00123?foo=bar#abc"),
            Some(Share::Playlist(123))
        );
    }

    #[test]
    fn rejects_untrusted_origins_and_authorities() {
        let cases = [
            "http://y.qq.com/n/ryqq/songDetail/Ab123",
            "//y.qq.com/n/ryqq/songDetail/Ab123",
            "https://evil.example/n/ryqq/songDetail/Ab123",
            "https://y.qq.com.evil.example/n/ryqq/songDetail/Ab123",
            "https://evil-y.qq.com/n/ryqq/songDetail/Ab123",
            "https://y.qq.com./n/ryqq/songDetail/Ab123",
            "https://user@y.qq.com/n/ryqq/songDetail/Ab123",
            "https://user:pass@y.qq.com/n/ryqq/songDetail/Ab123",
            "https://@y.qq.com/n/ryqq/songDetail/Ab123",
            "https://y.qq.com@evil.example/n/ryqq/songDetail/Ab123",
            "https://y.qq.com:443/n/ryqq/songDetail/Ab123",
            "https://y.qq.com:8080/n/ryqq/songDetail/Ab123",
            "https://%79.qq.com/n/ryqq/songDetail/Ab123",
            "https://y%2Eqq.com/n/ryqq/songDetail/Ab123",
            "https://evil.example/?next=https://y.qq.com/n/ryqq/songDetail/Ab123",
            "https://evil.example/https://i2.y.qq.com/a/song/Ab123",
            "abchttps://y.qq.com/n/ryqq/songDetail/Ab123",
            "javascript:https://i2.y.qq.com/a/song/Ab123",
        ];

        for input in cases {
            assert_eq!(parse(input), None, "{input}");
        }
    }

    #[test]
    fn rejects_escaped_and_normalized_paths() {
        let cases = [
            "https://y.qq.com/n/ryqq/songDetail/%41b123",
            "https://y.qq.com/n/ryqq/songDetail/Ab%2F123",
            "https://y.qq.com/n/ryqq/%73ongDetail/Ab123",
            "https://y.qq.com/n/ryqq/./songDetail/Ab123",
            "https://y.qq.com/n/ryqq/other/../songDetail/Ab123",
            "https://y.qq.com/n/ryqq/other/%2e%2e/songDetail/Ab123",
            "https://y.qq.com/n/ryqq/songDetail/Ab123/../Cd456",
            "https://y.qq.com/n/ryqq/songDetail/Ab123/..",
            "https://y.qq.com/n/ryqq//songDetail/Ab123",
            "https://y.qq.com/n/ryqq/songDetail/Ab123/extra",
            "https://y.qq.com/n/ryqq/songDetail/Ab123/",
            r"https://y.qq.com\n\ryqq\songDetail\Ab123",
            r"https://i2.y.qq.com/a/song\Ab123",
            "https://i2.y.qq.com/a/song/Ab123%00",
        ];

        for input in cases {
            assert_eq!(parse(input), None, "{input}");
        }
    }

    #[test]
    fn rejects_invalid_routes_and_identifiers() {
        let cases = [
            "",
            "普通分享文案",
            "https://y.qq.com/",
            "https://y.qq.com/a/song/Ab123",
            "https://i2.y.qq.com/n/ryqq/songDetail/Ab123",
            "https://y.qq.com/n/ryqq/song/Ab123",
            "https://i2.y.qq.com/a/songDetail/Ab123",
            "https://i2.y.qq.com/a/Song/Ab123",
            "https://i2.y.qq.com/a/song/",
            "https://i2.y.qq.com/a/song/?mid=Ab123",
            "https://i2.y.qq.com/a/song/中文",
            "https://i2.y.qq.com/a/song/Ab-123",
            "https://i2.y.qq.com/a/song/Ab_123",
            "https://i2.y.qq.com/a/song/Ab.123",
            "https://i2.y.qq.com/a/song/Ab@123",
            "https://i2.y.qq.com/a/playlist/",
            "https://i2.y.qq.com/a/playlist/0",
            "https://i2.y.qq.com/a/playlist/-1",
            "https://i2.y.qq.com/a/playlist/+1",
            "https://i2.y.qq.com/a/playlist/12a",
            "https://i2.y.qq.com/a/playlist/１２３",
            "https://i2.y.qq.com/a/playlist/9223372036854775808",
        ];

        for input in cases {
            assert_eq!(parse(input), None, "{input}");
        }
    }

    #[test]
    fn accepts_largest_playlist_id() {
        assert_eq!(
            parse("https://i2.y.qq.com/a/playlist/9223372036854775807"),
            Some(Share::Playlist(i64::MAX))
        );
    }

    #[test]
    fn selects_first_valid_share() {
        let input = "https://evil.example/a/song/Fake \
                     https://i2.y.qq.com/a/album/Ab123 \
                     https://i2.y.qq.com/a/song/Cd456";

        assert_eq!(parse(input), Some(Share::Album("Ab123".into())));
    }

    #[test]
    fn distinguishes_duplicate_links_from_conflicting_pastes() {
        let link = "https://i2.y.qq.com/a/playlist/0012";
        assert_eq!(
            parse(&format!("{link}，{BASE}/playlist/12?from=x")),
            Some(Share::Playlist(12))
        );
        assert_eq!(parse(&format!("{link}\n{BASE}/playlist/13")), None);
        assert_eq!(
            parse(&format!("{BASE}/songDetail/A {BASE}/songDetail/B")),
            None
        );
    }

    #[test]
    fn invalid_manual_values_cannot_generate_links() {
        let cases = [
            Share::Song(String::new()),
            Share::Song("../other".into()),
            Share::Album("abc?tracking=1".into()),
            Share::Singer("abc#fragment".into()),
            Share::Song("https://evil.example".into()),
            Share::Playlist(0),
            Share::Playlist(-1),
        ];

        for share in cases {
            assert!(share.url().is_empty());
        }
    }
}
