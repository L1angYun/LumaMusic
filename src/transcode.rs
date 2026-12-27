//! Compatibility path for unprotected, local Dolby audio in an MP4 container.
//! All other formats continue through the normal player.
use serde_json::Value;
use std::{
    fs::File,
    io::{self, Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{
        atomic::{AtomicBool, Ordering::Acquire},
        mpsc::{self, RecvTimeoutError},
    },
    thread,
    time::{Duration, Instant},
};
use tempfile::TempDir;

const MAX_WAV: u64 = 256 * 1024 * 1024;
const HEADER: u64 = 44;
const RATE: u32 = 48_000;
const BYTES_PER_FRAME: u32 = 4; // signed 16-bit stereo
const SIZE_ERROR: &str = "转换后的音频超过 256 MiB，已取消播放";
const PROTECTED: &str = "无法转换受保护的曲目";
const CANCELLED: &str = "已取消音频处理";
const TIMEOUT: &str = "音频处理超时，已取消操作";
const POLL: Duration = Duration::from_millis(20);

#[cfg(windows)]
fn local(path: &Path) -> bool {
    use std::path::{Component, Prefix};
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetDriveTypeW(root: *const u16) -> u32;
    }
    let Some(Component::Prefix(prefix)) = path.components().next() else {
        return false;
    };
    let (Prefix::Disk(drive) | Prefix::VerbatimDisk(drive)) = prefix.kind() else {
        return false; // UNC, named devices, volume aliases
    };
    let root = [u16::from(drive), 58, 92, 0];
    // SAFETY: root is a NUL-terminated UTF-16 drive root, valid for the call.
    let kind = unsafe { GetDriveTypeW(root.as_ptr()) };
    path.is_absolute() && matches!(kind, 2 | 3 | 5 | 6) // excludes mapped network drives
}

#[cfg(not(windows))]
fn local(path: &Path) -> bool {
    path.is_absolute()
}

fn installed(name: &str) -> Option<PathBuf> {
    let binary = format!("{name}{}", std::env::consts::EXE_SUFFIX);
    std::env::split_paths(&std::env::var_os("PATH")?)
        .filter(|dir| local(dir))
        .map(|dir| dir.join(&binary))
        .find(|p| p.is_file())
}

fn command(executable: &Path, work: &Path) -> Command {
    let mut cmd = Command::new(executable);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .env_remove("FFREPORT")
        .env("TEMP", work)
        .env("TMP", work)
        .args([
            "-hide_banner",
            "-v",
            "error",
            "-protocol_whitelist",
            "file",
            "-enable_drefs",
            "0",
            "-use_absolute_path",
            "0",
            "-ignore_chapters",
            "1",
            "-f",
            "mov",
        ]);
    cmd
}

// Inspect container metadata before invoking an external decoder. Skip media data
// and fragmented movies. A demuxer can report the original codec for an encrypted track.
fn ordinary_mp4(file: &mut (impl Read + Seek)) -> io::Result<bool> {
    let len = file.seek(SeekFrom::End(0))?;
    let mut offset = 0;
    let mut movie = false;
    let mut media = false;
    for _ in 0..4096 {
        if offset == len {
            return Ok(movie && media);
        }
        if len - offset < 8 {
            return Ok(false);
        }
        file.seek(SeekFrom::Start(offset))?;
        let mut header = [0; 8];
        file.read_exact(&mut header)?;
        let mut size = u64::from(u32::from_be_bytes(header[..4].try_into().unwrap()));
        let mut prefix = 8;
        if size == 1 {
            let mut extended = [0; 8];
            file.read_exact(&mut extended)?;
            size = u64::from_be_bytes(extended);
            prefix = 16;
        } else if size == 0 {
            size = len - offset;
        }
        if size < prefix || size > len - offset {
            return Ok(false);
        }
        match &header[4..] {
            b"moof" | b"styp" | b"mfra" | b"uuid" => return Ok(false),
            b"pssh" | b"sinf" | b"senc" => {
                return Err(io::ErrorKind::PermissionDenied.into());
            }
            b"mdat" => media = true,
            b"moov" => {
                if movie || size - prefix > 32 * 1024 * 1024 {
                    return Ok(false);
                }
                let mut metadata = vec![0; (size - prefix) as usize];
                file.read_exact(&mut metadata)?;
                for atom in metadata.windows(8) {
                    if matches!(
                        &atom[4..],
                        b"enca"
                            | b"encv"
                            | b"drms"
                            | b"drmi"
                            | b"pssh"
                            | b"sinf"
                            | b"tenc"
                            | b"senc"
                            | b"schm"
                            | b"schi"
                            | b"ipro"
                            | b"uuid"
                    ) {
                        let n = u32::from_be_bytes(atom[..4].try_into().unwrap()) as usize;
                        if n <= 1 || (8..=metadata.len()).contains(&n) {
                            if &atom[4..] == b"uuid" {
                                return Ok(false);
                            }
                            return Err(io::ErrorKind::PermissionDenied.into());
                        }
                    }
                }
                movie = true;
            }
            _ => {}
        }
        offset += size;
    }
    Ok(false)
}

