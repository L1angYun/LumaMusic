//! Native song search with a public suggestion index for artists and albums.
use serde_json::Value;
use std::{borrow::Cow, collections::HashMap};

const GROUPS: [&str; 3] = ["song", "singer", "album"];
const RESPONSE_LIMIT: u64 = 1024 * 1024;
const INVALID_RESPONSE: &str = "QQ 音乐返回的搜索建议格式有误，请稍后重试";

#[derive(Clone, Debug)]
pub struct Hit {
    pub mid: String,
    pub numeric_id: Option<u64>,
    pub album_mid: String,
    pub title: String,
    pub artist: String,
    pub album: String,
}

pub type Results = [Vec<Hit>; 3];
/// The service decides if there is another page before row validation.
pub type Batch<T> = Result<(T, bool), String>;

fn entity(name: &str) -> Option<char> {
    match name {
        "amp" | "AMP" => Some('&'),
        "lt" | "LT" => Some('<'),
        "gt" | "GT" => Some('>'),
        "quot" | "QUOT" => Some('"'),
        "apos" => Some('\''),
        "nbsp" => Some(' '),
        "hellip" => Some('…'),
        "middot" => Some('·'),
        "ndash" => Some('–'),
        "mdash" => Some('—'),
        "lsquo" => Some('‘'),
        "rsquo" => Some('’'),
        "ldquo" => Some('“'),
        "rdquo" => Some('”'),
        _ => {
            let digits = name.strip_prefix('#')?;
            let (digits, radix) = match digits.strip_prefix(['x', 'X']) {
                Some(hex) => (hex, 16),
                None => (digits, 10),
            };
            if digits.starts_with('+') {
                return None;
            }
            char::from_u32(u32::from_str_radix(digits, radix).ok()?).filter(|c| !c.is_control())
        }
    }
}

// Only strip literal search highlights. Decode once, so e.g. "&lt;em&gt;"
// survives as part of a song name. Unknown references stay intact.
fn clean(raw: &str) -> Option<String> {
    let mut result = String::with_capacity(raw.len());
    let mut chars = raw.chars();
    while let Some(c) = chars.next() {
        let rest = chars.as_str();
        if c == '<' {
            let tag = rest.strip_prefix('/').unwrap_or(rest);
            if tag.get(..3).is_some_and(|s| s.eq_ignore_ascii_case("em>")) {
                chars = tag[3..].chars();
                continue;
            }
        } else if c == '&'
            && let Some(end) = rest.bytes().take(16).position(|b| b == b';')
            && let Some(decoded) = entity(&rest[..end])
        {
            result.push(decoded);
            chars = rest[end + 1..].chars();
            continue;
        }
        if c.is_control() {
            return None;
        }
        result.push(c);
    }
    let trimmed = result.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_owned())
}

fn label(value: &Value) -> Option<String> {
    value.as_str().and_then(clean).or_else(|| {
        [
            "name",
            "title",
            "singerName",
            "singername",
            "albumName",
            "albumname",
        ]
        .iter()
        .find_map(|key| value.get(*key)?.as_str().and_then(clean))
    })
}

fn artist(item: &Value) -> String {
    [
        "singerList",
        "singer_list",
        "singers",
        "singer",
        "singerName",
        "singername",
        "singer_name",
        "artists",
        "artist",
    ]
    .iter()
    .find_map(|key| match item.get(*key)? {
        Value::Array(names) => {
            let s = names
                .iter()
                .filter_map(label)
                .collect::<Vec<_>>()
                .join(" / ");
            (!s.is_empty()).then_some(s)
        }
        other => label(other),
    })
    .unwrap_or_default()
}

fn number(value: &Value) -> Option<u64> {
    value.as_u64().or_else(|| {
        let digits = value.as_str()?.trim();
        if !digits.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        digits.parse().ok()
    })
}

fn valid_mid(value: &Value) -> Option<&str> {
    let mid = value.as_str()?.trim();
    ((1..=64).contains(&mid.len()) && mid.bytes().all(|b| b.is_ascii_alphanumeric())).then_some(mid)
}

