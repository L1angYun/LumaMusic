use serde_json::Value;
use std::collections::HashSet;

#[derive(Clone, Debug)]
pub struct Hit {
    pub mid: String,
    pub numeric_id: Option<u64>,
    pub title: String,
    pub artist: String,
    pub album: String,
}

fn label(v: &Value) -> Option<String> {
    let s = v.as_str().or_else(|| v.get("name")?.as_str())?;
    let s = s
        .replace("<em>", "")
        .replace("</em>", "")
        .replace("<EM>", "")
        .replace("</EM>", "")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("&#39;", "'")
        .replace("&#x27;", "'")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&nbsp;", " ")
        .replace("&amp;", "&");
    let s = s.trim();
    (!s.is_empty()).then(|| s.to_owned())
}

pub type Results = [Vec<Hit>; 3];
pub fn categories(v: &Value) -> Results {
    ["song", "singer", "album"].map(|name| group(v, name))
}
fn group(v: &Value, name: &str) -> Vec<Hit> {
    let Some(items) = v
        .pointer(&format!("/data/{name}/itemlist"))
        .or_else(|| v.pointer(&format!("/data/{name}/item")))
        .and_then(Value::as_array)
    else {
        return Vec::new();
    };
    let mut seen = HashSet::new();
    items
        .iter()
        .filter_map(|item| {
            let mid = item.get("mid")?.as_str()?;
            if mid.is_empty() || mid.len() > 64 || !mid.bytes().all(|b| b.is_ascii_alphanumeric()) {
                return None;
            }
            let title = label(&item["title"]).or_else(|| label(&item["name"]))?;
            if !seen.insert(mid) {
                return None;
            }
            let artist = match &item["singer"] {
                Value::Array(a) => a.iter().filter_map(label).collect::<Vec<_>>().join(" / "),
                x => label(x).unwrap_or_default(),
            };
            Some(Hit {
                mid: mid.to_owned(),
                numeric_id: item["id"]
                    .as_u64()
                    .or_else(|| item["id"].as_str()?.parse().ok())
                    .filter(|v| *v > 0),
                title,
                artist,
                album: label(&item["album"]).unwrap_or_default(),
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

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
}

pub fn search(query: &str) -> Result<Results, String> {
    let mut response = ureq::get("https://c.y.qq.com/splcloud/fcgi-bin/smartbox_new.fcg")
        .query("key", query.trim())
        .query("format", "json")
        .query("outCharset", "utf-8")
        .config()
        .timeout_global(Some(std::time::Duration::from_secs(15)))
        .build()
        .call()
        .map_err(|e| format!("无法连接 QQ 音乐 · {e}"))?;
    let body = response
        .body_mut()
        .with_config()
        .limit(1024 * 1024)
        .read_to_vec()
        .map_err(|_| "读取 QQ 音乐数据失败")?;
    let s = std::str::from_utf8(&body)
        .map(std::borrow::Cow::Borrowed)
        .unwrap_or_else(|_| encoding_rs::GB18030.decode(&body).0);
    let json: Value = serde_json::from_str(&s).map_err(|_| "QQ 音乐返回了无法识别的数据")?;
    if json["code"].as_i64() != Some(0) {
        return Err("QQ 音乐暂时无法提供搜索结果".into());
    }
    Ok(categories(&json))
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