// Limit the actual byte count. FFmpeg's -fs option may return a truncated success.
fn pipe_to(
    cmd: &mut Command,
    writer: &mut (impl Write + Send),
    limit: u64,
    seconds: u64,
    failure: &'static str,
    too_large: &'static str,
    cancelled: &AtomicBool,
) -> Result<u64, String> {
    if cancelled.load(Acquire) {
        return Err(CANCELLED.into());
    }
    let mut child = cmd.spawn().map_err(|_| failure)?;
    let deadline = Instant::now() + Duration::from_secs(seconds);
    let mut output = child.stdout.take().expect("piped stdout");
    let (tx, rx) = mpsc::channel();
    thread::scope(|scope| {
        let reader = thread::Builder::new()
            .name("Luma PCM pipe".into())
            .spawn_scoped(scope, move || {
                let result = (|| -> io::Result<u64> {
                    let copied = io::copy(&mut output.by_ref().take(limit), writer)?;
                    if copied == limit && output.read(&mut [0])? != 0 {
                        return Ok(limit + 1);
                    }
                    Ok(copied)
                })();
                let _ = tx.send(result);
            });
        // Keep cancellation live even while stdout is blocked, or after the child
        // has closed stdout but has not exited. Killing it releases the pipe reader.
        let mut bytes = None;
        let result = loop {
            if reader.is_err() {
                break Err(failure);
            }
            if cancelled.load(Acquire) {
                break Err(CANCELLED);
            }
            if Instant::now() >= deadline {
                break Err(TIMEOUT);
            }
            if let Some(n) = bytes {
                match child.try_wait() {
                    Ok(Some(status)) if status.success() => break Ok(n),
                    Ok(None) => thread::sleep(Duration::from_millis(2)),
                    _ => break Err(failure),
                }
                continue;
            }
            match rx.recv_timeout(POLL) {
                Ok(Ok(n)) if n > limit => break Err(too_large),
                Ok(Ok(n)) => bytes = Some(n),
                Ok(Err(_)) => break Err("无法读写临时音频，请检查磁盘空间"),
                Err(RecvTimeoutError::Timeout) => continue,
                Err(RecvTimeoutError::Disconnected) => break Err(failure),
            }
        };
        if result.is_err() {
            let _ = child.kill();
            let _ = child.wait();
        }
        result.map_err(String::from)
    })
}

fn supported(probe: &Value) -> Result<bool, String> {
    let Some(streams) = probe["streams"].as_array() else {
        return Ok(false);
    };
    let mut dolby = false;
    let mut duration = None;
    for stream in streams {
        if let Some(data) = stream["side_data_list"].as_array()
            && data.iter().any(|entry| {
                entry["side_data_type"]
                    .as_str()
                    .is_some_and(|s| s.to_ascii_lowercase().contains("encrypt"))
            })
        {
            return Err(PROTECTED.into());
        }
        if stream["codec_type"] == "video" && stream["disposition"]["attached_pic"] == 1 {
            continue;
        }
        if dolby || stream["codec_type"] != "audio" {
            return Ok(false);
        }
        dolby = matches!(
            (
                stream["codec_name"].as_str(),
                stream["codec_tag_string"].as_str()
            ),
            (Some("eac3"), Some("ec-3")) | (Some("ac3"), Some("ac-3"))
        );
        if !dolby {
            return Ok(false);
        }
        duration = stream["duration"]
            .as_str()
            .and_then(|s| s.parse::<f64>().ok());
    }
    if duration.is_some_and(|t| t * f64::from(RATE * BYTES_PER_FRAME) > (MAX_WAV - HEADER) as f64) {
        return Err(SIZE_ERROR.into());
    }
    Ok(dolby)
}

