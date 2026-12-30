//! Search and verification are explicit, session-local operations. Neither
//! uses the library page's pending request or opens an audio stream.
use super::{Server, Song, Sources, Transfer};
use crate::source_key::binding;
use egui::Context;
use luma_core::library::ServerBinding;
use std::{
    collections::{HashMap, HashSet},
    panic::{AssertUnwindSafe, catch_unwind},
    sync::{
        Arc, Mutex,
        mpsc::{self, Receiver, Sender, TryRecvError},
    },
    thread,
};

const MAX_BATCH: usize = 100;
const OFFLINE: &str = "请先连接个人服务器";

type Lookup = Result<Vec<Song>, String>;
type Task = Box<dyn FnOnce() + Send>;

#[derive(Default)]
struct Worker {
    busy: bool,
    next: Option<Task>,
}

// One worker for the picker and one for serial recovery. Replacing a selection
// coalesces requests while a cancelled socket waits for its read timeout.
#[derive(Default)]
struct Lane(Arc<Mutex<Worker>>);

struct Request<T> {
    rx: Receiver<T>,
    transfer: Arc<Transfer>,
}

impl<T> Drop for Request<T> {
    fn drop(&mut self) {
        self.transfer.cancel();
    }
}

impl Lane {
    fn clear(&self) {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).next = None;
    }

    fn start<T: Send + 'static>(
        &self,
        ctx: &Context,
        server: &Server,
        run: impl FnOnce(Server, Sender<T>) + Send + 'static,
    ) -> Result<Request<T>, String> {
        let transfer = Arc::new(Transfer::default());
        let client = server.clone().for_transfer(transfer.clone());
        let (tx, rx) = mpsc::channel();
        let repaint = ctx.clone();
        let mut worker = self.0.lock().unwrap_or_else(|e| e.into_inner());
        worker.next = Some(Box::new(move || {
            // A panic disconnects only this receiver, never the next request.
            let _ = catch_unwind(AssertUnwindSafe(|| run(client, tx)));
            repaint.request_repaint();
        }));
        if !worker.busy {
            let state = self.0.clone();
            thread::Builder::new()
                .name("Luma version lookup".into())
                .spawn(move || {
                    loop {
                        let task = {
                            let mut worker = state.lock().unwrap_or_else(|e| e.into_inner());
                            let Some(task) = worker.next.take() else {
                                worker.busy = false;
                                return;
                            };
                            task
                        };
                        task();
                    }
                })
                .map_err(|_| {
                    worker.next = None;
                    "无法启动版本查找，请稍后重试".to_owned()
                })?;
            worker.busy = true;
        }
        Ok(Request { rx, transfer })
    }
}

struct Checked {
    item: ServerBinding,
    song: Option<Song>,
}

#[derive(Default)]
struct Batch {
    job: Option<Request<Checked>>,
    processed: usize,
    total: usize,
    confirmed: usize,
}

#[derive(Default)]
pub(super) struct Resolver {
    picker: Lane,
    recovery: Lane,
    lookup: Option<Request<Lookup>>,
    batch: Option<Batch>,
    songs: HashMap<String, Song>,
    ready: Arc<HashSet<ServerBinding>>,
    tried: HashSet<ServerBinding>,
}

impl Resolver {
    fn cancel(&mut self) {
        self.lookup = None;
        self.batch = None;
        self.picker.clear();
        self.recovery.clear();
    }

    pub(super) fn reset(&mut self) {
        self.cancel();
        self.songs.clear();
        self.ready = Arc::default();
        self.tried.clear();
    }

    fn remember(&mut self, item: ServerBinding, song: Song) {
        self.tried.remove(&item);
        if !self.ready.contains(&item) {
            let ready = Arc::make_mut(&mut self.ready);
            if self.songs.contains_key(&item.key) {
                // A manual rebind can replace an edition without changing its
                // server ID. Only the new edition may refer to that song.
                ready.retain(|old| old.key != item.key);
            }
            ready.insert(item.clone());
        }
        self.songs.insert(item.key, song);
    }

