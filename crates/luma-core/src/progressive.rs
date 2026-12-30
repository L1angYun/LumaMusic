//! One append-only transfer shared by seekable decoder cursors. No network I/O
//! or decoding runs under this lock. Only the decoder worker should wait here.
use std::{
    io::{self, ErrorKind, Read, Seek, SeekFrom, Write},
    sync::{
        Arc, Condvar, Mutex, MutexGuard,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

const LIMIT: u64 = 512 * 1024 * 1024;
const BLOCK: usize = 64 * 1024;
const STALL: Duration = Duration::from_secs(30);
const MAX_WAIT: Duration = Duration::from_secs(180);

#[derive(Clone, Copy)]
struct Failure(ErrorKind, &'static str);

const INCOMPLETE: Failure = Failure(ErrorKind::UnexpectedEof, "未收到完整音频，请重试");
const CANCELLED: Failure = Failure(ErrorKind::ConnectionAborted, "已取消传输");

fn too_large(limit: u64) -> Failure {
    let message = if limit == LIMIT {
        "单首歌曲不能超过 512 MiB"
    } else {
        "音频超过当前缓冲上限"
    };
    Failure(ErrorKind::FileTooLarge, message)
}

impl From<Failure> for io::Error {
    fn from(failure: Failure) -> Self {
        Self::new(failure.0, failure.1)
    }
}

#[derive(Default)]
struct State {
    // Allocate each fixed-size block on arrival. A growing contiguous buffer
    // would temporarily require another full copy during reallocation.
    blocks: Vec<Vec<u8>>,
    ready: u64,
    len: Option<u64>,
    finished: bool,
    failure: Option<Failure>,
    #[cfg(any(test, feature = "test-hooks"))]
    before_wait: Option<std::sync::mpsc::Sender<()>>,
}

impl State {
    fn check(&self) -> io::Result<()> {
        self.failure.map_or(Ok(()), |err| Err(err.into()))
    }

    /// The caller holds the lock and has verified that position < ready.
    fn block_from(&self, position: u64) -> &[u8] {
        let pos = position as usize;
        &self.blocks[pos / BLOCK][pos % BLOCK..]
    }
}

struct Shared {
    state: Mutex<State>,
    changed: Condvar,
    limit: u64,
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn fail(&self, state: &mut State, failure: Failure) -> io::Error {
        let first = *state.failure.get_or_insert(failure);
        self.changed.notify_all();
        first.into()
    }
}

/// Append bytes from a single producer, then call [`Writer::finish`].
pub struct Writer(Arc<Shared>);

/// A clone starts at the same offset, then advances independently.
#[derive(Clone)]
pub struct Reader {
    shared: Arc<Shared>,
    position: u64,
    interrupt: Option<Arc<AtomicBool>>,
}

/// Create a seekable transfer with the default 512 MiB audio data limit.
pub fn channel(len: Option<u64>) -> (Writer, Reader) {
    channel_with_limit(len, LIMIT)
}

/// Limit this transfer to at most `max_bytes` of audio data, capped at 512 MiB.
/// An oversized declared length fails both endpoints before buffering any bytes.
/// With no length, writes enforce the same limit. Zero permits only empty data.
pub fn channel_with_limit(len: Option<u64>, max_bytes: u64) -> (Writer, Reader) {
    let limit = max_bytes.min(LIMIT);
    let oversized = len.is_some_and(|n| n > limit);
    let shared = Arc::new(Shared {
        state: Mutex::new(State {
            len: len.filter(|&n| n <= limit),
            failure: oversized.then(|| too_large(limit)),
            ..State::default()
        }),
        changed: Condvar::new(),
        limit,
    });
    (
        Writer(shared.clone()),
        Reader {
            shared,
            position: 0,
            interrupt: None,
        },
    )
}

impl Write for Writer {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        let mut state = self.0.lock();
        state.check()?;
        if bytes.is_empty() {
            return Ok(0);
        }
        let remaining = self.0.limit - state.ready;
        if bytes.len() as u64 > remaining {
            return Err(self.0.fail(&mut state, too_large(self.0.limit)));
        }
        if state
            .len
            .is_some_and(|len| bytes.len() as u64 > len - state.ready)
        {
            let failure = Failure(ErrorKind::InvalidData, "音频数据超出预期长度");
            return Err(self.0.fail(&mut state, failure));
        }

        // Short writes limit the time the decoder or a cancellation can be
        // blocked behind a large write_all. Every preceding block is full.
        if state.blocks.last().is_none_or(|block| block.len() == BLOCK) {
            let mut block = Vec::new();
            let block_size = remaining.min(BLOCK as u64) as usize;
            if block.try_reserve_exact(block_size).is_err() || state.blocks.try_reserve(1).is_err()
            {
                let failure = Failure(ErrorKind::OutOfMemory, "内存不足，无法缓冲音频");
                return Err(self.0.fail(&mut state, failure));
            }
            state.blocks.push(block);
        }
        let block = state.blocks.last_mut().unwrap();
        let n = bytes.len().min(BLOCK - block.len());
        block.extend_from_slice(&bytes[..n]);
        state.ready += n as u64;
        self.0.changed.notify_all();
        Ok(n)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.0.lock().check()
    }
}

impl Writer {
    /// Only a validated, explicit finish can turn a stalled read into EOF.
    pub fn finish(self) -> io::Result<()> {
        let mut state = self.0.lock();
        state.check()?;
        if state.len.is_some_and(|len| len != state.ready) {
            return Err(self.0.fail(&mut state, INCOMPLETE));
        }
        state.len = Some(state.ready);
        state.finished = true;
        self.0.changed.notify_all();
        Ok(())
    }

    /// Report a transfer failure without retaining a transport error or URL.
    pub fn fail(self) {
        let failure = Failure(ErrorKind::ConnectionReset, "音频传输失败，请重试");
        self.0.fail(&mut self.0.lock(), failure);
    }
}

impl Drop for Writer {
    fn drop(&mut self) {
        let mut state = self.0.lock();
        if !state.finished && state.failure.is_none() {
            self.0.fail(&mut state, INCOMPLETE);
        }
    }
}

impl Reader {
    /// Declared byte length, or the final byte count after a successful finish.
    pub fn len_hint(&self) -> Option<u64> {
        self.shared.lock().len
    }

    /// Number of bytes received, independent of this cursor's position.
    pub fn ready_bytes(&self) -> u64 {
        self.shared.lock().ready
    }

    /// True only after the producer has committed the exact last byte. A
    /// Content-Length match alone is insufficient for a replacement stream.
    pub fn is_complete(&self) -> bool {
        let state = self.shared.lock();
        state.finished && state.failure.is_none()
    }

    /// Compare one retry chunk with already received bytes without moving the
    /// cursor or waiting for new data. A mismatch returns false. Ranges beyond
    /// the buffered prefix and chunks over 64 KiB return InvalidInput.
    pub fn matches_buffered(&self, offset: u64, bytes: &[u8]) -> io::Result<bool> {
        let state = self.shared.lock();
        self.check_readable(&state)?;
        let remaining = state.ready.checked_sub(offset);
        if bytes.len() > BLOCK || remaining.is_none_or(|n| n < bytes.len() as u64) {
            return Err(io::Error::new(
                ErrorKind::InvalidInput,
                "音频比对范围超出缓冲区",
            ));
        }
        if bytes.is_empty() {
            return Ok(true);
        }

        // One bounded comparison touches at most two adjacent blocks, even
        // when the reconnecting transport uses different chunk boundaries.
        let first = state.block_from(offset);
        let (head, tail) = bytes.split_at(first.len().min(bytes.len()));
        let next = offset + head.len() as u64;
        let tail_matches = tail.is_empty() || state.block_from(next).starts_with(tail);
        Ok(first.starts_with(head) && tail_matches)
    }

    /// Whether both cursors share the same transfer and backing storage.
    pub fn same_stream(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.shared, &other.shared)
    }

    /// A decoder may convert an I/O error to end-of-iteration.
    pub fn error(&self) -> Option<io::Error> {
        self.shared.lock().failure.map(Into::into)
    }

    /// Cancel an active transfer. A completed stream remains replayable.
    pub fn cancel(&self) {
        let mut state = self.shared.lock();
        if !state.finished {
            self.shared.fail(&mut state, CANCELLED);
        }
    }

    /// Retire a single decoder without cancelling a download shared by seeks.
    /// After setting the flag, call wake() on any cursor for this transfer.
    pub fn with_interrupt(mut self, flag: Arc<AtomicBool>) -> Self {
        self.interrupt = Some(flag);
        self
    }

    /// Wake all waiting cursors to recheck their individual interrupt flags.
    pub fn wake(&self) {
        // Synchronize with the flag check before wait_timeout releases the
        // mutex. Otherwise the notification could precede the wait.
        drop(self.shared.lock());
        self.shared.changed.notify_all();
    }

    /// For formats that require the complete container to probe or seek.
    pub fn wait_finished(&self) -> io::Result<u64> {
        Ok(self.wait_for(STALL, |s| s.finished)?.ready)
    }

    /// Notify a test when the next cursor is about to release the mutex and wait.
    #[cfg(any(test, feature = "test-hooks"))]
    pub fn notify_before_wait(&self, tx: std::sync::mpsc::Sender<()>) {
        self.shared.lock().before_wait = Some(tx);
    }

    fn check_readable(&self, state: &State) -> io::Result<()> {
        state.check()?;
        if self
            .interrupt
            .as_ref()
            .is_some_and(|flag| flag.load(Ordering::Acquire))
        {
            return Err(io::Error::new(ErrorKind::ConnectionAborted, "已取消读取"));
        }
        Ok(())
    }

    fn wait_for(
        &self,
        stall: Duration,
        mut available: impl FnMut(&State) -> bool,
    ) -> io::Result<MutexGuard<'_, State>> {
        let mut state = self.shared.lock();
        let started = Instant::now();
        let mut progress = started;
        loop {
            self.check_readable(&state)?;
            if available(&state) {
                return Ok(state);
            }
            let remaining = stall
                .saturating_sub(progress.elapsed())
                .min(MAX_WAIT.saturating_sub(started.elapsed()));
            if remaining.is_zero() {
                let failure = Failure(ErrorKind::TimedOut, "音频传输超时，请重试");
                return Err(self.shared.fail(&mut state, failure));
            }
            let ready = state.ready;
            #[cfg(any(test, feature = "test-hooks"))]
            if let Some(entered) = state.before_wait.take() {
                let _ = entered.send(());
            }
            (state, _) = self
                .shared
                .changed
                .wait_timeout(state, remaining)
                .unwrap_or_else(|e| e.into_inner());
            if state.ready != ready {
                progress = Instant::now();
            }
        }
    }
}

