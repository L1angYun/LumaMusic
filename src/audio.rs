//! Local playback. The worker owns the file, decoder, output device and FFT.
//! The audio callback only consumes buffered PCM and publishes mono samples.
use rodio::{Decoder, OutputStream, OutputStreamBuilder, Source};
use rustfft::{Fft, FftPlanner, num_complex::Complex32};
use std::{
    fs::File,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{
            AtomicBool, AtomicU32, AtomicU64,
            Ordering::{Acquire, Relaxed, Release},
        },
        mpsc::{self, Receiver, RecvTimeoutError, Sender},
    },
    thread,
    time::Duration,
};

#[derive(Clone)]
pub struct Analysis {
    pub bands: [f32; 64],
    pub wave: [f32; 256],
    pub bass: f32,
    pub mid: f32,
    pub high: f32,
    pub energy: f32,
    pub beat: f32,
}

impl Default for Analysis {
    fn default() -> Self {
        Self {
            bands: [0.; 64],
            wave: [0.; 256],
            bass: 0.,
            mid: 0.,
            high: 0.,
            energy: 0.,
            beat: 0.,
        }
    }
}

// A fresh state per seek/track prevents late callbacks from updating a new song.
struct Playback {
    path: PathBuf,
    start: f32,
    volume: AtomicU32,
    paused: AtomicBool,
    cancelled: AtomicBool,
    // A seek retires this render request but keeps the source preparation alive.
    // A new play, stop or shutdown cancels both, including any running subprocess.
    source_cancel: Arc<AtomicBool>,
    ended: AtomicBool,
    rate: OnceLock<u32>,
    played: AtomicU64,
    duration: AtomicU32,
    analysis: Mutex<Analysis>,
    error: OnceLock<String>,
}

impl Playback {
    fn new(path: PathBuf, start: f32, duration: f32, volume: f32, paused: bool) -> Self {
        Self {
            path,
            start,
            volume: AtomicU32::new(volume.to_bits()),
            paused: AtomicBool::new(paused),
            duration: AtomicU32::new(duration.to_bits()),
            cancelled: AtomicBool::new(false),
            source_cancel: Arc::new(AtomicBool::new(false)),
            ended: AtomicBool::new(false),
            rate: OnceLock::new(),
            played: AtomicU64::new(0),
            analysis: Mutex::default(),
            error: OnceLock::new(),
        }
    }

    fn duration(&self) -> f32 {
        f32::from_bits(self.duration.load(Relaxed))
    }

    fn position(&self) -> f32 {
        let played = self.played.load(Acquire);
        let rate = self.rate.get().copied().unwrap_or(1);
        let elapsed = self.start + (played as f64 / rate as f64) as f32;
        if self.ended.load(Acquire) {
            self.duration()
        } else {
            elapsed
        }
    }
}

pub struct Engine {
    tx: Sender<Option<Arc<Playback>>>,
    thread: Option<thread::JoinHandle<()>>,
    current: Option<Arc<Playback>>,
    volume: f32,
}

impl Engine {
    pub fn new() -> Self {
        let (tx, rx) = mpsc::channel();
        // A failed spawn disconnects the channel. play() then reports the error.
        let worker_handle = thread::Builder::new()
            .name("Luma audio".into())
            .spawn(move || worker(rx));
        Self {
            tx,
            thread: worker_handle.ok(),
            current: None,
            volume: 1.,
        }
    }

    fn submit(&mut self, playback: Playback) -> Result<(), String> {
        self.retire(Some(&playback.source_cancel));
        let next = Arc::new(playback);
        self.tx
            .send(Some(next.clone()))
            .map_err(|_| "音频线程无法启动".to_string())?;
        self.current = Some(next);
        Ok(())
    }

    /// Accepted requests load asynchronously. Check error() for device or decoder failures.
    pub fn play(&mut self, path: &Path) -> Result<(), String> {
        self.submit(Playback::new(path.into(), 0., 0., self.volume, false))
    }

    pub fn pause(&mut self) {
        if let Some(track) = &self.current {
            track.paused.store(true, Release);
        }
    }

    pub fn resume(&mut self) {
        if let Some(track) = &self.current {
            track.paused.store(false, Release);
        }
    }

    fn retire(&mut self, replacement: Option<&Arc<AtomicBool>>) {
        if let Some(old) = self.current.take() {
            old.cancelled.store(true, Release);
            if replacement.is_none_or(|next| !Arc::ptr_eq(next, &old.source_cancel)) {
                old.source_cancel.store(true, Release);
            }
        }
    }

