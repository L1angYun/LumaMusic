//! Anonymous recommendations and a separate in-memory cache for search rows.
use std::{
    collections::{HashMap, VecDeque},
    sync::{
        Arc, Mutex,
        mpsc::{self, Receiver, Sender, SyncSender, TryRecvError},
    },
    thread,
    time::{Duration, Instant},
};

use egui::{ColorImage, Context, TextureHandle, TextureId, TextureOptions};

use crate::{
    library::QqSong,
    qq_cover::AlbumMid,
    qq_discovery::{self, Collection},
};

const REFRESH_INTERVAL: Duration = Duration::from_secs(5);
const COVER_LIMIT: usize = 12;
const WORKERS: usize = 3;
const UPLOADS_PER_FRAME: usize = 2;
type Reply<T> = Result<Vec<T>, String>;

struct Section<T> {
    rows: Vec<T>,
    pending: Option<Receiver<Reply<T>>>,
    started: Option<Instant>,
    error: Option<String>,
}

impl<T> Default for Section<T> {
    fn default() -> Self {
        Self {
            rows: Vec::new(),
            pending: None,
            started: None,
            error: None,
        }
    }
}

impl<T> Section<T> {
    fn wait(&self, now: Instant) -> Option<Duration> {
        REFRESH_INTERVAL
            .checked_sub(now.saturating_duration_since(self.started?))
            .filter(|delay| !delay.is_zero())
    }

    fn begin(&mut self, now: Instant, refresh: bool, launch: impl FnOnce() -> Receiver<Reply<T>>) {
        if self.pending.is_some()
            || (!refresh && self.started.is_some())
            || self.wait(now).is_some()
        {
            return;
        }
        self.started = Some(now);
        self.error = None;
        self.pending = Some(launch());
    }

    /// True only when rows have actually been replaced.
    fn poll(&mut self) -> bool {
        let Some(rx) = &self.pending else {
            return false;
        };
        let reply = match rx.try_recv() {
            Ok(value) => value,
            Err(TryRecvError::Empty) => return false,
            Err(TryRecvError::Disconnected) => Err("推荐内容加载中断，请稍后重试".into()),
        };
        self.pending = None;
        match reply {
            Ok(rows) => {
                self.rows = rows;
                true
            }
            Err(error) => {
                self.error = Some(error);
                false
            }
        }
    }
}

fn request<T: Send + 'static>(ctx: &Context, fetch: fn() -> Reply<T>) -> Receiver<Reply<T>> {
    let (tx, rx) = mpsc::channel();
    let wake = ctx.clone();
    if thread::Builder::new()
        .name("QQ discovery".into())
        .spawn(move || {
            if tx.send(fetch()).is_ok() {
                wake.request_repaint();
            }
        })
        .is_err()
    {
        // The disconnected receiver becomes a retryable error on the next poll.
        ctx.request_repaint();
    }
    rx
}

type Image = (String, ColorImage);
struct Job {
    url: String,
    done: Sender<Image>,
}

#[derive(Default)]
pub(crate) struct Covers {
    textures: HashMap<String, TextureHandle>,
    queue: Arc<Mutex<VecDeque<Job>>>,
    workers: Vec<SyncSender<()>>,
    ready: Option<Receiver<Image>>,
    frame: u64,
    uploaded: usize,
}

impl Covers {
    /// Replace the bounded artwork queue with explicit public URLs.  Used by
    /// the phone recommendation page, which mixes covers from several modules.
    pub(crate) fn replace_urls(&mut self, urls: &[String], limit: usize) -> usize {
        let mut wanted = Vec::new();
        for url in urls.iter().take(limit) {
            if !url.is_empty() && !wanted.contains(url) {
                wanted.push(url.clone());
            }
        }
        self.textures.retain(|url, _| wanted.contains(url));
        let (done, ready) = mpsc::channel();
        let jobs: VecDeque<_> = wanted
            .into_iter()
            .filter(|url| !self.textures.contains_key(url))
            .map(|url| Job {
                url: url.clone(),
                done: done.clone(),
            })
            .collect();
        let count = jobs.len();
        self.ready = (count != 0).then_some(ready);
        *self.queue.lock().unwrap() = jobs;
        count
    }