impl Read for Reader {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        let state = self.wait_for(STALL, |s| self.position < s.ready || s.finished)?;
        if self.position >= state.ready {
            return Ok(0);
        }
        let bytes = state.block_from(self.position);
        let n = bytes.len().min(buf.len());
        buf[..n].copy_from_slice(&bytes[..n]);
        drop(state);
        self.position += n as u64;
        Ok(n)
    }
}

impl Seek for Reader {
    fn seek(&mut self, from: SeekFrom) -> io::Result<u64> {
        // Start/current seeks need no bytes. End-relative seeks require a
        // trustworthy total length, never just the number currently buffered.
        let state = self.wait_for(STALL, |s| {
            !matches!(from, SeekFrom::End(_)) || s.len.is_some()
        })?;
        let position = match from {
            SeekFrom::Start(n) => Some(n),
            SeekFrom::Current(n) => self.position.checked_add_signed(n),
            SeekFrom::End(n) => state.len.unwrap().checked_add_signed(n),
        }
        .ok_or_else(|| io::Error::new(ErrorKind::InvalidInput, "无效的音频读取位置"))?;
        drop(state);
        self.position = position;
        Ok(position)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{sync::mpsc, thread};

    const DEADLINE: Duration = Duration::from_secs(3);

    // Handshake under the stream mutex so these tests exercise the actual
    // condvar wait, without sleeps or races against thread scheduling.
    fn blocked<T: Send + 'static>(
        reader: Reader,
        op: impl FnOnce(Reader) -> io::Result<T> + Send + 'static,
    ) -> mpsc::Receiver<io::Result<T>> {
        let (entered, waiting) = mpsc::channel();
        reader.notify_before_wait(entered);
        let (done, result) = mpsc::channel();
        thread::spawn(move || {
            let _ = done.send(op(reader));
        });
        waiting
            .recv_timeout(DEADLINE)
            .expect("reader should wait for more bytes");
        result
    }

