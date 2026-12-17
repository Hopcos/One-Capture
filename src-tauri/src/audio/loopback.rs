//! Native WASAPI loopback capture ("what you hear").
//!
//! ffmpeg has no WASAPI input and DirectShow only exposes a loopback device when the user has
//! enabled "Stereo Mix" or installed a virtual capturer. Instead we capture the default render
//! endpoint ourselves with cpal (an output device opened as input enables WASAPI loopback) and
//! feed raw stereo f32 PCM to ffmpeg over a local TCP socket (`-f f32le -i tcp://127.0.0.1:PORT`).
//!
//! WASAPI loopback delivers *nothing* while the system is silent, so the feeder thread paces the
//! stream against the wall clock and writes zeros for silent stretches. Without that the audio
//! track would stall and desync from the video.

use std::collections::VecDeque;
use std::io::Write;
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{SampleFormat, SizedSample};

/// How ffmpeg should read the feed. Channels are always 2 (we downmix/upmix ourselves).
#[derive(Debug, Clone, Copy)]
pub struct LoopbackFeed {
    pub port: u16,
    pub sample_rate: u32,
}

/// Interleaved stereo f32 samples shared between the audio callback and the feeder thread.
type Ring = Arc<Mutex<VecDeque<f32>>>;

/// Keep at most this many seconds buffered before ffmpeg has connected / if the writer stalls.
const MAX_BUFFERED_SECS: usize = 5;
/// How long to wait for ffmpeg to connect to the feed.
const ACCEPT_TIMEOUT: Duration = Duration::from_secs(20);
const TICK: Duration = Duration::from_millis(10);