    pub fn stop(&mut self) {
        self.retire(None);
        let _ = self.tx.send(None);
    }

    pub fn seek(&mut self, seconds: f32) -> Result<(), String> {
        let current = self.current.as_ref().ok_or("尚未载入歌曲")?;
        if !seconds.is_finite() {
            return Err("无效的播放位置".into());
        }
        let duration = current.duration();
        let target = if duration > 0. {
            seconds.min(duration)
        } else {
            seconds
        };
        let mut next = Playback::new(
            current.path.clone(),
            target.max(0.),
            duration,
            self.volume,
            current.paused.load(Acquire),
        );
        next.source_cancel = current.source_cancel.clone();
        self.submit(next)
    }

    pub fn set_volume(&mut self, volume: f32) {
        self.volume = if volume.is_finite() {
            volume.clamp(0., 1.)
        } else {
            0.
        };
        if let Some(track) = &self.current {
            track.volume.store(self.volume.to_bits(), Relaxed);
        }
    }

    pub fn position(&self) -> f32 {
        self.current.as_ref().map_or(0., |p| p.position())
    }

    pub fn duration(&self) -> f32 {
        self.current.as_ref().map_or(0., |p| p.duration())
    }

    pub fn is_playing(&self) -> bool {
        self.current.as_ref().is_some_and(|p| {
            !p.paused.load(Acquire) && !p.ended.load(Acquire) && p.error.get().is_none()
        })
    }

    pub fn ended(&self) -> bool {
        // Seeking to the end while paused must not start the next song.
        self.current
            .as_ref()
            .is_some_and(|p| p.ended.load(Acquire) && !p.paused.load(Acquire))
    }

    pub fn analysis(&mut self) -> Analysis {
        self.current
            .as_ref()
            .filter(|_| self.is_playing())
            .map_or_else(Analysis::default, |p| {
                p.analysis.lock().unwrap_or_else(|e| e.into_inner()).clone()
            })
    }

    pub fn error(&self) -> Option<String> {
        self.current.as_ref()?.error.get().cloned()
    }
}

impl Drop for Engine {
    fn drop(&mut self) {
        self.retire(None);
        // Disconnect first so an idle worker also exits and drops its temporary audio.
        let (empty, _) = mpsc::channel();
        drop(std::mem::replace(&mut self.tx, empty));
        if let Some(handle) = self.thread.take() {
            let _ = handle.join();
        }
    }
}

struct Device {
    stream: OutputStream,
    failure: Arc<OnceLock<String>>,
}

impl Device {
    fn open() -> Result<Self, String> {
        let failure = Arc::new(OnceLock::new());
        let errors = failure.clone();
        let mut stream = OutputStreamBuilder::from_default_device()
            .and_then(|builder| {
                builder
                    .with_error_callback(move |e| {
                        let _ = errors.set(format!("音频设备已断开，请检查设备后重试 ({e})"));
                    })
                    .open_stream_or_fallback()
            })
            .map_err(|e| format!("无法打开默认音频输出设备 ({e})"))?;
        stream.log_on_drop(false);
        Ok(Self { stream, failure })
    }
}

fn worker(rx: Receiver<Option<Arc<Playback>>>) {
    let mut device = None;
    let mut decoder = None;
    loop {
        // After EOF, allow the last device buffer to drain before closing WASAPI.
        // Reuse the open stream if the next song arrives in the meantime.
        let mut request = if device.is_some() && decoder.is_none() {
            match rx.recv_timeout(Duration::from_millis(400)) {
                Ok(request) => request,
                Err(RecvTimeoutError::Timeout) => {
                    device = None;
                    continue;
                }
                Err(RecvTimeoutError::Disconnected) => return,
            }
        } else {
            let Ok(request) = rx.recv() else { return };
            request
        };
        // Collapse intermediate drag positions before doing any file I/O.
        while let Ok(newer) = rx.try_recv() {
            request = newer;
        }
        let Some(track) = request else {
            device = None;
            decoder = None;
            continue;
        };
        if track.cancelled.load(Acquire) {
            continue;
        }
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            stream_track(&track, &mut device, &mut decoder)
        }))
        .unwrap_or_else(|_| Err("无法解码这首歌曲或初始化音频设备".into()));
        if let Err(error) = result {
            if !track.cancelled.load(Acquire) {
                let _ = track.error.set(error);
                device = None;
            }
            decoder = None;
        } else if track.ended.load(Acquire) {
            decoder = None;
        }
    }
}