    pub(crate) fn texture(&self, url: &str) -> Option<TextureId> {
        self.textures.get(url).map(TextureHandle::id)
    }

    /// Swap the queue and reply channel together. In-flight requests from the
    /// previous page can finish, but their old receiver will have been dropped.
    fn replace(&mut self, lists: &[Collection]) -> usize {
        let mut urls = Vec::new();
        for url in lists
            .iter()
            .take(COVER_LIMIT)
            .filter_map(|row| row.cover.as_deref())
        {
            if !url.is_empty() && !urls.contains(&url) {
                urls.push(url);
            }
        }
        self.textures.retain(|url, _| urls.contains(&url.as_str()));
        let (done, ready) = mpsc::channel();
        let jobs: VecDeque<_> = urls
            .into_iter()
            .filter(|url| !self.textures.contains_key(*url))
            .map(|url| Job {
                url: url.to_owned(),
                done: done.clone(),
            })
            .collect();
        let count = jobs.len();
        self.ready = (count != 0).then_some(ready);
        *self.queue.lock().unwrap() = jobs;
        count
    }

    pub(crate) fn dispatch(&mut self, ctx: &Context, count: usize) {
        if count == 0 {
            return;
        }
        // A worker drains the latest page on wake. A full signal channel
        // already has a wake-up pending, even if the previous page is busy.
        self.workers.retain(|worker| {
            !matches!(
                worker.try_send(()),
                Err(mpsc::TrySendError::Disconnected(_))
            )
        });
        for _ in self.workers.len()..WORKERS.min(count) {
            let (signal, wake) = mpsc::sync_channel(1);
            let queue = Arc::downgrade(&self.queue);
            let ctx = ctx.clone();
            let worker = thread::Builder::new()
                .name("QQ artwork".into())
                .spawn(move || {
                    // Release the queue lock before any network or decode work.
                    let next = || queue.upgrade().and_then(|q| q.lock().ok()?.pop_front());
                    while wake.recv().is_ok() {
                        while let Some(job) = next() {
                            if let Ok(image) = crate::qq_cover::thumbnail(&job.url)
                                && job.done.send((job.url, image)).is_ok()
                            {
                                ctx.request_repaint();
                            }
                        }
                    }
                });
            if worker.is_ok() && signal.try_send(()).is_ok() {
                self.workers.push(signal);
            }
        }
    }

