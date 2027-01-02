//! Listening-duration reports for QQ Music streams.
//!
//! The Android client posts one `imusic_tj` record when a track ends or is
//! replaced. Luma follows the same rule: accumulate only real audio time
//! (the playback ledger ignores seeks and paused gaps), then submit whole
//! seconds when the track changes, ends, or the application exits. Reports run
//! on a short-lived background thread and never block playback or expose the
//! stream location or account credential.

use std::sync::mpsc::{self, Receiver, Sender};
use std::time::Duration;

use qqmusic_api::CancellationToken;
use qqmusic_api::models::play_report::PlayDurationReportRequest;

use crate::qq_native;

const MAX_BATCH_SECONDS: u64 = 86_400;
const REQUEST_TIMEOUT: Duration = Duration::from_secs(10);
const MAX_VKEY_BYTES: usize = 4_096;
const MAX_SINGER_BYTES: usize = 512;
#[cfg(not(test))]
const EXIT_WAIT: Duration = Duration::from_millis(1_500);

fn truncate_bytes(mut value: String, max: usize) -> String {
    if value.len() <= max {
        return value;
    }
    let mut end = max;
    while !value.is_char_boundary(end) {
        end -= 1;
    }
    value.truncate(end);
    value
}

/// The fields needed to report one listening record. Values may be filled
/// through two paths: metadata from the native client and the stream address
/// (for the vkey) when an audio source becomes ready.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Meta {
    pub(crate) mid: String,
    pub(crate) song_id: i64,
    pub(crate) singer_id: i64,
    pub(crate) co_singer: String,
    pub(crate) song_type: i32,
    pub(crate) duration_ms: u64,
    pub(crate) vkey: String,
}

impl Meta {
    pub(crate) fn from_recording(recording: &qq_native::Recording) -> Self {
        let duration = if recording.song.duration.is_finite() {
            recording.song.duration.max(0.0)
        } else {
            0.0
        };
        Self {
            mid: recording.song.mid.clone(),
            song_id: recording.song_id,
            singer_id: recording.singer_id,
            co_singer: recording.co_singer.clone(),
            song_type: recording.song_type,
            duration_ms: (f64::from(duration) * 1000.0).round().min(u64::MAX as f64) as u64,
            vkey: String::new(),
        }
    }

    /// Extract the play key from a resolved CDN address. The URL itself is
    /// deliberately dropped; only the short-lived vkey accompanies the report.
    pub(crate) fn vkey_from_url(url: &str) -> String {
        url::Url::parse(url)
            .ok()
            .and_then(|parsed| {
                parsed
                    .query_pairs()
                    .find(|(key, _)| key == "vkey")
                    .map(|(_, value)| value.into_owned())
            })
            .unwrap_or_default()
    }
}

struct Active {
    mid: String,
    seconds: f64,
    meta: Option<Meta>,
}

/// Accumulates played seconds for the active QQ track and flushes them on
/// track changes, natural completion, and exit.
pub(crate) struct Tracker {
    active: Option<Active>,
    pending: usize,
    done_tx: Sender<()>,
    done_rx: Receiver<()>,
    #[cfg(test)]
    submitted: Vec<(Meta, u64)>,
}

impl Default for Tracker {
    fn default() -> Self {
        let (done_tx, done_rx) = mpsc::channel();
        Self {
            active: None,
            pending: 0,
            done_tx,
            done_rx,
            #[cfg(test)]
            submitted: Vec::new(),
        }
    }
}

impl Tracker {
    /// Feed one UI tick. `delta` is the ledger's real playback time, so
    /// paused gaps and seek jumps have already been removed. A missing `mid`
    /// means the player is no longer on a QQ stream.
    pub(crate) fn observe(
        &mut self,
        mid: Option<&str>,
        meta: Option<&Meta>,
        delta: f32,
        playing: bool,
        ended: bool,
    ) {
        self.prune();
        let same = match (self.active.as_ref(), mid) {
            (Some(active), Some(next)) => active.mid == next,
            (None, None) => true,
            _ => false,
        };
        if !same {
            self.flush();
        }
        let Some(next) = mid else {
            return;
        };
        let active = self.active.get_or_insert_with(|| Active {
            mid: next.to_owned(),
            seconds: 0.0,
            meta: None,
        });
        if let Some(meta) = meta
            && meta.mid == active.mid
        {
            active.meta = Some(meta.clone());
        }
        if playing && delta.is_finite() && delta > 0.0 {
            // The UI may be backgrounded or minimized, so one tick can cover
            // many seconds of real playback. The clock ledger has already
            // rejected seeks and stalled positions; keep delayed batches.
            active.seconds += f64::from(delta).min(MAX_BATCH_SECONDS as f64);
        }
        if ended {
            self.flush();
        }
    }

