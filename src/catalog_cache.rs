use super::{Page, QueueId};
use crate::{library::Library, order};
use std::{cmp::Reverse, collections::HashMap, sync::Arc};

#[derive(Clone, Copy, PartialEq, Eq)]
struct View {
    page: Page,
    sort: u8,
    tracks: usize,
    entries: usize,
}

impl View {
    fn new(lib: &Library, page: Page, sort: u8) -> Self {
        let entries = match page {
            Page::List(i) => lib.playlists.get(i).map_or(0, |p| p.paths.len()),
            Page::Recent => lib.history.len(),
            _ => 0,
        };
        Self {
            page,
            sort,
            tracks: lib.tracks.len(),
            entries,
        }
    }

    fn ordered(self, lib: &Library) -> Vec<usize> {
        let tracks = &lib.tracks;
        let mut rows: Vec<usize> = match self.page {
            Page::List(id) => {
                let Some(list) = lib.playlists.get(id) else {
                    return Vec::new();
                };
                let lookup: HashMap<_, _> = tracks
                    .iter()
                    .enumerate()
                    .map(|(i, t)| (&t.path, i))
                    .collect();
                list.paths
                    .iter()
                    .filter_map(|path| lookup.get(path).copied())
                    .collect()
            }
            Page::Fav => tracks
                .iter()
                .enumerate()
                .filter_map(|(i, t)| t.favorite.then_some(i))
                .collect(),
            Page::Recent => {
                let mut latest = HashMap::new();
                for (seq, event) in lib.history.iter().enumerate() {
                    let stamp = latest.entry(&event.path).or_insert((0, 0));
                    *stamp = (*stamp).max((event.started, seq));
                }
                let mut recent: Vec<_> = tracks
                    .iter()
                    .enumerate()
                    .filter_map(|(i, t)| latest.get(&t.path).map(|&stamp| (stamp, i)))
                    .collect();
                recent.sort_unstable_by_key(|&(stamp, _)| Reverse(stamp));
                recent.into_iter().map(|(_, index)| index).collect()
            }
            _ => (0..tracks.len()).collect(),
        };
        // These stable sorts preserve playlist order among ties, even after filtering.
        match self.sort {
            1 => rows.sort_by_key(|&i| Reverse(tracks[i].added)),
            2 => rows.sort_by_cached_key(|&i| tracks[i].title.to_lowercase()),
            3 => rows.sort_by_cached_key(|&i| tracks[i].artist.to_lowercase()),
            4 => rows.sort_by_cached_key(|&i| tracks[i].album.to_lowercase()),
            5 => rows.sort_by(|&a, &b| tracks[b].duration.total_cmp(&tracks[a].duration)),
            _ => {}
        }
        rows
    }
}

struct PlayingRow {
    rows: Arc<Vec<usize>>,
    track: usize,
    slot: Option<usize>,
    queue_len: usize,
    position: Option<usize>,
}

/// One active page and one search result. Neither scroll position nor playback
/// progress changes the ordering, so rendering only takes a shared reference.
#[derive(Default)]
pub(crate) struct Cache {
    view: Option<View>,
    ordered: Arc<Vec<usize>>,
    search_text: Vec<Option<String>>,
    filtered: Option<(String, Arc<Vec<usize>>)>,
    playing: Option<PlayingRow>,
}

impl Cache {
    /// Call after changes to tracks, favorites, playlist membership or history
    /// entries. Updating a history entry's elapsed seconds does not affect sorting.
    pub(crate) fn invalidate(&mut self) {
        self.view = None;
        self.filtered = None;
        self.playing = None;
        self.search_text.clear();
    }

    pub(super) fn queue_replaced(&mut self) {
        self.playing = None;
    }

    // Stable sorting/filtering preserves the ordinal of identical tracks,
    // but their absolute slots can change. Scan only on a new view or song.
    pub(super) fn playing_row(
        &mut self,
        rows: &Arc<Vec<usize>>,
        track: usize,
        queue: &[QueueId],
        slot: Option<usize>,
    ) -> Option<usize> {
        let current = QueueId::Local(track);
        let slot = slot.filter(|&n| queue.get(n) == Some(&current));
        if let Some(old) = &self.playing
            && Arc::ptr_eq(rows, &old.rows)
            && old.track == track
            && old.slot == slot
            && old.queue_len == queue.len()
        {
            return old.position;
        }
        let occurrence = slot.map_or(0, |n| {
            queue[..n].iter().filter(|&&id| id == current).count()
        });
        let position = order::locate(rows, Some(track), occurrence);
        self.playing = Some(PlayingRow {
            rows: Arc::clone(rows),
            track,
            slot,
            queue_len: queue.len(),
            position,
        });
        position
    }

