use std::fs::File;
use std::io::Write;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::{Arc, Mutex};
use std::path::PathBuf;
use std::time::{Duration, Instant};
use chrono::Local;

use crate::audio::{AudioSourceMode, LoopbackCapture};
use super::encoder::{
    build_audio_recording_args_with, build_screen_recording_args_with, find_ffmpeg_binary,
    resolve_audio_mode, AudioNotice, AudioRecordOptions, VideoRecordOptions,
};
use super::timer::{RecordingStatus, RecordingTimer};

pub struct ActiveRecording {
    pub process: Child,
    pub output_path: String,
    pub timer: RecordingTimer,
    pub is_video: bool,
    /// ffmpeg's stderr for this session; kept on failure so the cause can be inspected
    pub log_path: PathBuf,
    /// Native system-sound capture feeding ffmpeg; stopped when the recording is dropped
    pub loopback: Option<LoopbackCapture>,
}

/// Result of starting a recording
pub struct StartedRecording {
    pub path: String,
    /// Set when the audio source had to be downgraded (e.g. no way to capture system sound)
    pub notice: Option<AudioNotice>,
}

/// Decide which audio sources a session really gets. Starts the native system-sound capture when
/// the mode needs it, and drops it again if the resolved mode does not.
fn prepare_audio(
    requested: AudioSourceMode,
    audio_only: bool,
) -> Result<(AudioSourceMode, Option<AudioNotice>, Option<LoopbackCapture>), String> {
    let mut loopback = None;
    if matches!(requested, AudioSourceMode::SpeakerOnly | AudioSourceMode::BothMixed) {
        match LoopbackCapture::start() {
            Ok(c) => loopback = Some(c),
            Err(e) => eprintln!("[recorder] native system-sound capture unavailable: {}", e),
        }
    }

    let (mode, notice) = resolve_audio_mode(requested, audio_only, loopback.is_some())?;
    if !matches!(mode, AudioSourceMode::SpeakerOnly | AudioSourceMode::BothMixed) {
        loopback = None;
    }
    Ok((mode, notice, loopback))
}

/// How long to wait after spawning to make sure ffmpeg did not die on startup
const STARTUP_CHECK_MS: u64 = 1500;
/// How long to wait for ffmpeg to finalize the container after 'q' (faststart rewrites the file)
const STOP_WAIT_MS: u64 = 10_000;

/// Last few meaningful lines of ffmpeg's log, for error messages
fn log_tail(path: &PathBuf) -> String {
    let text = std::fs::read(path)
        .map(|b| String::from_utf8_lossy(&b).to_string())
        .unwrap_or_default();
    let lines: Vec<&str> = text.lines().map(|l| l.trim()).filter(|l| !l.is_empty()).collect();
    let start = lines.len().saturating_sub(6);
    let tail = lines[start..].join("\n");
    if tail.is_empty() {
        "(ffmpeg 没有输出任何信息)".to_string()
    } else {
        tail
    }
}

fn describe_exit(status: &ExitStatus) -> String {
    match status.code() {
        Some(c) => format!("退出码 {}", c),
        None => "被终止".to_string(),
    }
}

