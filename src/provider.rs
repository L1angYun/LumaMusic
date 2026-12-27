//! Session-only access to the user's authorized OpenSubsonic library.
//! Both apiKeyAuthentication and formPost are required to keep keys out of URLs.
use serde_json::Value;
use std::{
    io::{self, Read, Write},
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};
use ureq::{Agent, Body};
use url::{Host, Url};

const MAX_AUDIO: u64 = 512 * 1024 * 1024;
const MAX_RESULTS: usize = 100;
const TOO_LARGE: &str = "单首歌曲不能超过 512 MiB";
const AUTH_ERROR: &str = "请检查 API Key、访问权限和服务器的 API Key 与表单 POST 支持";

#[derive(Clone)]
pub struct Server {
    rest: Url,
    key: Arc<str>,
    agent: Agent,
}

#[derive(Clone)]
pub struct Song {
    pub id: String,
    pub title: String,
    pub artist: String,
    pub album: String,
    pub duration: f32,
}

impl Server {
    pub fn new(address: &str, key: &str) -> Result<Self, String> {
        let mut rest = Url::parse(address.trim()).map_err(|_| "请输入完整的曲库服务器地址")?;
        if !rest.has_host()
            || !rest.username().is_empty()
            || rest.password().is_some()
            || rest.query().is_some()
            || rest.fragment().is_some()
            || rest.port() == Some(0)
        {
            return Err("请仅填写服务器地址，不要包含账号、密码、参数或片段".into());
        }
        let local = match rest.host() {
            Some(Host::Ipv4(ip)) => ip.is_loopback(),
            Some(Host::Ipv6(ip)) => ip.is_loopback(),
            Some(Host::Domain("localhost")) => true,
            _ => false,
        };
        if rest.scheme() != "https" && !(rest.scheme() == "http" && local) {
            return Err("非本机曲库必须使用 HTTPS".into());
        }
        let key = key.trim();
        if key.is_empty()
            || key.chars().any(char::is_control)
            || url::form_urlencoded::byte_serialize(key.as_bytes())
                .map(str::len)
                .sum::<usize>()
                >= 2048
        {
            return Err("请填写有效的 OpenSubsonic API Key".into());
        }
        let base = rest.path().trim_end_matches('/');
        let path = if base.ends_with("/rest") {
            format!("{base}/")
        } else {
            format!("{base}/rest/")
        };
        rest.set_path(&path);
        let agent = Agent::config_builder()
            .http_status_as_error(false)
            .max_redirects(0)
            .proxy(None)
            .timeout_connect(Some(Duration::from_secs(8)))
            .timeout_per_read(Some(Duration::from_secs(15)))
            .timeout_recv_response(Some(Duration::from_secs(15)))
            .build()
            .into();
        Ok(Self {
            rest,
            key: key.into(),
            agent,
        })
    }

    // Keep response bodies, credentials and raw network errors out of user-facing messages.
    fn request(
        &self,
        endpoint: &str,
        params: &[(&str, &str)],
        seconds: u64,
    ) -> Result<Body, String> {
        let url = self.rest.join(endpoint).map_err(|_| "服务器地址无效")?;
        let auth = [
            ("apiKey", self.key.as_ref()),
            ("v", "1.16.1"),
            ("c", "LumaMusic"),
            ("f", "json"),
        ];
        let response = self
            .agent
            .post(url.as_str())
            .header("Accept-Encoding", "identity")
            .config()
            .timeout_global(Some(Duration::from_secs(seconds)))
            .build()
            .send_form(auth.into_iter().chain(params.iter().copied()))
            .map_err(|e| match e {
                ureq::Error::Timeout(_) => "连接曲库超时，请稍后重试",
                _ => "无法连接曲库，请检查地址、网络和 HTTPS 证书",
            })?;
        match response.status().as_u16() {
            200 => Ok(response.into_body()),
            300..=399 => Err("曲库返回了重定向，请直接输入目标服务器地址".into()),
            401 | 403 | 405 => Err(AUTH_ERROR.into()),
            404 => Err("未找到 OpenSubsonic 接口，请检查服务器地址".into()),
            code => Err(format!("曲库请求失败（HTTP {code}）")),
        }
    }