    fn plan(&mut self, bindings: &[ServerBinding]) -> Vec<ServerBinding> {
        // Old and new playlist entries may share an ID. A stale entry must
        // neither become playable nor evict a confirmed current recording.
        let mut unique = HashSet::new();
        let pending: Vec<_> = bindings
            .iter()
            .filter(|&item| item.is_valid() && !self.ready.contains(item) && unique.insert(item))
            .collect();
        // Don't revisit failures until all unresolved rows have had a turn.
        // Cancelled requests only count if their results were already polled.
        if pending.iter().all(|&item| self.tried.contains(item)) {
            for &item in &pending {
                self.tried.remove(item);
            }
        }
        pending
            .into_iter()
            .filter(|&item| !self.tried.contains(item))
            .take(MAX_BATCH)
            .cloned()
            .collect()
    }
}

impl Sources {
    pub(crate) fn unique_versions(server_id: &str, songs: Vec<Song>) -> Vec<Song> {
        unique_recordings(server_id, songs)
            .map(|(_, song)| song)
            .collect()
    }

    pub(crate) fn find_version(&mut self, ctx: &Context, query: String) -> Result<(), String> {
        self.versions.lookup = None;
        self.versions.picker.clear();
        let server = self.server.as_ref().ok_or(OFFLINE)?;
        let query = query.trim();
        if query.is_empty() || query.chars().count() > 1025 || query.chars().any(char::is_control) {
            return Err("请填写有效的歌名或歌手".into());
        }
        let query = query.to_owned();
        self.versions.lookup =
            Some(self.versions.picker.start(ctx, server, move |client, tx| {
                let _ = tx.send(client.search(&query));
            })?);
        Ok(())
    }

    pub(crate) fn version_result(&mut self) -> Option<Result<Vec<Song>, String>> {
        let result = match self.versions.lookup.as_ref()?.rx.try_recv() {
            Ok(result) => result,
            Err(TryRecvError::Empty) => return None,
            Err(TryRecvError::Disconnected) => Err("版本查找中断，请重试".into()),
        };
        self.versions.lookup = None;
        Some(result)
    }

    pub(crate) fn restore_versions(
        &mut self,
        ctx: &Context,
        bindings: Vec<ServerBinding>,
    ) -> Result<(), String> {
        let server = self.server.as_ref().ok_or(OFFLINE)?;
        self.versions.batch = None;
        self.versions.recovery.clear();
        let items = self.versions.plan(&bindings);
        let total = items.len();
        let mut batch = Batch {
            total,
            ..Default::default()
        };
        if total > 0 {
            let repaint = ctx.clone();
            batch.job = Some(
                self.versions
                    .recovery
                    .start(ctx, server, move |client, tx| {
                        check_groups(&client, items, tx, &repaint);
                    })?,
            );
        }
        self.versions.batch = Some(batch);
        ctx.request_repaint();
        Ok(())
    }

    pub(crate) fn restore_status(&mut self) -> Option<(usize, usize, usize)> {
        let mut batch = self.versions.batch.take()?;
        if let Some(job) = &batch.job {
            while batch.processed < batch.total {
                match job.rx.try_recv() {
                    Ok(Checked { item, song }) => {
                        batch.processed += 1;
                        // Never replace a newer manual choice with an old reply.
                        if let Some(song) = song
                            && !self.versions.songs.contains_key(&item.key)
                        {
                            self.versions.remember(item.clone(), song);
                        }
                        if self.versions.ready.contains(&item) {
                            batch.confirmed += 1;
                        } else {
                            self.versions.tried.insert(item);
                        }
                    }
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) => {
                        // Close an interrupted batch without caching guesses.
                        batch.processed = batch.total;
                        break;
                    }
                }
            }
        }
        let status = (batch.processed, batch.total, batch.confirmed);
        if batch.processed < batch.total {
            self.versions.batch = Some(batch);
        }
        Some(status)
    }

    pub(crate) fn cancel_versions(&mut self) {
        self.versions.cancel();
    }

    pub(crate) fn register_version(&mut self, song: Song) -> Option<ServerBinding> {
        let item = binding(self.server_id()?, &song)?;
        self.versions.remember(item.clone(), song);
        Some(item)
    }

    pub(crate) fn version(&self, key: &str) -> Option<&Song> {
        self.versions.songs.get(key)
    }

    pub(crate) fn ready_versions(&self) -> &Arc<HashSet<ServerBinding>> {
        &self.versions.ready
    }
}