fn open_file(path: &Path) -> Result<Decoder<File>, String> {
    let file = File::open(path).map_err(|e| format!("无法打开音乐文件 ({e})"))?;
    let len = file
        .metadata()
        .map_err(|e| format!("无法读取文件长度 ({e})"))?
        .len();
    let mut builder = Decoder::builder()
        .with_data(file)
        .with_byte_len(len)
        .with_gapless(true)
        .with_coarse_seek(false);
    if let Some(ext) = path.extension().and_then(|e| e.to_str()) {
        builder = builder.with_hint(ext);
    }
    builder
        .build()
        .map_err(|e| format!("音频格式不受支持或文件已损坏 ({e})"))
}

struct CachedDecoder {
    session: Arc<AtomicBool>,
    decoder: Decoder<File>,
    // Fields drop in declaration order. Close the WAV before removing its folder.
    temporary: Option<tempfile::TempDir>,
}

fn stream_track(
    track: &Arc<Playback>,
    device: &mut Option<Device>,
    cache: &mut Option<CachedDecoder>,
) -> Result<(), String> {
    let reuse = cache
        .as_ref()
        .is_some_and(|c| Arc::ptr_eq(&c.session, &track.source_cancel));
    if !reuse {
        // The previous file can be up to 256 MiB. Free it before creating its successor.
        *cache = None;
        let temp = crate::transcode::prepare_cancellable(
            &track.path,
            &crate::library::data_dir(),
            &track.source_cancel,
        )?;
        if track.source_cancel.load(Acquire) {
            return Ok(());
        }
        let source = temp
            .as_ref()
            .map_or(track.path.as_path(), |(_, p)| p.as_path());
        *cache = Some(CachedDecoder {
            session: track.source_cancel.clone(),
            decoder: open_file(source)?,
            temporary: temp.map(|(d, _)| d),
        });
    }
    // If a newer seek arrived during conversion, it owns the same prepared source.
    if track.cancelled.load(Acquire) {
        return Ok(());
    }
    let cached = cache.as_mut().unwrap();
    let decoder = &mut cached.decoder;
    if let Some(total) = decoder.total_duration() {
        track.duration.store(total.as_secs_f32().to_bits(), Relaxed);
    }
    if track.duration() > 0. && track.start >= track.duration() {
        track.ended.store(true, Release);
        return Ok(());
    }
    if reuse && track.start == 0. && cached.temporary.is_none() {
        // Re-open normal files on rewind, including formats without accurate seeking.
        *decoder = open_file(&track.path)?;
    } else if track.start > 0. || reuse {
        let pos = Duration::try_from_secs_f32(track.start).map_err(|_| "播放位置越界")?;
        decoder
            .try_seek(pos)
            .map_err(|e| format!("无法跳转至指定位置 ({e})"))?;
    }
    let rate = decoder.sample_rate();
    let channels = decoder.channels();
    if !(1_000..=768_000).contains(&rate) || !(1..=32).contains(&channels) {
        return Err("无效的采样率或声道数".into());
    }
    let _ = track.rate.set(rate);
    if track.cancelled.load(Acquire) {
        return Ok(());
    }
    if device.as_ref().is_none_or(|d| d.failure.get().is_some()) {
        *device = Some(Device::open()?);
    }
    if track.cancelled.load(Acquire) {
        return Ok(());
    }
    let device = device.as_ref().unwrap();
    let pcm = Arc::new(Buffer::new(rate, channels));
    let mut analyzer = Analyzer::new(rate);
    pcm.fill(decoder, 0);
    if pcm.written.load(Acquire) == 0 {
        return Err("未找到可播放的音频数据".into());
    }
    device
        .stream
        .mixer()
        .add(Render::new(track.clone(), pcm.clone()));
    while !track.cancelled.load(Acquire) && !track.ended.load(Acquire) {
        if let Some(error) = device.failure.get() {
            return Err(error.clone());
        }
        let played = track.played.load(Acquire);
        pcm.fill(decoder, played);
        if played - analyzer.last_frame >= u64::from(rate) / 90 {
            let snapshot = analyzer.update(&pcm, played);
            *track.analysis.lock().unwrap_or_else(|e| e.into_inner()) = snapshot;
        }
        thread::sleep(Duration::from_millis(if track.paused.load(Acquire) {
            25
        } else {
            8
        }));
    }
    Ok(())
}