pub struct LoopbackCapture {
    pub feed: LoopbackFeed,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl LoopbackCapture {
    /// Start capturing the default output device. Returns once the capture stream is running and
    /// the local socket is listening, so `feed` can be put on the ffmpeg command line.
    pub fn start() -> Result<Self, String> {
        let listener = TcpListener::bind("127.0.0.1:0")
            .map_err(|e| format!("loopback: cannot open local socket: {}", e))?;
        let port = listener
            .local_addr()
            .map_err(|e| format!("loopback: {}", e))?
            .port();

        let stop = Arc::new(AtomicBool::new(false));
        let (init_tx, init_rx) = mpsc::channel::<Result<u32, String>>();

        let thread_stop = stop.clone();
        let thread = thread::Builder::new()
            .name("loopback-capture".into())
            .spawn(move || run(listener, thread_stop, init_tx))
            .map_err(|e| format!("loopback: cannot start capture thread: {}", e))?;

        match init_rx.recv_timeout(Duration::from_secs(5)) {
            Ok(Ok(sample_rate)) => Ok(Self {
                feed: LoopbackFeed { port, sample_rate },
                stop,
                thread: Some(thread),
            }),
            Ok(Err(e)) => {
                stop.store(true, Ordering::SeqCst);
                let _ = thread.join();
                Err(e)
            }
            Err(_) => {
                stop.store(true, Ordering::SeqCst);
                Err("loopback: timed out opening the output device".to_string())
            }
        }
    }

    pub fn stop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

impl Drop for LoopbackCapture {
    fn drop(&mut self) {
        self.stop();
    }
}

/// A running cpal stream plus a flag the error callback raises when the device goes away
/// (e.g. headphones plugged in and the default output switched).
struct CaptureStream {
    _stream: cpal::Stream,
    broken: Arc<AtomicBool>,
}

fn build_stream(ring: &Ring, expect_rate: Option<u32>) -> Result<(CaptureStream, u32), String> {
    let host = cpal::default_host();
    let device = host
        .default_output_device()
        .ok_or_else(|| "loopback: no default output device".to_string())?;
    let config = device
        .default_output_config()
        .map_err(|e| format!("loopback: cannot query output format: {}", e))?;

    let rate = config.sample_rate();
    if let Some(expected) = expect_rate {
        if rate != expected {
            return Err(format!(
                "loopback: new output device runs at {} Hz, recording was started at {} Hz",
                rate, expected
            ));
        }
    }
    let channels = config.channels() as usize;
    let format = config.sample_format();
    let stream_config = config.config();

    let broken = Arc::new(AtomicBool::new(false));
    let err_flag = broken.clone();
    let err_cb = move |e: cpal::Error| {
        // Xrun (buffer under/overrun) is routine on a loopback stream and recovers by itself;
        // only a lost or invalidated device needs the stream to be rebuilt.
        match e.kind() {
            cpal::ErrorKind::DeviceNotAvailable | cpal::ErrorKind::StreamInvalidated => {
                eprintln!("[loopback] stream lost: {}", e);
                err_flag.store(true, Ordering::SeqCst);
            }
            _ => eprintln!("[loopback] stream warning: {}", e),
        }
    };

    let cap = rate as usize * 2 * MAX_BUFFERED_SECS;
    let stream = match format {
        SampleFormat::F32 => {
            device.build_input_stream(stream_config, make_cb::<f32>(ring.clone(), channels, cap), err_cb, None)
        }
        SampleFormat::I16 => {
            device.build_input_stream(stream_config, make_cb::<i16>(ring.clone(), channels, cap), err_cb, None)
        }
        SampleFormat::I32 => {
            device.build_input_stream(stream_config, make_cb::<i32>(ring.clone(), channels, cap), err_cb, None)
        }
        other => return Err(format!("loopback: unsupported sample format {:?}", other)),
    }
    .map_err(|e| format!("loopback: cannot open output device for capture: {}", e))?;

    stream
        .play()
        .map_err(|e| format!("loopback: cannot start capture: {}", e))?;

    Ok((CaptureStream { _stream: stream, broken }, rate))
}

/// Audio callback: convert whatever the device gives us into interleaved stereo f32.
fn make_cb<T>(ring: Ring, channels: usize, cap: usize) -> impl FnMut(&[T], &cpal::InputCallbackInfo) + Send + 'static
where
    T: SizedSample + Send + 'static,
    f32: cpal::FromSample<T>,
{
    move |data: &[T], _| {
        let Ok(mut q) = ring.lock() else { return };
        for frame in data.chunks(channels.max(1)) {
            let l = cpal::Sample::to_sample::<f32>(frame[0]);
            let r = if frame.len() > 1 {
                cpal::Sample::to_sample::<f32>(frame[1])
            } else {
                l
            };
            q.push_back(l);
            q.push_back(r);
        }
        let excess = q.len().saturating_sub(cap);
        if excess > 0 {
            q.drain(..excess);
        }
    }
}

fn write_samples(conn: &mut TcpStream, samples: &[f32]) -> std::io::Result<()> {
    let mut bytes = Vec::with_capacity(samples.len() * 4);
    for s in samples {
        bytes.extend_from_slice(&s.to_le_bytes());
    }
    conn.write_all(&bytes)
}

fn run(listener: TcpListener, stop: Arc<AtomicBool>, init_tx: mpsc::Sender<Result<u32, String>>) {
    let ring: Ring = Arc::new(Mutex::new(VecDeque::new()));

    let (mut capture, rate) = match build_stream(&ring, None) {
        Ok(v) => v,
        Err(e) => {
            let _ = init_tx.send(Err(e));
            return;
        }
    };
    let _ = init_tx.send(Ok(rate));

    // Wait for ffmpeg to connect
    if listener.set_nonblocking(true).is_err() {
        return;
    }
    let accept_start = Instant::now();
    let mut conn = loop {
        if stop.load(Ordering::SeqCst) || accept_start.elapsed() > ACCEPT_TIMEOUT {
            return;
        }
        match listener.accept() {
            Ok((c, _)) => break c,
            Err(_) => thread::sleep(Duration::from_millis(20)),
        }
    };
    let _ = conn.set_nonblocking(false);
    let _ = conn.set_nodelay(true);
    let _ = conn.set_write_timeout(Some(Duration::from_secs(2)));

    // Anything captured before ffmpeg connected is stale; start the timeline fresh.
    if let Ok(mut q) = ring.lock() {
        q.clear();
    }
    let start = Instant::now();
    let rate_f = rate as f64;
    let mut written: u64 = 0; // stereo frames sent so far
    let silence_threshold = (rate / 20) as u64; // 50 ms with no data => treat as silence
    let silence_margin = (rate / 50) as u64; // stay 20 ms behind the clock to avoid overlapping real data
    let mut last_rebuild_try = Instant::now();

    while !stop.load(Ordering::SeqCst) {
        thread::sleep(TICK);

        // Default output device changed / went away: try to follow it (same sample rate only),
        // keep feeding silence meanwhile so the recording stays in sync.
        if capture.broken.load(Ordering::SeqCst) && last_rebuild_try.elapsed() > Duration::from_secs(1) {
            last_rebuild_try = Instant::now();
            match build_stream(&ring, Some(rate)) {
                Ok((c, _)) => {
                    eprintln!("[loopback] re-attached to the new default output device");
                    capture = c;
                }
                Err(e) => eprintln!("[loopback] {}", e),
            }
        }

        let chunk: Vec<f32> = match ring.lock() {
            Ok(mut q) => q.drain(..).collect(),
            Err(_) => break,
        };

        let expected = (start.elapsed().as_secs_f64() * rate_f) as u64;

        let result = if !chunk.is_empty() {
            written += (chunk.len() / 2) as u64;
            write_samples(&mut conn, &chunk)
        } else if written + silence_threshold < expected {
            let fill = expected - silence_margin - written;
            written += fill;
            write_samples(&mut conn, &vec![0.0f32; fill as usize * 2])
        } else {
            Ok(())
        };

        if let Err(e) = result {
            // ffmpeg closed the connection (recording finished) or stopped reading
            eprintln!("[loopback] feed ended: {}", e);
            break;
        }
    }
    drop(capture);
}
