//! The queue handles local and personal-server entries uniformly. Server
//! entries only live for the authenticated connection. The library never
//! sees their credentials, server address, media bytes or remote track IDs.
use super::*;
use crate::{provider::Song, year};
use ring::digest::{Context as Digest, SHA256};

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub(super) enum QueueId {
    Local(usize),
    Server(usize),
}

impl QueueId {
    pub(super) fn local(self) -> Option<usize> {
        match self {
            Self::Local(i) => Some(i),
            Self::Server(_) => None,
        }
    }
}

#[derive(Default)]
pub(super) struct ServerQueue {
    connection: String,
    songs: Vec<Song>,
    pub(super) active: Option<QueueId>,
    pub(super) pending: Option<QueueId>,
}

fn history_key(server: &str, id: &str) -> PathBuf {
    let mut ctx = Digest::new(&SHA256);
    for part in ["luma:opensubsonic:v1", server, id] {
        ctx.update(&(part.len() as u64).to_be_bytes());
        ctx.update(part.as_bytes());
    }
    let hash = ctx.finish();
    let digest: String = hash.as_ref().iter().map(|b| format!("{b:02x}")).collect();
    year::remote_key(&digest)
}

impl ServerQueue {
    fn intern(&mut self, song: Song) -> QueueId {
        let i = self
            .songs
            .iter()
            .position(|s| s.id == song.id)
            .unwrap_or(self.songs.len());
        if i == self.songs.len() {
            self.songs.push(song);
        } else {
            self.songs[i] = song;
        }
        QueueId::Server(i)
    }

    fn track(&self, i: usize) -> Option<Track> {
        let song = self.songs.get(i)?;
        Some(Track {
            path: history_key(&self.connection, &song.id),
            title: song.title.clone(),
            artist: song.artist.clone(),
            album: song.album.clone(),
            duration: song.duration,
            ..Default::default()
        })
    }
}

impl App {
    pub(super) fn active_id(&self) -> Option<QueueId> {
        self.server_queue
            .active
            .or_else(|| self.current.map(QueueId::Local))
    }

    pub(super) fn queue_track(&self, entry: QueueId) -> Option<Track> {
        match entry {
            QueueId::Local(i) => self.lib.tracks.get(i).cloned(),
            QueueId::Server(i) => self.server_queue.track(i),
        }
    }

    pub(super) fn select_queue(&mut self, id: QueueId) {
        match id {
            QueueId::Local(i) => self.select(i),
            QueueId::Server(i) => {
                if self.server_queue.active == Some(id)
                    && self
                        .remote
                        .as_ref()
                        .is_some_and(|(_, stream)| stream.reader().error().is_none())
                {
                    self.sources.cancel_song();
                    self.server_queue.pending = None;
                    self.play();
                    return;
                }
                let Some(song) = self.server_queue.songs.get(i) else {
                    return;
                };
                match self
                    .sources
                    .start_song(&self.ctx, &self.server_queue.connection, song)
                {
                    Ok(()) => {
                        self.server_queue.pending = Some(id);
                        self.say("正在缓冲个人服务器歌曲…");
                    }
                    Err(e) => {
                        self.server_queue.pending = None;
                        self.back.slot = self.queue_slot();
                        self.say(e);
                    }
                }
            }
        }
    }

    pub(super) fn enqueue_remote(&mut self, server_id: String, song: Song) {
        if self.sources.server_id() != Some(&server_id) {
            return;
        }
        if self.server_queue.connection != server_id {
            self.clear_server_queue();
            self.server_queue.connection = server_id;
        }
        let id = self.server_queue.intern(song);
        let current = self.active_id();
        if current == Some(id) {
            self.say("当前正在播放这首歌");
        } else {
            order::play_next(&mut self.queue, current, id, &mut self.back);
            self.say("已加入下一首，断开服务器后自动移除");
        }
    }