const FFT_SIZE: usize = 4096;
const HISTORY: usize = FFT_SIZE * 2;

// Single producer / single consumer. Counters are absolute frame numbers.
// Release/acquire on written and played publishes groups of interleaved samples.
struct Buffer {
    channels: u16,
    rate: u32,
    frames: u64,
    data: Vec<AtomicU32>,
    mono: Vec<AtomicU32>,
    written: AtomicU64,
    eof: AtomicBool,
}

impl Buffer {
    fn new(rate: u32, channels: u16) -> Self {
        // Up to 200 ms of read-ahead, capped for files with many channels.
        let frames = (rate as usize / 5).min(1_048_576 / channels as usize);
        Self {
            channels,
            rate,
            frames: frames as u64,
            data: (0..frames * channels as usize)
                .map(|_| AtomicU32::new(0))
                .collect(),
            mono: (0..HISTORY).map(|_| AtomicU32::new(0)).collect(),
            written: AtomicU64::new(0),
            eof: AtomicBool::new(false),
        }
    }

    fn fill(&self, decoder: &mut impl Iterator<Item = f32>, played: u64) {
        if self.eof.load(Relaxed) {
            return;
        }
        let mut end = self.written.load(Relaxed);
        let channels = self.channels as usize;
        while end < played + self.frames {
            let offset = (end % self.frames) as usize * channels;
            for sample in &self.data[offset..offset + channels] {
                let Some(value) = decoder.next() else {
                    self.written.store(end, Release);
                    self.eof.store(true, Release);
                    return;
                };
                sample.store(
                    if value.is_finite() {
                        value.to_bits()
                    } else {
                        0
                    },
                    Relaxed,
                );
            }
            end += 1;
        }
        self.written.store(end, Release);
    }
}

struct Render {
    track: Arc<Playback>,
    pcm: Arc<Buffer>,
    frame: u64,
    channel: usize,
    silent: bool,
    mono: f32,
    gain: f32,
    gain_step: f32,
}

impl Render {
    fn new(track: Arc<Playback>, pcm: Arc<Buffer>) -> Self {
        let gain_step = 1. / (pcm.rate as f32 * 0.005);
        Self {
            track,
            pcm,
            frame: 0,
            channel: 0,
            silent: false,
            mono: 0.,
            gain: 0.,
            gain_step,
        }
    }
}

impl Iterator for Render {
    type Item = f32;

    fn next(&mut self) -> Option<f32> {
        if self.channel == 0 {
            if self.track.cancelled.load(Acquire) || self.track.error.get().is_some() {
                return None;
            }
            let eof = self.pcm.eof.load(Acquire);
            let empty = self.frame == self.pcm.written.load(Acquire);
            if eof && empty {
                self.track
                    .duration
                    .store(self.track.position().to_bits(), Relaxed);
                self.track.ended.store(true, Release);
                return None;
            }
            // Pause and underrun output whole silent frames without advancing the clock.
            self.silent = empty || self.track.paused.load(Acquire);
            let target = f32::from_bits(self.track.volume.load(Relaxed));
            self.gain += (target - self.gain).clamp(-self.gain_step, self.gain_step);
            self.mono = 0.;
        }
        let channels = self.pcm.channels as usize;
        let sample = if self.silent {
            0.
        } else {
            let index = (self.frame % self.pcm.frames) as usize * channels + self.channel;
            let raw = f32::from_bits(self.pcm.data[index].load(Relaxed));
            self.mono += raw;
            (raw * self.gain).clamp(-1., 1.)
        };
        self.channel += 1;
        if self.channel == channels {
            self.channel = 0;
            if !self.silent {
                self.pcm.mono[self.frame as usize % HISTORY]
                    .store((self.mono / channels as f32).to_bits(), Relaxed);
                self.frame += 1;
                self.track.played.store(self.frame, Release);
            }
        }
        Some(sample)
    }
}

impl Source for Render {
    fn channels(&self) -> u16 {
        self.pcm.channels
    }
    fn sample_rate(&self) -> u32 {
        self.pcm.rate
    }
    fn current_span_len(&self) -> Option<usize> {
        None
    }
    fn total_duration(&self) -> Option<Duration> {
        None
    }
}