    #[test]
    fn read_before_finish_and_seek_independently() {
        fn check_traits<T: Read + Seek + Send + Sync + Clone>() {}
        check_traits::<Reader>();
        let (mut tx, mut first) = channel(Some(8));
        tx.write_all(b"abcd").unwrap();
        let mut buf = [0; 8];
        assert_eq!(first.read(&mut buf).unwrap(), 4);
        assert_eq!(&buf[..4], b"abcd");
        let mut second = first.clone();
        assert!(first.same_stream(&second));
        assert_eq!(first.seek(SeekFrom::Current(-3)).unwrap(), 1);
        assert_eq!(second.seek(SeekFrom::End(-2)).unwrap(), 6);
        let tail = blocked(second, |mut r| {
            let mut bytes = [0; 2];
            r.read_exact(&mut bytes)?;
            Ok(bytes)
        });
        first.read_exact(&mut buf[..3]).unwrap();
        assert_eq!(&buf[..3], b"bcd");
        tx.write_all(b"efgh").unwrap();
        assert_eq!(tail.recv_timeout(DEADLINE).unwrap().unwrap(), *b"gh");
        assert_eq!(first.ready_bytes(), 8);
        tx.finish().unwrap();
        first.cancel();
        assert_eq!(first.read(&mut buf).unwrap(), 4);
        assert_eq!(&buf[..4], b"efgh");
        assert_eq!(first.read(&mut buf).unwrap(), 0);
    }

