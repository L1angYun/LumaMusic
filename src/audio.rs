//! Local and progressive playback. Workers own all I/O, seeking, decoding and FFT.
//! The audio callback only consumes buffered PCM and publishes mono samples.
use crate::progressive::Reader;
use luma_codec::{CodecError, DecodeConfig, PcmStream};
use rodio::{
    Decoder, OutputStream, OutputStreamBuilder, Source,
    cpal::{
        self,
        traits::{DeviceTrait, HostTrait},
    },
    source::SeekError,
};
use rustfft::{Fft, FftPlanner, num_complex::Complex32};
use std::{
    fs::File,
    io::{Read, Seek},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, MutexGuard, OnceLock,
        atomic::{
            AtomicBool, AtomicU32, AtomicU64,
            Ordering::{Acquire, Relaxed, Release},
        },
        mpsc::{self, Receiver, RecvTimeoutError, Sender},
    },
    thread,
    time::Duration,
};

#[derive(Clone, Default, Debug, PartialEq, Eq)]
pub(crate) struct OutputInfo {
    pub id: String,
    pub name: String,
}

#[derive(Clone, Default, Debug)]
pub(crate) struct OutputStatus {
    pub devices: Vec<OutputInfo>,
    /// None explicitly selects the system default. Only a successful switch
    /// changes this preference. Keep the last request separately for retry.
    pub selected: Option<String>,
    pub requested: Option<String>,
    pub active: Option<String>,
    pub default: Option<String>,
    pub switching: bool,
    pub refreshing: bool,
    pub error: Option<String>,
}

#[derive(Default)]
struct RouteState {
    status: OutputStatus,
    generation: u64,
    scan_generation: u64,
    warning: Option<String>,
    scan_error: Option<String>,
}

#[derive(Default)]
struct Routing {
    state: Mutex<RouteState>,
    pending: AtomicBool,
}

impl Routing {
    // Only snapshots and request numbers live under this lock. Device
    // enumeration, opening and stream destruction must all happen outside.
    fn lock(&self) -> MutexGuard<'_, RouteState> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn request(&self, id: Option<String>) {
        let mut state = self.lock();
        state.generation = state.generation.wrapping_add(1);
        state.status.requested = id;
        state.status.switching = true;
        state.status.error = None;
        state.warning = None;
        state.scan_error = None;
        self.pending.store(true, Release);
    }

    fn close<D>(&self, device: &mut Option<D>) {
        *device = None;
        self.lock().status.active = None;
    }

    // Opening an output also enumerates the current hardware. Publish that
    // inventory so a newly connected default can be named immediately. An
    // older background refresh cannot overwrite a more recent snapshot.
    fn scan(&self) -> Result<Endpoints, String> {
        let generation = {
            let mut state = self.lock();
            state.scan_generation = state.scan_generation.wrapping_add(1);
            state.scan_generation
        };
        let result = std::panic::catch_unwind(Endpoints::scan)
            .unwrap_or_else(|_| Err("读取音频输出设备失败".into()));
        let mut state = self.lock();
        if state.scan_generation == generation {
            match &result {
                Ok(endpoints) => {
                    state.scan_error = None;
                    state.status.devices.clone_from(&endpoints.info);
                    state.status.default.clone_from(&endpoints.default);
                }
                Err(message) => state.scan_error = Some(message.clone()),
            }
        }
        result
    }
}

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

#[derive(Clone)]
enum Input {
    File(PathBuf),
    Stream {
        reader: Reader,
        extension: Option<String>,
    },
}

// Seeks keep the same output controls. A concurrent device loss must also
// pause the replacement cursor, even if the UI has already queued the seek.
#[derive(Default)]
struct OutputControl {
    paused: AtomicBool,
    warning: Mutex<Option<String>>,
    routing: Arc<Routing>,
}

impl OutputControl {
    fn failed(&self, message: String) {
        let mut warning = self.warning.lock().unwrap_or_else(|e| e.into_inner());
        *warning = Some(message);
        self.paused.store(true, Release);
    }

    fn resume(&self) {
        let mut warning = self.warning.lock().unwrap_or_else(|e| e.into_inner());
        *warning = None;
        self.paused.store(false, Release);
    }
}

// A fresh state per seek/track prevents late callbacks from updating a new song.
struct Playback {
    input: Input,
    start: f32,
    volume: AtomicU32,
    output: Arc<OutputControl>,
    cancelled: Arc<AtomicBool>,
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
    fn new(
        input: Input,
        start: f32,
        duration: f32,
        volume: f32,
        output: Arc<OutputControl>,
    ) -> Self {
        Self {
            input,
            start,
            volume: AtomicU32::new(volume.to_bits()),
            output,
            duration: AtomicU32::new(duration.to_bits()),
            cancelled: Arc::new(AtomicBool::new(false)),
            source_cancel: Arc::new(AtomicBool::new(false)),
            ended: AtomicBool::new(false),
            rate: OnceLock::new(),
            played: AtomicU64::new(0),
            analysis: Mutex::default(),
            error: OnceLock::new(),
        }
    }