struct Analyzer {
    fft: Arc<dyn Fft<f32>>,
    bins: Vec<Complex32>,
    scratch: Vec<Complex32>,
    window: Vec<f32>,
    edges: [f32; 65],
    last_frame: u64,
    last_beat: Option<u64>,
    average: f32,
    previous: f32,
    output: Analysis,
}

impl Analyzer {
    fn new(rate: u32) -> Self {
        let fft = FftPlanner::new().plan_fft_forward(FFT_SIZE);
        let scratch = vec![Complex32::default(); fft.get_inplace_scratch_len()];
        let window = (0..FFT_SIZE)
            .map(|i| 0.5 - 0.5 * (std::f32::consts::TAU * i as f32 / FFT_SIZE as f32).cos())
            .collect();
        let ceiling = (rate as f32 * 0.49).min(18_000.);
        let edges = std::array::from_fn(|i| {
            let hz = 32. * (ceiling / 32.).powf(i as f32 / 64.);
            hz * FFT_SIZE as f32 / rate as f32
        });
        Self {
            fft,
            scratch,
            window,
            edges,
            bins: vec![Complex32::default(); FFT_SIZE],
            last_frame: 0,
            last_beat: None,
            average: 0.,
            previous: 0.,
            output: Analysis::default(),
        }
    }