    pub(super) fn rows(
        &mut self,
        lib: &Library,
        page: Page,
        sort: u8,
        query: &str,
    ) -> Arc<Vec<usize>> {
        let view = View::new(lib, page, sort);
        if self.view != Some(view) {
            if self.search_text.len() != view.tracks {
                self.search_text.clear();
            }
            self.ordered = Arc::new(view.ordered(lib));
            self.view = Some(view);
            self.filtered = None;
            self.playing = None;
        }
        let query = query.trim();
        if query.is_empty() {
            return Arc::clone(&self.ordered);
        }
        if let Some((previous, rows)) = &self.filtered
            && previous == query
        {
            return Arc::clone(rows);
        }

        // Fold metadata lazily, once per encountered track. Separators prevent
        // a match from spanning the end of a title and the start of an artist.
        self.search_text.resize_with(view.tracks, || None);
        let search = query.to_lowercase();
        let terms: Vec<_> = search.split_whitespace().collect();
        let mut matches = Vec::new();
        for &index in self.ordered.iter() {
            let text = self.search_text[index].get_or_insert_with(|| {
                let track = &lib.tracks[index];
                format!("{}\0{}\0{}", track.title, track.artist, track.album).to_lowercase()
            });
            if terms.iter().all(|term| text.contains(*term)) {
                matches.push(index);
            }
        }
        let rows = Arc::new(matches);
        self.filtered = Some((query.to_owned(), Arc::clone(&rows)));
        rows
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::library::{History, Playlist, Track};

    fn track(i: usize) -> Track {
        Track {
            path: format!("{i}.flac").into(),
            title: format!("样例 {i}"),
            artist: "Test".into(),
            album: "专辑".into(),
            duration: i as f32,
            ..Track::default()
        }
    }

    #[test]
    fn unchanged_frames_reuse_large_lists_and_typing_reuses_order() {
        let lib = Library {
            tracks: (0..10_000).map(track).collect(),
            ..Library::default()
        };
        let mut cache = Cache::default();
        let order = cache.rows(&lib, Page::Home, 5, "");
        assert_eq!(order[0], 9999);
        assert!(cache.search_text.is_empty());
        let hits = cache.rows(&lib, Page::Home, 5, "test 9999 专辑");
        assert_eq!(hits.as_slice(), &[9999]);
        for _ in 0..60 {
            assert!(Arc::ptr_eq(
                &hits,
                &cache.rows(&lib, Page::Home, 5, "test 9999 专辑")
            ));
        }
        assert!(cache.rows(&lib, Page::Home, 5, "9999test").is_empty());
        assert!(Arc::ptr_eq(&order, &cache.rows(&lib, Page::Home, 5, "")));
        assert_eq!(cache.rows(&lib, Page::Home, 0, "")[0], 0);
    }

    #[test]
    fn playing_marker_follows_the_same_copy_through_sort_filter_and_replay() {
        let mut cache = Cache::default();
        let queue = [1, 0, 0].map(QueueId::Local);
        let sorted = Arc::new(vec![0, 0, 1]);
        let filtered = Arc::new(vec![0, 0]);
        assert_eq!(cache.playing_row(&sorted, 0, &queue, Some(1)), Some(0));
        assert_eq!(cache.playing_row(&sorted, 0, &queue, Some(2)), Some(1));
        assert_eq!(cache.playing_row(&filtered, 0, &queue, Some(2)), Some(1));
        assert_eq!(cache.playing_row(&sorted, 0, &queue, Some(1)), Some(0));
        cache.queue_replaced();
        let replay = [0, 0, 1].map(QueueId::Local);
        assert_eq!(cache.playing_row(&sorted, 0, &replay, Some(1)), Some(1));
        assert_eq!(cache.playing_row(&filtered, 1, &replay, Some(2)), None);
    }

    #[test]
    fn scan_delete_and_favorites_refresh_without_mutating_in_flight_rows() {
        let mut lib = Library::default();
        let mut cache = Cache::default();
        assert!(cache.rows(&lib, Page::Home, 0, "").is_empty());
        lib.merge(vec![track(1), track(2)]);
        assert_eq!(cache.rows(&lib, Page::Home, 0, "样例 2").as_slice(), &[1]);
        lib.tracks.remove(0);
        assert_eq!(cache.rows(&lib, Page::Home, 0, "样例 2").as_slice(), &[0]);
        assert!(cache.rows(&lib, Page::Fav, 0, "").is_empty());
        lib.tracks[0].favorite = true;
        cache.invalidate();
        let snapshot = cache.rows(&lib, Page::Fav, 0, "");
        lib.tracks[0].favorite = false;
        cache.invalidate();
        assert!(cache.rows(&lib, Page::Fav, 0, "").is_empty());
        assert_eq!(snapshot.as_slice(), &[0]);
    }

    #[test]
    fn same_length_playlist_edits_and_recent_history_refresh() {
        let mut lib = Library::default();
        let mut cache = Cache::default();
        lib.merge(vec![track(0), track(1)]);
        lib.playlists.push(Playlist {
            name: "测试".into(),
            paths: vec!["1.flac".into(), "0.flac".into()],
        });
        assert_eq!(
            cache.rows(&lib, Page::List(0), 3, "test").as_slice(),
            &[1, 0]
        );
        lib.playlists[0].paths.reverse();
        cache.invalidate();
        assert_eq!(
            cache.rows(&lib, Page::List(0), 3, "test").as_slice(),
            &[0, 1]
        );
        for i in [1, 0, 1] {
            lib.history.push(History {
                path: lib.tracks[i].path.clone(),
                started: 10,
                seconds: 1.,
                continuation: false,
            });
        }
        assert_eq!(cache.rows(&lib, Page::Recent, 0, "").as_slice(), &[1, 0]);
        lib.history[1].started = 11;
        cache.invalidate();
        assert_eq!(cache.rows(&lib, Page::Recent, 0, "").as_slice(), &[0, 1]);
        lib.history.clear();
        assert!(cache.rows(&lib, Page::Recent, 0, "").is_empty());
    }
}
