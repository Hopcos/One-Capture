use serde::{Deserialize, Serialize};
use std::process::Command;
use std::sync::Mutex;
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AudioDevice {
    pub id: String,
    pub name: String,
    pub is_default: bool,
    pub is_input: bool,
}

/// DirectShow devices that capture what the PC is playing rather than a physical microphone:
/// virtual capturers, loopback devices and the sound card's "Stereo Mix".
pub fn is_system_loopback_name(name: &str) -> bool {
    let n = name.to_lowercase();
    n.contains("capturer")
        || n.contains("loopback")
        || n.contains("stereo mix")
        || n.contains("what u hear")
        || n.contains("what you hear")
        || n.contains("wave out mix")
        || n.contains("立体声混音")
        || n.contains("混音")
        || n.contains("扬声器")
}

type DshowDevices = Option<(Vec<AudioDevice>, Vec<AudioDevice>)>;

/// Enumerating spawns ffmpeg (~0.3s); a recording start asks several times, so cache briefly.
fn enumerate_dshow_audio() -> DshowDevices {
    static CACHE: Mutex<Option<(Instant, DshowDevices)>> = Mutex::new(None);
    const TTL: Duration = Duration::from_secs(5);

    if let Ok(guard) = CACHE.lock() {
        if let Some((at, cached)) = guard.as_ref() {
            if at.elapsed() < TTL {
                return cached.clone();
            }
        }
    }
    let fresh = enumerate_dshow_audio_uncached();
    if let Ok(mut guard) = CACHE.lock() {
        *guard = Some((Instant::now(), fresh.clone()));
    }
    fresh
}

/// Query DirectShow audio devices via ffmpeg and split them into (microphones, system loopback).
/// Returns `None` if ffmpeg could not be run at all, so callers can tell "no devices" apart
/// from "could not enumerate".
fn enumerate_dshow_audio_uncached() -> Option<(Vec<AudioDevice>, Vec<AudioDevice>)> {
    let ffmpeg = crate::recorder::find_ffmpeg_binary().ok()?;
    let mut cmd = Command::new(ffmpeg);
    cmd.args(["-hide_banner", "-list_devices", "true", "-f", "dshow", "-i", "dummy"]);

    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x08000000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }

    let output = cmd.output().ok()?;
    let stderr = String::from_utf8_lossy(&output.stderr);

    let mut inputs = Vec::new();
    let mut outputs = Vec::new();
    for line in stderr.lines() {
        if let Some(idx) = line.find("\" (audio)") {
            if let Some(start) = line[..idx].rfind('"') {
                let dev_name = line[start + 1..idx].to_string();
                let is_capturer = is_system_loopback_name(&dev_name);

                if is_capturer {
                    outputs.push(AudioDevice {
                        id: dev_name.clone(),
                        name: format!("{} (系统声音)", dev_name),
                        is_default: outputs.is_empty(),
                        is_input: false,
                    });
                } else {
                    inputs.push(AudioDevice {
                        id: dev_name.clone(),
                        name: format!("{} (麦克风)", dev_name),
                        is_default: inputs.is_empty(),
                        is_input: true,
                    });
                }
            }
        }
    }
    Some((inputs, outputs))
}

/// Enumerate available system audio capture devices via ffmpeg dshow or fallback
pub fn list_audio_devices() -> (Vec<AudioDevice>, Vec<AudioDevice>) {
    let (mut inputs, mut outputs) = enumerate_dshow_audio().unwrap_or_default();

    if inputs.is_empty() {
        inputs.push(AudioDevice {
            id: "麦克风阵列 (适用于数字麦克风的英特尔® 智音技术)".to_string(),
            name: "默认麦克风 (Default Microphone)".to_string(),
            is_default: true,
            is_input: true,
        });
    }

    if outputs.is_empty() {
        outputs.push(AudioDevice {
            id: "virtual-audio-capturer".to_string(),
            name: "系统扬声器 (System Loopback)".to_string(),
            is_default: true,
            is_input: false,
        });
    }

    (inputs, outputs)
}

/// Which audio sources are really present on this machine.
/// Each field is `None` when it could not be determined (ffmpeg failed to enumerate),
/// in which case callers should keep the requested mode and let ffmpeg decide.
pub struct AudioAvailability {
    pub mic: Option<bool>,
    pub loopback: Option<bool>,
}

pub fn detect_audio_availability() -> AudioAvailability {
    match enumerate_dshow_audio() {
        Some((inputs, outputs)) => AudioAvailability {
            mic: Some(!inputs.is_empty()),
            loopback: Some(!outputs.is_empty()),
        },
        None => AudioAvailability { mic: None, loopback: None },
    }
}

/// Helper to get the best available microphone device name
pub fn get_default_mic_name() -> String {
    let (inputs, _) = list_audio_devices();
    inputs.first().map(|d| d.id.clone()).unwrap_or_else(|| "virtual-audio-capturer".to_string())
}

/// Helper to get the best available system loopback audio device name
pub fn get_default_speaker_name() -> String {
    let (_, outputs) = list_audio_devices();
    outputs.first().map(|d| d.id.clone()).unwrap_or_else(|| "virtual-audio-capturer".to_string())
}