fn hit(item: &Value, kind: &str) -> Option<Hit> {
    // Only use IDs in this group's namespace. A song's album or singer MID,
    // docid and numeric id are never substitutes for its song MID.
    let fields = item.as_object()?;
    let typed = |suffix: &str| {
        fields.iter().find_map(|(key, value)| {
            let rest = key.strip_prefix(kind)?;
            rest.strip_prefix('_')
                .unwrap_or(rest)
                .eq_ignore_ascii_case(suffix)
                .then_some(value)
        })
    };
    let mid = typed("mid")
        .and_then(valid_mid)
        .or_else(|| valid_mid(&item["mid"]))
        .or_else(|| valid_mid(&item[kind]["mid"]))?;
    let numeric_id = [typed("id"), item.get("id"), item[kind].get("id")]
        .into_iter()
        .flatten()
        .find_map(|v| number(v).filter(|&n| n > 0));
    let full = typed("name")
        .and_then(label)
        .or_else(|| label(&item["name"]))
        .or_else(|| label(&item[kind]));
    let base = label(&item["title"]).or_else(|| typed("title").and_then(label));
    let title = base.as_deref().or(full.as_deref())?;
    let mut album = String::new();
    let title = if kind == "song" {
        let version = [
            "versionName",
            "songVersion",
            "version",
            "subtitle",
            "subTitle",
            "sub_title",
        ]
        .into_iter()
        .find_map(|key| label(&item[key]).filter(|s| s.chars().any(char::is_alphabetic)));
        album = ["album", "albumName", "albumname", "album_name"]
            .into_iter()
            .find_map(|key| label(&item[key]))
            .unwrap_or_default();
        crate::qm_catalog::online_title(item, title, full.as_deref(), version.as_deref())
    } else {
        title.to_owned()
    };
    Some(Hit {
        mid: mid.to_owned(),
        numeric_id,
        album_mid: if kind == "album" {
            mid.to_owned()
        } else if kind == "song" {
            [
                item.get("albummid"),
                item.get("albumMid"),
                item["album"].get("mid"),
            ]
            .into_iter()
            .flatten()
            .find_map(Value::as_str)
            .filter(|s| s.len() == 14 && s.bytes().all(|c| c.is_ascii_alphanumeric()))
            .unwrap_or_default()
            .to_owned()
        } else {
            String::new()
        },
        title,
        artist: if kind == "singer" {
            String::new()
        } else {
            artist(item)
        },
        album,
    })
}

fn lists(group: &Value) -> impl Iterator<Item = &Vec<Value>> {
    ["itemlist", "item"]
        .into_iter()
        .filter_map(move |key| group[key].as_array())
}

pub fn categories(v: &Value) -> Results {
    GROUPS.map(|kind| {
        let mut seen = HashMap::<String, usize>::new();
        let mut hits: Vec<Hit> = Vec::new();
        for item in lists(&v["data"][kind]).flatten() {
            let Some(hit) = hit(item, kind) else { continue };
            if let Some(&index) = seen.get(&hit.mid) {
                // Keep the first ranking but recover fields omitted on that row.
                let earlier = &mut hits[index];
                if kind == "song" && hit.title.len() > earlier.title.len() {
                    earlier.title =
                        crate::qq::display_title(&earlier.title, Some(&hit.title), None);
                }
                earlier.numeric_id = earlier.numeric_id.or(hit.numeric_id);
                if earlier.artist.is_empty() {
                    earlier.artist = hit.artist;
                }
                if earlier.album.is_empty() {
                    earlier.album = hit.album;
                }
            } else {
                seen.insert(hit.mid.clone(), hits.len());
                hits.push(hit);
            }
        }
        hits
    })
}

fn parse_response(body: &[u8]) -> Result<Results, String> {
    let text = if let Some(utf8) = body.strip_prefix(b"\xef\xbb\xbf") {
        Cow::Borrowed(std::str::from_utf8(utf8).map_err(|_| INVALID_RESPONSE)?)
    } else {
        std::str::from_utf8(body)
            .map(Cow::Borrowed)
            .ok()
            .or_else(|| {
                encoding_rs::GB18030.decode_without_bom_handling_and_without_replacement(body)
            })
            .ok_or("QQ 音乐返回的搜索建议编码有误，请稍后重试")?
    };
    let json: Value = serde_json::from_str(&text).map_err(|_| INVALID_RESPONSE)?;
    if number(&json["code"]) != Some(0)
        || json
            .get("subcode")
            .is_some_and(|code| number(code) != Some(0))
    {
        return Err("QQ 音乐暂时无法提供搜索建议，请稍后重试".into());
    }
    let data = json["data"].as_object().ok_or(INVALID_RESPONSE)?;
    let hits = categories(&json);
    if hits.iter().all(Vec::is_empty) && !data.is_empty() {
        // Distinguish an empty suggestion list from a changed response format.
        let mut groups = GROUPS.iter().filter_map(|kind| data.get(*kind)).peekable();
        if groups.peek().is_none()
            || !groups.all(|group| {
                let mut arrays = lists(group).peekable();
                if arrays.peek().is_none() {
                    number(&group["count"]) == Some(0)
                } else {
                    arrays.all(Vec::is_empty)
                }
            })
        {
            return Err(INVALID_RESPONSE.into());
        }
    }
    Ok(hits)
}