    #[test]
    fn retry_comparison_handles_block_boundaries_and_out_of_range_offsets() {
        let (mut tx, mut reader) = channel(None);
        let mut prefix = vec![0; BLOCK + 4];
        prefix[BLOCK - 2..].copy_from_slice(b"abcdef");
        tx.write_all(&prefix).unwrap();
        reader.seek(SeekFrom::Start(17)).unwrap();
        let offset = (BLOCK - 2) as u64;
        assert!(reader.matches_buffered(offset, b"abcdef").unwrap());
        assert!(reader.matches_buffered(4, &prefix[4..]).unwrap());
        assert!(!reader.matches_buffered(offset, b"Xbcdef").unwrap());
        assert!(!reader.matches_buffered(offset, b"abcdeX").unwrap());
        let ready = reader.ready_bytes();
        assert!(reader.matches_buffered(ready, b"").unwrap());
        for (start, bytes) in [
            (0, prefix.as_slice()),
            (ready, &b"x"[..]),
            (ready - 1, &b"xx"[..]),
            (u64::MAX, &b""[..]),
            (u64::MAX, &b"xx"[..]),
        ] {
            assert_eq!(
                reader.matches_buffered(start, bytes).unwrap_err().kind(),
                ErrorKind::InvalidInput
            );
        }
        assert_eq!(reader.stream_position().unwrap(), 17);
        assert_eq!(reader.ready_bytes(), ready);
        assert!(reader.error().is_none());
        tx.finish().unwrap();
    }