    pub fn search(&self, query: &str) -> Result<Vec<Song>, String> {
        let mut body = self.request(
            "search3.view",
            &[
                ("query", query.trim()),
                ("artistCount", "0"),
                ("albumCount", "0"),
                ("songCount", &MAX_RESULTS.to_string()),
            ],
            25,
        )?;
        let doc: Value = body
            .with_config()
            .limit(2 * 1024 * 1024)
            .read_json()
            .map_err(|_| "曲库返回的数据无效或过大")?;
        let response = &doc["subsonic-response"];
        if response["status"] != "ok" {
            return Err(match response["error"]["code"].as_u64() {
                Some(10 | 40..=44 | 50) => AUTH_ERROR,
                Some(20 | 30) => "曲库接口版本不兼容",
                _ => "曲库未能完成搜索，请确认服务器支持 OpenSubsonic",
            }
            .into());
        }
        let songs = response["searchResult3"]["song"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|item| {
                if item["isDir"] == true || item["isVideo"] == true || item["type"] == "video" {
                    return None;
                }
                let id = match &item["id"] {
                    Value::String(id) => id.clone(),
                    Value::Number(n) => n.to_string(),
                    _ => return None,
                };
                if id.is_empty() || id.len() > 2048 || id.chars().any(char::is_control) {
                    return None;
                }
                let label = |name: &str, fallback: &str| {
                    item[name]
                        .as_str()
                        .map(str::trim)
                        .filter(|v| !v.is_empty())
                        .unwrap_or(fallback)
                        .chars()
                        .filter(|c| !c.is_control())
                        .take(512)
                        .collect()
                };
                let duration = item["duration"].as_f64().unwrap_or(0.) as f32;
                Some(Song {
                    id,
                    title: label("title", "未知曲目"),
                    artist: label("artist", "未知艺术家"),
                    album: label("album", ""),
                    duration: if duration.is_finite() {
                        duration.max(0.)
                    } else {
                        0.
                    },
                })
            })
            .take(MAX_RESULTS)
            .collect();
        Ok(songs)
    }

    pub fn fetch(&self, song: &Song, dir: &Path) -> Result<PathBuf, String> {
        let body = self.request("stream.view", &[("id", &song.id), ("format", "raw")], 180)?;
        let expected = body.content_length();
        if expected.is_some_and(|n| n > MAX_AUDIO) {
            return Err(TOO_LARGE.into());
        }
        let mut stream = body.into_reader();
        let mut header = [0u8; 16];
        stream
            .read_exact(&mut header)
            .map_err(|_| "曲库未返回完整的音频数据")?;
        let ext = extension(&header).ok_or("曲库没有返回支持的音频，请检查格式与播放权限")?;

        // No server-controlled path, title, id, MIME header or filename is used on disk.
        // NamedTempFile deletes incomplete or invalid responses on every error path.
        let mut file = tempfile::Builder::new()
            .prefix(&fastrand::u128(..).to_string())
            .rand_bytes(0)
            .suffix(ext)
            .tempfile_in(dir)
            .map_err(|_| "无法创建临时音频文件")?;
        file.write_all(&header)
            .map_err(|_| "无法写入临时音频文件")?;
        let remaining = MAX_AUDIO - header.len() as u64;
        let read = io::copy(&mut stream.take(remaining + 1), &mut file)
            .map_err(|_| "获取音频失败，请检查网络和剩余磁盘空间")?;
        if read > remaining {
            return Err(TOO_LARGE.into());
        }
        if expected.is_some_and(|n| n != read + header.len() as u64) {
            return Err("未收到完整音频，请重试".into());
        }
        let input = file.reopen().map_err(|_| "无法读取临时音频文件")?;
        rodio::Decoder::try_from(input).map_err(|_| "曲库返回的音频已损坏或编码不受支持")?;
        file.keep()
            .map(|(_, path)| path)
            .map_err(|_| "无法保留临时音频文件".into())
    }
}