fn request_error(error: ureq::Error) -> String {
    match error {
        ureq::Error::Timeout(_) => "查询 QQ 音乐超时，请检查网络后重试".into(),
        ureq::Error::StatusCode(429) => "搜索过于频繁，请稍后重试".into(),
        ureq::Error::StatusCode(code) => format!("QQ 音乐搜索暂不可用（HTTP {code}）"),
        ureq::Error::BodyExceedsLimit(_) => "QQ 音乐返回的搜索建议超过 1 MiB".into(),
        _ => "无法读取 QQ 音乐搜索建议，请检查网络后重试".into(),
    }
}

fn checked_query(query: &str) -> Result<&str, &'static str> {
    let query = query.trim();
    if crate::qqview::contains_key(query) {
        return Err(crate::qqview::KEY_WARNING);
    }
    if query.is_empty() || query.chars().any(char::is_control) {
        return Err("请输入歌名、歌手或专辑名");
    }
    if query.chars().count() > 120 {
        return Err("搜索内容不能超过 120 个字符");
    }
    Ok(query)
}

pub fn search(query: &str) -> Result<Results, String> {
    first_page(query).map(|(items, _)| items)
}

pub fn first_page(query: &str) -> Batch<Results> {
    let query = checked_query(query)?;
    // A full song search and the artist/album suggestion index are separate
    // providers. The UI must remain usable when either one is unavailable.
    std::thread::scope(|scope| {
        let full = scope.spawn(|| crate::qq_native::song_search(query, 1));
        let index = suggestions(query);
        let songs = full
            .join()
            .unwrap_or_else(|_| Err("暂时无法读取完整歌曲列表".into()));
        merge_index(index, songs)
    })
}
fn merge_index(index: Result<Results, String>, songs: Batch<Vec<Hit>>) -> Batch<Results> {
    match (index, songs) {
        (Ok(mut found), Ok((songs, more))) if !songs.is_empty() => {
            found[0] = songs;
            Ok((found, more))
        }
        (Ok(found), _) => Ok((found, false)),
        (Err(_), Ok((songs, more))) if !songs.is_empty() => Ok(([songs, vec![], vec![]], more)),
        (Err(error), _) => Err(error),
    }
}
fn suggestions(query: &str) -> Result<Results, String> {
    let mut response = ureq::get("https://c.y.qq.com/splcloud/fcgi-bin/smartbox_new.fcg")
        .header("Accept-Encoding", "identity")
        .query("key", query)
        .query("format", "json")
        .query("outCharset", "utf-8")
        .config()
        .timeout_global(Some(std::time::Duration::from_secs(7)))
        .max_redirects(0)
        .build()
        .call()
        .map_err(request_error)?;
    let body = response
        .body_mut()
        .with_config()
        .limit(RESPONSE_LIMIT)
        .read_to_vec()
        .map_err(request_error)?;
    parse_response(&body)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn catalog_edition_is_used_for_songs_only() {
        let row = json!({"name":"演示","version":"3","mid":"A1"});
        assert_eq!(hit(&row, "song").unwrap().title, "演示 (Live)");
        assert_eq!(hit(&row, "album").unwrap().title, "演示");
        let row = json!({"name":"演示","version":"42","mid":"A1"});
        assert_eq!(hit(&row, "song").unwrap().title, "演示");
    }

    #[test]
    fn parses_and_filters() {
        let v = json!({"data":{"song":{"item":[
            {"mid":"A1","id":"92","title":"<em>星</em>&amp;月",
             "singer":[{"name":"甲"},{"name":"乙"}],"album":"夜"},
            {"mid":"A1","name":"重复"},
            {"mid":"a-b","name":"非法"},
            {"mid":"","name":"空标识"},
            {"mid":"B2","name":"风","singer":"丙"}
        ]}}});
        let [hits, _, _] = categories(&v);
        assert_eq!(hits.len(), 2);
        assert_eq!(hits[0].numeric_id, Some(92));
        assert_eq!(hits[0].title, "星&月");
        assert_eq!(hits[0].artist, "甲 / 乙");
        assert_eq!(hits[0].album, "夜");
        assert_eq!(hits[1].artist, "丙");
        assert!(categories(&Value::Null).iter().all(Vec::is_empty));
    }

    #[test]
    fn keeps_versions_and_all_credited_artists_in_service_order() {
        let v = json!({"data":{"song":{"count":1,"itemlist":[
            {"songMid":"M1","songId":"42","title":"<Em>山</eM>","name":"山（现场版）",
             "subtitle":"现场版","singerList":[{"singerName":"甲"},null,"乙",{"title":"丙"}],
             "album":{"title":"云&amp;海"}},
            {"mid":"M2","name":"山","subTitle":"(伴奏)","version":"0"},
            {"mid":"M3","name":"Alive","versionName":"Live"},
            {"mid":"M3","name":"重复","id":42,"singer":"丁","albumname":"合辑"},
            {"mid":"m3","name":"Alive","id":-1},
            {"mid":"M4","name":"山","songVersion":"Live","singer":"R&amp;B"}
        ]}}});
        let [songs, _, _] = categories(&v);
        assert_eq!(songs.len(), 5);
        assert_eq!(songs[0].title, "山（现场版）");
        assert_eq!(songs[0].artist, "甲 / 乙 / 丙");
        assert_eq!(songs[0].album, "云&海");
        assert_eq!(songs[0].numeric_id, Some(42));
        assert_eq!(songs[1].title, "山 (伴奏)");
        assert_eq!(songs[2].title, "Alive (Live)");
        assert_eq!(songs[2].artist, "丁");
        assert_eq!(songs[2].album, "合辑");
        assert_eq!(songs[2].numeric_id, Some(42));
        assert_eq!(songs[3].mid, "m3");
        assert_eq!(songs[3].numeric_id, None);
        assert_eq!(songs[4].artist, "R&B");
    }

    #[test]
    fn accepts_both_lists_without_losing_versions_or_reordering_duplicates() {
        let data = json!({"data":{"song":{
            "itemlist":[{"mid":"A","name":"舟"},{"mid":"B","name":"云"}],
            "item":[{"mid":"A","name":"舟 (Live)","singer":"甲"},{"mid":"C","name":"雨"}]
        }}});
        let [songs, _, _] = categories(&data);
        let names: Vec<_> = songs.iter().map(|song| song.title.as_str()).collect();
        assert_eq!(names, ["舟 (Live)", "云", "雨"]);
        assert_eq!(songs[0].artist, "甲");
    }

    #[test]
    fn only_uses_the_requested_category_identifiers() {
        let data = json!({"data":{
            "song":{"itemlist":null,"item":[
                {"song_mid":"M","song_id":"20","songname":"夜","singerMid":"S","albumMid":"A"},
                {"docid":"32","id":1,"albumMid":"A","name":"缺少歌曲标识"},
                {"mid":"m".repeat(65),"name":"标识过长"}
            ]},
            "singer":{"itemlist":[
                {"singermid":"S","singerid":"19","singername":"甲","songMid":"M"},
                {"singer":{"name":"乙","mid":"S2","id":"21"}}
            ]},
            "album":{"itemlist":[
                {"albumMid":"A","albumId":11,"albumName":"专辑","singer":"甲","singerMid":"S"},
                {"albumMid":"../A","singerMid":"S","title":"错误"}
            ]}
        }});
        let [songs, artists, albums] = categories(&data);
        assert_eq!([songs.len(), artists.len(), albums.len()], [1, 2, 1]);
        assert_eq!(
            (songs[0].mid.as_str(), songs[0].numeric_id),
            ("M", Some(20))
        );
        assert_eq!(
            (artists[0].mid.as_str(), artists[0].numeric_id),
            ("S", Some(19))
        );
        assert_eq!(artists[1].title, "乙");
        assert_eq!(artists[1].numeric_id, Some(21));
        assert_eq!(
            (albums[0].mid.as_str(), albums[0].numeric_id),
            ("A", Some(11))
        );
        assert_eq!(albums[0].title, "专辑");
    }

    #[test]
    fn decodes_entities_once_and_preserves_unrecognized_text() {
        assert_eq!(
            clean(" <em>风</EM>&nbsp;&#19982;&#x6708; &#X1F3B5; &lt;em&gt; &amp;lt; ").as_deref(),
            Some("风 与月 🎵 <em> &lt;")
        );
        let literal = "<未来> &unknown; &#xD800; &#1114112; &#0; &#xZZ; &";
        assert_eq!(clean(literal).as_deref(), Some(literal));
        assert!(clean("换\n行").is_none());
        assert!(clean("<em>&nbsp;</em>").is_none());
    }

    #[test]
    fn requires_a_successful_response_and_distinguishes_no_matches() {
        let empty =
            br#"{"code":"0","subcode":0,"data":{"song":{"itemlist":[]},"singer":{"count":"0"}}}"#;
        assert!(parse_response(empty).unwrap().iter().all(Vec::is_empty));
        for invalid in [
            r#"{"data":{}}"#,
            r#"{"code":1,"data":{}}"#,
            r#"{"code":0,"subcode":8,"data":{}}"#,
            r#"{"code":0,"data":null}"#,
            r#"{"code":0,"data":{"song":{"itemlist":{}}}}"#,
            r#"{"code":0,"data":{"song":{"item":[{"mid":"../A","name":"坏标识"}]}}}"#,
            "unexpected",
        ] {
            assert!(parse_response(invalid.as_bytes()).is_err(), "{invalid}");
        }
    }

    #[test]
    fn supports_utf8_bom_and_gb18030_without_replacing_invalid_bytes() {
        let data = r#"{"code":0,"data":{"song":{"itemlist":[{"name":"风","mid":"A"}]}}}"#;
        let (gb, _, errors) = encoding_rs::GB18030.encode(data);
        assert!(!errors);
        let bom = format!("\u{feff}{data}");
        for bytes in [data.as_bytes(), bom.as_bytes(), gb.as_ref()] {
            assert_eq!(parse_response(bytes).unwrap()[0][0].title, "风");
        }
        let mut broken = data.replace('风', "!").into_bytes();
        let position = broken.iter().position(|&b| b == b'!').unwrap();
        broken[position] = 0xff;
        assert!(parse_response(&broken).is_err());
    }

    #[test]
    fn reports_query_and_service_limits() {
        assert!(checked_query("  ").is_err());
        assert!(checked_query("甲\n乙").is_err());
        assert!(
            checked_query(&"字".repeat(121))
                .unwrap_err()
                .contains("120")
        );
        assert_eq!(checked_query("  山 & 海  ").unwrap(), "山 & 海");
        assert!(checked_query(&"字".repeat(120)).is_ok());
        assert!(request_error(ureq::Error::StatusCode(429)).contains("频繁"));
        assert!(request_error(ureq::Error::BodyExceedsLimit(RESPONSE_LIMIT)).contains("1 MiB"));
    }

    #[test]
    #[ignore = "uses the public QQ Music metadata service"]
    fn public_search() {
        let [hits, _, albums] = search("晴天").unwrap();
        assert!(!albums.is_empty());
        assert!(
            hits.iter()
                .any(|h| h.title == "晴天" && h.artist.contains("周杰伦"))
        );
    }

    #[test]
    fn categories_stay_separate() {
        let data = serde_json::json!({"data":{
          "song":{"itemlist":[{"mid":"1","name":"一"}]},
          "singer":{"itemlist":[{"mid":"1","name":"甲"},{"mid":"../no","name":"乙"}]},
          "album":{"itemlist":[{"mid":"3","name":"海","singer":"甲"}]}
        }});
        let [songs, artists, albums] = categories(&data);
        assert_eq!(songs.len(), 1);
        assert_eq!(artists.len(), 1);
        assert_eq!(albums.len(), 1);
        assert_eq!(artists[0].title, "甲");
        assert_eq!(albums[0].artist, "甲");
    }
}
