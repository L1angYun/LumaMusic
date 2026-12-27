//! One explicit personal QQ Music Skills query per user action.
//! https://github.com/tencentmusic/qqmusic-skills/tree/main/qqmusic
use crate::{
    qq_report::{self, Period},
    qq_share::Share,
    qqmeta::Hit,
};
use serde_json::{Value, json};
use std::{
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use ureq::{
    Agent, Body,
    http::{HeaderValue, Response},
};
use zeroize::Zeroizing;

const VERSION: &str = "0.0.5";
const MAX_BODY: u64 = 2 * 1024 * 1024;
const MAX_ROWS: usize = 500;
const INVALID_KEY: &str = "请输入以 qmk- 开头的个人 QQ 音乐 Skills Key";
pub(crate) const AUTH_ERROR: &str = "个人授权无效或权限不足，请检查 QQ 音乐 Skills Key";
const INVALID_DATA: &str = "QQ 音乐助手返回的数据不完整或过大";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Devices {
    All,
    Pc,
    Mobile,
    Standard,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Request {
    Search(String, u32),
    SearchLists(String, u32),
    Charts,
    Chart(i32, u32),
    Daily,
    Radio,
    Playlist(i64, u32),
    Report(Period, Devices),
}

#[derive(Clone, Debug)]
pub struct Collection {
    pub name: String,
    pub subtitle: String,
    pub request: Request,
}

pub struct Answer {
    pub day_seconds: Option<u32>,
    pub heading: String,
    pub detail: String,
    pub songs: Vec<Hit>,
    pub collections: Vec<Collection>,
    pub more: bool,
}

// The bearer and the request gate are shared by all workers for this session.
// A busy worker or cooldown rejects additional actions instead of queuing them.
#[derive(Clone)]
pub struct Client {
    bearer: Arc<Zeroizing<String>>,
    agent: Agent,
    next: Arc<Mutex<Instant>>,
}

fn bearer(key: &str) -> Result<Zeroizing<String>, String> {
    let key = key.trim();
    let token = key.strip_prefix("qmk-").ok_or(INVALID_KEY)?;
    let content = token.trim_end_matches('=');
    if content.is_empty()
        || key.len() > 512
        || !content
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-._~+/".contains(&b))
    {
        return Err(INVALID_KEY.into());
    }
    Ok(Zeroizing::new(format!("Bearer {key}")))
}

fn authorization(bearer: &str) -> Result<HeaderValue, String> {
    let mut header = HeaderValue::from_bytes(bearer.as_bytes()).map_err(|_| INVALID_KEY)?;
    header.set_sensitive(true);
    Ok(header)
}

impl Client {
    pub fn new(key: &str) -> Result<Self, String> {
        let bearer = Arc::new(bearer(key)?);
        let agent = Agent::config_builder()
            .https_only(true)
            .proxy(None)
            .max_redirects(0)
            .http_status_as_error(false)
            .timeout_connect(Some(Duration::from_secs(6)))
            .timeout_global(Some(Duration::from_secs(15)))
            .max_response_header_size(32 * 1024)
            .build()
            .into();
        Ok(Self {
            bearer,
            agent,
            next: Arc::new(Mutex::new(Instant::now())),
        })
    }

    pub fn query(&self, request: &Request) -> Result<Answer, String> {
        let (url, payload) = request.payload()?;
        let mut next = self.next.try_lock().map_err(|_| "请等待上一次查询结束")?;
        let now = Instant::now();
        if now < *next {
            let wait = (*next - now).as_secs() + 1;
            return Err(format!("查询过于频繁，请在 {wait} 秒后重试"));
        }
        *next = now + Duration::from_secs(1);
        let response = self
            .agent
            .post(url)
            .header("Authorization", authorization(&self.bearer)?)
            .header("Accept", "application/json")
            .header("Accept-Encoding", "identity")
            .header("Content-Type", "application/json")
            .send_json(payload)
            .map_err(|e| match e {
                ureq::Error::Timeout(_) => "QQ 音乐助手查询超时，请稍后重试",
                _ => "无法连接 QQ 音乐助手，请检查网络",
            })?;
        read_response(request, response, &mut next)
    }
}

impl Request {
    // No user input can participate in selecting the destination or the path.
    fn payload(&self) -> Result<(&'static str, Value), String> {
        let (url, params) = match self {
            Self::Search(_, page)
            | Self::SearchLists(_, page)
            | Self::Chart(_, page)
            | Self::Playlist(_, page)
                if *page > i32::MAX as u32 =>
            {
                return Err("查询页码超出范围".into());
            }
            Self::Search(text, page) | Self::SearchLists(text, page) => {
                let keyword = text.trim();
                if keyword.is_empty()
                    || keyword.chars().count() > 128
                    || keyword.chars().any(char::is_control)
                {
                    return Err("请输入 1 到 128 个字符的搜索词".into());
                }
                let kind = if matches!(self, Self::SearchLists(..)) {
                    "2"
                } else {
                    "0"
                };
                (
                    "https://a.y.qq.com/discover/search",
                    json!({"keyword":keyword, "type":kind, "page":page}),
                )
            }
            Self::Charts => ("https://a.y.qq.com/charts", json!({})),
            Self::Chart(id, page) => {
                if *id <= 0 {
                    return Err("无效的 QQ 音乐榜单 ID".into());
                }
                (
                    "https://a.y.qq.com/charts/detail",
                    json!({"topId":id, "page":page}),
                )
            }
            Self::Daily => ("https://a.y.qq.com/discover/daily-mix", json!({})),
            Self::Radio => ("https://a.y.qq.com/discover/radio", json!({})),
            Self::Playlist(id, page) => {
                if *id <= 0 {
                    return Err("请输入有效的 QQ 音乐歌单 ID".into());
                }
                (
                    "https://a.y.qq.com/playlists/detail",
                    json!({"dissId":id, "page":page}),
                )
            }
            Self::Report(period, devices) => {
                let time = match period {
                    Period::Day => "d",
                    Period::Week => "w",
                    Period::Month => "m",
                };
                let list: &[i32] = match devices {
                    Devices::All => &[1, 2, 3],
                    Devices::Pc => &[2],
                    Devices::Mobile => &[1],
                    Devices::Standard => &[1, 3],
                };
                (
                    "https://a.y.qq.com/me/report",
                    json!({"timeKey":time, "deviceList":list}),
                )
            }
        };
        Ok((
            url,
            json!({"params":params, "comm":{"skill_version":VERSION}}),
        ))
    }
}

fn read_response(
    request: &Request,
    mut response: Response<Body>,
    next: &mut Instant,
) -> Result<Answer, String> {
    match response.status().as_u16() {
        200 => {}
        300..=399 => return Err("QQ 音乐助手返回了重定向，已取消请求".into()),
        401 | 403 => return Err(AUTH_ERROR.into()),
        429 => {
            let seconds = response
                .headers()
                .get("Retry-After")
                .and_then(|v| v.to_str().ok()?.parse::<u64>().ok())
                .unwrap_or(30)
                .clamp(1, 86400);
            *next = Instant::now() + Duration::from_secs(seconds);
            return Err(format!("QQ 音乐助手已限流，请在 {seconds} 秒后重试"));
        }
        _ => return Err("QQ 音乐助手服务暂不可用，请稍后重试".into()),
    }
    let doc: Value = response
        .body_mut()
        .with_config()
        .limit(MAX_BODY)
        .read_json()
        .map_err(|_| INVALID_DATA)?;
    // Some successful Skills responses omit both status codes. Never surface
    // a remote error body, message or trace, even if the HTTP status was 200.
    let mut failed = false;
    for field in ["ret", "sub_ret"] {
        let code = &doc[field];
        if code.is_null() || code.as_i64() == Some(0) || code.as_str() == Some("0") {
            continue;
        }
        if code.as_i64() == Some(429) || code.as_str() == Some("429") {
            *next = Instant::now() + Duration::from_secs(30);
            return Err("QQ 音乐助手已限流，请在 30 秒后重试".into());
        }
        failed = true;
    }
    if failed {
        return Err("QQ 音乐助手未能完成查询，请检查个人授权或稍后重试".into());
    }
    answer(request, &doc)
}

fn label(value: &Value) -> Option<&str> {
    let s = value.as_str()?.trim();
    (!s.is_empty()
        && s.len() <= 1024
        && !s.chars().any(|c| {
            c.is_control() || matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
        }))
    .then_some(s)
}

fn song(item: &Value) -> Option<Hit> {
    // Keep only a bare MID. The UI constructs a canonical official link
    // through Share::Song, without forwarding any server-supplied URL.
    let mid = match item["songMid"].as_str() {
        Some(id) if !id.is_empty() => {
            if id.len() > 64 || !id.bytes().all(|b| b.is_ascii_alphanumeric()) {
                return None;
            }
            id.to_owned()
        }
        _ => match Share::parse(label(&item["songH5Url"])?)? {
            Share::Song(mid) => mid,
            _ => return None,
        },
    };
    Some(Hit {
        numeric_id: None,
        mid,
        title: label(&item["songName"])?.to_owned(),
        artist: label(&item["singerName"]).unwrap_or_default().to_owned(),
        album: String::new(),
    })
}

fn rows(value: &Value) -> Result<&[Value], String> {
    value
        .as_array()
        .filter(|a| a.len() <= MAX_ROWS)
        .map(Vec::as_slice)
        .ok_or_else(|| INVALID_DATA.into())
}

fn collection_label(value: &Value) -> Option<&str> {
    label(value).filter(|s| s.chars().count() <= 96 && !s.contains("://") && !s.starts_with("//"))
}

fn positive_id(value: &Value) -> Option<i64> {
    let id = match value.as_str() {
        Some(s) if s.len() <= 19 && s.bytes().all(|b| b.is_ascii_digit()) => s.parse().ok()?,
        _ => value.as_i64()?,
    };
    (id > 0).then_some(id)
}

fn playlist(item: &Value) -> Option<Collection> {
    Some(Collection {
        name: collection_label(&item["dissName"])?.into(),
        subtitle: collection_label(&item["creatorName"])
            .unwrap_or_default()
            .into(),
        request: Request::Playlist(positive_id(&item["dissId"])?, 0),
    })
}

fn chart(item: &Value, group: &str) -> Option<Collection> {
    let id = i32::try_from(positive_id(&item["topId"])?).ok()?;
    Some(Collection {
        name: collection_label(&item["topName"])?.into(),
        subtitle: group.into(),
        request: Request::Chart(id, 0),
    })
}

fn has_more(doc: &Value, page: Option<u32>) -> bool {
    page.is_some_and(|n| n < i32::MAX as u32) && doc["hasMore"] == true
}

fn answer(request: &Request, doc: &Value) -> Result<Answer, String> {
    let expected = match request {
        Request::Chart(id, _) => Some(("topId", i64::from(*id))),
        Request::Playlist(id, _) => Some(("dissId", *id)),
        _ => None,
    };
    if let Some((field, id)) = expected
        && let Some(actual) = doc.get(field)
        && positive_id(actual) != Some(id)
    {
        return Err(INVALID_DATA.into());
    }
    let (heading, field, page) = match request {
        Request::Report(period, _) => {
            let report = qq_report::parse(doc, *period)?;
            if report.songs.len() > MAX_ROWS {
                return Err(INVALID_DATA.into());
            }
            let detail = if report.secondary.is_empty() {
                report.primary
            } else {
                format!("{} · {}", report.primary, report.secondary)
            };
            return Ok(Answer {
                day_seconds: report.day_seconds,
                heading: report.heading,
                detail,
                songs: report.songs,
                collections: Vec::new(),
                more: false,
            });
        }
        Request::SearchLists(_, page) => {
            let items = rows(&doc["playlists"])?;
            let collections: Vec<_> = items.iter().filter_map(playlist).collect();
            if !items.is_empty() && collections.is_empty() {
                return Err(INVALID_DATA.into());
            }
            return Ok(Answer {
                day_seconds: None,
                heading: "歌单搜索".into(),
                detail: format!(
                    "第 {} 页 · {} 个歌单",
                    u64::from(*page) + 1,
                    collections.len()
                ),
                songs: Vec::new(),
                collections,
                more: has_more(doc, Some(*page)),
            });
        }
        Request::Charts => {
            let mut collections = Vec::new();
            let mut count = 0;
            for group in rows(&doc["groupList"])? {
                let items = rows(&group["groupTopList"])?;
                // Count all raw entries across groups, including invalid rows.
                count += items.len();
                if count > MAX_ROWS {
                    return Err(INVALID_DATA.into());
                }
                let name = collection_label(&group["groupName"]).unwrap_or_default();
                collections.extend(items.iter().filter_map(|item| chart(item, name)));
            }
            if count > 0 && collections.is_empty() {
                return Err(INVALID_DATA.into());
            }
            return Ok(Answer {
                day_seconds: None,
                heading: "音乐榜单".into(),
                detail: format!("{} 个榜单", collections.len()),
                songs: Vec::new(),
                collections,
                more: false,
            });
        }
        Request::Search(_, page) => ("搜索结果", "songs", Some(*page)),
        Request::Daily => ("每日推荐", "songlist", None),
        Request::Radio => ("猜你喜欢", "songlist", None),
        Request::Playlist(_, page) => (
            collection_label(&doc["dissName"]).unwrap_or("歌单详情"),
            "trackList",
            Some(*page),
        ),
        Request::Chart(_, page) => (
            collection_label(&doc["topName"]).unwrap_or("榜单详情"),
            "trackList",
            Some(*page),
        ),
    };
    let rows = rows(&doc[field])?;
    let songs: Vec<_> = rows.iter().filter_map(song).collect();
    if !rows.is_empty() && songs.is_empty() {
        return Err(INVALID_DATA.into());
    }
    let count = songs.len();
    let detail = match page {
        Some(page) => format!("第 {} 页 · {count} 首", u64::from(page) + 1),
        None => format!("{count} 首歌曲"),
    };
    Ok(Answer {
        day_seconds: None,
        heading: heading.into(),
        detail,
        songs,
        collections: Vec::new(),
        more: has_more(doc, page),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    // Exercise all decoding paths with synthetic in-memory bodies. No HTTP
    // client, operating system account, API key or remote request is needed.
    fn fixture(request: Request, doc: Value) -> Result<Answer, String> {
        let response = Response::new(Body::builder().data(doc.to_string()));
        read_response(&request, response, &mut Instant::now())
    }

    #[test]
    fn bearer_is_sensitive_and_never_part_of_the_payload() {
        for bad in [
            "",
            "qmk-",
            "qmk-==",
            "other-example",
            "qmk-a b",
            "qmk-a\r\nX:b",
        ] {
            assert!(bearer(bad).is_err());
        }
        assert!(bearer(&format!("qmk-{}", "X".repeat(512))).is_err());
        let token = bearer(" qmk-example_ONLY-01 ").unwrap();
        let header = authorization(&token).unwrap();
        assert_eq!(header.as_bytes(), b"Bearer qmk-example_ONLY-01");
        assert!(header.is_sensitive());
        assert!(!format!("{header:?}").contains("example_ONLY"));
        let (url, body) = Request::Search(" 测试 ".into(), 0).payload().unwrap();
        assert_eq!(url, "https://a.y.qq.com/discover/search");
        assert_eq!(
            body,
            json!({
                "params":{"keyword":"测试","page":0,"type":"0"},
                "comm":{"skill_version":"0.0.5"}
            })
        );
    }

    #[test]
    fn endpoints_have_fixed_destinations_and_bounds() {
        for (request, path, params) in [
            (Request::Daily, "/discover/daily-mix", json!({})),
            (Request::Radio, "/discover/radio", json!({})),
            (Request::Charts, "/charts", json!({})),
            (
                Request::Chart(i32::MAX, 1),
                "/charts/detail",
                json!({"topId":i32::MAX, "page":1}),
            ),
            (
                Request::SearchLists(" 测试 ".into(), 2),
                "/discover/search",
                json!({"keyword":"测试", "type":"2", "page":2}),
            ),
            (
                Request::Playlist(i64::MAX, 0),
                "/playlists/detail",
                json!({"dissId":i64::MAX, "page":0}),
            ),
        ] {
            let (url, body) = request.payload().unwrap();
            assert_eq!(url, format!("https://a.y.qq.com{path}"));
            assert_eq!(body["params"], params);
            assert_eq!(body["comm"]["skill_version"], "0.0.5");
        }
        for request in [
            Request::Search(" ".into(), 0),
            Request::Search("词".repeat(129), 0),
            Request::Search("词".into(), u32::MAX),
            Request::SearchLists("词\n词".into(), 0),
            Request::SearchLists(" ".into(), 0),
            Request::SearchLists("词".repeat(129), 0),
            Request::SearchLists("词".into(), i32::MAX as u32 + 1),
            Request::Chart(-1, 0),
            Request::Chart(0, 0),
            Request::Chart(1, i32::MAX as u32 + 1),
            Request::Playlist(0, 0),
            Request::Playlist(-1, 0),
            Request::Playlist(123, u32::MAX),
        ] {
            assert!(request.payload().is_err());
        }
    }

    #[test]
    fn playlist_search_keeps_typed_ids_and_short_plain_labels() {
        let doc = json!({
            "hasMore":true,
            "playlists":[
                {"dissId":42,"dissName":" 合成甲 ","creatorName":"作者","dissDesc":"https://other.invalid/"},
                {"dissId":i64::MAX.to_string(),"dissName":"乙","creatorName":"换\n行"},
                {"dissId":"9223372036854775808","dissName":"溢出"},
                {"dissId":"1/2","dissName":"路径"},
                {"dissId":"+123","dissName":"符号"},
                {"dissId":0,"dissName":"零"},
                {"dissId":1.5,"dissName":"小数"},
                {"dissId":3,"dissName":"甲\u{202e}乙"},
                {"dissId":4,"dissName":"长".repeat(97)},
                {"dissId":5,"dissName":"https://other.invalid/"}
            ]
        });
        let a = fixture(Request::SearchLists("词".into(), 1), doc.clone()).unwrap();
        assert!(a.more && a.songs.is_empty() && a.day_seconds.is_none());
        assert_eq!(a.collections.len(), 2);
        assert_eq!(a.collections[0].name, "合成甲");
        assert_eq!(a.collections[0].subtitle, "作者");
        assert_eq!(a.collections[0].request, Request::Playlist(42, 0));
        assert_eq!(a.collections[1].request, Request::Playlist(i64::MAX, 0));
        assert!(a.collections[1].subtitle.is_empty());
        let last = fixture(Request::SearchLists("词".into(), i32::MAX as u32), doc).unwrap();
        assert!(!last.more);
    }

    #[test]
    fn charts_keep_groups_and_open_only_the_selected_detail() {
        let a = fixture(Request::Charts, json!({
            "hasMore":true,
            "groupList":[
                {"groupName":"甲组","groupTopList":[
                    {"topId":10,"topName":"榜一","songList":[{"songMid":"A","songName":"摘要"}]},
                    {"topId":"2147483648","topName":"溢出"},
                    {"topId":-1,"topName":"负数"},
                    {"topId":"20","topName":"榜二"}
                ]},
                {"groupName":"乙组","groupTopList":[{"topId":30,"topName":"榜三"}]}
            ]
        })).unwrap();
        assert!(!a.more && a.songs.is_empty() && a.day_seconds.is_none());
        assert_eq!(a.collections.len(), 3);
        for (row, (name, group, id)) in a.collections.iter().zip([
            ("榜一", "甲组", 10),
            ("榜二", "甲组", 20),
            ("榜三", "乙组", 30),
        ]) {
            assert_eq!(row.name, name);
            assert_eq!(row.subtitle, group);
            assert_eq!(row.request, Request::Chart(id, 0));
        }
        let detail = json!({
            "topName":"榜二","topId":20,"hasMore":true,
            "trackList":[{"songMid":"B01","songName":"合成曲","singerName":"乙"}]
        });
        let b = fixture(a.collections[1].request.clone(), detail.clone()).unwrap();
        assert_eq!(b.heading, "榜二");
        assert_eq!(b.songs[0].mid, "B01");
        assert!(b.more && b.collections.is_empty());
        let last = fixture(Request::Chart(20, i32::MAX as u32), detail).unwrap();
        assert!(!last.more);
    }

    #[test]
    fn collection_limits_cover_all_groups_before_filtering() {
        let search = Request::SearchLists("词".into(), 0);
        for doc in [
            json!({"songs":[]}),
            json!({"playlists":[{"dissId":"0","dissName":"零"}]}),
            json!({"playlists":vec![json!({"dissId":1,"dissName":"甲"});MAX_ROWS+1]}),
        ] {
            assert!(fixture(search.clone(), doc).is_err());
        }
        for doc in [
            json!({"groupList":[{}]}),
            json!({"groupList":[{"groupTopList":[{}]}]}),
            json!({"groupList":vec![json!({"groupTopList":[]});MAX_ROWS+1]}),
            json!({"groupList":[
                {"groupTopList":vec![Value::Null;MAX_ROWS]},
                {"groupTopList":[{"topId":1,"topName":"甲"}]}
            ]}),
        ] {
            assert!(fixture(Request::Charts, doc).is_err());
        }
        assert!(
            fixture(Request::Charts, json!({"groupList":[]}))
                .unwrap()
                .collections
                .is_empty()
        );
        assert!(
            fixture(search, json!({"playlists":[]}))
                .unwrap()
                .collections
                .is_empty()
        );
    }

    #[test]
    fn periods_devices_and_legitimate_zeroes() {
        for (period, key, devices, list) in [
            (Period::Day, "d", Devices::All, json!([1, 2, 3])),
            (Period::Week, "w", Devices::Pc, json!([2])),
            (Period::Month, "m", Devices::Mobile, json!([1])),
            (Period::Day, "d", Devices::Standard, json!([1, 3])),
        ] {
            let (url, body) = Request::Report(period, devices).payload().unwrap();
            assert_eq!(url, "https://a.y.qq.com/me/report");
            assert_eq!(body["params"], json!({"timeKey":key,"deviceList":list}));
        }
        let report = Request::Report(Period::Day, Devices::All);
        let a = fixture(
            report.clone(),
            json!({"ret":0, "sub_ret":"0", "dayData":{"listenTime":0}}),
        )
        .unwrap();
        assert!(a.detail.contains("0 分钟"));
        assert_eq!(a.day_seconds, Some(0));
        assert!(!a.more && a.songs.is_empty() && a.collections.is_empty());
        assert!(fixture(report, json!({"dayData":{}})).is_err());
    }

    #[test]
    fn lists_preserve_order_but_never_forward_untrusted_urls() {
        let rows = json!([
            {"songName":"甲","songMid":"A01","singerName":"乙","songH5Url":"https://other.invalid/"},
            {"songName":"丙","songH5Url":"https://i2.y.qq.com/a/song/B02?untrusted=1"},
            {"songName":"坏路径","songMid":"../skip"},
            {"songName":"其他站点","songH5Url":"https://other.invalid/a/song/C03"},
            {"songName":"非歌曲","songH5Url":"https://i2.y.qq.com/a/album/D04"},
            {"songName":"换\n行","songMid":"E05"}
        ]);
        for (request, field, paged) in [
            (Request::Search("甲".into(), 1), "songs", true),
            (Request::Playlist(123, 0), "trackList", true),
            (Request::Chart(456, 0), "trackList", true),
            (Request::Daily, "songlist", false),
            (Request::Radio, "songlist", false),
        ] {
            let a = fixture(
                request,
                json!({(field):rows, "dissName":"合成示例","hasMore":true}),
            )
            .unwrap();
            assert_eq!(a.songs.len(), 2);
            assert!(a.collections.is_empty());
            assert_eq!(a.songs[0].mid, "A01");
            assert_eq!(a.songs[0].artist, "乙");
            assert_eq!(a.songs[1].mid, "B02");
            assert_eq!(a.more, paged);
        }
        assert!(
            fixture(Request::Daily, json!({"songlist":[]}))
                .unwrap()
                .songs
                .is_empty()
        );
        assert!(fixture(Request::Radio, json!({"songs":[]})).is_err());
    }

    #[test]
    fn errors_are_redacted_and_size_limits_apply() {
        for doc in [
            json!({"ret":-1,"msg":"PRIVATE","songlist":[]}),
            json!({"ret":0,"sub_ret":"1","traceId":"PRIVATE","songlist":[]}),
            json!({"ret":false,"songlist":[]}),
            json!({"ret":"PRIVATE","songlist":[]}),
            json!({"songlist":[], "padding":" ".repeat(MAX_BODY as usize)}),
        ] {
            let message = fixture(Request::Radio, doc).err().unwrap();
            assert!(!message.contains("PRIVATE"));
        }
    }

    #[test]
    fn no_follow_or_retry_and_server_cooldown_is_honored() {
        for code in [302_u16, 307, 401, 403, 429, 500] {
            let response = Response::builder()
                .status(code)
                .header("Retry-After", "45")
                .header("Location", "https://other.invalid/")
                .body(Body::builder().data(r#"{"songlist":[]}"#))
                .unwrap();
            let now = Instant::now();
            let mut next = now;
            let error = read_response(&Request::Daily, response, &mut next)
                .err()
                .unwrap();
            assert_eq!(error == AUTH_ERROR, matches!(code, 401 | 403));
            if code == 429 {
                assert!(next >= now + Duration::from_secs(45));
            }
        }
        let response = Response::new(Body::builder().data(r#"{"ret":1,"sub_ret":"429"}"#));
        let now = Instant::now();
        let mut next = now;
        assert!(read_response(&Request::Daily, response, &mut next).is_err());
        assert!(next >= now + Duration::from_secs(30));
    }

    #[test]
    fn rejects_mismatched_collection_details_before_showing_tracks() {
        for (req, key) in [
            (Request::Playlist(72, 0), "dissId"),
            (Request::Chart(72, 1), "topId"),
        ] {
            let mut doc =
                json!({"trackList":[{"songMid":"abc","songName":"示例","singerName":"甲"}]});
            for id in [json!(7), json!(0), Value::Null, json!("invalid")] {
                doc[key] = id;
                assert!(answer(&req, &doc).is_err());
            }
            doc[key] = json!("72");
            assert!(answer(&req, &doc).is_ok());
        }
    }
}