/// Spawn ffmpeg with stderr redirected to a log file and verify it survives startup.
fn spawn_ffmpeg(args: &[String], is_video: bool, output_path: &str) -> Result<(Child, PathBuf), String> {
    let ffmpeg_bin = find_ffmpeg_binary()?;

    let kind = if is_video { "video" } else { "audio" };
    let log_path = std::env::temp_dir().join(format!(
        "OneCapture_ffmpeg_{}_{}.log",
        kind,
        Local::now().format("%Y%m%d_%H%M%S")
    ));
    let log_file = File::create(&log_path)
        .map_err(|e| format!("Failed to create ffmpeg log file: {}", e))?;

    let mut cmd = Command::new(&ffmpeg_bin);
    cmd.args(args);
    cmd.stdin(Stdio::piped()); // Piped stdin to gracefully send 'q' on stop
    cmd.stdout(Stdio::null());
    cmd.stderr(Stdio::from(log_file));

    // Hide console window on Windows
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x08000000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }

    let mut child = cmd
        .spawn()
        .map_err(|e| format!("Failed to spawn recording engine: {}", e))?;

    // If ffmpeg cannot open an input / parse its options it exits within a moment.
    // Surface that now instead of pretending to record. ffmpeg creates the output file only after
    // every input opened successfully, so its appearance means startup worked and we can return
    // right away (keeps the on-screen timer in step with what is actually being recorded).
    let start = Instant::now();
    while start.elapsed() < Duration::from_millis(STARTUP_CHECK_MS) {
        if let Ok(Some(status)) = child.try_wait() {
            let detail = log_tail(&log_path);
            let _ = std::fs::remove_file(&log_path);
            return Err(format!("录制引擎启动失败（{}）：{}", describe_exit(&status), detail));
        }
        if std::path::Path::new(output_path).exists() {
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }

    Ok((child, log_path))
}

#[derive(Clone)]
pub struct RecorderPipeline {
    active: Arc<Mutex<Option<ActiveRecording>>>,
}

impl RecorderPipeline {
    pub fn new() -> Self {
        Self {
            active: Arc::new(Mutex::new(None)),
        }
    }

    /// Start a screen recording session
    pub fn start_screen_recording(
        &self,
        options: VideoRecordOptions,
        output_dir: &str,
    ) -> Result<StartedRecording, String> {
        let mut guard = self.active.lock().map_err(|e| e.to_string())?;
        if guard.is_some() {
            return Err("A recording session is already active!".to_string());
        }

        // Generate output filename if not given
        let output_path = if let Some(p) = options.output_path.clone() {
            p
        } else {
            let timestamp = Local::now().format("%Y%m%d_%H%M%S");
            let filename = format!("OneCapture_Video_{}.{}", timestamp, options.format.extension());
            let mut p = PathBuf::from(output_dir);
            if !p.exists() {
                let _ = std::fs::create_dir_all(&p);
            }
            p.push(filename);
            p.to_string_lossy().to_string()
        };

        let mut options = options;
        let (mode, notice, loopback) = prepare_audio(options.audio_mode, false)?;
        options.audio_mode = mode;
        let args = build_screen_recording_args_with(
            &options,
            &output_path,
            loopback.as_ref().map(|c| &c.feed),
        );

        let (child, log_path) = spawn_ffmpeg(&args, true, &output_path)?;

        let mut timer = RecordingTimer::new(options.time_limit_seconds);
        timer.start();

        *guard = Some(ActiveRecording {
            process: child,
            output_path: output_path.clone(),
            timer,
            is_video: true,
            log_path,
            loopback,
        });

        Ok(StartedRecording { path: output_path, notice })
    }

    /// Start an audio recording session
    pub fn start_audio_recording(
        &self,
        options: AudioRecordOptions,
        output_dir: &str,
    ) -> Result<StartedRecording, String> {
        let mut guard = self.active.lock().map_err(|e| e.to_string())?;
        if guard.is_some() {
            return Err("A recording session is already active!".to_string());
        }

        let output_path = if let Some(p) = options.output_path.clone() {
            p
        } else {
            let timestamp = Local::now().format("%Y%m%d_%H%M%S");
            let filename = format!("OneCapture_Audio_{}.{}", timestamp, options.format.extension());
            let mut p = PathBuf::from(output_dir);
            if !p.exists() {
                let _ = std::fs::create_dir_all(&p);
            }
            p.push(filename);
            p.to_string_lossy().to_string()
        };

        let mut options = options;
        let (mode, notice, loopback) = prepare_audio(options.audio_mode, true)?;
        options.audio_mode = mode;
        let args = build_audio_recording_args_with(
            &options,
            &output_path,
            loopback.as_ref().map(|c| &c.feed),
        );

        let (child, log_path) = spawn_ffmpeg(&args, false, &output_path)?;

        let mut timer = RecordingTimer::new(options.time_limit_seconds);
        timer.start();

        *guard = Some(ActiveRecording {
            process: child,
            output_path: output_path.clone(),
            timer,
            is_video: false,
            log_path,
            loopback,
        });

        Ok(StartedRecording { path: output_path, notice })
    }