    fn cancel(&self, keep_source: bool) {
        self.cancelled.store(true, Release);
        if !keep_source {
            self.source_cancel.store(true, Release);
        }
        if let Input::Stream { reader, .. } = &self.input {
            if !keep_source {
                reader.cancel();
            }
            reader.wake();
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

enum Command {
    Playback(Option<Arc<Playback>>),
    Route,
}

pub struct Engine {
    tx: Sender<Command>,
    thread: Option<thread::JoinHandle<()>>,
    current: Option<Arc<Playback>>,
    volume: f32,
    routing: Arc<Routing>,
}

impl Engine {
    pub fn new() -> Self {
        let (tx, rx) = mpsc::channel();
        let routing = Arc::<Routing>::default();
        let routes = routing.clone();
        // A failed spawn disconnects the channel. play() then reports the error.
        let worker_handle = thread::Builder::new()
            .name("Luma audio".into())
            .spawn(move || worker(rx, routes));
        Self {
            tx,
            thread: worker_handle.ok(),
            current: None,
            volume: 1.,
            routing,
        }
    }

    pub(crate) fn outputs(&self) -> OutputStatus {
        let state = self.routing.lock();
        let mut status = state.status.clone();
        if !status.switching && status.error.is_none() {
            status.error = state.scan_error.clone();
        }
        status
    }

    /// In default mode use the actual endpoint for per-device lyric timing.
    pub(crate) fn output_key(&self) -> String {
        let state = self.routing.lock();
        let status = &state.status;
        status
            .active
            .as_ref()
            .or(status.selected.as_ref())
            .or(status.default.as_ref())
            .cloned()
            .unwrap_or_else(|| "default".into())
    }

    /// Re-selecting the same id is intentional, including None after the
    /// user has changed the OS default while the old stream is still alive.
    pub(crate) fn select_output(&mut self, id: Option<String>) {
        self.routing.request(id);
        if self.tx.send(Command::Route).is_err() {
            let mut state = self.routing.lock();
            state.status.switching = false;
            state.status.error = Some("音频线程无法启动".into());
            self.routing.pending.store(false, Release);
        }
    }

    pub(crate) fn refresh_outputs(&mut self) {
        {
            let mut state = self.routing.lock();
            if state.status.refreshing {
                return;
            }
            state.status.refreshing = true;
        }
        let routing = self.routing.clone();
        // Some drivers take longer to enumerate than the PCM read-ahead.
        // Keep probing off both the UI and the active decoder thread.
        if thread::Builder::new()
            .name("Luma outputs".into())
            .spawn(move || {
                let _ = routing.scan();
                routing.lock().status.refreshing = false;
            })
            .is_err()
        {
            let mut state = self.routing.lock();
            state.status.refreshing = false;
            state.scan_error = Some("无法启动音频设备检测".into());
        }
    }

    fn output_control(&self) -> Arc<OutputControl> {
        Arc::new(OutputControl {
            routing: self.routing.clone(),
            ..Default::default()
        })
    }

    fn submit(&mut self, playback: Playback) -> Result<(), String> {
        self.retire(Some(&playback.source_cancel));
        let next = Arc::new(playback);
        if self.tx.send(Command::Playback(Some(next.clone()))).is_err() {
            next.cancel(false);
            return Err("音频线程无法启动".into());
        }
        self.current = Some(next);
        Ok(())
    }

    /// Accepted requests load asynchronously. Output failures are recoverable
    /// via resume(). Only source and playback failures are reported by error().
    pub fn play(&mut self, path: &Path) -> Result<(), String> {
        self.submit(Playback::new(
            Input::File(path.into()),
            0.,
            0.,
            self.volume,
            self.output_control(),
        ))
    }

    /// Queue an independent cursor at the start of a progressive transfer.
    /// The optional extension accepts a leading dot. Duration is a hint in seconds.
    pub fn play_stream(
        &mut self,
        reader: Reader,
        extension: Option<&str>,
        duration: f32,
    ) -> Result<(), String> {
        self.play_stream_at(reader, extension, duration, 0., false)
    }

    /// Submit the stream once at the desired clock and pause state. A quality
    /// change must never briefly play the start of the new recording.
    pub(crate) fn play_stream_at(
        &mut self,
        reader: Reader,
        extension: Option<&str>,
        duration: f32,
        position: f32,
        paused: bool,
    ) -> Result<(), String> {
        let extension = extension
            .map(|ext| ext.trim().trim_start_matches('.'))
            .filter(|ext| !ext.is_empty())
            .map(str::to_ascii_lowercase);
        let duration = if duration.is_finite() {
            duration.max(0.)
        } else {
            0.
        };
        let reuse = self.current.as_ref().filter(|current| {
            matches!(&current.input, Input::Stream { reader: previous, .. } if previous.same_stream(&reader))
        });
        let input = Input::Stream { reader, extension };
        let start = if position.is_finite() {
            position.max(0.)
        } else {
            0.
        };
        let output = self.output_control();
        output.paused.store(paused, Release);
        let mut next = Playback::new(
            input,
            if duration > 0. {
                start.min(duration)
            } else {
                start
            },
            duration,
            self.volume,
            output,
        );
        if let Some(current) = reuse {
            next.source_cancel = current.source_cancel.clone();
        }
        self.submit(next)
    }

    pub fn pause(&mut self) {
        if let Some(track) = &self.current {
            track.output.paused.store(true, Release);
        }
    }

    pub fn resume(&mut self) {
        if let Some(track) = &self.current {
            track.output.resume();
        }
    }

    fn retire(&mut self, replacement: Option<&Arc<AtomicBool>>) {
        if let Some(old) = self.current.take() {
            old.cancel(replacement.is_some_and(|next| Arc::ptr_eq(next, &old.source_cancel)));
        }
    }

    pub fn stop(&mut self) {
        self.retire(None);
        let _ = self.tx.send(Command::Playback(None));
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
            current.input.clone(),
            target.max(0.),
            duration,
            self.volume,
            current.output.clone(),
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
            !p.output.paused.load(Acquire) && !p.ended.load(Acquire) && p.error.get().is_none()
        })
    }

    /// The decoder publishes the source rate before handing PCM to the device.
    /// Device mixing may run at a different rate.
    pub(crate) fn source_rate(&self) -> Option<u32> {
        self.current.as_ref()?.rate.get().copied()
    }

    pub(crate) fn is_paused(&self) -> bool {
        self.current
            .as_ref()
            .is_some_and(|p| p.output.paused.load(Acquire))
    }

    pub fn ended(&self) -> bool {
        // Seeking to the end while paused must not start the next song.
        self.current
            .as_ref()
            .is_some_and(|p| p.ended.load(Acquire) && !p.output.paused.load(Acquire))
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

    /// A failed output pauses the current source. Consuming the warning
    /// never reopens a device or changes the playback position.
    pub fn take_output_warning(&mut self) -> Option<String> {
        self.current
            .as_ref()
            .and_then(|track| {
                track
                    .output
                    .warning
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .take()
            })
            .or_else(|| self.routing.lock().warning.take())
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

// CPAL 0.16 exposes a portable display name, but no portable endpoint ID.
// Include the duplicate count so removing one of two identically named
// endpoints does not silently retarget its sibling.
fn describe_outputs(names: &[String]) -> Vec<OutputInfo> {
    names
        .iter()
        .enumerate()
        .map(|(i, name)| {
            let count = names.iter().filter(|other| *other == name).count();
            let n = 1 + names[..i].iter().filter(|other| *other == name).count();
            OutputInfo {
                id: format!("cpal:{count}:{n}:{name}"),
                name: if count > 1 {
                    format!("{name} ({n})")
                } else {
                    name.clone()
                },
            }
        })
        .collect()
}

fn same_endpoint(left: &cpal::Device, right: &cpal::Device) -> bool {
    #[cfg(windows)]
    {
        use cpal::platform::DeviceInner::Wasapi;
        // The WASAPI backend compares IMMDevice endpoint IDs, including
        // devices with identical display names. ASIO is an optional feature.
        #[allow(irrefutable_let_patterns)]
        if let (Wasapi(a), Wasapi(b)) = (left.as_inner(), right.as_inner()) {
            return a == b;
        }
    }
    matches!((left.name(), right.name()), (Ok(a), Ok(b)) if a == b)
}

struct Endpoints {
    devices: Vec<cpal::Device>,
    info: Vec<OutputInfo>,
    default: Option<String>,
}

impl Endpoints {
    fn scan() -> Result<Self, String> {
        let host = cpal::default_host();
        let default = host.default_output_device();
        let mut devices: Vec<_> = match host.output_devices() {
            Ok(outputs) => outputs.collect(),
            Err(_) if default.is_some() => Vec::new(),
            Err(_) => return Err("读取音频输出设备失败".into()),
        };
        let index = default.map(|endpoint| {
            if let Some(i) = devices.iter().position(|d| same_endpoint(d, &endpoint)) {
                // Open the OS-selected handle itself in default mode.
                devices[i] = endpoint;
                i
            } else {
                devices.push(endpoint);
                devices.len() - 1
            }
        });
        let names: Vec<_> = devices
            .iter()
            .map(|device| {
                device
                    .name()
                    .ok()
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or_else(|| "未命名音频设备".into())
            })
            .collect();
        let info = describe_outputs(&names);
        let default = index.map(|i| info[i].id.clone());
        Ok(Self {
            devices,
            info,
            default,
        })
    }
}

trait OutputDevice: Sized {
    fn open(id: Option<&str>, routing: &Routing) -> Result<(Self, String), String>;
    fn failed(&self) -> bool;
    fn attach(&mut self, render: Render);
}

struct Device {
    stream: OutputStream,
    failure: Arc<AtomicBool>,
}

impl OutputDevice for Device {
    fn open(id: Option<&str>, routing: &Routing) -> Result<(Self, String), String> {
        let mut endpoints = routing.scan()?;
        let target = id
            .or(endpoints.default.as_deref())
            .ok_or("找不到系统默认音频输出设备")?;
        let index = endpoints
            .info
            .iter()
            .position(|info| info.id == target)
            .ok_or("所选音频设备已不可用，请刷新设备列表")?;
        let endpoint = endpoints.devices.swap_remove(index);
        let failure = Arc::new(AtomicBool::new(false));
        let errors = failure.clone();
        let mut stream = OutputStreamBuilder::from_device(endpoint)
            .and_then(|builder| {
                builder
                    .with_error_callback(move |_| errors.store(true, Release))
                    .open_stream_or_fallback()
            })
            .map_err(|_| "无法打开音频输出设备，请检查设备后重试")?;
        stream.log_on_drop(false);
        Ok((Self { stream, failure }, target.to_owned()))
    }

    fn failed(&self) -> bool {
        self.failure.load(Acquire)
    }

    fn attach(&mut self, render: Render) {
        self.stream.mixer().add(render);
    }
}

// Prepare the new stream in silence while the old one is still usable. A
// newer request invalidates both success and failure from a slow driver.
// Returns true if the previous renderer is no longer attached.
fn route_output<D: OutputDevice>(
    routing: &Routing,
    device: &mut Option<D>,
    output: Option<&OutputControl>,
    start: bool,
) -> bool {
    if !start && !routing.pending.load(Acquire) {
        return false;
    }
    let (generation, target) = {
        let state = routing.lock();
        let status = &state.status;
        let target = if status.switching {
            &status.requested
        } else {
            &status.selected
        };
        (state.generation, target.clone())
    };
    let candidate = std::panic::catch_unwind(|| D::open(target.as_deref(), routing))
        .unwrap_or_else(|_| Err("无法打开音频输出设备".into()))
        .and_then(|(new, id)| {
            if new.failed() {
                Err("音频输出设备已断开".into())
            } else {
                Ok((new, id))
            }
        });
    finish_route(routing, generation, device, output, candidate)
}

fn finish_route<D: OutputDevice>(
    routing: &Routing,
    generation: u64,
    device: &mut Option<D>,
    output: Option<&OutputControl>,
    candidate: Result<(D, String), String>,
) -> bool {
    let usable = device.as_ref().is_some_and(|d| !d.failed());
    let mut state = routing.lock();
    if generation != state.generation {
        drop(state);
        return false;
    }
    routing.pending.store(false, Release);
    let switching = std::mem::take(&mut state.status.switching);
    match candidate {
        Ok((new, id)) => {
            let old = device.replace(new);
            if switching {
                state.status.selected = state.status.requested.clone();
            }
            if state.status.selected.is_none() {
                state.status.default = Some(id.clone());
            }
            state.status.active = Some(id);
            if switching || state.status.requested == state.status.selected {
                state.status.error = None;
                state.warning = None;
            }
            drop(state);
            // Join the old callback before reading the last whole frame.
            drop(old);
            true
        }
        Err(message) => {
            let message = if usable {
                format!("{message}。继续使用原输出设备")
            } else {
                message
            };
            state.status.error = Some(message.clone());
            if !usable && let Some(control) = output {
                control.failed(message);
            } else {
                state.warning = Some(message);
            }
            if !usable {
                state.status.active = None;
                drop(state);
                *device = None;
            }
            !usable
        }
    }
}

fn worker(rx: Receiver<Command>, routing: Arc<Routing>) {
    let mut device = None;
    let mut decoder = None;
    loop {
        // After EOF, allow the last device buffer to drain before closing WASAPI.
        // Reuse the open stream if the next song arrives in the meantime.
        let first = if device.is_some() && decoder.is_none() {
            match rx.recv_timeout(Duration::from_millis(400)) {
                Ok(request) => request,
                Err(RecvTimeoutError::Timeout) => {
                    routing.close(&mut device);
                    continue;
                }
                Err(RecvTimeoutError::Disconnected) => return,
            }
        } else {
            let Ok(request) = rx.recv() else { return };
            request
        };
        // A wake-up for output routing must never swallow a seek or stop.
        let mut request = None;
        for command in std::iter::once(first).chain(rx.try_iter()) {
            if let Command::Playback(next) = command {
                request = Some(next);
            }
        }
        let Some(Some(track)) = request else {
            if request.is_some() {
                routing.close(&mut device);
                decoder = None;
            }
            route_output(&routing, &mut device, None, false);
            continue;
        };
        // A playback command may have consumed the last routing wake-up.
        // Resolve it even if this cursor fails to load or is already at EOF.
        route_output(&routing, &mut device, Some(&track.output), false);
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
                routing.close(&mut device);
            }
            decoder = None;
        } else if track.ended.load(Acquire) {
            decoder = None;
        }
    }
}

struct LumaRodioSource<R: Read + Seek>(PcmStream<R>);

impl<R: Read + Seek> Iterator for LumaRodioSource<R> {
    type Item = f32;

    fn next(&mut self) -> Option<f32> {
        self.0.next()
    }
}

impl<R: Read + Seek> Source for LumaRodioSource<R> {
    fn current_span_len(&self) -> Option<usize> {
        None
    }

    fn channels(&self) -> u16 {
        self.0.info().output_channels
    }

    fn sample_rate(&self) -> u32 {
        self.0.info().sample_rate
    }

    fn total_duration(&self) -> Option<Duration> {
        self.0.total_duration()
    }

    fn try_seek(&mut self, pos: Duration) -> Result<(), SeekError> {
        self.0
            .try_seek(pos)
            .map_err(|err| SeekError::Other(Box::new(err)))
    }
}

/// QQ Music's 640 kbps OGG files are four-channel stem containers: the first
/// stereo pair is the vocal stem and the second stereo pair is the
/// accompaniment. Rodio's channel converter would keep only the first pair for
/// a stereo output, so sum both pairs into the stereo mix before mixing. Other
/// four-channel sources are folded the same way instead of losing channels.
struct QuadStemSource<S> {
    inner: S,
    pending: Option<f32>,
}

impl<S: Iterator<Item = f32>> Iterator for QuadStemSource<S> {
    type Item = f32;

    fn next(&mut self) -> Option<f32> {
        if let Some(sample) = self.pending.take() {
            return Some(sample);
        }
        let left = self.inner.next()?;
        let right = self.inner.next()?;
        let accompaniment_left = self.inner.next()?;
        let accompaniment_right = self.inner.next()?;
        self.pending = Some(right + accompaniment_right);
        Some(left + accompaniment_left)
    }
}

impl<S: Source> Source for QuadStemSource<S> {
    fn current_span_len(&self) -> Option<usize> {
        None
    }

    fn channels(&self) -> u16 {
        2
    }

    fn sample_rate(&self) -> u32 {
        self.inner.sample_rate()
    }

    fn total_duration(&self) -> Option<Duration> {
        self.inner.total_duration()
    }

    fn try_seek(&mut self, pos: Duration) -> Result<(), SeekError> {
        self.pending = None;
        self.inner.try_seek(pos)
    }
}

/// Fold a 5.1 FLAC/Vorbis source (FL, FR, FC, LFE, BL, BR) into stereo.
///
/// Rodio's channel converter keeps only the first two channels when the output
/// device is stereo, which would drop the centre and surround channels. Use
/// the ITU-R BS.775 coefficients for centre and rear channels and leave the
/// LFE out of the stereo fold-down.
struct SurroundDownmixSource<S> {
    inner: S,
    pending: Option<f32>,
}

impl<S: Iterator<Item = f32>> Iterator for SurroundDownmixSource<S> {
    type Item = f32;

    fn next(&mut self) -> Option<f32> {
        if let Some(sample) = self.pending.take() {
            return Some(sample);
        }
        let left = self.inner.next()?;
        let right = self.inner.next()?;
        let center = self.inner.next()?;
        let _lfe = self.inner.next()?;
        let back_left = self.inner.next()?;
        let back_right = self.inner.next()?;
        const COEF: f32 = std::f32::consts::FRAC_1_SQRT_2;
        self.pending = Some(right + COEF * (center + back_right));
        Some(left + COEF * (center + back_left))
    }
}

impl<S: Source> Source for SurroundDownmixSource<S> {
    fn current_span_len(&self) -> Option<usize> {
        None
    }

    fn channels(&self) -> u16 {
        2
    }

    fn sample_rate(&self) -> u32 {
        self.inner.sample_rate()
    }

    fn total_duration(&self) -> Option<Duration> {
        self.inner.total_duration()
    }

    fn try_seek(&mut self, pos: Duration) -> Result<(), SeekError> {
        self.pending = None;
        self.inner.try_seek(pos)
    }
}

enum MediaDecoder<R: Read + Seek> {
    Rodio(Decoder<R>),
    RodioStems(QuadStemSource<Decoder<R>>),
    RodioSurround(SurroundDownmixSource<Decoder<R>>),
    Luma(LumaRodioSource<R>),
}

impl<R: Read + Seek> Iterator for MediaDecoder<R> {
    type Item = f32;

    #[inline]
    fn next(&mut self) -> Option<f32> {
        match self {
            Self::Rodio(d) => d.next(),
            Self::RodioStems(d) => d.next(),
            Self::RodioSurround(d) => d.next(),
            Self::Luma(d) => d.next(),
        }
    }
}

impl<R: Read + Seek> Source for MediaDecoder<R> {
    fn current_span_len(&self) -> Option<usize> {
        match self {
            Self::Rodio(d) => d.current_span_len(),
            Self::RodioStems(d) => d.current_span_len(),
            Self::RodioSurround(d) => d.current_span_len(),
            Self::Luma(d) => d.current_span_len(),
        }
    }

    fn channels(&self) -> u16 {
        match self {
            Self::Rodio(d) => d.channels(),
            Self::RodioStems(d) => d.channels(),
            Self::RodioSurround(d) => d.channels(),
            Self::Luma(d) => d.channels(),
        }
    }

    fn sample_rate(&self) -> u32 {
        match self {
            Self::Rodio(d) => d.sample_rate(),
            Self::RodioStems(d) => d.sample_rate(),
            Self::RodioSurround(d) => d.sample_rate(),
            Self::Luma(d) => d.sample_rate(),
        }
    }

    fn total_duration(&self) -> Option<Duration> {
        match self {
            Self::Rodio(d) => d.total_duration(),
            Self::RodioStems(d) => d.total_duration(),
            Self::RodioSurround(d) => d.total_duration(),
            Self::Luma(d) => d.total_duration(),
        }
    }

    fn try_seek(&mut self, pos: Duration) -> Result<(), SeekError> {
        match self {
            Self::Rodio(d) => d.try_seek(pos),
            Self::RodioStems(d) => d.try_seek(pos),
            Self::RodioSurround(d) => d.try_seek(pos),
            Self::Luma(d) => d.try_seek(pos),
        }
    }
}

impl<R: Read + Seek> MediaDecoder<R> {
    // Preserve terminal codec failures across Rodio's infallible Iterator API.
    fn check_decode(&mut self) -> Result<(), String> {
        if let Self::Luma(d) = self
            && let Some(err) = d.0.take_error()
        {
            return Err(codec_error(err));
        }
        Ok(())
    }
}

fn codec_error(err: CodecError) -> String {
    match err {
        CodecError::EncryptedStream => "不支持播放受保护的音频".into(),
        CodecError::NeedMoreData => "音频帧不完整，文件可能已截断".into(),
        CodecError::ChecksumMismatch => "音频帧 CRC 校验失败，数据可能已损坏".into(),
        CodecError::InvalidSync => "未找到有效的音频帧同步字".into(),
        CodecError::UnsupportedFeature(feature) => format!("暂不支持此音频编码或配置 ({feature})"),
        err => format!("音频解码失败 ({err})"),
    }
}

fn open_rodio<R: Read + Seek + Send + Sync + 'static>(
    input: R,
    length: Option<u64>,
    extension: Option<&str>,
) -> Result<MediaDecoder<R>, rodio::decoder::DecoderError> {
    let mut builder = Decoder::builder()
        .with_data(input)
        .with_gapless(true)
        .with_coarse_seek(false);
    if let Some(length) = length {
        builder = builder.with_byte_len(length);
    }
    if let Some(ext) = extension {
        builder = builder.with_hint(ext);
    }
    let decoder = builder.build()?;
    if decoder.channels() == 4 {
        Ok(MediaDecoder::RodioStems(QuadStemSource {
            inner: decoder,
            pending: None,
        }))
    } else if decoder.channels() == 6 {
        Ok(MediaDecoder::RodioSurround(SurroundDownmixSource {
            inner: decoder,
            pending: None,
        }))
    } else {
        Ok(MediaDecoder::Rodio(decoder))
    }
}

fn open_file(
    path: &Path,
    convert: Option<&AtomicBool>,
) -> Result<(MediaDecoder<File>, Option<tempfile::TempDir>), String> {
    let open = |path: &Path| {
        let file = File::open(path).map_err(|e| format!("无法打开音乐文件 ({e})"))?;
        let len = file
            .metadata()
            .map_err(|e| format!("无法读取文件长度 ({e})"))?
            .len();
        Ok::<_, String>((file, len))
    };
    let (mut file, mut length) = open(path)?;
    // File::try_clone shares the position. Always rewind after an unsuccessful
    // probe, even for formats that have no MP4 extension.
    let probe = file
        .try_clone()
        .map_err(|e| format!("无法读取音乐文件 ({e})"))?;
    match PcmStream::open(probe, Some(length), DecodeConfig::default()) {
        Ok(stream) => return Ok((MediaDecoder::Luma(LumaRodioSource(stream)), None)),
        Err(CodecError::UnsupportedFormat) => file.rewind().map_err(|e| e.to_string())?,
        Err(err) => return Err(codec_error(err)),
    }

    // Only ordinary files reach the local AC-3/E-AC-3 compatibility path.
    // Reopening an already playable source never needs another conversion.
    let mut extension = path.extension().and_then(|e| e.to_str());
    let mut temporary = None;
    if let Some(cancelled) = convert
        && let Some((dir, wav)) =
            crate::transcode::prepare_cancellable(path, &crate::library::data_dir(), cancelled)?
    {
        (file, length) = open(&wav)?;
        extension = Some("wav");
        temporary = Some(dir);
    }
    let decoder = open_rodio(file, Some(length), extension)
        .map_err(|e| format!("音频格式不受支持或文件已损坏 ({e})"))?;
    Ok((decoder, temporary))
}

const TRANSFER_ERROR: &str = "音频传输中断，请检查网络后重试";

fn open_stream(reader: &Reader, extension: Option<&str>) -> Result<MediaDecoder<Reader>, String> {
    if extension == Some("nac") {
        return Err("NAC 音频使用 AICodec 编码，当前内置播放器暂不支持解码；可下载后用支持该格式的播放器打开".into());
    }
    let mut cursor = reader.clone();
    cursor.rewind().map_err(|_| TRANSFER_ERROR)?;
    // Provider extensions are only hints. Probe on a separate cursor so
    // checking the first WAV data block for DTS never consumes ordinary PCM.
    let config = DecodeConfig::default();
    let result = if reader.is_complete() {
        PcmStream::open(cursor.clone(), reader.len_hint(), config)
    } else {
        match PcmStream::open_progressive(cursor.clone(), reader.len_hint(), config) {
            Err(CodecError::NeedCompleteStream) => {
                let len = reader.wait_finished().map_err(|_| TRANSFER_ERROR)?;
                PcmStream::open(cursor.clone(), Some(len), config)
            }
            result => result,
        }
    };
    match result {
        Ok(stream) => return Ok(MediaDecoder::Luma(LumaRodioSource(stream))),
        Err(CodecError::UnsupportedFormat) => {}
        Err(_) if reader.error().is_some() => return Err(TRANSFER_ERROR.into()),
        Err(err) => return Err(codec_error(err)),
    }
    let build = |length| open_rodio(cursor.clone(), length, extension);
    // Enabling random access makes Symphonia probe the tail of Ogg/MP4
    // before returning any samples. Only advertise it for a complete source
    // or a PCM container that supports direct offsets without a tail probe.
    let length = reader
        .len_hint()
        .filter(|&len| reader.ready_bytes() >= len || matches!(extension, Some("wav" | "aiff")));
    let mut result = build(length);
    if result.is_err() && length.is_none() && matches!(extension, Some("m4a" | "mp4") | None) {
        // A non-fast-start MP4 stores its index after the audio. Reopen the
        // same bytes once complete. This wait is interruptible like read().
        let len = reader.wait_finished().map_err(|_| TRANSFER_ERROR)?;
        result = build(Some(len));
    }
    result.map_err(|_| {
        if reader.error().is_some() {
            TRANSFER_ERROR.into()
        } else if matches!(extension, Some("m4a" | "mp4")) {
            "当前不支持此 MP4 音频编码，或文件已损坏".into()
        } else {
            "曲库返回的音频已损坏或编码不受支持".into()
        }
    })
}

/// Validate a completed short response without advancing the playback cursor.
/// A valid AC-4/DTS stream can use an unsupported presentation. Let the player
/// report that separately from a corrupt response or an invalid signature.
pub(crate) fn probe_complete_stream(reader: &Reader, extension: &str) -> bool {
    use luma_codec::probe::{Header, inspect_reader};

    if !reader.is_complete() {
        return false;
    }
    let mut cursor = reader.clone();
    match inspect_reader(&mut cursor, reader.len_hint()) {
        Ok(report)
            if report.tracks.iter().any(|track| {
                track
                    .frames
                    .iter()
                    .any(|frame| !matches!(frame.header, Header::Other))
            }) =>
        {
            return true;
        }
        Err(CodecError::EncryptedStream) => return false,
        _ => {}
    }
    cursor.rewind().is_ok()
        && open_rodio(cursor, reader.len_hint(), Some(extension))
            .is_ok_and(|mut decoder| decoder.next().is_some())
}

fn prepare_stream(
    track: &Playback,
    reader: &Reader,
    extension: Option<&str>,
) -> Result<Option<MediaDecoder<Reader>>, String> {
    let mut decoder = open_stream(reader, extension)?;
    if reached_end(track, decoder.total_duration()) || track.cancelled.load(Acquire) {
        return Ok(None);
    }
    if track.start > 0. {
        let pos = Duration::try_from_secs_f32(track.start).map_err(|_| "播放位置越界")?;
        if decoder.try_seek(pos).is_err() {
            if track.cancelled.load(Acquire) {
                return Ok(None);
            }
            // Some forward-only demuxers reject seeks within the first
            // packet or lack a time base. Start from a fresh unconsumed
            // cursor and discard complete frames without allocating a song.
            decoder = open_stream(reader, extension)?;
            let (rate, channels) = audio_format(&decoder)?;
            let frames = (pos.as_secs_f64() * rate as f64).round() as u64;
            let mut remaining = frames.saturating_mul(u64::from(channels));
            while remaining > 0 {
                if track.cancelled.load(Acquire) {
                    return Ok(None);
                }
                let count = remaining.min(4096) as usize;
                if decoder.nth(count - 1).is_none() {
                    decoder.check_decode()?;
                    return Err(if reader.error().is_some() {
                        TRANSFER_ERROR.into()
                    } else {
                        "无法跳转至指定位置".into()
                    });
                }
                remaining -= count as u64;
            }
        }
    }
    Ok(Some(decoder))
}

/// Check the requested clock on a separate cursor without touching the
/// output device, current track or its pause state. Only a fully received
/// replacement may retire a working stream.
pub(crate) fn verify_replacement(
    reader: &Reader,
    extension: &str,
    target: f32,
) -> Result<(), String> {
    verify_replacement_core(reader, extension, target, true)
}

/// Native QQ Music streams are handed to the decoder while the transfer is
/// still running. Their probe may therefore start before the body finishes,
/// but it still has to seek to the target clock and decode a full 40 ms frame
/// from the bytes that have arrived; reads wait for the producer at most until
/// the data or a transfer error shows up.
pub(crate) fn verify_replacement_native(
    reader: &Reader,
    extension: &str,
    target: f32,
) -> Result<(), String> {
    verify_replacement_core(reader, extension, target, false)
}

fn verify_replacement_core(
    reader: &Reader,
    extension: &str,
    target: f32,
    require_complete: bool,
) -> Result<(), String> {
    if (require_complete && !reader.is_complete()) || !target.is_finite() || target < 0. {
        return Err(TRANSFER_ERROR.into());
    }
    let input = Input::Stream {
        reader: reader.clone(),
        extension: Some(extension.to_owned()),
    };
    let probe = Playback::new(input, target, 0., 0., Arc::default());
    let mut decoder =
        prepare_stream(&probe, reader, Some(extension))?.ok_or("新音质无法播放到当前位置")?;
    let (rate, channels) = audio_format(&decoder)?;
    // Rehearse the same 40 ms used to start the rendering engine. A short
    // but valid final packet is acceptable if it contains a complete frame.
    let samples = ((rate / 25) as usize * channels as usize).max(channels as usize);
    let decoded = decoder.by_ref().take(samples).count();
    decoder.check_decode()?;
    if decoded < channels as usize || reader.error().is_some() {
        return Err("新音质无法在当前位置解码".into());
    }
    Ok(())
}

fn reached_end(track: &Playback, total: Option<Duration>) -> bool {
    if let Some(total) = total.filter(|d| !d.is_zero()) {
        track.duration.store(total.as_secs_f32().to_bits(), Relaxed);
    }
    if track.duration() > 0. && track.start >= track.duration() {
        track.ended.store(true, Release);
        return true;
    }
    false
}

fn audio_format(decoder: &impl Source) -> Result<(u32, u16), String> {
    let rate = decoder.sample_rate();
    let channels = decoder.channels();
    if !luma_codec::valid_audio_format(rate, channels) {
        return Err("无效的采样率或声道数".into());
    }
    Ok((rate, channels))
}

struct CachedDecoder {
    session: Arc<AtomicBool>,
    decoder: MediaDecoder<File>,
    // Fields drop in declaration order. Close the WAV before removing its folder.
    temporary: Option<tempfile::TempDir>,
}

fn stream_track(
    track: &Arc<Playback>,
    device: &mut Option<Device>,
    cache: &mut Option<CachedDecoder>,
) -> Result<(), String> {
    let path = match &track.input {
        Input::File(path) => path,
        Input::Stream { reader, extension } => {
            *cache = None;
            let mut cursor = reader.clone().with_interrupt(track.cancelled.clone());
            cursor.rewind().map_err(|_| TRANSFER_ERROR)?;
            let Some(mut decoder) = prepare_stream(track, &cursor, extension.as_deref())? else {
                return Ok(());
            };
            return play_progressive(track, device, &mut decoder, &cursor);
        }
    };
    let reuse = cache
        .as_ref()
        .is_some_and(|c| Arc::ptr_eq(&c.session, &track.source_cancel));
    if !reuse {
        // The previous file can be up to 256 MiB. Free it before creating its successor.
        *cache = None;
        let (decoder, temporary) = open_file(path, Some(&track.source_cancel))?;
        if track.source_cancel.load(Acquire) {
            return Ok(());
        }
        *cache = Some(CachedDecoder {
            session: track.source_cancel.clone(),
            decoder,
            temporary,
        });
    }
    // If a newer seek arrived during conversion, it owns the same prepared source.
    if track.cancelled.load(Acquire) {
        return Ok(());
    }
    let cached = cache.as_mut().unwrap();
    let decoder = &mut cached.decoder;
    if reached_end(track, decoder.total_duration()) {
        return Ok(());
    }
    if reuse && track.start == 0. && cached.temporary.is_none() {
        // Re-open normal files on rewind, including formats without accurate seeking.
        *decoder = open_file(path, None)?.0;
    } else if track.start > 0. || reuse {
        let pos = Duration::try_from_secs_f32(track.start).map_err(|_| "播放位置越界")?;
        decoder
            .try_seek(pos)
            .map_err(|e| format!("无法跳转至指定位置 ({e})"))?;
    }
    let (rate, channels) = audio_format(decoder)?;
    let pcm = Arc::new(Buffer::new(rate, channels));
    pcm.fill(decoder, 0);
    decoder.check_decode()?;
    play_buffer(track, device, &pcm, |played| {
        pcm.fill(decoder, played);
        decoder.check_decode()
    })
}

fn play_progressive<D: OutputDevice>(
    track: &Arc<Playback>,
    device: &mut Option<D>,
    decoder: &mut MediaDecoder<Reader>,
    reader: &Reader,
) -> Result<(), String> {
    let (rate, channels) = audio_format(decoder)?;
    let pcm = Arc::new(Buffer::new(rate, channels));
    // Prime just 40 ms. The producer fills the rest while playback starts.
    pcm.fill_stream(decoder, pcm.frames.min(u64::from(rate) / 25), reader)?;
    if track.cancelled.load(Acquire) {
        return Ok(());
    }
    // Unlike a local file, a stream can stall on any packet. Give it a
    // separate producer so device errors and FFT still follow rendered PCM.
    // A single pending refill suffices, even across a long network stall.
    thread::scope(|scope| {
        let (fill, requests) = mpsc::sync_channel(1);
        let buffer = &pcm;
        let mut producer = Some(
            thread::Builder::new()
                .name("Luma stream decoder".into())
                .spawn_scoped(scope, move || -> Result<(), String> {
                    while requests.recv().is_ok() && !track.cancelled.load(Acquire) {
                        let played = track.played.load(Acquire);
                        buffer.fill_stream(decoder, played + buffer.frames, reader)?;
                        if buffer.eof.load(Acquire) {
                            break;
                        }
                    }
                    Ok(())
                })
                .map_err(|_| "无法启动音频解码线程")?,
        );
        // Fill the remaining read-ahead while the output device initializes.
        let _ = fill.try_send(());
        let mut previous = 0;
        let result = play_buffer(track, device, &pcm, |played| {
            if reader.error().is_some() {
                return Err(TRANSFER_ERROR.into());
            }
            if let Some(done) = producer.take_if(|p| p.is_finished()) {
                done.join().map_err(|_| "无法解码这首歌曲")??;
            }
            if producer.is_some() && previous != played {
                let _ = fill.try_send(());
                previous = played;
            }
            Ok(())
        });
        drop(fill);
        if result.is_err() && !track.cancelled.load(Acquire) {
            reader.cancel();
        }
        result
    })
}

// Output loss is independent of the decoder and transfer. Keep both alive
// under the usual bounded read-ahead while waiting for an explicit resume.
fn update_output<D: OutputDevice>(
    track: &Arc<Playback>,
    device: &mut Option<D>,
    pcm: &Arc<Buffer>,
    attached: &mut bool,
) {
    let routing = &track.output.routing;
    let start = device.is_none() && !track.output.paused.load(Acquire);
    if route_output(routing, device, Some(&track.output), start) {
        *attached = false;
    }
    let Some(output) = device.as_mut() else {
        return;
    };
    if output.failed() {
        // Retire the old callback before exposing recovery. No other consumer
        // may advance played when a replacement reads the absolute frame.
        routing.close(device);
        *attached = false;
        if !track.ended.load(Acquire) {
            let message = "音频输出中断，已暂停。请确认输出设备后点击播放继续".to_owned();
            let mut state = routing.lock();
            if !state.status.switching {
                state.status.error = Some(message.clone());
            }
            track.output.failed(message);
        }
    } else if !*attached
        && !track.cancelled.load(Acquire)
        && !track.ended.load(Acquire)
        && !track.output.paused.load(Acquire)
        && !routing.pending.load(Acquire)
    {
        output.attach(Render::new(track.clone(), pcm.clone()));
        *attached = true;
    }
}

fn play_buffer<D: OutputDevice>(
    track: &Arc<Playback>,
    device: &mut Option<D>,
    pcm: &Arc<Buffer>,
    mut refill: impl FnMut(u64) -> Result<(), String>,
) -> Result<(), String> {
    let rate = pcm.rate;
    let _ = track.rate.set(rate);
    if track.cancelled.load(Acquire) {
        return Ok(());
    }
    if pcm.written.load(Acquire) == 0 {
        return Err("未找到可播放的音频数据".into());
    }
    let mut attached = false;
    let mut analyzer = Analyzer::new(rate);
    let mut starved = false;
    while !track.cancelled.load(Acquire) && !track.ended.load(Acquire) {
        update_output(track, device, pcm, &mut attached);
        let played = track.played.load(Acquire);
        refill(played)?;
        let empty = played == pcm.written.load(Acquire);
        if empty {
            // Silence during an underrun must not hold a beat indefinitely.
            if !starved {
                *track.analysis.lock().unwrap_or_else(|e| e.into_inner()) = Analysis::default();
            }
        } else if played - analyzer.last_frame >= u64::from(rate) / 90 {
            let snapshot = analyzer.update(pcm, played);
            *track.analysis.lock().unwrap_or_else(|e| e.into_inner()) = snapshot;
        }
        starved = empty;
        thread::sleep(Duration::from_millis(
            if track.output.paused.load(Acquire) {
                25
            } else {
                8
            },
        ));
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
        if !self.eof.load(Relaxed) && self.write_frames(decoder, played + self.frames) {
            self.eof.store(true, Release);
        }
    }

    fn fill_stream(
        &self,
        decoder: &mut MediaDecoder<Reader>,
        limit: u64,
        reader: &Reader,
    ) -> Result<(), String> {
        let mut end = self.written.load(Relaxed);
        while end < limit && !self.eof.load(Relaxed) {
            // Publish 10 ms groups before a packet read can block.
            end = limit.min(end + u64::from(self.rate) / 100);
            if self.write_frames(decoder, end) {
                if reader.error().is_some() {
                    return Err(TRANSFER_ERROR.into());
                }
                decoder.check_decode()?;
                // Rodio maps both transport errors and EOF to None.
                // Never advance the queue after a truncated transfer.
                reader.wait_finished().map_err(|_| TRANSFER_ERROR)?;
                self.eof.store(true, Release);
            }
        }
        Ok(())
    }

    /// Publish only whole frames. Returns true when decoding stops.
    fn write_frames(&self, decoder: &mut impl Iterator<Item = f32>, limit: u64) -> bool {
        let mut end = self.written.load(Relaxed);
        let channels = self.channels as usize;
        while end < limit {
            let offset = (end % self.frames) as usize * channels;
            for sample in &self.data[offset..offset + channels] {
                let Some(value) = decoder.next() else {
                    self.written.store(end, Release);
                    return true;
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
        false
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
        let frame = track.played.load(Acquire);
        Self {
            track,
            pcm,
            frame,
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
            self.silent = empty || self.track.output.paused.load(Acquire);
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
    use std::{f32::consts::TAU, io::Write};

    struct PlaybackRequests(Receiver<Command>);

    impl PlaybackRequests {
        fn recv(&self) -> Result<Option<Arc<Playback>>, mpsc::RecvError> {
            loop {
                if let Command::Playback(request) = self.0.recv()? {
                    return Ok(request);
                }
            }
        }
    }

    fn queued_engine(volume: f32) -> (Engine, PlaybackRequests) {
        let (tx, rx) = mpsc::channel();
        (
            Engine {
                tx,
                thread: None,
                current: None,
                volume,
                routing: Arc::default(),
            },
            PlaybackRequests(rx),
        )
    }

    // Exercise the same attach, loss and retry path as a real endpoint without
    // opening an OS device. Can also simulate an unavailable default device.
    #[derive(Default)]
    struct TestOutput<const AVAILABLE: bool> {
        render: Option<Render>,
        failed: bool,
        disconnect_after: Option<usize>,
    }

    impl<const AVAILABLE: bool> OutputDevice for TestOutput<AVAILABLE> {
        fn open(id: Option<&str>, _: &Routing) -> Result<(Self, String), String> {
            if AVAILABLE && id != Some("missing") {
                Ok((Self::default(), id.unwrap_or("system").to_owned()))
            } else {
                Err("设备不可用".into())
            }
        }

        fn failed(&self) -> bool {
            self.failed
        }

        fn attach(&mut self, mut render: Render) {
            if let Some(samples) = self.disconnect_after {
                assert_eq!(render.by_ref().take(samples).count(), samples);
                self.failed = true;
            }
            assert!(self.render.replace(render).is_none());
        }
    }

    #[test]
    fn output_ids_survive_unrelated_reordering_and_distinguish_duplicates() {
        let names = ["USB".into(), "Speakers".into(), "USB".into()];
        let devices = describe_outputs(&names);
        assert_ne!(devices[0].id, devices[2].id);
        assert_ne!(devices[0].name, devices[2].name);
        let reordered = describe_outputs(&["Speakers".into(), "USB".into(), "USB".into()]);
        assert_eq!(devices[0], reordered[1]);
        assert_eq!(devices[1], reordered[0]);
        assert_eq!(devices[2], reordered[2]);
        let single = describe_outputs(&["USB".into()]);
        assert!(devices.iter().all(|d| d.id != single[0].id));
    }

    #[test]
    fn switching_fixed_and_default_outputs_keeps_pcm_volume_pause_and_download() {
        let (mut engine, requests) = queued_engine(0.5);
        let (mut writer, reader) = crate::progressive::channel(None);
        engine.play_stream(reader.clone(), Some("wav"), 9.).unwrap();
        engine.seek(4.).unwrap();
        let _ = requests.recv().unwrap();
        let track = requests.recv().unwrap().unwrap();
        track.rate.set(8000).unwrap();
        let pcm = Arc::new(Buffer::new(8000, 1));
        pcm.fill(&mut std::iter::repeat(0.25), 0);
        let mut device: Option<TestOutput<true>> = None;
        let mut attached = false;
        update_output(&track, &mut device, &pcm, &mut attached);
        let render = device.as_mut().unwrap().render.as_mut().unwrap();
        assert_eq!(render.nth(159), Some(0.125));
        assert_eq!(engine.output_key(), "system");
        engine.pause();
        engine.select_output(Some("usb".into()));
        let pending = engine.outputs();
        assert!(pending.switching && pending.selected.is_none());
        assert_eq!(pending.requested.as_deref(), Some("usb"));
        assert_eq!(pending.active.as_deref(), Some("system"));
        update_output(&track, &mut device, &pcm, &mut attached);
        assert!(!attached && !engine.is_playing());
        assert_eq!(engine.position(), 4.02);
        assert_eq!(engine.output_key(), "usb");
        assert_eq!(engine.outputs().selected.as_deref(), Some("usb"));
        writer.write_all(b"still downloading").unwrap();

        engine.resume();
        update_output(&track, &mut device, &pcm, &mut attached);
        // Selecting default twice must actually open a new stream each time.
        for frame in [160, 240] {
            let render = device.as_mut().unwrap().render.as_mut().unwrap();
            assert_eq!(render.frame, frame);
            assert!(Arc::ptr_eq(&render.pcm, &pcm));
            assert_eq!(render.nth(79), Some(0.125));
            engine.select_output(None);
            update_output(&track, &mut device, &pcm, &mut attached);
            let next = device.as_mut().unwrap().render.as_mut().unwrap();
            assert_eq!((next.frame, next.gain), (frame + 80, 0.));
            assert!(engine.is_playing() && engine.outputs().selected.is_none());
            assert_eq!(engine.output_key(), "system");
        }
        assert_eq!(engine.position(), 4.04);
        assert!(reader.error().is_none() && engine.error().is_none());
        writer.write_all(b"more").unwrap();
        engine.stop();
        assert!(writer.write_all(b"stopped").is_err());
    }

    #[test]
    fn unavailable_selection_keeps_healthy_output_but_pauses_after_disconnect() {
        let (mut engine, requests) = queued_engine(1.);
        engine.play(Path::new("example.wav")).unwrap();
        let track = requests.recv().unwrap().unwrap();
        let pcm = Arc::new(Buffer::new(8000, 1));
        pcm.fill(&mut std::iter::repeat(0.25), 0);
        let mut device: Option<TestOutput<true>> = None;
        let mut attached = false;
        engine.select_output(Some("headphones".into()));
        update_output(&track, &mut device, &pcm, &mut attached);
        let render = device.as_mut().unwrap().render.as_mut().unwrap();
        assert_eq!(render.nth(159), Some(0.25));
        engine.select_output(Some("missing".into()));
        update_output(&track, &mut device, &pcm, &mut attached);
        let status = engine.outputs();
        assert_eq!(status.requested.as_deref(), Some("missing"));
        assert_eq!(status.active.as_deref(), Some("headphones"));
        assert_eq!(status.selected, status.active);
        assert!(!status.switching && status.error.is_some());
        assert!(engine.is_playing() && attached && engine.error().is_none());
        assert_eq!(engine.take_output_warning(), status.error);
        assert!(engine.take_output_warning().is_none());
        let active = device.as_mut().unwrap();
        // No fade-in or restart on a failed switch.
        assert_eq!(active.render.as_mut().unwrap().next(), Some(0.25));
        active.failed = true;
        engine.select_output(Some("missing".into()));
        update_output(&track, &mut device, &pcm, &mut attached);
        assert!(!engine.is_playing() && !attached && device.is_none());
        assert!(engine.outputs().active.is_none());
        assert_eq!(engine.output_key(), "headphones");
        assert!(engine.take_output_warning().is_some());
        engine.select_output(None);
        update_output(&track, &mut device, &pcm, &mut attached);
        assert!(!engine.is_playing() && engine.outputs().error.is_none());
        engine.resume();
        update_output(&track, &mut device, &pcm, &mut attached);
        assert_eq!(device.unwrap().render.unwrap().frame, 161);
    }

    #[test]
    fn obsolete_driver_results_cannot_commit_or_clear_the_newest_request() {
        let output = OutputControl::default();
        let routing = &output.routing;
        let mut device: Option<TestOutput<true>> = None;
        assert!(route_output(routing, &mut device, Some(&output), true));
        for stale in [Some("usb"), Some("missing")] {
            routing.request(stale.map(str::to_owned));
            let generation = routing.lock().generation;
            let candidate = TestOutput::<true>::open(stale, routing);
            // Interleave a UI request between opening and committing the stream.
            routing.request(Some("newest".into()));
            assert!(!finish_route(
                routing,
                generation,
                &mut device,
                Some(&output),
                candidate
            ));
            let state = routing.lock();
            assert_eq!(state.status.active.as_deref(), Some("system"));
            assert!(state.status.switching && routing.pending.load(Acquire));
            assert!(state.status.error.is_none() && state.warning.is_none());
        }
        assert!(route_output(routing, &mut device, Some(&output), false));
        let state = routing.lock();
        assert_eq!(state.status.selected.as_deref(), Some("newest"));
        assert_eq!(state.status.active, state.status.selected);
        assert!(!state.status.switching && !routing.pending.load(Acquire));
    }

    #[test]
    fn output_loss_resumes_the_absolute_frame_after_ring_wrap_and_finishes_once() {
        let (mut engine, requests) = queued_engine(1.);
        engine.play(Path::new("example.wav")).unwrap();
        engine.seek(8.).unwrap();
        let _ = requests.recv().unwrap();
        let track = requests.recv().unwrap().unwrap();
        track.rate.set(1000).unwrap();
        let pcm = Arc::new(Buffer::new(1000, 2));
        let mut samples = (1..=435).flat_map(|i| {
            let value = i as f32 / 512.;
            [value, -value]
        });
        pcm.fill(&mut samples, 0);
        let mut device: Option<TestOutput<true>> = None;
        let mut attached = false;
        update_output(&track, &mut device, &pcm, &mut attached);
        let active = device.as_mut().unwrap();
        let render = active.render.as_mut().unwrap();
        for frame in [180, 360] {
            assert_eq!(render.by_ref().take(360).count(), 360);
            pcm.fill(&mut samples, frame);
        }
        assert!(pcm.eof.load(Acquire) && !engine.ended());
        // Lose the endpoint halfway through a stereo frame. Only complete
        // frames count, so recovery must begin with the left channel again.
        assert_eq!(render.next(), Some(361. / 512.));
        active.failed = true;
        update_output(&track, &mut device, &pcm, &mut attached);
        assert!(!attached && device.is_none());
        assert_eq!(track.played.load(Acquire), 360);
        assert_eq!(engine.position(), 8. + 0.36);
        assert!(!engine.is_playing() && !engine.ended() && engine.error().is_none());
        assert!(engine.take_output_warning().is_some());
        assert!(engine.take_output_warning().is_none());
        update_output(&track, &mut device, &pcm, &mut attached);
        assert!(
            device.is_none(),
            "no automatic fallback to another endpoint"
        );

        engine.resume();
        update_output(&track, &mut device, &pcm, &mut attached);
        assert!(attached && engine.is_playing());
        let resumed = device.as_mut().unwrap().render.as_mut().unwrap();
        assert_eq!(resumed.frame, 360);
        resumed.gain = 1.;
        assert_eq!(resumed.next(), Some(361. / 512.));
        assert_eq!(resumed.next(), Some(-361. / 512.));
        assert_eq!(resumed.by_ref().take(200).count(), (435 - 361) * 2);
        assert!(engine.ended());
        assert_eq!(track.played.load(Acquire), 435);
        assert_eq!(engine.position(), 8. + 0.435);
    }

    #[test]
    fn failed_output_open_stays_paused_across_seek_and_requires_explicit_retry() {
        let (mut engine, requests) = queued_engine(1.);
        engine.play(Path::new("example.wav")).unwrap();
        let first = requests.recv().unwrap().unwrap();
        let pcm = Arc::new(Buffer::new(8000, 1));
        let mut device: Option<TestOutput<false>> = None;
        let mut attached = false;
        update_output(&first, &mut device, &pcm, &mut attached);
        engine.seek(3.).unwrap();
        let next = requests.recv().unwrap().unwrap();
        assert_eq!(engine.position(), 3.);
        assert_eq!(engine.take_output_warning().as_deref(), Some("设备不可用"));
        update_output(&next, &mut device, &pcm, &mut attached);
        assert!(engine.take_output_warning().is_none());
        assert!(!engine.is_playing() && engine.error().is_none());
        engine.resume();
        update_output(&next, &mut device, &pcm, &mut attached);
        assert!(!engine.is_playing() && engine.error().is_none());
        assert_eq!(engine.take_output_warning().as_deref(), Some("设备不可用"));
        engine.play(Path::new("replacement.wav")).unwrap();
        assert!(engine.is_playing() && engine.take_output_warning().is_none());
    }

    fn setup(channels: u16) -> (Arc<Playback>, Arc<Buffer>, Render) {
        let track = Arc::new(Playback::new(
            Input::File(PathBuf::new()),
            0.,
            0.,
            1.,
            Arc::default(),
        ));
        track.rate.set(48_000).unwrap();
        let pcm = Arc::new(Buffer::new(48_000, channels));
        let mut render = Render::new(track.clone(), pcm.clone());
        render.gain = 1.;
        (track, pcm, render)
    }

    #[test]
    fn rapid_seeks_share_preparation_but_never_share_errors_or_completion() {
        // Drive the request queue directly, without opening the output device.
        let (mut engine, rx) = queued_engine(0.);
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
            assert!(request.output.paused.load(Acquire));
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
        let (mut engine, rx) = queued_engine(1.);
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
        track.output.paused.store(true, Release);
        assert_eq!(render.next(), Some(-0.2));
        assert_eq!(render.by_ref().take(100).sum::<f32>(), 0.);
        assert_eq!(track.played.load(Acquire), 1);
        assert_eq!(f32::from_bits(pcm.mono[0].load(Relaxed)), 0.3);
        track.output.paused.store(false, Release);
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

    fn pulse_bytes() -> Vec<u8> {
        let mut wav = b"RIFF\x64\x1f\0\0WAVEfmt \x10\0\0\0\x01\0\x01\0\x40\x1f\0\0\x40\x1f\0\0\x01\0\x08\0data\x40\x1f\0\0".to_vec();
        wav.resize(8044, 128);
        wav[44 + 2_000] = 64;
        wav[44 + 6_000] = 192;
        wav
    }

    #[test]
    #[ignore = "requires an audio device, muted synthetic PCM only"]
    fn muted_output_device_round_trip() {
        fn wait(engine: &Engine, ready: impl Fn() -> bool) {
            let deadline = std::time::Instant::now() + Duration::from_secs(10);
            while !ready() {
                assert!(engine.error().is_none(), "audio source failed");
                assert!(
                    std::time::Instant::now() < deadline,
                    "audio worker timed out"
                );
                thread::sleep(Duration::from_millis(10));
            }
        }

        let mut engine = Engine::new();
        engine.set_volume(0.);
        engine.refresh_outputs();
        wait(&engine, || !engine.outputs().refreshing);
        let status = engine.outputs();
        let default = status.default.expect("no default audio device");
        assert!(status.devices.iter().any(|d| d.id == default));

        let mut wav = pulse_bytes();
        wav.resize(64_044, 128);
        wav[4..8].copy_from_slice(&64_036u32.to_le_bytes());
        wav[40..44].copy_from_slice(&64_000u32.to_le_bytes());
        let (mut writer, reader) = crate::progressive::channel(Some(wav.len() as u64));
        writer.write_all(&wav).unwrap();
        writer.finish().unwrap();
        engine.play_stream(reader.clone(), Some("wav"), 8.).unwrap();
        wait(&engine, || engine.position() > 0.1);
        engine.pause();
        thread::sleep(Duration::from_millis(50));
        let paused = engine.position();
        engine.select_output(Some(default.clone()));
        wait(&engine, || !engine.outputs().switching);
        let fixed = engine.outputs();
        assert!(fixed.selected.as_ref() == Some(&default) && fixed.active == fixed.selected);
        assert!(!engine.is_playing() && engine.position() == paused && fixed.error.is_none());

        engine.resume();
        wait(&engine, || engine.position() > paused + 0.1);
        engine.select_output(Some("nonexistent-test-device".into()));
        wait(&engine, || !engine.outputs().switching);
        assert!(engine.is_playing() && engine.take_output_warning().is_some());
        assert!(engine.outputs().active.as_ref() == Some(&default));
        let before = engine.position();
        engine.select_output(None);
        wait(&engine, || !engine.outputs().switching);
        let automatic = engine.outputs();
        assert!(automatic.selected.is_none() && automatic.error.is_none());
        assert!(automatic.active.is_some() && automatic.active == automatic.default);
        assert!(engine.position() >= before && engine.is_playing());
        wait(&engine, || engine.position() > before + 0.1);
        assert!(reader.error().is_none() && engine.error().is_none());
        engine.stop();
        wait(&engine, || engine.outputs().active.is_none());
    }

    fn pulse_file() -> (tempfile::TempDir, PathBuf) {
        let wav = pulse_bytes();
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("checks/tmp");
        std::fs::create_dir_all(&root).unwrap();
        let dir = tempfile::tempdir_in(root).unwrap();
        let path = dir.path().join("pulse.wav");
        std::fs::write(&path, wav).unwrap();
        (dir, path)
    }

    #[test]
    fn dts_core_import_probe_and_progressive_replacement() {
        // Same synthetic stereo pulse as luma-codec's dts_core_pcm test.
        // 16 blocks at 48 kHz, 96 bytes including padding, no external media.
        let mut frame = vec![
            0x7f, 0xfe, 0x80, 1, 0xfc, 0x3c, 5, 0xf0, 0xb5, 0xe0, 8, 0xb8, 0, 0x12, 0, 4, 0x20, 5,
            0xb6, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0x80, 0x2c, 0, 0x33, 0x40, 0, 0, 0, 0, 0, 0,
            0, 0xff, 0xff, 0, 0x58, 0, 0x66, 0x80, 0, 0, 0, 0, 0, 0, 1, 0xff, 0xfe,
        ];
        frame.resize(96, 0);
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("checks/tmp");
        std::fs::create_dir_all(&root).unwrap();
        let dir = tempfile::tempdir_in(root).unwrap();
        let path = dir.path().join("Artist - Pulse.DTS");
        std::fs::write(&path, frame.repeat(12)).unwrap();
        std::fs::write(dir.path().join("bad.dts"), &frame[..95]).unwrap();
        let tracks = crate::library::scan(vec![dir.path().to_owned()]);
        assert_eq!(tracks.len(), 1);
        assert_eq!((&*tracks[0].artist, &*tracks[0].title), ("Artist", "Pulse"));
        assert_eq!(tracks[0].duration, 0.128);
        for (data, valid) in [(&frame[..], true), (&frame[..95], false)] {
            let (mut writer, mut reader) = crate::progressive::channel(None);
            writer.write_all(data).unwrap();
            writer.finish().unwrap();
            reader.seek(std::io::SeekFrom::Start(1)).unwrap();
            assert_eq!(probe_complete_stream(&reader, "dts"), valid);
            assert_eq!(reader.stream_position().unwrap(), 1);
        }
        assert_core_replacement(&path);
    }

    #[test]
    #[ignore = "requires at least 120 ms of raw DTS Core via LUMA_DTS_CORE_INPUT"]
    fn dts_core_file_and_progressive_replacement() {
        let path = PathBuf::from(std::env::var_os("LUMA_DTS_CORE_INPUT").unwrap());
        assert_core_replacement(&path);
    }

    fn assert_core_replacement(path: &Path) {
        let bytes = std::fs::read(path).unwrap();
        let prefix = (bytes.len() / 2).min(256 * 1024);
        let (mut local, temp) = open_file(path, None).unwrap();
        assert!(temp.is_none());
        assert!(
            matches!(&local, MediaDecoder::Luma(d) if d.0.info().codec == luma_codec::CodecKind::DtsCore)
        );
        let (rate, channels) = audio_format(&local).unwrap();
        assert_eq!(channels, 2);
        let warmup = (rate / 25 * u32::from(channels)) as usize;
        let middle = local.total_duration().unwrap() / 2;
        assert!(middle >= Duration::from_millis(60));
        for length in [Some(bytes.len() as u64), None] {
            let (mut writer, reader) = crate::progressive::channel(length);
            writer.write_all(&bytes[..prefix]).unwrap();
            verify_replacement_native(&reader, "dts", 0.).unwrap();
            let mut remote = open_stream(&reader, Some("bin")).unwrap();
            assert!(matches!(&remote, MediaDecoder::Luma(_)));
            assert_eq!(audio_format(&remote).unwrap(), (rate, 2));
            assert_eq!(remote.by_ref().take(warmup).count(), warmup);
            remote.check_decode().unwrap();
            assert!(!reader.is_complete());
            writer.write_all(&bytes[prefix..]).unwrap();
            writer.finish().unwrap();
            verify_replacement(&reader, "dts", middle.as_secs_f32()).unwrap();
            for pos in [middle, Duration::ZERO] {
                local.try_seek(pos).unwrap();
                remote.try_seek(pos).unwrap();
                let expected: Vec<_> = local.by_ref().take(warmup).collect();
                assert_eq!(expected.len(), warmup);
                assert_eq!(remote.by_ref().take(warmup).collect::<Vec<_>>(), expected);
                local.check_decode().unwrap();
                remote.check_decode().unwrap();
            }
        }
    }

    #[test]
    fn complete_probe_recognizes_ac4_and_dts_and_preserves_the_playback_cursor() {
        // Small DTS-UHD access unit with an 11-byte FTOC, metadata and audio.
        let frame = [
            0x40, 0x41, 0x1b, 0xf2, 0x2a, 0x18, 1, 0x20, 8, 0xf0, 0xa0, 0, 0,
        ];
        for (bytes, extension, valid) in [
            (frame.repeat(2), "dts", true),
            (frame.repeat(2), "bin", true),
            (frame[..8].to_vec(), "dts", false),
            (vec![0xac, 0x40, 0, 5, 0x80, 7, 0x60, 0x80, 0], "ac4", true),
            (vec![0xac, 0x40, 0, 5, 0x80], "ac4", false),
            (pulse_bytes(), "wav", true),
            (b"\0\0\0\x10ftypmp42\0\0\0\0".to_vec(), "m4a", false),
        ] {
            let (mut writer, mut reader) = crate::progressive::channel(None);
            writer.write_all(&bytes).unwrap();
            writer.finish().unwrap();
            reader.seek(std::io::SeekFrom::Start(1)).unwrap();
            assert_eq!(probe_complete_stream(&reader, extension), valid);
            assert_eq!(reader.stream_position().unwrap(), 1);
        }
    }

    #[test]
    #[ignore = "requires the local fast-start QQ 4000 MP4 via LUMA_AC4_INPUT"]
    fn ac4_file_and_progressive_replacement() {
        assert_progressive_replacement(
            "LUMA_AC4_INPUT",
            32 * 1024,
            205_440,
            luma_codec::CodecKind::Ac4,
        );
    }

    #[test]
    #[ignore = "requires the local fast-start QQ 3000 MP4 via LUMA_DTS_INPUT"]
    fn dts_file_and_progressive_replacement() {
        assert_progressive_replacement(
            "LUMA_DTS_INPUT",
            64 * 1024,
            221_824,
            luma_codec::CodecKind::DtsUhd,
        );
    }

    fn assert_progressive_replacement(
        variable: &str,
        prefix: usize,
        duration_ms: u64,
        codec: luma_codec::CodecKind,
    ) {
        let path = PathBuf::from(std::env::var_os(variable).expect(variable));
        let bytes = std::fs::read(&path).unwrap();
        let (mut local, temp) = open_file(&path, None).unwrap();
        assert!(temp.is_none());
        assert!(matches!(&local, MediaDecoder::Luma(d) if d.0.info().codec == codec));
        assert_eq!(audio_format(&local).unwrap(), (48_000, 2));
        assert_eq!(
            local.total_duration(),
            Some(Duration::from_millis(duration_ms))
        );
        for length in [Some(bytes.len() as u64), None] {
            let (mut writer, reader) = crate::progressive::channel(length);
            writer.write_all(&bytes[..prefix]).unwrap();
            verify_replacement_native(&reader, "m4a", 0.).unwrap();
            assert!(!reader.is_complete());
            let mut remote = open_stream(&reader, Some("bin")).unwrap();
            assert!(matches!(&remote, MediaDecoder::Luma(d) if d.0.info().codec == codec));
            assert_eq!(audio_format(&remote).unwrap(), (48_000, 2));
            let pcm = Buffer::new(48_000, 2);
            pcm.fill_stream(&mut remote, 1_920, &reader).unwrap();
            assert_eq!(pcm.written.load(Acquire), 1_920);
            assert!(!pcm.eof.load(Acquire));
            writer.write_all(&bytes[prefix..]).unwrap();
            writer.finish().unwrap();
            assert!(probe_complete_stream(&reader, "m4a"));
            verify_replacement(&reader, "m4a", 63.25).unwrap();
            // The final 10 ms are inside the last packet, including the
            // delayed output that DTS-UHD must drain on EOF.
            for (ms, count) in [(63_250, 3840), (duration_ms - 10, 960)] {
                let pos = Duration::from_millis(ms);
                local.try_seek(pos).unwrap();
                remote.try_seek(pos).unwrap();
                let expected: Vec<_> = local.by_ref().take(3840).collect();
                assert_eq!(expected.len(), count);
                assert_eq!(remote.by_ref().take(3840).collect::<Vec<_>>(), expected);
                local.check_decode().unwrap();
                remote.check_decode().unwrap();
            }
        }
    }

    #[test]
    fn streaming_output_loss_does_not_cancel_a_blocked_decoder_or_download() {
        let (mut engine, requests) = queued_engine(0.);
        let wav = pulse_bytes();
        let (mut writer, reader) = crate::progressive::channel(Some(wav.len() as u64));
        writer.write_all(&wav[..1500]).unwrap();
        engine.play_stream(reader.clone(), Some("wav"), 1.).unwrap();
        let track = requests.recv().unwrap().unwrap();
        let cursor = reader.clone().with_interrupt(track.cancelled.clone());
        let (entered, waiting) = mpsc::channel();
        reader.notify_before_wait(entered);
        let audio = thread::spawn(move || {
            let mut decoder = open_stream(&cursor, Some("wav"))?;
            let mut device = Some(TestOutput::<false> {
                disconnect_after: Some(160),
                ..Default::default()
            });
            play_progressive(&track, &mut device, &mut decoder, &cursor)
        });
        let timeout = Duration::from_secs(3);
        waiting
            .recv_timeout(timeout)
            .expect("producer should wait on the second packet");
        let wait_for_warning = |engine: &mut Engine| {
            let deadline = std::time::Instant::now() + timeout;
            loop {
                if let Some(message) = engine.take_output_warning() {
                    break message;
                }
                assert!(!audio.is_finished() && std::time::Instant::now() < deadline);
                thread::sleep(Duration::from_millis(5));
            }
        };
        assert!(wait_for_warning(&mut engine).contains("已暂停"));
        assert_eq!(engine.position(), 0.02);
        assert!(!engine.is_playing() && !engine.ended() && engine.error().is_none());
        assert!(reader.error().is_none());
        writer.write_all(&wav[1500..4096]).unwrap();
        engine.resume();
        assert_eq!(wait_for_warning(&mut engine), "设备不可用");
        assert_eq!(engine.position(), 0.02);
        writer.write_all(&wav[4096..]).unwrap();
        writer.finish().unwrap();
        assert_eq!(reader.ready_bytes(), wav.len() as u64);
        assert!(!audio.is_finished() && !engine.ended());
        engine.stop();
        audio.join().unwrap().unwrap();
        assert!(reader.error().is_none() && engine.take_output_warning().is_none());
    }

    #[test]
    fn stream_replay_and_seeks_retain_bytes_but_switching_cancels_the_writer() {
        let (mut engine, rx) = queued_engine(0.5);
        let (mut writer, reader) = crate::progressive::channel(None);
        engine
            .play_stream(reader.clone(), Some(".WAV"), 8.)
            .unwrap();
        let first = rx.recv().unwrap().unwrap();
        assert!(matches!(&first.input, Input::Stream { extension: Some(ext), .. } if ext == "wav"));
        assert_eq!(engine.duration(), 8.);
        let mut stale = Render::new(first.clone(), Arc::new(Buffer::new(8_000, 1)));
        engine.pause();
        engine.seek(3.).unwrap();
        let seek = rx.recv().unwrap().unwrap();
        assert_eq!(stale.next(), None);
        assert_eq!(engine.position(), 3.);
        assert!(seek.output.paused.load(Acquire) && !seek.source_cancel.load(Acquire));
        writer.write_all(b"RIFF").unwrap();
        engine.play_stream(reader.clone(), None, f32::NAN).unwrap();
        let again = rx.recv().unwrap().unwrap();
        assert!(Arc::ptr_eq(&again.source_cancel, &first.source_cancel));
        assert_eq!(engine.duration(), 0.);
        assert!(engine.is_playing());
        writer.write_all(b"test").unwrap();
        engine.play(Path::new("other.wav")).unwrap();
        assert!(again.cancelled.load(Acquire));
        assert!(writer.write_all(b"stale").is_err());
        assert!(reader.error().is_some());
    }

    #[test]
    fn stream_decodes_a_partial_wav_and_seeks_in_the_completed_bytes() {
        let wav = pulse_bytes();
        let (mut writer, reader) = crate::progressive::channel(None);
        writer.write_all(&wav[..4096]).unwrap();
        let (tx, rx) = mpsc::channel();
        let prefix = reader.clone();
        let worker = thread::spawn(move || {
            let mut decoder = open_stream(&prefix, Some("wav")).unwrap();
            let pcm = Buffer::new(decoder.sample_rate(), decoder.channels());
            pcm.fill_stream(&mut decoder, pcm.frames, &prefix).unwrap();
            tx.send((pcm.written.load(Acquire), pcm.eof.load(Acquire)))
                .unwrap();
        });
        // Only the first half exists. Opening a device is unnecessary.
        assert_eq!(
            rx.recv_timeout(Duration::from_secs(3)).unwrap(),
            (1600, false)
        );
        worker.join().unwrap();
        writer.write_all(&wav[4096..]).unwrap();
        writer.finish().unwrap();
        let input = Input::Stream {
            reader: reader.clone(),
            extension: Some("wav".into()),
        };
        for (target, expected) in [(0.75, 0.5), (0.25, -0.5)] {
            let track = Playback::new(input.clone(), target, 12., 1., Arc::default());
            let mut decoder = prepare_stream(&track, &reader, Some("wav"))
                .unwrap()
                .unwrap();
            assert_eq!(track.duration(), 1.);
            assert_eq!(decoder.next(), Some(expected));
        }
    }

    #[test]
    fn partial_refill_publishes_pcm_before_a_stall_and_interrupts_without_eof() {
        let wav = pulse_bytes();
        let (mut writer, reader) = crate::progressive::channel(Some(wav.len() as u64));
        writer.write_all(&wav[..1500]).unwrap();
        let interrupted = Arc::new(AtomicBool::new(false));
        let cursor = reader.clone().with_interrupt(interrupted.clone());
        let pcm = Arc::new(Buffer::new(8_000, 1));
        let buffer = pcm.clone();
        let (entered, waiting) = mpsc::channel();
        reader.notify_before_wait(entered);
        let worker = thread::spawn(move || {
            let mut decoder = open_stream(&cursor, Some("wav"))?;
            buffer.fill_stream(&mut decoder, buffer.frames, &cursor)
        });
        waiting.recv_timeout(Duration::from_secs(3)).unwrap();
        // The first WAV packet is ready, the second packet is incomplete.
        assert!((1..pcm.frames).contains(&pcm.written.load(Acquire)));
        interrupted.store(true, Release);
        reader.wake();
        assert!(worker.join().unwrap().is_err());
        assert!(!pcm.eof.load(Acquire) && reader.error().is_none());
        writer.write_all(&wav[1500..]).unwrap();
        writer.finish().unwrap();
    }

    #[test]
    fn superseded_probe_and_seek_wake_without_waiting_for_download() {
        let mut engine = Engine::new();
        let wav = pulse_bytes();
        let (mut writer, reader) = crate::progressive::channel(Some(wav.len() as u64));
        let (entered, waits) = mpsc::channel();
        let timeout = Duration::from_secs(3);
        reader.notify_before_wait(entered.clone());
        engine.play_stream(reader.clone(), Some("wav"), 1.).unwrap();
        waits
            .recv_timeout(timeout)
            .expect("decoder waits for a header");
        reader.notify_before_wait(entered.clone());
        engine.seek(0.75).unwrap();
        waits
            .recv_timeout(timeout)
            .expect("new decoder replaces blocked probe");
        reader.notify_before_wait(entered.clone());
        writer.write_all(&wav[..4096]).unwrap();
        waits
            .recv_timeout(timeout)
            .expect("seek waits for absent PCM");
        reader.notify_before_wait(entered);
        engine.seek(0.9).unwrap();
        waits
            .recv_timeout(timeout)
            .expect("later seek replaces blocked seek");
        assert!(reader.error().is_none());
        engine.stop();
        assert!(reader.error().is_some());
        assert!(!engine.ended() && engine.error().is_none());
        // The worker must still process subsequent local requests.
        engine.play(Path::new("")).unwrap();
        let deadline = std::time::Instant::now() + timeout;
        while engine.error().is_none() && std::time::Instant::now() < deadline {
            thread::sleep(Duration::from_millis(5));
        }
        assert!(engine.error().is_some());
    }

    #[test]
    fn truncated_stream_does_not_publish_natural_eof() {
        let (writer, reader) = crate::progressive::channel(Some(123));
        writer.fail();
        let (track, pcm, mut render) = setup(2);
        let mut wav = pulse_bytes();
        wav[44 + 7997..].copy_from_slice(&[160, 192, 224]);
        let (mut tx, source) = crate::progressive::channel(None);
        tx.write_all(&wav).unwrap();
        tx.finish().unwrap();
        let mut data = open_stream(&source, Some("wav")).unwrap();
        assert_eq!(data.by_ref().take(7997).count(), 7997);
        assert_eq!(
            pcm.fill_stream(&mut data, 10, &reader).unwrap_err(),
            TRANSFER_ERROR
        );
        assert_eq!(pcm.written.load(Acquire), 1);
        assert!(!pcm.eof.load(Acquire));
        assert_eq!(
            render.by_ref().take(4).collect::<Vec<_>>(),
            [0.25, 0.5, 0., 0.]
        );
        assert!(!track.ended.load(Acquire));
    }

    #[test]
    fn obsolete_seek_keeps_wav_but_switching_sources_releases_it_before_open() {
        let (dir, path) = pulse_file();
        let folder = dir.path().to_owned();
        let seek = Arc::new(Playback::new(
            Input::File("sample.m4a".into()),
            0.,
            1.,
            0.,
            Arc::default(),
        ));
        seek.output.paused.store(true, Release);
        let mut cache = Some(CachedDecoder {
            session: seek.source_cancel.clone(),
            decoder: open_file(&path, None).unwrap().0,
            temporary: Some(dir),
        });
        let mut device = None;
        seek.cancelled.store(true, Release);
        stream_track(&seek, &mut device, &mut cache).unwrap();
        assert!(path.exists() && cache.is_some());
        let missing = Arc::new(Playback::new(
            Input::File(PathBuf::new()),
            0.,
            0.,
            0.,
            Arc::default(),
        ));
        missing.output.paused.store(true, Release);
        assert!(stream_track(&missing, &mut device, &mut cache).is_err());
        assert!(cache.is_none() && !folder.exists());
        assert!(device.is_none());
    }

    #[test]
    fn wav_seek_reaches_the_correct_pulse_in_both_directions() {
        let (_dir, path) = pulse_file();
        let mut decoder = open_file(&path, None).unwrap().0;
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

    #[test]
    fn quad_stems_are_summed_into_stereo() {
        let inner = rodio::buffer::SamplesBuffer::new(
            4,
            48_000,
            vec![0.125, 0.25, 0.375, 0.5, -0.5, 0.125, 0.625, -0.375],
        );
        let mut source = QuadStemSource {
            inner,
            pending: None,
        };
        assert_eq!(source.channels(), 2);
        assert_eq!(source.sample_rate(), 48_000);
        assert_eq!(source.next(), Some(0.5));
        assert_eq!(source.next(), Some(0.75));
        assert_eq!(source.next(), Some(0.125));
        assert_eq!(source.next(), Some(-0.25));
        assert_eq!(source.next(), None);
    }

    #[test]
    fn quad_stem_seek_discards_the_staged_right_sample() {
        let inner = rodio::buffer::SamplesBuffer::new(
            4,
            48_000,
            vec![0.125, 0.25, 0.375, 0.5, 0.5, 0.625, 0.75, 0.875],
        );
        let mut source = QuadStemSource {
            inner,
            pending: None,
        };
        assert_eq!(source.next(), Some(0.5));
        source.try_seek(Duration::ZERO).unwrap();
        assert_eq!(source.next(), Some(0.5));
        assert_eq!(source.next(), Some(0.75));
        assert_eq!(source.next(), Some(1.25));
        assert_eq!(source.next(), Some(1.5));
        assert_eq!(source.next(), None);
    }

    #[test]
    fn quad_stem_ignores_an_incomplete_final_frame() {
        let inner =
            rodio::buffer::SamplesBuffer::new(4, 48_000, vec![0.125, 0.25, 0.375, 0.5, 0.5, 0.625]);
        let mut source = QuadStemSource {
            inner,
            pending: None,
        };
        assert_eq!(source.next(), Some(0.5));
        assert_eq!(source.next(), Some(0.75));
        assert_eq!(source.next(), None);
    }

    #[test]
    fn surround_downmix_folds_center_and_rears_without_the_lfe() {
        let inner = rodio::buffer::SamplesBuffer::new(
            6,
            48_000,
            vec![
                0.1, 0.2, 0.3, 0.4, 0.5, 0.6, -0.4, -0.3, 0.2, 0.9, -0.1, 0.0,
            ],
        );
        let mut source = SurroundDownmixSource {
            inner,
            pending: None,
        };
        assert_eq!(source.channels(), 2);
        assert_eq!(source.sample_rate(), 48_000);
        let coef = std::f32::consts::FRAC_1_SQRT_2;
        let expected = [
            0.1 + coef * (0.3 + 0.5),
            0.2 + coef * (0.3 + 0.6),
            -0.4 + coef * (0.2 - 0.1),
            -0.3 + coef * (0.2 + 0.0),
        ];
        for value in expected {
            let sample = source.next().expect("folded sample");
            assert!((sample - value).abs() < 1e-6, "{sample} != {value}");
        }
        assert_eq!(source.next(), None);
    }

    #[test]
    fn surround_seek_discards_the_staged_right_sample() {
        let inner = rodio::buffer::SamplesBuffer::new(
            6,
            48_000,
            vec![0.1, 0.2, 0.3, 0.4, 0.5, 0.6, 0.1, 0.2, 0.3, 0.4, 0.5, 0.6],
        );
        let mut source = SurroundDownmixSource {
            inner,
            pending: None,
        };
        let first = source.next().unwrap();
        source.try_seek(Duration::ZERO).unwrap();
        let coef = std::f32::consts::FRAC_1_SQRT_2;
        let left = 0.1 + coef * (0.3 + 0.5);
        let right = 0.2 + coef * (0.3 + 0.6);
        assert!((first - left).abs() < 1e-6);
        assert!((source.next().unwrap() - left).abs() < 1e-6);
        assert!((source.next().unwrap() - right).abs() < 1e-6);
        assert!((source.next().unwrap() - left).abs() < 1e-6);
        assert!((source.next().unwrap() - right).abs() < 1e-6);
        assert_eq!(source.next(), None);
    }

    #[test]
    #[ignore = "requires a 4-channel Ogg Vorbis stream via LUMA_QUAD_OGG"]
    fn quad_ogg_stems_are_mixed_through_the_decoder() {
        let path = PathBuf::from(std::env::var_os("LUMA_QUAD_OGG").unwrap());
        let (mut decoder, _) = open_file(&path, None).unwrap();
        assert!(matches!(&decoder, MediaDecoder::RodioStems(_)));
        let (rate, channels) = audio_format(&decoder).unwrap();
        assert_eq!(rate, 44_100);
        assert_eq!(channels, 2);
        let samples: Vec<f32> = decoder.by_ref().take(rate as usize * 2).collect();
        assert_eq!(samples.len(), rate as usize * 2);
        assert!(samples.iter().all(|sample| sample.is_finite()));
        let peak = samples
            .iter()
            .fold(0_f32, |peak, sample| peak.max(sample.abs()));
        let rms = (samples
            .iter()
            .map(|sample| f64::from(*sample).powi(2))
            .sum::<f64>()
            / samples.len() as f64)
            .sqrt();
        eprintln!("quad ogg rate={rate} channels={channels} peak={peak} rms={rms}");
        assert!(peak > 0.05 && rms > 0.005);
    }

    #[test]
    #[ignore = "requires a 5.1 FLAC via LUMA_SURROUND_FLAC"]
    fn surround_flac_is_folded_through_the_decoder() {
        let path = PathBuf::from(std::env::var_os("LUMA_SURROUND_FLAC").unwrap());
        let (mut decoder, _) = open_file(&path, None).unwrap();
        assert!(matches!(&decoder, MediaDecoder::RodioSurround(_)));
        let (rate, channels) = audio_format(&decoder).unwrap();
        assert_eq!(rate, 48_000);
        assert_eq!(channels, 2);
        let samples: Vec<f32> = decoder.by_ref().take(4_800).collect();
        assert_eq!(samples.len(), 4_800);
        assert!(samples.iter().all(|sample| sample.is_finite()));
        let coef = std::f32::consts::FRAC_1_SQRT_2;
        let expected_left = 0.1 + coef * (0.3 + 0.5);
        let expected_right = 0.2 + coef * (0.3 + 0.6);
        let (sum_left, sum_right) = samples
            .chunks_exact(2)
            .fold((0_f64, 0_f64), |(left, right), frame| {
                (left + f64::from(frame[0]), right + f64::from(frame[1]))
            });
        let count = (samples.len() / 2) as f64;
        let mean_left = (sum_left / count) as f32;
        let mean_right = (sum_right / count) as f32;
        eprintln!(
            "surround flac rate={rate} channels={channels} mean_left={mean_left} mean_right={mean_right}"
        );
        assert!((mean_left - expected_left).abs() < 0.005);
        assert!((mean_right - expected_right).abs() < 0.005);
    }
}
