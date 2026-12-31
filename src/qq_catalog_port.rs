//! Read-only catalog transport for explicit launchers. No dynamic loading,
//! listening socket, account, streaming or file operations.
// Legacy discovery operations (playlists / new songs) are kept for the
// read-only catalog protocol and its tests now that the old home page is
// retired; mobile recommendations use `PhoneHome`. Allow the non-test
// dead-code lint for those retired operations.
#![cfg_attr(not(test), allow(dead_code))]
use crate::{library::QqSong, qq_discovery::Collection, qqmeta::Hit};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    io::{self, BufRead, Read, Write},
    sync::{
        Arc, Mutex, OnceLock,
        mpsc::{self, SyncSender},
    },
    thread,
    time::Duration,
};

const MAX_BYTES: u64 = 1024 * 1024;
const MAX_PENDING: usize = 8;
const WAIT: Duration = Duration::from_secs(7);
static PORT: OnceLock<Port> = OnceLock::new();

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Packet {
    v: u8,
    id: u64,
    ok: bool,
    #[serde(default)]
    items: Vec<Value>,
    #[serde(default)]
    more: bool,
}

enum Query<'a> {
    Playlists,
    NewSongs,
    Mix,
    Search(&'a str, i64),
    Editions(&'a str),
}
impl Query<'_> {
    fn spec(&self) -> (&'static str, usize) {
        match self {
            Self::Playlists => ("playlists", 12),
            Self::NewSongs => ("new_songs", 100),
            Self::Mix => ("radio", 30),
            Self::Search(..) => ("search", 30),
            Self::Editions(_) => ("editions", 1),
        }
    }
    fn message(&self, id: u64) -> Value {
        let (op, limit) = self.spec();
        let mut m = json!({"v":1,"id":id,"op":op,"limit":limit});
        match self {
            Self::Search(q, page) => {
                m["query"] = json!(q);
                m["page"] = json!(page);
            }
            Self::Editions(mid) => m["mid"] = json!(mid),
            _ => {}
        }
        m
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Editions {
    mid: String,
    tiers: Vec<u16>,
}

fn checked_tiers(mid: &str, row: Value) -> Option<Vec<u16>> {
    let result: Editions = serde_json::from_value(row).ok()?;
    (result.mid == mid
        && result.tiers.len() <= 32
        && result.tiers.iter().all(|q| (1..10_000).contains(q)))
    .then_some(result.tiers)
}
pub(crate) fn editions(mid: &str) -> Option<Vec<u16>> {
    if !id(mid) {
        return None;
    }
    let reply = PORT.get()?.request(Query::Editions(mid), WAIT)?;
    checked_tiers(mid, reply.items.into_iter().next()?)
}

#[derive(Default)]
struct State {
    pending: HashMap<u64, SyncSender<Packet>>,
    sequence: u64,
    closed: bool,
}
type Shared = Arc<Mutex<State>>;
struct Port {
    send: SyncSender<Vec<u8>>,
    state: Shared,
}

fn read_packet(reader: &mut impl BufRead) -> Option<Packet> {
    let mut bytes = Vec::new();
    reader
        .take(MAX_BYTES + 1)
        .read_until(b'\n', &mut bytes)
        .ok()?;
    if bytes.len() as u64 > MAX_BYTES || bytes.pop() != Some(b'\n') {
        return None;
    }
    let reply: Packet = serde_json::from_slice(&bytes).ok()?;
    (reply.v == 1 && reply.id != 0 && reply.items.len() <= 100).then_some(reply)
}
fn close(state: &Shared) {
    if let Ok(mut state) = state.lock() {
        state.closed = true;
        state.pending.clear();
    }
}
impl Port {
    fn enabled(&self) -> bool {
        self.state.lock().is_ok_and(|state| !state.closed)
    }

    fn with_streams(
        mut reader: impl BufRead + Send + 'static,
        mut writer: impl Write + Send + 'static,
    ) -> Option<Self> {
        let state = Shared::default();
        let (send, rx) = mpsc::sync_channel::<Vec<u8>>(MAX_PENDING);
        let listening = state.clone();
        let outgoing = state.clone();
        thread::Builder::new()
            .name("Catalog requests".into())
            .spawn(move || {
                while let Ok(request) = rx.recv() {
                    if writer
                        .write_all(&request)
                        .and_then(|_| writer.flush())
                        .is_err()
                    {
                        break;
                    }
                }
                close(&outgoing);
            })
            .ok()?;
        thread::Builder::new()
            .name("Catalog replies".into())
            .spawn(move || {
                while let Some(reply) = read_packet(&mut reader) {
                    let Some(tx) = listening
                        .lock()
                        .ok()
                        .and_then(|mut s| s.pending.remove(&reply.id))
                    else {
                        // The reply might belong to a timed-out request.
                        continue;
                    };
                    let _ = tx.try_send(reply);
                }
                close(&listening);
            })
            .ok()?;
        Some(Self { send, state })
    }
    fn request(&self, query: Query<'_>, wait: Duration) -> Option<Packet> {
        let (tx, rx) = mpsc::sync_channel(1);
        let id = {
            let mut state = self.state.lock().ok()?;
            if state.closed || state.pending.len() >= MAX_PENDING {
                return None;
            }
            state.sequence = state.sequence.checked_add(1)?;
            let id = state.sequence;
            let msg = query.message(id);
            let mut bytes = serde_json::to_vec(&msg).ok()?;
            bytes.push(b'\n');
            self.send.try_send(bytes).ok()?;
            state.pending.insert(id, tx);
            id
        };
        let result = rx.recv_timeout(wait);
        if result.is_err() {
            self.state.lock().ok()?.pending.remove(&id);
        }
        result
            .ok()
            .filter(|r| r.ok && r.items.len() <= query.spec().1)
    }
}
pub(crate) fn init() {
    if let Some(port) = Port::with_streams(io::BufReader::new(io::stdin()), io::stdout()) {
        let _ = PORT.set(port);
    }
}
pub(crate) fn enabled() -> bool {
    PORT.get().is_some_and(Port::enabled)
}
fn id(raw: &str) -> bool {
    (1..=64).contains(&raw.len()) && raw.bytes().all(|b| b.is_ascii_alphanumeric())
}
fn text(raw: &str) -> bool {
    raw.len() <= 1024
        && (raw.is_empty() || luma_core::library::ServerBinding::is_display_label(raw))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SongRow {
    mid: String,
    name: String,
    artist: String,
    album: String,
    duration_ms: u64,
    id: u64,
    album_mid: String,
}
impl SongRow {
    fn parse(row: Value) -> Option<Self> {
        let s: Self = serde_json::from_value(row).ok()?;
        (id(&s.mid)
            && !s.name.trim().is_empty()
            && text(&s.name)
            && text(&s.artist)
            && text(&s.album)
            && s.duration_ms <= 86_400_000
            && (s.album_mid.is_empty() || id(&s.album_mid)))
        .then_some(s)
    }
    fn song(self) -> QqSong {
        let album_mid = crate::qq_cover::clean_album_mid(&self.album_mid);
        QqSong {
            mid: self.mid,
            title: self.name,
            artist: self.artist,
            album: self.album,
            duration: self.duration_ms as f32 / 1000.,
            album_mid,
        }
    }
    fn hit(self) -> Hit {
        Hit {
            mid: self.mid,
            numeric_id: (self.id != 0).then_some(self.id),
            album_mid: self.album_mid,
            title: self.name,
            artist: self.artist,
            album: self.album,
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ListRow {
    id: i64,
    title: String,
    creator: String,
    count: u32,
    plays: u64,
    cover: String,
}
fn collection(row: Value) -> Option<Collection> {
    let s: ListRow = serde_json::from_value(row).ok()?;
    if s.id <= 0 || s.title.trim().is_empty() || !text(&s.title) || !text(&s.creator) {
        return None;
    }
    // The image loader separately enforces the public artwork origin list.
    Some(Collection {
        id: s.id,
        title: s.title,
        creator: s.creator,
        plays: s.plays,
        count: s.count,
        cover: crate::qq_cover::public_url(&s.cover),
    })
}

#[derive(Clone)]
pub(crate) struct PhoneHome {
    pub modules: Vec<PhoneModule>,
}

#[derive(Clone)]
pub(crate) enum PhoneModule {
    Songs {
        key: String,
        title: String,
        subtitle: String,
        songs: Vec<QqSong>,
    },
    Entries {
        title: String,
        subtitle: String,
        entries: Vec<PhoneEntry>,
    },
    Exclusive {
        title: String,
        subtitle: String,
        cards: Vec<PhoneCard>,
    },
    Groups {
        title: String,
        subtitle: String,
        groups: Vec<PhoneGroup>,
    },
    Playlists {
        title: String,
        subtitle: String,
        playlists: Vec<Collection>,
    },
    Podcasts {
        title: String,
        subtitle: String,
        podcasts: Vec<PhonePodcast>,
    },
}

#[derive(Clone)]
pub(crate) struct PhoneEntry {
    pub id: u64,
    pub kind: u64,
    pub subtype: u64,
    pub title: String,
    pub subtitle: String,
    pub dirid: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CardKind {
    Song,
    Mix,
    Playlist,
}

#[derive(Clone)]
pub(crate) struct PhoneCard {
    pub kind: CardKind,
    pub title: String,
    pub subtitle: String,
    pub cover: Option<String>,
    pub songs: Vec<QqSong>,
    pub playlist: Option<Collection>,
}

#[derive(Clone)]
pub(crate) struct PhoneGroup {
    pub title: String,
    pub cover: Option<String>,
    pub songs: Vec<QqSong>,
}

#[derive(Clone)]
pub(crate) struct PhonePodcast {
    pub id: u64,
    pub title: String,
    pub subtitle: String,
    pub cover: Option<String>,
}

pub(crate) fn playlists() -> Option<Vec<Collection>> {
    let reply = PORT.get()?.request(Query::Playlists, WAIT)?;
    let lists: Vec<_> = reply.items.into_iter().filter_map(collection).collect();
    (!lists.is_empty()).then_some(lists)
}
fn tracks(query: Query<'_>) -> Option<Vec<QqSong>> {
    let reply = PORT.get()?.request(query, WAIT)?;
    let tracks: Vec<_> = reply
        .items
        .into_iter()
        .filter_map(SongRow::parse)
        .map(SongRow::song)
        .collect();
    (!tracks.is_empty()).then_some(tracks)
}
pub(crate) fn new_songs() -> Option<Vec<QqSong>> {
    tracks(Query::NewSongs)
}
pub(crate) fn search(query: &str, page: i64) -> Option<(Vec<Hit>, bool)> {
    let query = query.trim();
    if query.is_empty() || !text(query) || query.chars().count() > 120 || !(1..=100).contains(&page)
    {
        return None;
    }
    let reply = PORT.get()?.request(Query::Search(query, page), WAIT)?;
    let hits: Vec<_> = reply
        .items
        .into_iter()
        .filter_map(SongRow::parse)
        .map(SongRow::hit)
        .collect();
    (!hits.is_empty()).then_some((hits, reply.more))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufReader, PipeReader, PipeWriter, pipe};

    fn pipes() -> (Arc<Port>, BufReader<PipeReader>, PipeWriter) {
        let (requests, tx) = pipe().unwrap();
        let (replies, rx) = pipe().unwrap();
        let port = Port::with_streams(BufReader::new(replies), tx).unwrap();
        (Arc::new(port), BufReader::new(requests), rx)
    }

    fn request(reader: &mut BufReader<PipeReader>) -> Value {
        let mut raw = String::new();
        assert!(reader.read_line(&mut raw).unwrap() > 0);
        serde_json::from_str(&raw).unwrap()
    }

    #[test]
    fn caller_gets_only_public_fields_and_answers_can_arrive_in_reverse_order() {
        let (port, mut requests, mut replies) = pipes();
        let first = port.clone();
        let a = thread::spawn(move || first.request(Query::Playlists, WAIT).unwrap());
        let m1 = request(&mut requests);
        assert_eq!(m1, json!({"v":1,"id":1,"op":"playlists","limit":12}));
        let second = port.clone();
        let b = thread::spawn(move || second.request(Query::Search("测试", 1), WAIT).unwrap());
        let m2 = request(&mut requests);
        assert_eq!(
            m2,
            json!({"v":1,"id":2,"op":"search","query":"测试","page":1,"limit":30})
        );
        for id in [2, 1] {
            writeln!(replies, "{}", json!({"v":1,"id":id,"items":[id],"ok":true})).unwrap();
        }
        assert_eq!(b.join().unwrap().items, vec![json!(2)]);
        assert_eq!(a.join().unwrap().items, vec![json!(1)]);
        assert!(port.state.lock().unwrap().pending.is_empty());
    }

    #[test]
    fn timeout_late_reply_and_closed_caller_do_not_cross_requests() {
        let (port, mut requests, mut replies) = pipes();
        assert!(port.enabled());
        assert!(port.request(Query::NewSongs, Duration::ZERO).is_none());
        assert!(port.state.lock().unwrap().pending.is_empty());
        let old = request(&mut requests);
        let live = port.clone();
        let t = thread::spawn(move || live.request(Query::Mix, WAIT).unwrap());
        let current = request(&mut requests);
        for m in [old, current] {
            writeln!(
                replies,
                "{}",
                json!({"v":1,"id":m["id"],"items":[m["op"]],"ok":true})
            )
            .unwrap();
        }
        assert_eq!(t.join().unwrap().items, vec![json!("radio")]);
        let later = port.clone();
        let t = thread::spawn(move || later.request(Query::NewSongs, WAIT));
        let _ = request(&mut requests);
        drop(replies);
        assert!(t.join().unwrap().is_none());
        assert!(!port.enabled());
        assert!(port.request(Query::NewSongs, WAIT).is_none());
    }

    #[test]
    fn one_failed_request_does_not_disable_catalog_quality_hints() {
        let (port, mut requests, mut replies) = pipes();
        let client = port.clone();
        let worker = thread::spawn(move || {
            assert!(client.request(Query::Mix, WAIT).is_none());
            let response = client.request(Query::Editions("Abcd"), WAIT)?;
            checked_tiers("Abcd", response.items.into_iter().next()?)
        });
        let first = request(&mut requests);
        writeln!(replies, "{}", json!({"v":1,"id":first["id"],"ok":false})).unwrap();
        let next = request(&mut requests);
        assert_eq!(
            next,
            json!({"v":1,"id":2,"op":"editions","mid":"Abcd","limit":1})
        );
        writeln!(
            replies,
            "{}",
            json!({"v":1,"id":2,"ok":true,
            "items":[{"mid":"Abcd","tiers":[128,320,700,5500]}]})
        )
        .unwrap();
        assert_eq!(worker.join().unwrap(), Some(vec![128, 320, 700, 5500]));
        assert!(port.enabled());
    }

    #[test]
    fn quality_metadata_is_for_one_recording_and_never_contains_media() {
        assert_eq!(
            Query::Editions("Abcd").message(5),
            json!({"v":1,"id":5,"op":"editions","mid":"Abcd","limit":1})
        );
        let sample = json!({"mid":"Abcd","tiers":[320,700,4500]});
        assert_eq!(
            checked_tiers("Abcd", sample.clone()),
            Some(vec![320, 700, 4500])
        );
        assert!(checked_tiers("Other", sample).is_none());
        assert!(
            checked_tiers("Abcd", json!({"mid":"Abcd","tiers":[320],"other":"ignore"})).is_none()
        );
    }

    #[test]
    fn invalid_frames_fields_and_page_sizes_are_never_displayed() {
        for msg in [
            json!({"id":1,"ok":true,"v":2}),
            json!({"id":1,"ok":true,"v":1,"file":"test"}),
            json!({"id":0,"ok":true,"v":1}),
            json!({"id":1,"ok":true,"v":1,"items":vec![0;101]}),
        ] {
            let bytes = format!("{msg}\n");
            assert!(read_packet(&mut bytes.as_bytes()).is_none());
        }
        let mut big = vec![b' '; MAX_BYTES as usize + 1];
        big.push(b'\n');
        assert!(read_packet(&mut big.as_slice()).is_none());
        let mut row = json!({"name":"原文","id":1,"mid":"ABC","artist":"演示","album":"试音","duration_ms":123456,"album_mid":"D"});
        assert_eq!(
            SongRow::parse(row.clone()).unwrap().song().duration,
            123.456
        );
        row["mid"] = json!("../ABC");
        assert!(SongRow::parse(row.clone()).is_none());
        row["mid"] = json!("ABC");
        row["extra"] = json!("discard");
        assert!(SongRow::parse(row).is_none());
        let list=collection(json!({"id":1,"title":"演示","creator":"","plays":2,"count":10,"cover":"https://invalid.example/x"})).unwrap();
        assert!(list.cover.is_none());
    }
}