    #[test]
    fn retry_keeps_waiting_decoders_at_their_own_offsets() {
        let (mut tx, mut reader) = channel_with_limit(Some(13), 13);
        tx.write_all(b"intro").unwrap();
        let middle = blocked(reader.clone(), |mut r| {
            r.seek(SeekFrom::Start(5))?;
            let mut buf = [0; 5];
            r.read_exact(&mut buf)?;
            Ok(buf)
        });
        let end = blocked(reader.clone(), |mut r| {
            r.seek(SeekFrom::End(-3))?;
            let mut buf = [0; 3];
            r.read_exact(&mut buf)?;
            Ok(buf)
        });

        // A new response starts from zero. Verification alone must neither
        // advance playback nor consume any of the remaining transfer budget.
        assert!(reader.matches_buffered(0, b"in").unwrap());
        assert!(reader.matches_buffered(2, b"tro").unwrap());
        assert_eq!(reader.ready_bytes(), 5);
        assert_eq!(reader.stream_position().unwrap(), 0);
        assert!(matches!(middle.try_recv(), Err(mpsc::TryRecvError::Empty)));
        assert!(matches!(end.try_recv(), Err(mpsc::TryRecvError::Empty)));
        tx.write_all(b"verse").unwrap();
        assert_eq!(middle.recv_timeout(DEADLINE).unwrap().unwrap(), *b"verse");
        assert!(matches!(end.try_recv(), Err(mpsc::TryRecvError::Empty)));
        tx.write_all(b"out").unwrap();
        tx.finish().unwrap();
        assert_eq!(end.recv_timeout(DEADLINE).unwrap().unwrap(), *b"out");
        let mut whole = [0; 13];
        reader.read_exact(&mut whole).unwrap();
        assert_eq!(&whole, b"introverseout");
    }

    #[test]
    fn changed_retry_prefix_can_fail_waiters_without_appending_mixed_audio() {
        let (mut tx, reader) = channel(None);
        tx.write_all(b"first").unwrap();
        let pending = blocked(reader.clone(), |mut r| {
            r.seek(SeekFrom::Start(5))?;
            r.read(&mut [0])
        });
        assert!(!reader.matches_buffered(0, b"other").unwrap());
        tx.fail();
        assert_eq!(reader.ready_bytes(), 5);
        assert_eq!(
            pending.recv_timeout(DEADLINE).unwrap().unwrap_err().kind(),
            ErrorKind::ConnectionReset
        );
        assert_eq!(
            reader.matches_buffered(0, b"first").unwrap_err().kind(),
            ErrorKind::ConnectionReset
        );
    }

    #[test]
    fn retry_checks_both_cursor_interruption_and_transfer_cancellation() {
        let (mut tx, reader) = channel(None);
        tx.write_all(b"x").unwrap();
        let old = reader
            .clone()
            .with_interrupt(Arc::new(AtomicBool::new(true)));
        assert_eq!(
            old.matches_buffered(0, b"x").unwrap_err().kind(),
            ErrorKind::ConnectionAborted
        );
        assert!(reader.matches_buffered(0, b"x").unwrap());
        reader.cancel();
        assert_eq!(
            reader.matches_buffered(0, b"x").unwrap_err().kind(),
            ErrorKind::ConnectionAborted
        );
        assert_eq!(
            tx.finish().unwrap_err().kind(),
            ErrorKind::ConnectionAborted
        );
    }