    pub(crate) fn upload(&mut self, ctx: &Context) {
        let Some(ready) = &self.ready else {
            return;
        };
        let frame = ctx.cumulative_frame_nr();
        if self.frame != frame {
            self.frame = frame;
            self.uploaded = 0;
        }
        for (url, image) in ready.try_iter().take(UPLOADS_PER_FRAME - self.uploaded) {
            let texture = ctx.load_texture("QQ playlist", image, TextureOptions::LINEAR);
            self.textures.insert(url, texture);
            self.uploaded += 1;
            if self.uploaded == UPLOADS_PER_FRAME {
                ctx.request_repaint();
            }
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub(crate) enum SongSource {
    #[default]
    Releases,
    Radio,
}

#[derive(Default)]
pub(crate) struct Feed {
    lists: Section<Collection>,
    songs: Section<QqSong>,
    radio: Section<QqSong>,
    pub(crate) source: SongSource,
    covers: Covers,
}

impl Feed {
    pub(crate) fn begin(&mut self, ctx: &Context, refresh: bool) {
        let now = Instant::now();
        self.lists
            .begin(now, refresh, || request(ctx, qq_discovery::playlists));
        match self.source {
            SongSource::Releases => self
                .songs
                .begin(now, refresh, || request(ctx, qq_discovery::new_songs)),
            SongSource::Radio => self
                .radio
                .begin(now, refresh, || request(ctx, crate::qq_catalog_port::radio)),
        }
    }

    pub(crate) fn poll(&mut self, ctx: &Context) {
        self.songs.poll();
        self.radio.poll();
        if self.lists.poll() {
            let count = self.covers.replace(&self.lists.rows);
            self.covers.dispatch(ctx, count);
        }
        self.covers.upload(ctx);
    }

    pub(crate) fn lists(&self) -> &[Collection] {
        &self.lists.rows
    }

    fn selected(&self) -> &Section<QqSong> {
        match self.source {
            SongSource::Releases => &self.songs,
            SongSource::Radio => &self.radio,
        }
    }

    pub(crate) fn songs(&self) -> &[QqSong] {
        &self.selected().rows
    }

    pub(crate) fn cover(&self, id: i64) -> Option<TextureId> {
        let url = self
            .lists()
            .iter()
            .take(COVER_LIMIT)
            .find(|row| row.id == id)?
            .cover
            .as_deref()?;
        self.covers.textures.get(url).map(TextureHandle::id)
    }

    pub(crate) fn loading(&self) -> bool {
        self.lists.pending.is_some() || self.selected().pending.is_some()
    }

    pub(crate) fn refresh_wait(&self) -> Option<Duration> {
        let now = Instant::now();
        self.lists.wait(now).max(self.selected().wait(now))
    }

    pub(crate) fn error(&self) -> Option<&str> {
        match (
            self.lists.error.as_deref(),
            self.selected().error.as_deref(),
        ) {
            (Some(_), Some(_)) if self.source == SongSource::Radio => {
                Some("推荐歌单和随心听暂时无法更新，请稍后重试")
            }
            (Some(_), Some(_)) => Some("推荐歌单和新歌暂时无法更新，请稍后重试"),
            (lists, songs) => lists.or(songs),
        }
    }
}

const ALBUM_WORKERS: usize = 2;
const ALBUM_QUEUE: usize = 12;
const ALBUM_TEXTURES: usize = 48;
const ALBUM_FAILURES: usize = 48;
const ALBUM_RETRY: Duration = Duration::from_secs(45);

// Each worker has one outstanding MID, including replies awaiting upload.
// Keeping the waiting list on the UI thread lets scrolling discard stale work.
struct AlbumWorker {
    jobs: SyncSender<AlbumMid>,
    replies: Receiver<Option<ColorImage>>,
    busy: Option<AlbumMid>,
}

impl AlbumWorker {
    fn spawn(ctx: &Context) -> Option<Self> {
        let (jobs, input) = mpsc::sync_channel(1);
        let (output, replies) = mpsc::sync_channel(1);
        let ctx = ctx.clone();
        thread::Builder::new()
            .name("QQ album thumbnail".into())
            .spawn(move || {
                while let Ok(mid) = input.recv() {
                    if output.send(crate::qq_cover::album_thumbnail(mid)).is_err() {
                        break;
                    }
                    ctx.request_repaint();
                }
            })
            .ok()?;
        Some(Self {
            jobs,
            replies,
            busy: None,
        })
    }
}

/// Only visible search rows submit work. At 150×150 RGBA the texture cache
/// holds at most 4,320,000 bytes of pixels, plus at most two pending images.
#[derive(Default)]
pub(crate) struct Albums {
    textures: HashMap<AlbumMid, (TextureHandle, u64)>,
    failures: VecDeque<(AlbumMid, Instant)>,
    queue: VecDeque<AlbumMid>,
    queued_frame: u64,
    polled_frame: Option<u64>,
    workers: [Option<AlbumWorker>; ALBUM_WORKERS],
}

impl Albums {
    pub(crate) fn show(&mut self, ctx: &Context, album_mid: &str) -> Option<TextureId> {
        let frame = ctx.cumulative_frame_nr();
        if self.queued_frame != frame {
            self.queue.clear();
            self.queued_frame = frame;
        }
        let mid = AlbumMid::parse(album_mid)?;
        if let Some((texture, touched)) = self.textures.get_mut(&mid) {
            *touched = frame;
            return Some(texture.id());
        }
        if let Some((_, retry)) = self.failures.iter().find(|(id, _)| *id == mid)
            && let Some(delay) = retry.checked_duration_since(Instant::now())
            && !delay.is_zero()
        {
            ctx.request_repaint_after(delay);
            return None;
        }
        if self.queue.len() < ALBUM_QUEUE
            && !self.queue.contains(&mid)
            && !self.workers.iter().flatten().any(|w| w.busy == Some(mid))
        {
            // When poll precedes painting, wake once to dispatch new demand.
            // Busy workers request their own repaint upon completion.
            if self.queue.is_empty()
                && self
                    .workers
                    .iter()
                    .any(|w| w.as_ref().is_none_or(|w| w.busy.is_none()))
            {
                ctx.request_repaint();
            }
            self.queue.push_back(mid);
        }
        None
    }

    pub(crate) fn poll(&mut self, ctx: &Context) {
        self.poll_with(ctx, || AlbumWorker::spawn(ctx));
    }

    fn poll_with(&mut self, ctx: &Context, mut spawn: impl FnMut() -> Option<AlbumWorker>) {
        let frame = ctx.cumulative_frame_nr();
        // Even with multiple layout passes, drain at most one image per worker.
        if self.polled_frame.replace(frame) == Some(frame) {
            return;
        }
        if frame.saturating_sub(self.queued_frame) > 1 {
            self.queue.clear();
        }
        let now = Instant::now();
        while self
            .failures
            .front()
            .is_some_and(|(_, retry)| *retry <= now)
        {
            self.failures.pop_front();
        }
        for i in 0..ALBUM_WORKERS {
            if let Some(worker) = &mut self.workers[i]
                && let Some(mid) = worker.busy
            {
                let image = match worker.replies.try_recv() {
                    Err(TryRecvError::Empty) => continue,
                    Err(TryRecvError::Disconnected) => {
                        self.workers[i] = None;
                        None
                    }
                    Ok(image) => {
                        worker.busy = None;
                        image
                    }
                };
                if let Some(image) = image {
                    if self.textures.len() >= ALBUM_TEXTURES
                        && let Some(old) = self
                            .textures
                            .iter()
                            .min_by_key(|(_, (_, touched))| *touched)
                            .map(|(&key, _)| key)
                    {
                        self.textures.remove(&old);
                    }
                    let texture = ctx.load_texture("QQ album", image, TextureOptions::LINEAR);
                    self.textures.insert(mid, (texture, frame));
                    if self.queued_frame == frame {
                        ctx.request_repaint();
                    }
                } else {
                    self.failed(mid, now);
                }
            }
            let Some(mid) = self.queue.pop_front() else {
                continue;
            };
            if self.workers[i].is_none() {
                self.workers[i] = spawn();
            }
            if let Some(worker) = &mut self.workers[i]
                && worker.jobs.try_send(mid).is_ok()
            {
                worker.busy = Some(mid);
            } else {
                self.workers[i] = None;
                self.failed(mid, now);
            }
        }
    }

    fn failed(&mut self, mid: AlbumMid, now: Instant) {
        if self.failures.len() == ALBUM_FAILURES {
            self.failures.pop_front();
        }
        self.failures.push_back((mid, now + ALBUM_RETRY));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn list(id: i64, cover: Option<String>) -> Collection {
        Collection {
            id,
            title: format!("歌单 {id}"),
            creator: String::new(),
            plays: 0,
            count: 0,
            cover,
        }
    }

    fn launch<T>(section: &mut Section<T>, now: Instant, refresh: bool) -> Sender<Reply<T>> {
        let (tx, rx) = mpsc::channel();
        section.begin(now, refresh, || rx);
        tx
    }

    #[test]
    fn first_entry_refresh_spacing_and_disconnection_are_independent_of_frames() {
        let mut section = Section::<u8>::default();
        let start = Instant::now();
        let later = start + REFRESH_INTERVAL;
        let tx = launch(&mut section, start, false);
        assert_eq!(section.wait(start), Some(REFRESH_INTERVAL));
        assert_eq!(section.wait(later), None);
        section.begin(later, true, || panic!("already in flight"));
        tx.send(Ok(vec![1])).unwrap();
        assert!(section.poll());
        section.begin(later, false, || panic!("already loaded"));
        section.begin(start, true, || panic!("too soon"));

        drop(launch(&mut section, later, true));
        assert!(!section.poll());
        assert!(section.error.is_some() && section.pending.is_none());
        assert_eq!(section.rows, [1]);
        section.begin(later + REFRESH_INTERVAL, false, || panic!("implicit retry"));
        let retry = launch(&mut section, later + REFRESH_INTERVAL, true);
        retry.send(Ok(vec![2])).unwrap();
        assert!(section.poll());
        assert!(section.error.is_none());
        assert_eq!(section.rows, [2]);
    }

    #[test]
    fn each_section_commits_only_its_own_success_and_retains_old_rows_on_error() {
        let ctx = Context::default();
        let mut feed = Feed::default();
        let now = Instant::now();
        assert_eq!(feed.refresh_wait(), None);
        feed.lists.rows = vec![list(1, None)];
        let lists = launch(&mut feed.lists, now, false);
        let songs = launch(&mut feed.songs, now, false);
        songs
            .send(Ok(vec![QqSong {
                title: "合成曲目".into(),
                ..Default::default()
            }]))
            .unwrap();
        feed.poll(&ctx);
        assert!(feed.loading());
        assert_eq!(feed.lists()[0].id, 1);
        assert_eq!(feed.songs()[0].title, "合成曲目");
        lists.send(Err("歌单不可用".into())).unwrap();
        feed.poll(&ctx);
        assert!(!feed.loading());
        assert_eq!(feed.lists()[0].id, 1);
        assert_eq!(feed.error(), Some("歌单不可用"));

        let later = now + REFRESH_INTERVAL;
        let lists = launch(&mut feed.lists, later, true);
        let songs = launch(&mut feed.songs, later, true);
        assert!(feed.error().is_none());
        lists.send(Ok(vec![list(2, None)])).unwrap();
        songs.send(Err("新歌不可用".into())).unwrap();
        feed.poll(&ctx);
        assert!(!feed.loading());
        assert_eq!(feed.lists()[0].id, 2);
        assert_eq!(feed.songs()[0].title, "合成曲目");
        assert_eq!(feed.error(), Some("新歌不可用"));
    }

    #[test]
    fn late_radio_replies_and_errors_stay_with_their_own_source() {
        let ctx = Context::default();
        let mut feed = Feed::default();
        let now = Instant::now();
        let song = |title: &str| QqSong {
            title: title.into(),
            ..Default::default()
        };
        feed.songs.rows = vec![song("新歌")];
        assert_eq!(feed.source, SongSource::Releases);
        assert!(feed.radio.started.is_none());
        feed.source = SongSource::Radio;
        let radio = launch(&mut feed.radio, now, false);
        assert!(feed.loading() && feed.songs().is_empty());

        feed.source = SongSource::Releases;
        assert!(!feed.loading() && feed.refresh_wait().is_none());
        radio.send(Ok(vec![song("电台曲目")])).unwrap();
        feed.poll(&ctx);
        assert_eq!(feed.songs()[0].title, "新歌");
        feed.source = SongSource::Radio;
        assert_eq!(feed.songs()[0].title, "电台曲目");
        let retry = launch(&mut feed.radio, now + REFRESH_INTERVAL, true);
        retry.send(Err("随心听不可用".into())).unwrap();
        feed.poll(&ctx);
        assert_eq!(feed.error(), Some("随心听不可用"));
        assert_eq!(feed.songs()[0].title, "电台曲目");
        feed.source = SongSource::Releases;
        assert!(feed.error().is_none());
        assert_eq!(feed.songs()[0].title, "新歌");
    }

    #[test]
    fn rapid_page_changes_reuse_three_workers_with_one_pending_wake_each() {
        let ctx = Context::default();
        let mut covers = Covers::default();
        let mut inboxes = Vec::new();
        for _ in 0..3 {
            let (tx, rx) = mpsc::sync_channel(1);
            covers.workers.push(tx);
            inboxes.push(rx);
        }
        covers.dispatch(&ctx, 12);
        covers.dispatch(&ctx, 12);
        assert_eq!(covers.workers.len(), 3);
        for rx in inboxes {
            assert_eq!(rx.try_iter().count(), 1);
        }
    }

    fn pixel() -> ColorImage {
        ColorImage::filled([1, 1], egui::Color32::WHITE)
    }

    // Supply both ends of the worker channels in memory. No album test uses a
    // real worker, opens the network or waits for a wall-clock deadline.
    fn fake_worker() -> (
        AlbumWorker,
        Receiver<AlbumMid>,
        SyncSender<Option<ColorImage>>,
    ) {
        let (jobs, input) = mpsc::sync_channel(1);
        let (output, replies) = mpsc::sync_channel(1);
        (
            AlbumWorker {
                jobs,
                replies,
                busy: None,
            },
            input,
            output,
        )
    }

    fn album(n: usize) -> String {
        format!("A{n:013}")
    }

    fn next_frame(ctx: &Context) {
        let _ = ctx.run(Default::default(), |_| {});
    }

    #[test]
    fn visible_albums_share_two_workers_and_replace_stale_waiting_rows() {
        let ctx = Context::default();
        let mut albums = Albums::default();
        for bad in ["", "12345678901234", "https://bad/", "A123456789012?"] {
            assert!(albums.show(&ctx, bad).is_none());
        }
        assert!(albums.queue.is_empty());
        for i in 0..100 {
            assert!(albums.show(&ctx, &album(i)).is_none());
            assert!(albums.show(&ctx, &album(i)).is_none());
        }
        assert_eq!(albums.queue.len(), ALBUM_QUEUE);
        let mut channels = Vec::new();
        albums.poll_with(&ctx, || {
            let (worker, input, output) = fake_worker();
            channels.push((input, output));
            Some(worker)
        });
        assert_eq!(channels.len(), 2);
        for (i, (input, output)) in channels.iter().enumerate() {
            assert_eq!(input.try_recv().ok(), AlbumMid::parse(&album(i)));
            output.try_send(Some(pixel())).unwrap();
        }
        albums.poll_with(&ctx, || panic!("duplicate poll"));
        assert!(albums.textures.is_empty());
        next_frame(&ctx);
        // The first two are still in flight. Only the new visible rows may run next.
        for i in [0, 1, 90, 90, 91] {
            assert!(albums.show(&ctx, &album(i)).is_none());
        }
        assert_eq!(albums.queue.len(), 2);
        albums.poll_with(&ctx, || panic!("workers must be reused"));
        assert_eq!(albums.textures.len(), 2);
        for (i, (input, output)) in channels.iter().enumerate() {
            assert_eq!(input.try_recv().ok(), AlbumMid::parse(&album(90 + i)));
            output.try_send(Some(pixel())).unwrap();
            assert!(albums.show(&ctx, &album(i)).is_some());
        }
        albums.poll_with(&ctx, || panic!("second upload in one frame"));
        assert_eq!(albums.textures.len(), 2);
        next_frame(&ctx);
        albums.poll_with(&ctx, || panic!("unexpected spawn"));
        assert_eq!(albums.textures.len(), 4);
        assert!(albums.queue.is_empty());
    }

    #[test]
    fn album_failures_cool_down_and_disconnected_workers_retire() {
        let ctx = Context::default();
        let mut albums = Albums::default();
        let (worker, input, output) = fake_worker();
        let mut worker = Some(worker);
        let mid = album(7);
        assert!(albums.show(&ctx, &mid).is_none());
        albums.poll_with(&ctx, || worker.take());
        assert_eq!(input.try_recv().ok(), AlbumMid::parse(&mid));
        output.try_send(None).unwrap();
        next_frame(&ctx);
        albums.poll_with(&ctx, || panic!("unexpected spawn"));
        assert!(albums.show(&ctx, &mid).is_none());
        assert!(albums.queue.is_empty() && albums.textures.is_empty());
        albums.failures.front_mut().unwrap().1 = Instant::now();
        next_frame(&ctx);
        assert!(albums.show(&ctx, &mid).is_none());
        albums.poll_with(&ctx, || panic!("idle worker should retry"));
        assert_eq!(input.try_recv().ok(), AlbumMid::parse(&mid));
        drop(output);
        next_frame(&ctx);
        albums.poll_with(&ctx, || panic!("disconnected worker should retire"));
        assert!(albums.workers.iter().all(Option::is_none));
        assert_eq!(albums.failures.len(), 1);
        for i in 100..100 + ALBUM_FAILURES + 3 {
            albums.failed(AlbumMid::parse(&album(i)).unwrap(), Instant::now());
        }
        assert_eq!(albums.failures.len(), ALBUM_FAILURES);
    }

    #[test]
    fn album_texture_eviction_retains_a_recently_visible_row() {
        let ctx = Context::default();
        let mut albums = Albums::default();
        let (worker, input, output) = fake_worker();
        let mut worker = Some(worker);
        let mut first = None;
        for i in 0..=ALBUM_TEXTURES {
            let mid = album(i);
            assert!(albums.show(&ctx, &mid).is_none());
            albums.poll_with(&ctx, || worker.take());
            assert_eq!(input.try_recv().ok(), AlbumMid::parse(&mid));
            output.try_send(Some(pixel())).unwrap();
            next_frame(&ctx);
            if i == ALBUM_TEXTURES {
                assert_eq!(albums.show(&ctx, &album(0)), first);
            }
            albums.poll_with(&ctx, || panic!("no more jobs"));
            if i == 0 {
                first = albums.show(&ctx, &mid);
                assert!(first.is_some());
            }
            next_frame(&ctx);
        }
        assert_eq!(albums.textures.len(), ALBUM_TEXTURES);
        assert_eq!(albums.show(&ctx, &album(0)), first);
        assert!(albums.show(&ctx, &album(1)).is_none());
    }

    #[test]
    fn cover_batches_are_bounded_and_late_images_never_replace_new_artwork() {
        let ctx = Context::default();
        let mut feed = Feed::default();
        feed.lists.rows = (0..14)
            .map(|id| list(id, Some(format!("art-{id}"))))
            .collect();
        assert_eq!(feed.covers.replace(&feed.lists.rows), 12);
        // Supply worker replies by hand. The first image fails and one is delayed.
        let mut jobs = std::mem::take(&mut *feed.covers.queue.lock().unwrap());
        drop(jobs.pop_front());
        let late = jobs.pop_back().unwrap();
        for job in jobs.into_iter().take(4) {
            job.done.send((job.url, pixel())).unwrap();
        }
        for expected in [2, 4] {
            let _ = ctx.run(Default::default(), |ctx| {
                feed.poll(ctx);
                feed.poll(ctx);
            });
            assert_eq!(feed.covers.textures.len(), expected);
        }
        assert!(!feed.loading() && feed.error().is_none());
        assert_eq!(feed.cover(0), None);
        assert_eq!(feed.cover(13), None);
        let retained = feed.cover(1).unwrap();

        feed.lists.rows = vec![
            list(1, Some("art-1".into())),
            list(2, Some("replacement".into())),
            list(3, Some("replacement".into())),
        ];
        assert_eq!(feed.covers.replace(&feed.lists.rows), 1);
        assert!(late.done.send((late.url, pixel())).is_err());
        assert_eq!(feed.cover(1), Some(retained));
        assert_eq!(feed.cover(2), None);
        assert_eq!(feed.covers.textures.len(), 1);
        let current = feed.covers.queue.lock().unwrap().pop_front().unwrap();
        current.done.send((current.url, pixel())).unwrap();
        let _ = ctx.run(Default::default(), |ctx| feed.poll(ctx));
        assert!(feed.cover(2).is_some());
        assert_eq!(feed.cover(2), feed.cover(3));
        assert!(feed.covers.workers.is_empty());
    }
}
