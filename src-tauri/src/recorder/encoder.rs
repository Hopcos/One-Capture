use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use crate::capture::ScreenRect;
use crate::audio::{
    detect_audio_availability, get_default_mic_name, get_default_speaker_name, AudioSourceMode,
    LoopbackFeed,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum VideoFormat {
    #[serde(rename = "mp4")]
    Mp4,
    #[serde(rename = "mkv")]
    Mkv,
    #[serde(rename = "webm")]
    Webm,
    #[serde(rename = "mov")]
    Mov,
}

impl VideoFormat {
    pub fn extension(&self) -> &'static str {
        match self {
            VideoFormat::Mp4 => "mp4",
            VideoFormat::Mkv => "mkv",
            VideoFormat::Webm => "webm",
            VideoFormat::Mov => "mov",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum VideoCodec {
    #[serde(rename = "auto")]
    Auto,
    #[serde(rename = "h264_nvenc")]
    H264Nvenc,
    #[serde(rename = "hevc_nvenc")]
    HevcNvenc,
    #[serde(rename = "h264_amf")]
    H264Amf,
    #[serde(rename = "h264_qsv")]
    H264Qsv,
    #[serde(rename = "libx264")]
    Libx264,
    #[serde(rename = "libx265")]
    Libx265,
    #[serde(rename = "libvpx-vp9")]
    Vp9,
    #[serde(rename = "libaom-av1")]
    Av1,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VideoRecordOptions {
    pub format: VideoFormat,
    pub codec: VideoCodec,
    pub fps: u32,
    pub bitrate_kbps: u32,
    pub region: Option<ScreenRect>,
    pub audio_mode: AudioSourceMode,
    pub time_limit_seconds: Option<u64>,
    pub output_path: Option<String>,
}

impl Default for VideoRecordOptions {
    fn default() -> Self {
        Self {
            format: VideoFormat::Mp4,
            codec: VideoCodec::Auto,
            fps: 60,
            bitrate_kbps: 6000,
            region: None,
            audio_mode: AudioSourceMode::BothMixed,
            time_limit_seconds: None,
            output_path: None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum AudioFormat {
    #[serde(rename = "aac")]
    Aac,
    #[serde(rename = "mp3")]
    Mp3,
    #[serde(rename = "wav")]
    Wav,
    #[serde(rename = "flac")]
    Flac,
    #[serde(rename = "opus")]
    Opus,
}

impl AudioFormat {
    pub fn extension(&self) -> &'static str {
        match self {
            AudioFormat::Aac => "m4a",
            AudioFormat::Mp3 => "mp3",
            AudioFormat::Wav => "wav",
            AudioFormat::Flac => "flac",
            AudioFormat::Opus => "opus",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AudioRecordOptions {
    pub format: AudioFormat,
    pub bitrate_kbps: u32,
    pub sample_rate: u32,
    pub audio_mode: AudioSourceMode,
    pub time_limit_seconds: Option<u64>,
    pub output_path: Option<String>,
}

impl Default for AudioRecordOptions {
    fn default() -> Self {
        Self {
            format: AudioFormat::Aac,
            bitrate_kbps: 192,
            sample_rate: 48000,
            audio_mode: AudioSourceMode::BothMixed,
            time_limit_seconds: None,
            output_path: None,
        }
    }
}

/// Helper to detect if FFmpeg binary is available on the host system
pub fn find_ffmpeg_binary() -> Result<PathBuf, String> {
    let known_paths = [
        r"D:\work\ffmpeg\bin\ffmpeg.exe",
        r"C:\ffmpeg\bin\ffmpeg.exe",
        r"D:\ffmpeg\bin\ffmpeg.exe",
    ];

    for p in &known_paths {
        let path = Path::new(p);
        if path.exists() {
            return Ok(path.to_path_buf());
        }
    }

    if let Ok(output) = std::process::Command::new("ffmpeg").arg("-version").output() {
        if output.status.success() {
            return Ok(PathBuf::from("ffmpeg"));
        }
    }

    Err("FFmpeg executable was not found. Please install FFmpeg or set it in PATH.".to_string())
}

fn push_log_args(args: &mut Vec<String>) {
    for a in ["-hide_banner", "-loglevel", "warning", "-nostats"] {
        args.push(a.to_string());
    }
}

/// Why the audio source that was asked for is not what ends up being recorded.
/// The UI maps `code()` to a translated notice so the user is never silently short-changed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AudioNotice {
    /// Mixed mode requested but no system-sound source: only the microphone is recorded
    MicOnlyNoSystemSound,
    /// Mixed mode requested but no microphone: only system sound is recorded
    SystemSoundOnlyNoMic,
    /// Nothing usable: screen recorded without audio
    MutedNoSource,
}

impl AudioNotice {
    pub fn code(&self) -> &'static str {
        match self {
            AudioNotice::MicOnlyNoSystemSound => "audio_fallback_mic_only",
            AudioNotice::SystemSoundOnlyNoMic => "audio_fallback_system_only",
            AudioNotice::MutedNoSource => "audio_fallback_mute",
        }
    }
}

/// Downgrade the requested audio source mode to what this machine can actually capture,
/// instead of letting ffmpeg fail to open a missing device.
/// If availability could not be determined, the requested mode is kept unchanged.
///
/// `native_loopback`: the built-in WASAPI loopback capture is running, so system sound is
/// available regardless of what DirectShow exposes.
/// `audio_only`: for a pure audio recording, having no usable source is an error
/// (a silent file is never what the user wants); for screen recording it falls back to mute.
pub fn resolve_audio_mode(
    requested: AudioSourceMode,
    audio_only: bool,
    native_loopback: bool,
) -> Result<(AudioSourceMode, Option<AudioNotice>), String> {
    if requested == AudioSourceMode::Mute {
        return Ok((requested, None));
    }

    let avail = detect_audio_availability();
    let has_mic = avail.mic.unwrap_or(true);
    let has_loopback = native_loopback || avail.loopback.unwrap_or(true);

    let (resolved, notice) = match (requested, has_mic, has_loopback) {
        (AudioSourceMode::BothMixed, true, true) => (AudioSourceMode::BothMixed, None),
        (AudioSourceMode::BothMixed, true, false) => {
            (AudioSourceMode::MicOnly, Some(AudioNotice::MicOnlyNoSystemSound))
        }
        (AudioSourceMode::BothMixed, false, true) => {
            (AudioSourceMode::SpeakerOnly, Some(AudioNotice::SystemSoundOnlyNoMic))
        }
        (AudioSourceMode::MicOnly, true, _) => (AudioSourceMode::MicOnly, None),
        (AudioSourceMode::SpeakerOnly, _, true) => (AudioSourceMode::SpeakerOnly, None),
        _ => (AudioSourceMode::Mute, Some(AudioNotice::MutedNoSource)),
    };

    if resolved == AudioSourceMode::Mute && audio_only {
        let reason = match requested {
            AudioSourceMode::MicOnly => "未检测到麦克风设备",
            AudioSourceMode::SpeakerOnly => "无法采集系统声音（未找到可用的输出设备）",
            _ => "未检测到可用的音频采集设备",
        };
        return Err(reason.to_string());
    }

    if resolved != requested {
        eprintln!(
            "[recorder] audio mode {:?} unavailable on this machine, using {:?}",
            requested, resolved
        );
    }
    Ok((resolved, notice))
}

/// System-sound input: the native WASAPI loopback feed when we have one, otherwise a
/// DirectShow loopback device (Stereo Mix / virtual-audio-capturer) by name.
fn push_system_audio_input(args: &mut Vec<String>, feed: Option<&LoopbackFeed>, dshow_name: &str) {
    if let Some(f) = feed {
        // Raw interleaved stereo f32 over local TCP. Tiny probe: the stream is real-time paced,
        // so letting ffmpeg "analyze" it for seconds would only delay the start.
        for a in ["-probesize", "32", "-analyzeduration", "0", "-f", "f32le", "-ac", "2"] {
            args.push(a.to_string());
        }
        args.push("-ar".to_string());
        args.push(f.sample_rate.to_string());
        args.push("-i".to_string());
        args.push(format!("tcp://127.0.0.1:{}", f.port));
    } else {
        args.push("-f".to_string());
        args.push("dshow".to_string());
        args.push("-i".to_string());
        args.push(format!("audio={}", dshow_name));
    }
}

fn push_mic_input(args: &mut Vec<String>, mic_name: &str) {
    args.push("-f".to_string());
    args.push("dshow".to_string());
    args.push("-i".to_string());
    args.push(format!("audio={}", mic_name));
}

/// Mix the system-sound input and the microphone input into `[aout]`.
///
/// - `apad` keeps both inputs flowing through silence so a quiet source never stalls the output.
/// - `amix` divides every input by the input count; `volume=2` undoes that so system sound and
///   voice keep their natural level instead of each being 6 dB quieter.
/// - `alimiter` (with `level=0`, i.e. no auto-normalizing) catches the occasional sum > 0 dBFS.
fn both_mixed_filter(sys_idx: usize, mic_idx: usize) -> String {
    format!(
        "[{s}:a]aresample=async=1000:first_pts=0,apad[a1];\
         [{m}:a]aresample=async=1000:first_pts=0,apad[a2];\
         [a1][a2]amix=inputs=2:duration=first:dropout_transition=0,volume=2,alimiter=limit=0.97:level=0[aout]",
        s = sys_idx,
        m = mic_idx
    )
}

/// Construct FFmpeg argument list for screen recording (system sound via DirectShow by name)
pub fn build_screen_recording_args(
    options: &VideoRecordOptions,
    output_file: &str,
) -> Vec<String> {
    build_screen_recording_args_with(options, output_file, None)
}

/// Like [`build_screen_recording_args`], taking system sound from the native loopback feed.
pub fn build_screen_recording_args_with(
    options: &VideoRecordOptions,
    output_file: &str,
    loopback: Option<&LoopbackFeed>,
) -> Vec<String> {
    let mut args = Vec::new();

    // Overwrite without asking; keep stderr terse (it is written to a per-recording log file)
    args.push("-y".to_string());
    push_log_args(&mut args);

    let mic_name = get_default_mic_name();
    let speaker_name = get_default_speaker_name();
    let mut has_audio_stream = false;

    // Input indexes, filled in as inputs are added
    let mut next_idx = 0usize;
    let mut mic_idx = 0usize;
    let mut sys_idx = 0usize;

    let need_mic = matches!(options.audio_mode, AudioSourceMode::MicOnly | AudioSourceMode::BothMixed);
    let need_sys = matches!(options.audio_mode, AudioSourceMode::SpeakerOnly | AudioSourceMode::BothMixed);
    // Native loopback is a raw PCM stream over TCP that starts flowing the moment ffmpeg
    // connects; it must be opened LAST so its first sample lines up with the first video frame.
    let sys_is_tcp = need_sys && loopback.is_some();

    // DirectShow audio inputs MUST precede gdigrab desktop input so DirectShow clock
    // acts as the real-time master clock. If gdigrab is input 0, gdigrab's Unix epoch
    // wallclock timestamp causes FFmpeg to choke waiting for DirectShow to catch up 56 years,
    // resulting in severe video stuttering (only 1 frame every few seconds).
    if need_sys && !sys_is_tcp {
        sys_idx = next_idx;
        next_idx += 1;
        push_system_audio_input(&mut args, None, &speaker_name);
        has_audio_stream = true;
    }
    if need_mic {
        mic_idx = next_idx;
        next_idx += 1;
        push_mic_input(&mut args, &mic_name);
        has_audio_stream = true;
    }

    // Video capture input via Windows GDI grabber
    let video_input_idx = next_idx;
    next_idx += 1;
    args.push("-f".to_string());
    args.push("gdigrab".to_string());
    args.push("-draw_mouse".to_string());
    args.push("1".to_string());
    args.push("-framerate".to_string());
    args.push(options.fps.to_string());

    // Region offset or full desktop
    if let Some(r) = &options.region {
        args.push("-offset_x".to_string());
        args.push(r.x.to_string());
        args.push("-offset_y".to_string());
        args.push(r.y.to_string());
        args.push("-video_size".to_string());
        // FFmpeg requires even dimensions
        let w = (r.width / 2) * 2;
        let h = (r.height / 2) * 2;
        args.push(format!("{}x{}", w.max(2), h.max(2)));
    }

    args.push("-i".to_string());
    args.push("desktop".to_string());

    if sys_is_tcp {
        sys_idx = next_idx;
        push_system_audio_input(&mut args, loopback, &speaker_name);
        has_audio_stream = true;
    }

    // Audio stream mapping & filters
    match options.audio_mode {
        AudioSourceMode::Mute => {
            args.push("-an".to_string());
            args.push("-map".to_string());
            args.push(format!("{}:v", video_input_idx));
        }
        AudioSourceMode::MicOnly | AudioSourceMode::SpeakerOnly => {
            let audio_idx = if options.audio_mode == AudioSourceMode::MicOnly { mic_idx } else { sys_idx };
            args.push("-af".to_string());
            args.push("aresample=async=1000:first_pts=0".to_string());
            args.push("-map".to_string());
            args.push(format!("{}:v", video_input_idx));
            args.push("-map".to_string());
            args.push(format!("{}:a", audio_idx));
        }
        AudioSourceMode::BothMixed => {
            args.push("-filter_complex".to_string());
            args.push(both_mixed_filter(sys_idx, mic_idx));
            args.push("-map".to_string());
            args.push(format!("{}:v", video_input_idx));
            args.push("-map".to_string());
            args.push("[aout]".to_string());
        }
    }

    // Video codec selection
    let vcodec = match options.codec {
        VideoCodec::Auto => "libx264",
        VideoCodec::H264Nvenc => "h264_nvenc",
        VideoCodec::HevcNvenc => "hevc_nvenc",
        VideoCodec::H264Amf => "h264_amf",
        VideoCodec::H264Qsv => "h264_qsv",
        VideoCodec::Libx264 => "libx264",
        VideoCodec::Libx265 => "libx265",
        VideoCodec::Vp9 => "libvpx-vp9",
        VideoCodec::Av1 => "libaom-av1",
    };

    args.push("-c:v".to_string());
    args.push(vcodec.to_string());

    // Explicit output framerate to ensure smooth constant frame delivery
    args.push("-r".to_string());
    args.push(options.fps.to_string());

    // Frequent IDR keyframe interval (1 keyframe per second) to guarantee instant video render on playback
    args.push("-g".to_string());
    args.push(options.fps.to_string());
    args.push("-keyint_min".to_string());
    args.push(options.fps.to_string());
    args.push("-sc_threshold".to_string());
    args.push("0".to_string());

    // Avoid negative timestamps and align timebase
    args.push("-avoid_negative_ts".to_string());
    args.push("make_zero".to_string());

    if vcodec == "libx264" || vcodec == "libx265" {
        args.push("-preset".to_string());
        args.push("ultrafast".to_string());
        args.push("-tune".to_string());
        args.push("zerolatency".to_string());
        args.push("-pix_fmt".to_string());
        args.push("yuv420p".to_string());
        args.push("-crf".to_string());
        args.push("23".to_string());
        args.push("-maxrate".to_string());
        args.push(format!("{}k", options.bitrate_kbps));
        args.push("-bufsize".to_string());
        args.push(format!("{}k", options.bitrate_kbps * 2));
    } else if vcodec.contains("nvenc") {
        args.push("-preset".to_string());
        args.push("p1".to_string());
        args.push("-tune".to_string());
        args.push("ull".to_string());
        args.push("-pix_fmt".to_string());
        args.push("yuv420p".to_string());
        args.push("-b:v".to_string());
        args.push(format!("{}k", options.bitrate_kbps));
    } else {
        args.push("-b:v".to_string());
        args.push(format!("{}k", options.bitrate_kbps));
    }

    // Audio encoding settings if enabled
    if has_audio_stream && options.audio_mode != AudioSourceMode::BothMixed {
        args.push("-c:a".to_string());
        args.push("aac".to_string());
        args.push("-b:a".to_string());
        args.push("192k".to_string());
    } else if has_audio_stream && options.audio_mode == AudioSourceMode::BothMixed {
        args.push("-c:a".to_string());
        args.push("aac".to_string());
        args.push("-b:a".to_string());
        args.push("192k".to_string());
    }

    // Movflags for robust playable MP4/MOV container writing
    if options.format == VideoFormat::Mp4 || options.format == VideoFormat::Mov {
        args.push("-movflags".to_string());
        args.push("+faststart".to_string());
    }

    // Optional duration limit
    if let Some(limit) = options.time_limit_seconds {
        args.push("-t".to_string());
        args.push(limit.to_string());
    }

    args.push(output_file.to_string());
    args
}

/// Construct FFmpeg argument list for pure audio recording (system sound via DirectShow by name)
pub fn build_audio_recording_args(
    options: &AudioRecordOptions,
    output_file: &str,
) -> Vec<String> {
    build_audio_recording_args_with(options, output_file, None)
}

/// Like [`build_audio_recording_args`], taking system sound from the native loopback feed.
pub fn build_audio_recording_args_with(
    options: &AudioRecordOptions,
    output_file: &str,
    loopback: Option<&LoopbackFeed>,
) -> Vec<String> {
    let mut args = Vec::new();
    args.push("-y".to_string());
    push_log_args(&mut args);

    let mic_name = get_default_mic_name();
    let speaker_name = get_default_speaker_name();

    match options.audio_mode {
        AudioSourceMode::MicOnly => {
            push_mic_input(&mut args, &mic_name);
        }
        AudioSourceMode::SpeakerOnly => {
            push_system_audio_input(&mut args, loopback, &speaker_name);
        }
        AudioSourceMode::BothMixed => {
            // Native loopback (raw PCM over TCP) goes last so it starts in step with the mic
            if loopback.is_some() {
                push_mic_input(&mut args, &mic_name);
                push_system_audio_input(&mut args, loopback, &speaker_name);
                args.push("-filter_complex".to_string());
                args.push(both_mixed_filter(1, 0));
            } else {
                push_system_audio_input(&mut args, None, &speaker_name);
                push_mic_input(&mut args, &mic_name);
                args.push("-filter_complex".to_string());
                args.push(both_mixed_filter(0, 1));
            }
            args.push("-map".to_string());
            args.push("[aout]".to_string());
        }
        AudioSourceMode::Mute => {
            // Real-time paced silence test tone
            args.push("-re".to_string());
            args.push("-f".to_string());
            args.push("lavfi".to_string());
            args.push("-i".to_string());
            args.push(format!("anullsrc=r={}:cl=stereo", options.sample_rate));
        }
    }

    // Audio format encoder
    let acodec = match options.format {
        AudioFormat::Aac => "aac",
        AudioFormat::Mp3 => "libmp3lame",
        AudioFormat::Wav => "pcm_s16le",
        AudioFormat::Flac => "flac",
        AudioFormat::Opus => "libopus",
    };

    args.push("-c:a".to_string());
    args.push(acodec.to_string());

    if options.format != AudioFormat::Wav {
        args.push("-b:a".to_string());
        args.push(format!("{}k", options.bitrate_kbps));
    }

    // Optional duration limit
    if let Some(limit) = options.time_limit_seconds {
        args.push("-t".to_string());
        args.push(limit.to_string());
    }

    args.push(output_file.to_string());
    args
}