    /// Submit the accumulated session and give an in-flight report a short
    /// chance to finish when the application is closing.
    pub(crate) fn finish(&mut self) {
        self.flush();
        #[cfg(not(test))]
        {
            let deadline = std::time::Instant::now() + EXIT_WAIT;
            while self.pending > 0 {
                let remaining = deadline.saturating_duration_since(std::time::Instant::now());
                if remaining.is_zero() {
                    break;
                }
                match self.done_rx.recv_timeout(remaining) {
                    Ok(()) => self.pending = self.pending.saturating_sub(1),
                    Err(_) => break,
                }
            }
        }
    }

    fn prune(&mut self) {
        while self.done_rx.try_recv().is_ok() {
            self.pending = self.pending.saturating_sub(1);
        }
    }

    fn flush(&mut self) {
        let Some(active) = self.active.take() else {
            return;
        };
        let seconds = (active.seconds.floor() as u64).min(MAX_BATCH_SECONDS);
        if seconds == 0 {
            return;
        }
        let Some(mut meta) = active.meta else {
            return;
        };
        if meta.mid.is_empty() {
            meta.mid = active.mid.clone();
        }
        if meta.mid != active.mid {
            return;
        }
        self.submit(meta, seconds);
    }

    #[allow(unreachable_code)]
    fn submit(&mut self, meta: Meta, seconds: u64) {
        #[cfg(test)]
        {
            self.submitted.push((meta, seconds));
            return;
        }
        let done = self.done_tx.clone();
        self.pending = self.pending.saturating_add(1);
        let spawned = std::thread::Builder::new()
            .name("Luma QQ report".into())
            .spawn(move || {
                let _ = report(meta, seconds);
                let _ = done.send(());
            });
        if spawned.is_err() {
            self.pending = self.pending.saturating_sub(1);
        }
    }
}