fn extension(data: &[u8; 16]) -> Option<&'static str> {
    match (&data[..4], &data[8..12]) {
        (b"RIFF" | b"RF64", b"WAVE") => Some(".wav"),
        (b"FORM", b"AIFF" | b"AIFC") => Some(".aiff"),
        (b"fLaC", _) => Some(".flac"),
        (b"OggS", _) => Some(".ogg"),
        _ if &data[4..8] == b"ftyp" => Some(".m4a"),
        _ if data[0] == 0xff && data[1] & 0xf6 == 0xf0 => Some(".aac"),
        _ if &data[..3] == b"ID3" || (data[0] == 0xff && data[1] & 0xe0 == 0xe0) => Some(".mp3"),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        collections::HashMap,
        io::{BufRead, BufReader},
        net::TcpListener,
        thread::{self, JoinHandle},
    };

    fn mock(
        endpoint: &'static str,
        status: &str,
        size: u64,
        data: Vec<u8>,
    ) -> (Server, JoinHandle<HashMap<String, String>>) {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let url = format!("http://{}/music/rest/", listener.local_addr().unwrap());
        let server = Server::new(&url, "unit+test&only").unwrap();
        let status = status.to_owned();
        let task = thread::spawn(move || {
            let (mut socket, _) = listener.accept().unwrap();
            socket
                .set_read_timeout(Some(Duration::from_secs(3)))
                .unwrap();
            let mut reader = BufReader::new(&socket);
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            assert_eq!(
                line.trim(),
                format!("POST /music/rest/{endpoint}.view HTTP/1.1")
            );
            let mut length = 0;
            loop {
                line.clear();
                assert!(reader.read_line(&mut line).unwrap() > 0);
                if line.trim().is_empty() {
                    break;
                }
                if let Some(value) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                    length = value.trim().parse().unwrap();
                }
            }
            let mut params = vec![0u8; length];
            reader.read_exact(&mut params).unwrap();
            let form: HashMap<_, _> = url::form_urlencoded::parse(&params).into_owned().collect();
            assert_eq!(form["apiKey"], "unit+test&only");
            assert!(!form.contains_key("u") && !form.contains_key("p"));
            write!(
                socket,
                "HTTP/1.1 {status}\r\nContent-Length: {size}\r\nConnection: close\r\n\r\n"
            )
            .unwrap();
            socket.write_all(&data).unwrap();
            form
        });
        (server, task)
    }

    #[test]
    fn addresses_and_keys_are_checked_locally() {
        assert!(Server::new("http://localhost:8080", "test").is_ok());
        assert!(Server::new("http://[::1]:8080", "test").is_ok());
        assert!(Server::new("https://example.invalid/music", "test").is_ok());
        assert!(Server::new("http://example.invalid", "test").is_err());
        assert!(Server::new("https://example.invalid/?x=y", "test").is_err());
        assert!(Server::new("https://example.invalid", "").is_err());
    }

    #[test]
    fn search_and_fetch_synthetic_wav() {
        let json = serde_json::json!({"subsonic-response":{"status":"ok","searchResult3":{
            "song":[{"id":"sample-123","title":"自制样本","artist":"测试","duration":1},
                    {"id":"movie","isVideo":true}]
        }}})
        .to_string()
        .into_bytes();
        let (server, worker) = mock("search3", "200 OK", json.len() as u64, json);
        let songs = server.search("样本 & test").unwrap();
        assert_eq!(worker.join().unwrap()["query"], "样本 & test");
        assert_eq!(songs.len(), 1);
        assert_eq!(songs[0].title, "自制样本");
        let mut wav = b"RIFF\x64\x1f\0\0WAVEfmt \x10\0\0\0\x01\0\x01\0\x40\x1f\0\0\x40\x1f\0\0\x01\0\x08\0data\x40\x1f\0\0".to_vec();
        wav.resize(8044, 128);
        let dir = tempfile::tempdir().unwrap();
        let (server, worker) = mock("stream", "200 OK", wav.len() as u64, wav.clone());
        let path = server.fetch(&songs[0], dir.path()).unwrap();
        assert_eq!(worker.join().unwrap()["id"], "sample-123");
        assert_eq!(path.parent(), Some(dir.path()));
        assert!(
            path.file_stem()
                .unwrap()
                .to_str()
                .unwrap()
                .chars()
                .all(|c| c.is_ascii_digit())
        );
        assert_eq!(path.extension().unwrap(), "wav");
        assert_eq!(std::fs::read(path).unwrap(), wav);
    }

    #[test]
    fn redirect_and_invalid_audio_leave_no_file() {
        let dir = tempfile::tempdir().unwrap();
        let song = Song {
            id: "sample".into(),
            title: String::new(),
            artist: String::new(),
            album: String::new(),
            duration: 1.,
        };
        let redirect = "307 Temporary Redirect\r\nLocation: /other";
        for (status, size, data) in [
            (redirect, 0, vec![]),
            ("200 OK", MAX_AUDIO + 1, vec![]),
            ("200 OK", 16, b"RIFF1234WAVEabcd".to_vec()),
            ("200 OK", 128, b"RIFF1234WAVEabcd".to_vec()),
        ] {
            let (server, task) = mock("stream", status, size, data);
            let error = server.fetch(&song, dir.path()).unwrap_err();
            if status == redirect {
                assert!(error.contains("重定向"));
            }
            if size > MAX_AUDIO {
                assert_eq!(error, TOO_LARGE);
            }
            task.join().unwrap();
            assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
        }
    }
}