    #[test]
    fn unknown_length_only_becomes_seekable_from_end_on_finish() {
        let (mut tx, mut reader) = channel(None);
        assert_eq!(reader.read(&mut []).unwrap(), 0);
        tx.write_all(b"abc").unwrap();
        let end = blocked(reader.clone(), |mut r| r.seek(SeekFrom::End(-1)));
        reader.seek(SeekFrom::Start(3)).unwrap();
        let next = blocked(reader.clone(), |mut r| r.read(&mut [0; 1]));
        tx.write_all(b"def").unwrap();
        assert_eq!(next.recv_timeout(DEADLINE).unwrap().unwrap(), 1);
        assert_eq!(reader.len_hint(), None);
        tx.finish().unwrap();
        assert_eq!(end.recv_timeout(DEADLINE).unwrap().unwrap(), 5);
        assert_eq!(reader.len_hint(), Some(6));
        assert_eq!(reader.wait_finished().unwrap(), 6);
    }

    #[test]
    fn interrupt_retires_one_decoder_without_failing_the_transfer() {
        let (mut tx, mut reader) = channel(None);
        let stop = Arc::new(AtomicBool::new(false));
        let mut old = reader.clone().with_interrupt(stop.clone());
        let pending = blocked(old.clone(), |mut r| r.read(&mut [0]));
        stop.store(true, Ordering::Release);
        reader.wake();
        assert_eq!(
            pending.recv_timeout(DEADLINE).unwrap().unwrap_err().kind(),
            ErrorKind::ConnectionAborted
        );
        tx.write_all(b"x").unwrap();
        tx.finish().unwrap();
        assert_eq!(
            old.read(&mut [0]).unwrap_err().kind(),
            ErrorKind::ConnectionAborted
        );
        assert_eq!(reader.read(&mut [0]).unwrap(), 1);
        assert!(reader.error().is_none());
    }

    #[test]
    fn cancellation_wakes_waiters_and_stops_writes() {
        let (mut tx, reader) = channel(None);
        let data = blocked(reader.clone(), |mut r| r.read(&mut [0]));
        let end = blocked(reader.clone(), |r| r.wait_finished());
        reader.cancel();
        assert_eq!(
            data.recv_timeout(DEADLINE).unwrap().unwrap_err().kind(),
            ErrorKind::ConnectionAborted
        );
        assert_eq!(
            end.recv_timeout(DEADLINE).unwrap().unwrap_err().kind(),
            ErrorKind::ConnectionAborted
        );
        assert_eq!(
            tx.write_all(b"x").unwrap_err().kind(),
            ErrorKind::ConnectionAborted
        );
        assert_eq!(reader.ready_bytes(), 0);
    }

    #[test]
    fn truncated_dropped_and_failed_transfers_never_become_eof() {
        for kind in [ErrorKind::UnexpectedEof, ErrorKind::ConnectionReset] {
            let (tx, reader) = channel(None);
            let pending = blocked(reader.clone(), |mut r| r.read(&mut [0]));
            if kind == ErrorKind::UnexpectedEof {
                drop(tx);
            } else {
                tx.fail();
            }
            assert_eq!(
                pending.recv_timeout(DEADLINE).unwrap().unwrap_err().kind(),
                kind
            );
            assert_eq!(reader.error().unwrap().kind(), kind);
        }
        let (mut tx, mut reader) = channel(Some(5));
        tx.write_all(b"abcd").unwrap();
        reader.read_exact(&mut [0; 4]).unwrap();
        let pending = blocked(reader, |mut r| r.read(&mut [0]));
        assert_eq!(tx.finish().unwrap_err().kind(), ErrorKind::UnexpectedEof);
        assert_eq!(
            pending.recv_timeout(DEADLINE).unwrap().unwrap_err().kind(),
            ErrorKind::UnexpectedEof
        );
    }

    #[test]
    fn timeouts_and_size_limits_fail_the_whole_transfer() {
        let (tx, reader) = channel(None);
        let timeout = reader.wait_for(Duration::ZERO, |_| false).err().unwrap();
        assert_eq!(timeout.kind(), ErrorKind::TimedOut);
        assert_eq!(tx.finish().unwrap_err().kind(), ErrorKind::TimedOut);

        let (mut tx, reader) = channel(Some(u64::MAX));
        assert_eq!(
            tx.write_all(b"x").unwrap_err().kind(),
            ErrorKind::FileTooLarge
        );
        assert!(reader.shared.lock().blocks.is_empty());
        let (mut tx, reader) = channel(Some(LIMIT));
        assert!(reader.shared.lock().blocks.is_empty());
        tx.write_all(b"x").unwrap();
        assert_eq!(reader.shared.lock().blocks.len(), 1);
        let (mut tx, reader) = channel(Some(1));
        assert_eq!(
            tx.write_all(b"xy").unwrap_err().kind(),
            ErrorKind::InvalidData
        );
        assert_eq!(reader.ready_bytes(), 0);
    }