    fn update(&mut self, pcm: &Buffer, frame: u64) -> Analysis {
        let rate = pcm.rate as f32;
        let dt = (frame - self.last_frame) as f32 / rate;
        self.last_frame = frame;
        let out = &mut self.output;
        let base = frame as usize % HISTORY + HISTORY - FFT_SIZE;
        for (i, bin) in self.bins.iter_mut().enumerate() {
            let sample = f32::from_bits(pcm.mono[(base + i) % HISTORY].load(Relaxed));
            if i >= FFT_SIZE - out.wave.len() {
                out.wave[i - (FFT_SIZE - 256)] = sample;
            }
            *bin = Complex32::new(sample * self.window[i], 0.);
        }
        self.fft
            .process_with_scratch(&mut self.bins, &mut self.scratch);

        // Single-sided power spectrum, correcting for the Hann window's mean square.
        let scale = 2. / (0.375 * (FFT_SIZE * FFT_SIZE) as f32);
        let mut power = [0.; 3];
        for (i, bin) in self.bins[..=FFT_SIZE / 2].iter_mut().enumerate() {
            let hz = i as f32 * rate / FFT_SIZE as f32;
            bin.re = if hz < 20. { 0. } else { bin.norm_sqr() * scale };
            power[if hz < 200. {
                0
            } else if hz < 3_000. {
                1
            } else {
                2
            }] += bin.re;
        }
        let attack = 1. - (-dt / 0.024).exp();
        let release = 1. - (-dt / 0.18).exp();
        let smooth = |current: &mut f32, value: f32| {
            let factor = if value > *current { attack } else { release };
            *current += (value - *current) * factor;
        };
        for (band, range) in out.bands.iter_mut().zip(self.edges.windows(2)) {
            let (left, right) = (range[0], range[1]);
            let strength = if right - left < 1. {
                // Interpolate narrow bass bands instead of leaving empty columns.
                let center = (left + right) * 0.5;
                let index = center as usize;
                let value = self.bins[index].re;
                value + (self.bins[index + 1].re - value) * center.fract()
            } else {
                self.bins[left.ceil() as usize..right.ceil() as usize]
                    .iter()
                    .map(|bin| bin.re)
                    .sum()
            };
            smooth(
                band,
                ((10. * strength.max(1e-9).log10() + 72.) / 64.).clamp(0., 1.),
            );
        }
        let level = |p: f32| (1.45 * p.sqrt().sqrt()).min(1.);
        let energy = power.iter().sum::<f32>();
        smooth(&mut out.bass, level(power[0]));
        smooth(&mut out.mid, level(power[1]));
        smooth(&mut out.high, level(power[2]));
        smooth(&mut out.energy, level(energy));

        // A rising low-frequency transient must clear both the local noise floor
        // and a refractory period. A sustained note produces no repeated pulses.
        let strength = power[0].sqrt() + 0.2 * energy.sqrt();
        let ready = self
            .last_beat
            .is_none_or(|last| (frame - last) as f32 > rate * 0.18);
        if ready
            && strength > self.average * 1.30 + 0.008
            && strength > self.previous * 1.08 + 0.002
        {
            out.beat = 1.;
            self.last_beat = Some(frame);
        } else {
            out.beat *= (-dt / 0.115).exp();
        }
        self.average += (strength - self.average) * (1. - (-dt / 0.35).exp());
        self.previous = strength;
        out.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f32::consts::TAU;

    fn setup(channels: u16) -> (Arc<Playback>, Arc<Buffer>, Render) {
        let track = Arc::new(Playback::new(PathBuf::new(), 0., 0., 1., false));
        track.rate.set(48_000).unwrap();
        let pcm = Arc::new(Buffer::new(48_000, channels));
        let mut render = Render::new(track.clone(), pcm.clone());
        render.gain = 1.;
        (track, pcm, render)
    }

    #[test]
    fn rapid_seeks_share_preparation_but_never_share_errors_or_completion() {
        // Drive the request queue directly, without opening the output device.
        let (tx, rx) = mpsc::channel();
        let mut engine = Engine {
            tx,
            thread: None,
            current: None,
            volume: 0.,
        };
        let path = Path::new("example.m4a");
        engine.play(path).unwrap();
        let first = rx.recv().unwrap().unwrap();
        first.duration.store(42f32.to_bits(), Relaxed);
        engine.pause();
        for seconds in [8., 10., 1., 0., 24.] {
            engine.seek(seconds).unwrap();
            let request = rx.recv().unwrap().unwrap();
            assert!(Arc::ptr_eq(&first.source_cancel, &request.source_cancel));
            assert!(!request.source_cancel.load(Acquire));
            assert!(request.paused.load(Acquire));
            assert_eq!(engine.position(), seconds);
        }
        assert!(first.cancelled.load(Acquire));
        first.error.set("旧请求".into()).unwrap();
        first.ended.store(true, Release);
        assert!(engine.error().is_none() && !engine.ended());
        engine.play(path).unwrap();
        let replay = rx.recv().unwrap().unwrap();
        assert!(first.source_cancel.load(Acquire));
        assert!(!replay.source_cancel.load(Acquire));
        engine.stop();
        assert!(replay.source_cancel.load(Acquire));
        assert!(rx.recv().unwrap().is_none());
        engine.play(path).unwrap();
        let last = rx.recv().unwrap().unwrap();
        drop(engine);
        assert!(last.source_cancel.load(Acquire));
    }

    #[test]
    fn paused_end_does_not_advance_queue_before_resume() {
        let (tx, rx) = mpsc::channel();
        let mut engine = Engine {
            tx,
            thread: None,
            current: None,
            volume: 1.,
        };
        engine.play(Path::new("example.wav")).unwrap();
        let track = rx.recv().unwrap().unwrap();
        track.duration.store(60f32.to_bits(), Relaxed);
        engine.pause();
        engine.seek(60.).unwrap();
        let end = rx.recv().unwrap().unwrap();
        end.ended.store(true, Release);
        assert_eq!(engine.position(), 60.);
        assert!(!engine.ended() && !engine.is_playing());
        engine.resume();
        assert!(engine.ended());
    }

    #[test]
    fn pause_underrun_and_eof_preserve_frame_boundaries() {
        let (track, pcm, mut render) = setup(2);
        assert_eq!(render.next(), Some(0.));
        pcm.fill(&mut [0.8, -0.2, -0.125, 0.125].into_iter(), 0);
        assert_eq!(render.next(), Some(0.)); // complete the silent frame
        assert_eq!(render.next(), Some(0.8));
        track.paused.store(true, Release);
        assert_eq!(render.next(), Some(-0.2));
        assert_eq!(render.by_ref().take(100).sum::<f32>(), 0.);
        assert_eq!(track.played.load(Acquire), 1);
        assert_eq!(f32::from_bits(pcm.mono[0].load(Relaxed)), 0.3);
        track.paused.store(false, Release);
        assert_eq!(render.collect::<Vec<_>>(), [-0.125, 0.125]);
        assert!(track.ended.load(Acquire));
        assert_eq!(track.position(), 2. / 48_000.);
        assert_eq!(f32::from_bits(pcm.mono[1].load(Relaxed)), 0.);
    }

    #[test]
    fn tones_light_the_expected_ranges_without_repeated_beat_pulses() {
        for (expected, hz) in [70., 1000., 8000.].into_iter().enumerate() {
            let (_, pcm, mut render) = setup(1);
            let mut analyzer = Analyzer::new(48_000);
            let mut signal = (0..48_000)
                .map(|i| 0.6 * (TAU * hz * i as f32 / 48_000.).sin())
                .chain(std::iter::repeat(0.));
            let mut pulses = 0;
            for step in 0..48 {
                pcm.fill(&mut signal, step * 1000);
                render.by_ref().take(1000).for_each(drop);
                let snapshot = analyzer.update(&pcm, (step + 1) * 1000);
                if snapshot.beat == 1. {
                    pulses += 1;
                }
            }
            assert_eq!(pulses, 1);
            let first = analyzer.output.clone();
            let levels = [first.bass, first.mid, first.high];
            assert!(levels[expected] > 0.8);
            assert!(
                levels
                    .iter()
                    .enumerate()
                    .all(|(i, v)| i == expected || *v < 0.1)
            );
            assert!(first.energy > 0.8 && first.beat < 0.01);
            assert!(first.bands.iter().all(|v| (0.0..=1.0).contains(v)));
            let peak = first
                .bands
                .iter()
                .enumerate()
                .max_by(|(_, a), (_, b)| a.total_cmp(b))
                .unwrap()
                .0;
            assert!((analyzer.edges[peak] * 48_000. / FFT_SIZE as f32 / hz - 1.).abs() < 0.2);
            assert!(first.wave.iter().any(|v| v.abs() > 0.49));
            render.by_ref().take(FFT_SIZE).for_each(drop);
            let second = analyzer.update(&pcm, 48_000 + FFT_SIZE as u64);
            assert!(second.energy < first.energy && second.energy > 0.);
            assert_eq!(second.wave, [0.; 256]);
        }
    }

    fn pulse_file() -> (tempfile::TempDir, PathBuf) {
        let mut wav = b"RIFF\x64\x1f\0\0WAVEfmt \x10\0\0\0\x01\0\x01\0\x40\x1f\0\0\x40\x1f\0\0\x01\0\x08\0data\x40\x1f\0\0".to_vec();
        wav.resize(8044, 128);
        wav[44 + 2_000] = 64;
        wav[44 + 6_000] = 192;
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("checks/tmp");
        std::fs::create_dir_all(&root).unwrap();
        let dir = tempfile::tempdir_in(root).unwrap();
        let path = dir.path().join("pulse.wav");
        std::fs::write(&path, wav).unwrap();
        (dir, path)
    }

    #[test]
    fn obsolete_seek_keeps_wav_but_switching_sources_releases_it_before_open() {
        let (dir, path) = pulse_file();
        let folder = dir.path().to_owned();
        let seek = Arc::new(Playback::new("sample.m4a".into(), 0., 1., 0., true));
        let mut cache = Some(CachedDecoder {
            session: seek.source_cancel.clone(),
            decoder: open_file(&path).unwrap(),
            temporary: Some(dir),
        });
        let mut device = None;
        seek.cancelled.store(true, Release);
        stream_track(&seek, &mut device, &mut cache).unwrap();
        assert!(path.exists() && cache.is_some());
        let missing = Arc::new(Playback::new(PathBuf::new(), 0., 0., 0., true));
        assert!(stream_track(&missing, &mut device, &mut cache).is_err());
        assert!(cache.is_none() && !folder.exists());
        assert!(device.is_none());
    }

    #[test]
    fn wav_seek_reaches_the_correct_pulse_in_both_directions() {
        let (_dir, path) = pulse_file();
        let mut decoder = open_file(&path).unwrap();
        assert_eq!(decoder.total_duration(), Some(Duration::from_secs(1)));
        for (millis, expected) in [(750, 0.5), (250, -0.5)] {
            decoder.try_seek(Duration::from_millis(millis)).unwrap();
            assert_eq!(decoder.next(), Some(expected));
            assert_eq!(decoder.next(), Some(0.));
        }
    }

    #[test]
    fn missing_file_surfaces_an_error_without_a_device() {
        let mut engine = Engine::new();
        engine.play(Path::new("")).unwrap();
        for _ in 0..200 {
            if engine.error().is_some() {
                break;
            }
            thread::sleep(Duration::from_millis(5));
        }
        assert!(engine.error().is_some());
        assert!(!engine.is_playing() && !engine.ended());
        engine.stop();
        assert!(engine.error().is_none());
        assert_eq!(engine.position(), 0.);
        assert!(engine.seek(1.).is_err());
    }
}
