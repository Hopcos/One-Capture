pub mod encoder;
pub mod pipeline;
pub mod timer;

pub use encoder::{
    find_ffmpeg_binary, resolve_audio_mode, AudioFormat, AudioNotice, AudioRecordOptions,
    VideoCodec, VideoFormat, VideoRecordOptions,
};
pub use pipeline::{ActiveRecording, RecorderPipeline, StartedRecording};
pub use timer::{RecordingStatus, RecordingTimer};