// Check every raw ID before validation. Discarding an invalid row first could
// disguise a conflicting edition. Keep the server order of the surviving IDs.
fn unique_recordings(
    server_id: &str,
    songs: Vec<Song>,
) -> impl Iterator<Item = (ServerBinding, Song)> + '_ {
    let mut positions = HashMap::new();
    let mut rows: Vec<Option<Song>> = Vec::new();
    for song in songs {
        let index = *positions.entry(song.id.clone()).or_insert(rows.len());
        if index == rows.len() {
            rows.push(Some(song));
        } else if let Some(first) = &rows[index]
            && (first.title != song.title
                || first.artist != song.artist
                || first.album != song.album
                || first.duration != song.duration)
        {
            rows[index] = None;
        }
    }
    rows.into_iter()
        .flatten()
        .filter_map(move |song| binding(server_id, &song).map(|item| (item, song)))
}

// A title and artist can identify several album editions. One response can
// verify all of them, but only an exact key, title, artist, album and duration
// match can supply a playable server ID. The network worker never owns a cache.
fn check_groups(server: &Server, items: Vec<ServerBinding>, tx: Sender<Checked>, ctx: &Context) {
    let mut groups: HashMap<String, Vec<ServerBinding>> = HashMap::new();
    let mut queries = Vec::new();
    for item in items {
        let query = format!("{} {}", item.title, item.artist)
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        groups
            .entry(query.clone())
            .or_insert_with(|| {
                queries.push(query);
                Vec::new()
            })
            .push(item);
    }
    for query in queries {
        let songs = server.search(&query).unwrap_or_default();
        let mut hits: HashMap<_, _> = unique_recordings(server.identifier(), songs).collect();
        for item in groups.remove(&query).unwrap_or_default() {
            let song = hits.remove(&item);
            if tx.send(Checked { item, song }).is_err() {
                return;
            }
        }
        ctx.request_repaint();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::provider::tests::{listener, mock, respond};
    use std::time::{Duration, Instant};

    fn song(id: &str) -> Song {
        Song {
            id: id.to_owned(),
            title: "测试曲目".into(),
            artist: "测试者".into(),
            album: "原版".into(),
            duration: 123.0,
        }
    }

    fn reply(ids: &[&str]) -> Vec<u8> {
        let rows: Vec<_> = ids
            .iter()
            .map(|id| {
                serde_json::json!({
                    "id":id, "title":"测试曲目", "artist":"测试者", "album":"原版", "duration":123
                })
            })
            .collect();
        serde_json::to_vec(&serde_json::json!({
            "subsonic-response":{"status":"ok","searchResult3":{"song":rows}}
        }))
        .unwrap()
    }

    fn wait_result(page: &mut Sources) -> Lookup {
        let start = Instant::now();
        loop {
            if let Some(result) = page.version_result() {
                assert!(page.version_result().is_none());
                return result;
            }
            assert!(start.elapsed() < Duration::from_secs(5));
            thread::sleep(Duration::from_millis(4));
        }
    }

    fn wait_batch(page: &mut Sources, total: usize, confirmed: usize) {
        let start = Instant::now();
        let mut last = (0, 0);
        loop {
            let (done, count, hits) = page.restore_status().unwrap();
            assert_eq!(count, total);
            assert!(last.0 <= done && done <= count);
            assert!(last.1 <= hits && hits <= done);
            if done == count {
                assert_eq!(hits, confirmed);
                assert!(page.restore_status().is_none());
                return;
            }
            last = (done, hits);
            assert!(start.elapsed() < Duration::from_secs(5));
            thread::sleep(Duration::from_millis(4));
        }
    }

    #[test]
    fn picker_survives_navigation_but_never_registers_the_first_hit_automatically() {
        let ctx = Context::default();
        let data = reply(&["first", "chosen"]);
        let (server, mock_task) = mock("search3", "200 OK", data.len() as u64, data);
        let mut page = Sources::default();
        assert!(page.find_version(&ctx, "测试".into()).is_err());
        assert!(page.restore_versions(&ctx, vec![]).is_err());
        assert!(page.register_version(song("first")).is_none());
        page.connect_fixture(server.clone());
        page.songs = vec![song("other-page")];
        assert!(page.find_version(&ctx, " ".into()).is_err());
        page.find_version(&ctx, "  测试曲目 测试者  ".into())
            .unwrap();
        page.deactivate();
        let mut hits = wait_result(&mut page).unwrap();
        assert_eq!(mock_task.join().unwrap()["query"], "测试曲目 测试者");
        assert_eq!(page.songs[0].id, "other-page");
        assert!(page.pending.is_none() && page.ready_versions().is_empty());
        let selected = page.register_version(hits.pop().unwrap()).unwrap();
        assert_eq!(page.version(&selected.key).unwrap().id, "chosen");
        page.cancel_versions();
        assert!(page.ready_versions().contains(&selected));
        page.connect_fixture(server);
        assert!(page.ready_versions().is_empty() && page.version(&selected.key).is_none());
    }

    #[test]
    fn recovery_checks_server_id_recording_and_metadata_with_one_request_per_query() {
        let ctx = Context::default();
        let data = reply(&["wrong-album", "wrong-duration", "other-host", "same"]);
        let (server, task) = mock("search3", "200 OK", data.len() as u64, data);
        let make = |id: &str| binding(server.identifier(), &song(id)).unwrap();
        let good = make("same");
        let mut stale = good.clone();
        stale.album = "另一个版本".into();
        let mut wrong_album = make("wrong-album");
        wrong_album.album = "现场".into();
        let mut wrong_duration = make("wrong-duration");
        wrong_duration.duration_ms += 1;
        let other = binding("https://other.invalid/rest/", &song("other-host")).unwrap();
        let mut broken = make("broken");
        broken.key.clear();
        let mut page = Sources::default();
        page.connect_fixture(server.clone());
        let ready = page.register_version(song("already-confirmed")).unwrap();
        page.restore_versions(
            &ctx,
            vec![
                good.clone(),
                good.clone(),
                stale.clone(),
                make("wrong-id"),
                wrong_duration,
                other,
                wrong_album,
                broken,
                ready.clone(),
            ],
        )
        .unwrap();
        page.deactivate();
        wait_batch(&mut page, 6, 1);
        assert_eq!(task.join().unwrap()["query"], "测试曲目 测试者");
        assert_eq!(page.ready_versions().len(), 2);
        assert_eq!(page.version(&good.key).unwrap().id, "same");
        assert!(page.ready_versions().contains(&ready));
        assert!(page.ready_versions().contains(&good));
        assert!(!page.ready_versions().contains(&stale));
        page.restore_versions(&ctx, vec![ready, good.clone()])
            .unwrap();
        wait_batch(&mut page, 0, 0);

        assert_eq!(page.versions.plan(&[good.clone(), stale.clone()]), [stale]);
        assert!(page.ready_versions().contains(&good));
    }

    #[test]
    fn a_rebind_changes_the_snapshot_only_when_the_edition_changes() {
        let (server, _socket) = listener();
        let mut page = Sources::default();
        page.connect_fixture(server);
        let old = page.register_version(song("shared")).unwrap();
        let snapshot = Arc::clone(page.ready_versions());
        page.register_version(song("shared")).unwrap();
        assert!(Arc::ptr_eq(page.ready_versions(), &snapshot));
        let mut edited = song("shared");
        edited.duration += 1.0;
        let current = page.register_version(edited).unwrap();
        assert_eq!(old.key, current.key);
        assert!(!Arc::ptr_eq(page.ready_versions(), &snapshot));
        assert!(snapshot.contains(&old));
        assert!(page.ready_versions().contains(&current));
        assert!(!page.ready_versions().contains(&old));
        assert_eq!(page.version(&current.key).unwrap().duration, 124.0);
    }

    #[test]
    fn picker_deduplicates_in_order_and_rejects_invalid_or_disputed_ids() {
        let mut invalid = song("conflict");
        invalid.duration = 90_000.;
        let mut invalid_single = song("invalid");
        invalid_single.album = "file:///unusable".into();
        let mut alternate = song("other");
        alternate.artist = "不同歌手".into();
        let hits = Sources::unique_versions(
            "https://example.invalid/rest/",
            vec![
                song("first"),
                invalid,
                song("first"),
                song("conflict"),
                song("other"),
                invalid_single,
                song("second"),
                alternate,
                song("other"),
            ],
        );
        assert_eq!(
            hits.iter().map(|s| s.id.as_str()).collect::<Vec<_>>(),
            ["first", "second"]
        );
    }

    #[test]
    fn two_failed_batches_do_not_hide_the_last_recording_or_prevent_a_retry() {
        let ctx = Context::default();
        let (server, socket) = listener();
        let records: Vec<_> = (0..=2 * MAX_BATCH)
            .map(|i| binding(server.identifier(), &song(&i.to_string())).unwrap())
            .collect();
        let task = thread::spawn(move || {
            for _ in 0..4 {
                let data = reply(&["200"]);
                respond(&socket, "search3", "200 OK", data.len() as u64, &data);
            }
        });
        let mut page = Sources::default();
        page.connect_fixture(server);
        for (total, hits) in [(100, 0), (100, 0), (1, 1), (100, 0)] {
            page.restore_versions(&ctx, records.clone()).unwrap();
            wait_batch(&mut page, total, hits);
        }
        task.join().unwrap();
        assert_eq!(page.ready_versions().len(), 1);
        assert_eq!(page.version(&records[200].key).unwrap().id, "200");
    }

    #[test]
    fn an_ambiguous_remote_id_is_rejected_regardless_of_response_order() {
        let ctx = Context::default();
        let mut response: serde_json::Value =
            serde_json::from_slice(&reply(&["a", "a", "b", "b", "c", "c", "d", "d"])).unwrap();
        let rows = &mut response["subsonic-response"]["searchResult3"]["song"];
        rows[1]["artist"] = "其他歌手".into();
        rows[2]["title"] = "另一首歌".into();
        rows[4]["duration"] = 90_000.into();
        rows[7]["album"] = "file:///unusable".into();
        let data = serde_json::to_vec(&response).unwrap();
        let (server, task) = mock("search3", "200 OK", data.len() as u64, data);
        let items = ["a", "b", "c", "d"].map(|id| binding(server.identifier(), &song(id)).unwrap());
        let mut page = Sources::default();
        page.connect_fixture(server);
        page.restore_versions(&ctx, items.into()).unwrap();
        wait_batch(&mut page, 4, 0);
        task.join().unwrap();
        assert!(page.ready_versions().is_empty());
    }

    #[test]
    fn cancellation_discards_buffered_and_late_replies_without_touching_page_requests() {
        let ctx = Context::default();
        let (server, _socket) = listener();
        for logout in [false, true] {
            let mut page = Sources::default();
            page.connect_fixture(server.clone());
            let (_ordinary, rx) = mpsc::channel();
            page.pending = Some(crate::sources::Pending {
                queued: None,
                rx,
                message: String::new(),
                transfer: None,
            });
            let (lookup, rx) = mpsc::channel();
            page.versions.lookup = Some(Request {
                rx,
                transfer: Arc::default(),
            });
            let (batch, rx) = mpsc::channel();
            let item = binding(server.identifier(), &song("old")).unwrap();
            page.versions.batch = Some(Batch {
                job: Some(Request {
                    rx,
                    transfer: Arc::default(),
                }),
                total: 1,
                ..Default::default()
            });
            assert!(lookup.send(Ok(vec![song("old")])).is_ok());
            assert!(
                batch
                    .send(Checked {
                        item: item.clone(),
                        song: Some(song("old"))
                    })
                    .is_ok()
            );
            if logout {
                page.clear(&ctx);
                page.connect_fixture(server.clone());
            } else {
                page.cancel_versions();
                assert!(page.pending.is_some());
            }
            assert!(lookup.send(Ok(vec![])).is_err());
            assert!(batch.send(Checked { item, song: None }).is_err());
            assert!(page.version_result().is_none() && page.restore_status().is_none());
            assert!(page.ready_versions().is_empty());
        }
    }

    #[test]
    fn a_busy_picker_runs_only_one_worker_and_keeps_the_latest_choice() {
        let ctx = Context::default();
        let (server, _socket) = listener();
        let mut page = Sources::default();
        page.connect_fixture(server.clone());
        let (unlock, wait) = mpsc::channel::<()>();
        let (started, events) = mpsc::channel();
        let first = started.clone();
        page.versions.lookup = Some(
            page.versions
                .picker
                .start(&ctx, &server, move |_, tx| {
                    let _ = first.send(0);
                    let _ = wait.recv_timeout(Duration::from_secs(5));
                    let _ = tx.send(Ok(vec![song("old")]));
                })
                .unwrap(),
        );
        assert_eq!(events.recv_timeout(Duration::from_secs(2)).unwrap(), 0);
        for i in 1..=30 {
            page.cancel_versions();
            let started = started.clone();
            page.versions.lookup = Some(
                page.versions
                    .picker
                    .start(&ctx, &server, move |_, tx| {
                        let _ = started.send(i);
                        let _ = tx.send(Ok(vec![song(&i.to_string())]));
                    })
                    .unwrap(),
            );
        }
        assert!(events.try_recv().is_err());
        drop(unlock);
        assert_eq!(wait_result(&mut page).unwrap()[0].id, "30");
        assert_eq!(events.try_iter().collect::<Vec<_>>(), [30]);
    }
}