fn report(mut meta: Meta, seconds: u64) -> Result<(), String> {
    if meta.mid.is_empty() {
        return Err("缺少歌曲标识".to_owned());
    }
    let api = qq_native::provided_client()?;
    let credential = api.credential();
    if credential.musicid <= 0 || credential.musickey.is_empty() {
        return Err("需要有效的登录凭证".to_owned());
    }
    let runtime = qq_native::runtime_ref()?;
    runtime.block_on(async {
        if meta.song_id <= 0
            || meta.singer_id <= 0
            || meta.co_singer.trim().is_empty()
            || meta.duration_ms == 0
        {
            let row = qq_native::query_track(&api, &meta.mid).await?;
            if meta.song_id <= 0 {
                meta.song_id = row.id;
            }
            if meta.song_type == 0 {
                meta.song_type = row.r#type.clamp(0, i32::MAX as i64) as i32;
            }
            if meta.singer_id <= 0 {
                meta.singer_id = row.singer.first().map_or(0, |singer| singer.id);
            }
            if meta.co_singer.trim().is_empty() {
                meta.co_singer = row
                    .singer
                    .iter()
                    .map(|singer| singer.name.trim())
                    .filter(|name| !name.is_empty())
                    .collect::<Vec<_>>()
                    .join(",");
            }
            if meta.duration_ms == 0 && row.interval > 0 {
                meta.duration_ms = u64::try_from(row.interval)
                    .unwrap_or(0)
                    .saturating_mul(1000);
            }
        }
        if meta.song_id <= 0 {
            return Err("歌曲缺少数字编号".to_owned());
        }
        let duration_ms = if meta.duration_ms > 0 {
            meta.duration_ms
        } else {
            seconds.saturating_mul(1000)
        };
        let seconds = seconds.clamp(1, MAX_BATCH_SECONDS);
        let mut request = PlayDurationReportRequest::new(meta.song_id, seconds, duration_ms);
        request.song_type = meta.song_type;
        request.vkey = truncate_bytes(meta.vkey, MAX_VKEY_BYTES);
        request.singer_id = meta.singer_id;
        request.co_singer = truncate_bytes(meta.co_singer, MAX_SINGER_BYTES);
        let response = tokio::time::timeout(
            REQUEST_TIMEOUT,
            api.play_report
                .report_play_duration(&request, &credential, CancellationToken::new()),
        )
        .await
        .map_err(|_| "上报超时".to_owned())?
        .map_err(|error| format!("上报失败（{:?}）", error.category()))?;
        if response.is_success() {
            Ok(())
        } else {
            Err(format!("上报未完成（{}）", response.code))
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn meta(mid: &str, song_id: i64) -> Meta {
        Meta {
            mid: mid.to_owned(),
            song_id,
            singer_id: 7,
            co_singer: "歌手".to_owned(),
            song_type: 0,
            duration_ms: 180_000,
            vkey: "key".to_owned(),
        }
    }

    #[test]
    fn flushes_whole_seconds_once_when_the_track_changes() {
        let mut tracker = Tracker::default();
        let a = meta("a", 1);
        let b = meta("b", 2);
        tracker.observe(Some("a"), Some(&a), 2.0, true, false);
        tracker.observe(Some("a"), Some(&a), 1.5, true, false);
        tracker.observe(Some("b"), Some(&b), 0.5, true, false);
        tracker.observe(None, None, 0.0, false, false);
        tracker.finish();
        assert_eq!(tracker.submitted, vec![(a, 3)]);
    }

    #[test]
    fn pause_gaps_and_short_plays_do_not_report() {
        let mut tracker = Tracker::default();
        let a = meta("a", 1);
        tracker.observe(Some("a"), Some(&a), 0.4, true, false);
        tracker.observe(Some("a"), Some(&a), 0.0, false, false);
        tracker.observe(Some("a"), Some(&a), 1.2, true, false);
        tracker.observe(None, None, 0.0, false, false);
        assert_eq!(tracker.submitted, vec![(a.clone(), 1)]);
        tracker.observe(Some("a"), Some(&a), 0.4, true, false);
        tracker.finish();
        assert_eq!(tracker.submitted.len(), 1);
    }

    #[test]
    fn ended_flushes_and_a_restart_accumulates_fresh() {
        let mut tracker = Tracker::default();
        let a = meta("a", 1);
        tracker.observe(Some("a"), Some(&a), 1.2, true, true);
        tracker.observe(Some("a"), Some(&a), 0.9, true, false);
        tracker.observe(Some("a"), Some(&a), 0.2, true, false);
        tracker.finish();
        assert_eq!(tracker.submitted, vec![(a.clone(), 1), (a, 1)]);
    }

    #[test]
    fn metadata_updated_before_the_flush_reaches_the_report() {
        let mut tracker = Tracker::default();
        let mut first = meta("a", 0);
        first.vkey.clear();
        let mut ready = first.clone();
        ready.song_id = 42;
        ready.vkey = "fresh-key".to_owned();
        tracker.observe(Some("a"), Some(&first), 1.4, true, false);
        tracker.observe(Some("a"), Some(&ready), 0.0, true, false);
        tracker.observe(None, None, 0.0, false, false);
        let submitted = &tracker.submitted[0];
        assert_eq!(submitted.0, ready);
        assert_eq!(submitted.1, 1);
    }

    #[test]
    fn extracts_only_the_play_key_from_a_stream_url() {
        assert_eq!(
            Meta::vkey_from_url("https://isure.stream.qqmusic.qq.com/C400a.m4a?vkey=AbC-123"),
            "AbC-123"
        );
        assert_eq!(
            Meta::vkey_from_url("https://isure.stream.qqmusic.qq.com/C400a.m4a"),
            ""
        );
    }

    #[test]
    fn a_delayed_ui_tick_keeps_the_full_played_delta() {
        let mut tracker = Tracker::default();
        let a = meta("a", 1);
        tracker.observe(Some("a"), Some(&a), 16.0, true, false);
        tracker.observe(None, None, 0.0, false, false);
        assert_eq!(tracker.submitted, vec![(a, 16)]);
    }

    #[test]
    fn overlong_report_fields_are_truncated_on_char_boundaries() {
        assert_eq!(truncate_bytes("abc".to_owned(), 8), "abc");
        let long = truncate_bytes("歌".repeat(300), MAX_SINGER_BYTES);
        assert_eq!(long.len(), 510);
        assert_eq!(long.chars().count(), 170);
        assert!(long.chars().all(|ch| ch == '歌'));
        let key = truncate_bytes("k".repeat(MAX_VKEY_BYTES + 1), MAX_VKEY_BYTES);
        assert_eq!(key.len(), MAX_VKEY_BYTES);
    }
}