    pub(super) fn accept_remote(&mut self, selected: sources::Selection) {
        if self.sources.server_id() != Some(&selected.server_id) {
            return;
        }
        if self.server_queue.connection != selected.server_id {
            self.clear_server_queue();
            self.server_queue.connection = selected.server_id;
        }
        let id = self.server_queue.intern(selected.song);
        let Some(track) = self.queue_track(id) else {
            return;
        };
        if self.server_queue.pending.take() != Some(id) {
            if !self.queue.contains(&id) {
                let slot = self.queue_slot().map_or(0, |n| n + 1);
                self.queue.insert(slot, id);
            }
            self.back.clear();
        }
        self.engine.stop();
        self.current = None;
        self.server_queue.active = Some(id);
        self.remote = Some((track, selected.stream));
        self.back.slot = self.queue_slot();
        self.cover = None;
        self.palette = DEFAULT_PALETTE;
        self.lines.clear();
        self.notice = None;
        self.play();
        self.poll_transfer();
    }

    fn clear_server_queue(&mut self) {
        let occurrence = self.occurrence();
        self.queue.retain(|id| id.local().is_some());
        self.server_queue = ServerQueue::default();
        self.back.clear();
        if self.remote.is_some() {
            self.engine.stop();
            self.remote = None;
            self.history_index = None;
            self.resume_at = 0.;
            self.loaded = false;
            self.current = self.queue.iter().find_map(|id| id.local());
            self.load_art(&self.ctx.clone());
            if self.current.is_none() {
                self.deep = false;
            }
        }
        self.back.slot = order::locate(&self.queue, self.active_id(), occurrence);
    }

    pub(super) fn poll_server(&mut self, ctx: &Context) {
        if !self.server_queue.connection.is_empty()
            && self.sources.server_id() != Some(self.server_queue.connection.as_str())
        {
            self.clear_server_queue();
        }
        if let Some(result) = self.sources.poll_queue(ctx) {
            match result {
                Ok(selection) => self.accept_remote(selection),
                Err(error) => {
                    self.server_queue.pending = None;
                    self.back.slot = self.queue_slot();
                    self.say(error);
                }
            }
        }
        if !self.sources.queue_pending() {
            self.server_queue.pending = None;
        }
        self.poll_transfer();
    }

    fn poll_transfer(&mut self) {
        let Some((_, playback)) = &mut self.remote else {
            return;
        };
        let lyrics = playback.take_lyrics();
        let reply = playback.poll();
        match reply {
            Some(Err(reason)) => {
                self.engine.stop();
                self.loaded = false;
                self.resume_at = 0.;
                self.say(reason);
            }
            completion => {
                if let Some(text) = lyrics.or_else(|| completion?.ok().flatten()) {
                    let lines = library::parse_lrc(&text);
                    if !lines.is_empty() {
                        self.lines = lines;
                        self.karaoke = Default::default();
                    }
                }
            }
        }
    }

    /// Split sessions on long gaps so the saved start timestamp still
    /// describes the audio that was heard. Only count ledger progress.
    pub(super) fn record_progress(&mut self, delta: f32) {
        let now = Local::now().timestamp().max(0) as u64;
        if let Some(i) = self.history_index
            && let Some(entry) = self.lib.history.get_mut(i)
            && contiguous(entry, now, delta)
        {
            entry.seconds += delta;
        } else {
            let track = self.track();
            if track.path.as_os_str().is_empty() {
                return;
            }
            if self.remote.is_some() {
                self.lib.remote_titles.insert(
                    track.path.clone(),
                    (
                        year::display_tag(&track.title).to_owned(),
                        year::display_tag(&track.artist).to_owned(),
                    ),
                );
            }
            self.catalog_cache.invalidate();
            let continuation = self
                .history_index
                .and_then(|i| self.lib.history.get(i))
                .is_some_and(|entry| entry.path == track.path);
            self.history_index = Some(self.lib.history.len());
            self.lib.history.push(History {
                continuation,
                path: track.path,
                started: now.saturating_sub(delta.round() as u64),
                seconds: delta,
            });
        }
        self.dirty = true;
    }
}

fn contiguous(entry: &History, now: u64, delta: f32) -> bool {
    let expected = entry
        .started
        .saturating_add((entry.seconds + delta).round() as u64);
    now.abs_diff(expected) <= 2
}

#[cfg(test)]
#[path = "session_tests.rs"]
mod tests;
