use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use crate::capture::ScreenRect;
use crate::audio::{detect_audio_availability, AudioSourceMode, get_default_mic_name, get_default_speaker_name};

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

/// Downgrade the requested audio source mode to what this machine can actually capture,
/// instead of letting ffmpeg fail to open a missing DirectShow device.
/// If availability could not be determined, the requested mode is kept unchanged.
///
/// `audio_only`: for a pure audio recording, having no usable source is an error
/// (a silent file is never what the user wants); for screen recording it falls back to mute.
pub fn resolve_audio_mode(
    requested: AudioSourceMode,
    audio_only: bool,
) -> Result<AudioSourceMode, String> {
    if requested == AudioSourceMode::Mute {
        return Ok(requested);
    }

    let avail = detect_audio_availability();
    let has_mic = avail.mic.unwrap_or(true);
    let has_loopback = avail.loopback.unwrap_or(true);

    let resolved = match (requested, has_mic, has_loopback) {
        (AudioSourceMode::BothMixed, true, true) => AudioSourceMode::BothMixed,
        (AudioSourceMode::BothMixed, true, false) => AudioSourceMode::MicOnly,
        (AudioSourceMode::BothMixed, false, true) => AudioSourceMode::SpeakerOnly,
        (AudioSourceMode::MicOnly, true, _) => AudioSourceMode::MicOnly,
        (AudioSourceMode::SpeakerOnly, _, true) => AudioSourceMode::SpeakerOnly,
        _ => AudioSourceMode::Mute,
    };

    if resolved == AudioSourceMode::Mute && audio_only {
        let reason = match requested {
            AudioSourceMode::MicOnly => "未检测到麦克风设备",
            AudioSourceMode::SpeakerOnly => {
                "未检测到系统声音采集设备（需要启用“立体声混音”或安装 virtual-audio-capturer）"
            }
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
    Ok(resolved)
}

/// Construct FFmpeg argument list for screen recording
pub fn build_screen_recording_args(
    options: &VideoRecordOptions,
    output_file: &str,
) -> Vec<String> {
    let mut args = Vec::new();

    // Overwrite without asking; keep stderr terse (it is written to a per-recording log file)
    args.push("-y".to_string());
    push_log_args(&mut args);

    let mic_name = get_default_mic_name();
    let speaker_name = get_default_speaker_name();
    let mut has_audio_stream = false;
    let video_input_idx: usize;

    // DirectShow audio inputs MUST precede gdigrab desktop input so DirectShow clock
    // acts as the real-time master clock. If gdigrab is input 0, gdigrab's Unix epoch
    // wallclock timestamp causes FFmpeg to choke waiting for DirectShow to catch up 56 years,
    // resulting in severe video stuttering (only 1 frame every few seconds).
    match options.audio_mode {
        AudioSourceMode::Mute => {
            video_input_idx = 0;
        }
        AudioSourceMode::MicOnly => {
            args.push("-f".to_string());
            args.push("dshow".to_string());
            args.push("-i".to_string());
            args.push(format!("audio={}", mic_name));
            video_input_idx = 1;
            has_audio_stream = true;
        }
        AudioSourceMode::SpeakerOnly => {
            args.push("-f".to_string());
            args.push("dshow".to_string());
            args.push("-i".to_string());
            args.push(format!("audio={}", speaker_name));
            video_input_idx = 1;
            has_audio_stream = true;
        }
        AudioSourceMode::BothMixed => {
            args.push("-f".to_string());
            args.push("dshow".to_string());
            args.push("-i".to_string());
            args.push(format!("audio={}", speaker_name));

            args.push("-f".to_string());
            args.push("dshow".to_string());
            args.push("-i".to_string());
            args.push(format!("audio={}", mic_name));

            video_input_idx = 2;
            has_audio_stream = true;
        }
    }

    // Video capture input via Windows GDI grabber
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

    // Audio stream mapping & filters
    match options.audio_mode {
        AudioSourceMode::Mute => {
            args.push("-an".to_string());
            args.push("-map".to_string());
            args.push(format!("{}:v", video_input_idx));
        }
        AudioSourceMode::MicOnly | AudioSourceMode::SpeakerOnly => {
            args.push("-af".to_string());
            args.push("aresample=async=1000:first_pts=0".to_string());
            args.push("-map".to_string());
            args.push(format!("{}:v", video_input_idx));
            args.push("-map".to_string());
            args.push("0:a".to_string());
        }
        AudioSourceMode::BothMixed => {
            // Continuous silence padding on both inputs so idle loopback never freezes the video pipeline
            args.push("-filter_complex".to_string());
            args.push("[0:a]aresample=async=1000:first_pts=0,apad[a1];[1:a]aresample=async=1000:first_pts=0,apad[a2];[a1][a2]amix=inputs=2:duration=first:dropout_transition=0[aout]".to_string());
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

/// Construct FFmpeg argument list for pure audio recording
pub fn build_audio_recording_args(
    options: &AudioRecordOptions,
    output_file: &str,
) -> Vec<String> {
    let mut args = Vec::new();
    args.push("-y".to_string());
    push_log_args(&mut args);

    let mic_name = get_default_mic_name();
    let speaker_name = get_default_speaker_name();

    match options.audio_mode {
        AudioSourceMode::MicOnly => {
            args.push("-f".to_string());
            args.push("dshow".to_string());
            args.push("-i".to_string());
            args.push(format!("audio={}", mic_name));
        }
        AudioSourceMode::SpeakerOnly => {
            args.push("-f".to_string());
            args.push("dshow".to_string());
            args.push("-i".to_string());
            args.push(format!("audio={}", speaker_name));
        }
        AudioSourceMode::BothMixed => {
            args.push("-f".to_string());
            args.push("dshow".to_string());
            args.push("-i".to_string());
            args.push(format!("audio={}", speaker_name));

            args.push("-f".to_string());
            args.push("dshow".to_string());
            args.push("-i".to_string());
            args.push(format!("audio={}", mic_name));

            args.push("-filter_complex".to_string());
            args.push("[0:a][1:a]amix=inputs=2:duration=first:dropout_transition=2[aout]".to_string());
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