    /// Pause the active recording
    pub fn pause(&self) -> Result<(), String> {
        let mut guard = self.active.lock().map_err(|e| e.to_string())?;
        if let Some(ref mut rec) = *guard {
            rec.timer.pause();
            Ok(())
        } else {
            Err("No active recording to pause".to_string())
        }
    }

    /// Resume the active recording
    pub fn resume(&self) -> Result<(), String> {
        let mut guard = self.active.lock().map_err(|e| e.to_string())?;
        if let Some(ref mut rec) = *guard {
            rec.timer.resume();
            Ok(())
        } else {
            Err("No active recording to resume".to_string())
        }
    }

    /// Stop the recording and gracefully finalize the media file.
    /// Returns an error (instead of a bogus success) if ffmpeg died or produced no file.
    pub fn stop(&self) -> Result<(String, String, u64), String> {
        let mut guard = self.active.lock().map_err(|e| e.to_string())?;
        let mut rec = guard
            .take()
            .ok_or_else(|| "No active recording to stop".to_string())?;

        let duration_str = rec.timer.format_duration();
        let _ = rec.timer.stop();

        // ffmpeg may already be gone: crashed mid-recording, or reached its -t time limit
        let mut exit_status = rec.process.try_wait().ok().flatten();
        let exited_early = exit_status.is_some();

        if !exited_early {
            // 1. Send 'q' to stdin for graceful container finalization (writing moov atom & ID3 tags)
            if let Some(mut stdin) = rec.process.stdin.take() {
                let _ = stdin.write_all(b"q\n");
                let _ = stdin.flush();
                drop(stdin);
            }

            // 2. Wait for FFmpeg to write trailers and exit
            let start = Instant::now();
            while start.elapsed() < Duration::from_millis(STOP_WAIT_MS) {
                if let Ok(Some(status)) = rec.process.try_wait() {
                    exit_status = Some(status);
                    break;
                }
                std::thread::sleep(Duration::from_millis(50));
            }

            // 3. Fallback to kill if still running
            if exit_status.is_none() {
                let _ = rec.process.kill();
                let _ = rec.process.wait();
            }
        }

        let file_size = std::fs::metadata(&rec.output_path)
            .map(|m| m.len())
            .unwrap_or(0);

        if file_size == 0 {
            let detail = log_tail(&rec.log_path);
            return Err(format!(
                "录制失败：没有生成有效文件（{}）\nffmpeg: {}\n日志: {}",
                rec.output_path,
                detail,
                rec.log_path.display()
            ));
        }

        // Died on its own with an error status: the file is likely truncated/unplayable
        if exited_early {
            if let Some(status) = exit_status {
                if !status.success() {
                    let detail = log_tail(&rec.log_path);
                    return Err(format!(
                        "录制过程中录制引擎异常退出（{}），文件可能不完整（{}）\nffmpeg: {}\n日志: {}",
                        describe_exit(&status),
                        rec.output_path,
                        detail,
                        rec.log_path.display()
                    ));
                }
            }
        }

        let _ = std::fs::remove_file(&rec.log_path);
        Ok((rec.output_path, duration_str, file_size))
    }

    /// Query current status and elapsed duration
    pub fn query_status(&self) -> (RecordingStatus, String, bool) {
        if let Ok(guard) = self.active.lock() {
            if let Some(ref rec) = *guard {
                (rec.timer.status(), rec.timer.format_duration(), rec.is_video)
            } else {
                (RecordingStatus::Idle, "00:00".to_string(), false)
            }
        } else {
            (RecordingStatus::Idle, "00:00".to_string(), false)
        }
    }
}