    #[test]
    fn per_transfer_limit_rejects_oversized_headers_without_allocating() {
        for (length, max_bytes) in [(1, 0), (4, 3), (LIMIT + 1, u64::MAX)] {
            let (tx, reader) = channel_with_limit(Some(length), max_bytes);
            assert_eq!(reader.error().unwrap().kind(), ErrorKind::FileTooLarge);
            assert_eq!(reader.len_hint(), None);
            assert!(reader.shared.lock().blocks.is_empty());
            assert_eq!(tx.finish().unwrap_err().kind(), ErrorKind::FileTooLarge);
        }
        let (tx, reader) = channel_with_limit(None, 0);
        tx.finish().unwrap();
        assert_eq!(reader.wait_finished().unwrap(), 0);
        assert!(reader.shared.lock().blocks.is_empty());
    }

    #[test]
    fn per_transfer_limit_checks_cumulative_bytes_and_wakes_readers() {
        let (mut tx, mut reader) = channel_with_limit(None, 3);
        tx.write_all(b"ab").unwrap();
        reader.seek(SeekFrom::Start(2)).unwrap();
        let pending = blocked(reader.clone(), |mut r| r.read(&mut [0]));
        assert_eq!(
            tx.write_all(b"cd").unwrap_err().kind(),
            ErrorKind::FileTooLarge
        );
        assert_eq!(reader.ready_bytes(), 2);
        assert_eq!(
            pending.recv_timeout(DEADLINE).unwrap().unwrap_err().kind(),
            ErrorKind::FileTooLarge
        );

        let (mut tx, reader) = channel(Some(4));
        tx.write_all(b"abcd").unwrap();
        tx.finish().unwrap();
        assert_eq!(reader.wait_finished().unwrap(), 4);
    }

    #[test]
    fn exact_limit_allows_a_partial_final_block_with_or_without_length() {
        let limit = BLOCK as u64 + 3;
        for length in [None, Some(limit)] {
            let (mut tx, mut reader) = channel_with_limit(length, limit);
            tx.write_all(&vec![0; BLOCK - 1]).unwrap();
            tx.write_all(b"abcd").unwrap();
            tx.finish().unwrap();
            assert_eq!(reader.wait_finished().unwrap(), limit);
            reader.seek(SeekFrom::End(-4)).unwrap();
            let mut tail = Vec::new();
            reader.read_to_end(&mut tail).unwrap();
            assert_eq!(tail, b"abcd");
        }
    }

    #[test]
    fn cross_block_reads_and_invalid_seeks_preserve_position() {
        let (mut tx, mut reader) = channel(None);
        tx.write_all(&vec![0; BLOCK - 1]).unwrap();
        tx.write_all(b"abc").unwrap();
        tx.finish().unwrap();
        reader.seek(SeekFrom::Start((BLOCK - 1) as u64)).unwrap();
        assert!(reader.seek(SeekFrom::Current(i64::MIN)).is_err());
        let mut buf = [0; 3];
        reader.read_exact(&mut buf).unwrap();
        assert_eq!(&buf, b"abc");
        reader.seek(SeekFrom::Start(u64::MAX)).unwrap();
        assert!(reader.seek(SeekFrom::Current(1)).is_err());
        assert_eq!(reader.stream_position().unwrap(), u64::MAX);
        assert_eq!(reader.read(&mut buf).unwrap(), 0);
    }
}
