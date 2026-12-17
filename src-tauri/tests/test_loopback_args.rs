use onecapture_lib::audio::{is_system_loopback_name, AudioSourceMode, LoopbackFeed};
use onecapture_lib::recorder::encoder::{
    build_audio_recording_args_with, build_screen_recording_args_with, AudioFormat,
    AudioRecordOptions, VideoCodec, VideoFormat, VideoRecordOptions,
};

const FEED: LoopbackFeed = LoopbackFeed { port: 5555, sample_rate: 48000 };

fn video_opts(mode: AudioSourceMode) -> VideoRecordOptions {
    VideoRecordOptions {
        format: VideoFormat::Mp4,
        codec: VideoCodec::Libx264,
        fps: 30,
        bitrate_kbps: 4000,
        region: None,
        audio_mode: mode,
        time_limit_seconds: None,
        output_path: None,
    }
}

fn pos(args: &[String], needle: &str) -> usize {
    args.iter().position(|a| a == needle).unwrap_or_else(|| panic!("{needle} not in {args:?}"))
}

#[test]
fn native_loopback_input_is_opened_last_in_mixed_screen_recording() {
    let args = build_screen_recording_args_with(&video_opts(AudioSourceMode::BothMixed), "o.mp4", Some(&FEED));

    // mic (dshow) -> gdigrab -> tcp feed, so the raw PCM stream starts in step with the video
    let dshow = pos(&args, "dshow");
    let gdigrab = pos(&args, "gdigrab");
    let tcp = args.iter().position(|a| a == "tcp://127.0.0.1:5555").expect("feed input");
    assert!(dshow < gdigrab && gdigrab < tcp);

    assert!(args.contains(&"f32le".to_string()));
    assert!(args.contains(&"48000".to_string()));
    // mic = 0, video = 1, system = 2
    assert!(args.contains(&"1:v".to_string()));
    let filter = &args[pos(&args, "-filter_complex") + 1];
    assert!(filter.contains("[2:a]") && filter.contains("[0:a]"));
    // amix halves every input; the filter must compensate and must not auto-normalize
    assert!(filter.contains("volume=2"));
    assert!(filter.contains("level=0"));
    assert!(args.contains(&"[aout]".to_string()));
}

#[test]
fn native_loopback_speaker_only_maps_feed_as_second_input() {
    let args = build_screen_recording_args_with(&video_opts(AudioSourceMode::SpeakerOnly), "o.mp4", Some(&FEED));
    assert!(args.contains(&"0:v".to_string()));
    assert!(args.contains(&"1:a".to_string()));
    assert!(!args.contains(&"dshow".to_string()));
}

#[test]
fn ffmpeg_9_rejects_thread_queue_size_as_input_option() {
    for mode in [AudioSourceMode::BothMixed, AudioSourceMode::MicOnly, AudioSourceMode::Mute] {
        let args = build_screen_recording_args_with(&video_opts(mode), "o.mp4", Some(&FEED));
        assert!(!args.contains(&"-thread_queue_size".to_string()));
    }
}

#[test]
fn audio_only_mixed_with_native_loopback_puts_feed_after_mic() {
    let opts = AudioRecordOptions {
        format: AudioFormat::Aac,
        bitrate_kbps: 192,
        sample_rate: 48000,
        audio_mode: AudioSourceMode::BothMixed,
        time_limit_seconds: None,
        output_path: None,
    };
    let args = build_audio_recording_args_with(&opts, "o.m4a", Some(&FEED));
    let dshow = pos(&args, "dshow");
    let tcp = args.iter().position(|a| a == "tcp://127.0.0.1:5555").expect("feed input");
    assert!(dshow < tcp);
    let filter = &args[pos(&args, "-filter_complex") + 1];
    assert!(filter.contains("[1:a]") && filter.contains("[0:a]"));
}

#[test]
fn stereo_mix_style_devices_count_as_system_sound_not_microphones() {
    for name in [
        "virtual-audio-capturer",
        "Stereo Mix (Realtek(R) Audio)",
        "立体声混音 (Realtek High Definition Audio)",
        "What U Hear (Sound Blaster)",
        "CABLE Output (Loopback)",
    ] {
        assert!(is_system_loopback_name(name), "{name}");
    }
    for name in [
        "Microphone Array (Intel® Smart Sound Technology for Digital Microphones)",
        "麦克风 (Realtek(R) Audio)",
        "Headset Microphone",
    ] {
        assert!(!is_system_loopback_name(name), "{name}");
    }
}