fn write_header(file: &mut (impl Write + Seek), len: u32) -> io::Result<()> {
    file.rewind()?;
    file.write_all(b"RIFF")?;
    file.write_all(&(len + 36).to_le_bytes())?;
    file.write_all(b"WAVEfmt \x10\0\0\0\x01\0\x02\0")?;
    file.write_all(&RATE.to_le_bytes())?;
    file.write_all(&(RATE * BYTES_PER_FRAME).to_le_bytes())?;
    file.write_all(b"\x04\0\x10\0data")?;
    file.write_all(&len.to_le_bytes())?;
    file.flush()
}

#[allow(dead_code)]
pub fn prepare(path: &Path, data_dir: &Path) -> Result<Option<(TempDir, PathBuf)>, String> {
    prepare_cancellable(path, data_dir, &AtomicBool::new(false))
}

pub fn prepare_cancellable(
    path: &Path,
    data_dir: &Path,
    cancelled: &AtomicBool,
) -> Result<Option<(TempDir, PathBuf)>, String> {
    if cancelled.load(Acquire) {
        return Ok(None);
    }
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or_default();
    if !ext.eq_ignore_ascii_case("m4a") && !ext.eq_ignore_ascii_case("mp4") {
        return Ok(None);
    }
    // Server audio has already passed the native decoder check. The external
    // probes use a read-only share mode incompatible with delete-on-close.
    if crate::provider::StreamCache::is_stream(path, data_dir) {
        return Ok(None);
    }
    let source = std::path::absolute(path).map_err(|_| "无法定位本地曲目")?;
    if !local(&source) {
        return Ok(None);
    }
    let source = source.canonicalize().map_err(|_| "无法打开本地曲目")?;
    if !local(&source) || !source.is_file() {
        return Ok(None);
    }
    let Some(ffprobe) = installed("ffprobe") else {
        return Ok(None);
    };
    let mut options = File::options();
    options.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        // Keep the probed file unchanged while both readers open it by path.
        options.share_mode(1);
    }
    let mut input = options.open(&source).map_err(|_| "无法读取本地曲目")?;
    match ordinary_mp4(&mut input) {
        Ok(true) => {}
        Err(e) if e.kind() == io::ErrorKind::PermissionDenied => return Err(PROTECTED.into()),
        _ => return Ok(None),
    }
    if !data_dir.is_absolute() {
        return Err("无法定位播放器数据目录".into());
    }
    if cancelled.load(Acquire) || !local(data_dir) {
        return Ok(None);
    }
    std::fs::create_dir_all(data_dir).map_err(|_| "无法创建播放器数据目录")?;
    let mut info = Vec::new();
    let mut probe = command(&ffprobe, data_dir);
    probe.args(["-show_entries",
        "stream=codec_type,codec_name,codec_tag_string,duration:stream_disposition=attached_pic:stream_side_data=side_data_type",
        "-of", "json", "-i"]).arg(&source);
    if pipe_to(
        &mut probe,
        &mut info,
        128 * 1024,
        12,
        "无法识别音频编码",
        "音轨信息过大",
        cancelled,
    )
    .is_err()
    {
        return Ok(None);
    }
    let Ok(description) = serde_json::from_slice::<Value>(&info) else {
        return Ok(None);
    };
    if cancelled.load(Acquire) || !supported(&description)? {
        return Ok(None);
    }
    let ffmpeg = installed("ffmpeg").ok_or("播放 AC-3 或 E-AC-3 音频需要安装 FFmpeg")?;
    let dir = tempfile::Builder::new()
        .prefix("pcm-")
        .tempdir_in(data_dir)
        .map_err(|_| "无法在播放器数据目录中创建临时文件夹")?;
    let wav = dir.path().join("audio.wav");
    let mut file = File::create_new(&wav).map_err(|_| "无法创建临时 WAV 文件")?;
    file.write_all(&[0; HEADER as usize])
        .map_err(|_| "无法写入临时 WAV 文件")?;
    let mut convert = command(&ffmpeg, dir.path());
    convert
        .args(["-nostdin", "-xerror", "-i"])
        .arg(&source)
        .args([
            "-map",
            "0:a:0",
            "-vn",
            "-sn",
            "-dn",
            "-ac",
            "2",
            "-ar",
            "48000",
            "-c:a",
            "pcm_s16le",
            "-f",
            "s16le",
            "-protocol_whitelist",
            "pipe",
            "pipe:1",
        ]);
    let bytes = pipe_to(
        &mut convert,
        &mut file,
        MAX_WAV - HEADER,
        100,
        "无法转换此音频，请检查文件和 FFmpeg",
        SIZE_ERROR,
        cancelled,
    )?;
    if bytes == 0 || bytes % u64::from(BYTES_PER_FRAME) != 0 {
        return Err("未能得到完整的 PCM 音频".into());
    }
    write_header(&mut file, bytes as u32).map_err(|_| "无法完成临时 WAV 文件")?;
    drop(file);
    Ok(Some((dir, wav)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::io::Cursor;

    #[test]
    fn cancellation_interrupts_a_blocked_process_and_closes_its_pipe() {
        // Reuse this test binary as a harmless producer. No FFmpeg or device needed.
        const HELPER: &str = "LUMA_PCM_PIPE_TEST_CHILD";
        if std::env::var_os(HELPER).is_some() {
            let mut output = io::stdout().lock();
            output.write_all(b"ready\n").unwrap();
            output.flush().unwrap();
            thread::sleep(Duration::from_secs(12));
            return;
        }
        struct CancelAfterWrite<'a>(&'a AtomicBool);
        impl Write for CancelAfterWrite<'_> {
            fn write(&mut self, data: &[u8]) -> io::Result<usize> {
                self.0.store(true, std::sync::atomic::Ordering::Release);
                Ok(data.len())
            }
            fn flush(&mut self) -> io::Result<()> {
                Ok(())
            }
        }
        let mut cmd = Command::new(std::env::current_exe().unwrap());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(0x0800_0000);
        }
        cmd.args([
            "--exact",
            "transcode::tests::cancellation_interrupts_a_blocked_process_and_closes_its_pipe",
            "--nocapture",
            "--quiet",
        ])
        .env(HELPER, "1")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
        let cancel = AtomicBool::new(false);
        let started = Instant::now();
        let result = pipe_to(
            &mut cmd,
            &mut CancelAfterWrite(&cancel),
            65536,
            8,
            "process",
            SIZE_ERROR,
            &cancel,
        );
        assert_eq!(result.unwrap_err(), CANCELLED);
        assert!(started.elapsed() < Duration::from_secs(5));
    }

    #[test]
    fn cancelled_requests_skip_input_and_unrelated_formats_pass_through() {
        let empty = Path::new("");
        assert!(
            prepare_cancellable(Path::new("absent.m4a"), empty, &AtomicBool::new(true))
                .unwrap()
                .is_none()
        );
        assert!(prepare(Path::new("absent.flac"), empty).unwrap().is_none());
    }

    #[test]
    fn only_accepts_single_dolby_audio_and_optional_cover_art() {
        let audio = json!({"codec_type":"audio", "codec_name":"eac3", "codec_tag_string":"ec-3"});
        let image = json!({"codec_type":"video", "disposition":{"attached_pic":1}});
        assert!(supported(&json!({"streams":[audio, image]})).unwrap());
        assert!(!supported(&json!({"streams":[audio, {"codec_type":"video"}]})).unwrap());
        assert!(!supported(&json!({"streams":[audio, audio]})).unwrap());
        assert!(
            !supported(&json!({"streams":[{"codec_type":"audio","codec_name":"aac"}]})).unwrap()
        );
        let mut long = audio;
        long["duration"] = json!("1500.00");
        assert!(supported(&json!({"streams":[long]})).is_err());
    }

    #[test]
    fn sample_protection_prevents_conversion() {
        let signal = b"\0\0\0\x08mdat\0\0\0\x10moov\0\0\0\x08enca";
        assert!(ordinary_mp4(&mut Cursor::new(signal)).is_err());
    }

    #[test]
    fn wav_header_counts_only_pcm_in_data_size() {
        let mut file = Cursor::new(Vec::new());
        write_header(&mut file, 48000).unwrap();
        let header = file.into_inner();
        assert_eq!(header.len(), HEADER as usize);
        assert_eq!(&header[4..8], &48036u32.to_le_bytes());
        assert_eq!(&header[40..], &48000u32.to_le_bytes());
    }
}
