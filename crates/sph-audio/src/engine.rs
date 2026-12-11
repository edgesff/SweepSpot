//! Synchronous play-and-record with cpal.
//!
//! The input stream starts first (so nothing is missed), then the output stream plays the
//! program. Input samples travel through a lock-free ring buffer (rtrb) to this thread.
//! Recording continues for a while after playback ends to cover output/input latency and
//! the room's decay. No attempt is made to align the two streams in time here: the
//! analysis finds the latency and the clock drift from the recording itself.

use crate::devices::{choose_input_config, choose_output_config, find_device, is_demo_id, DEMO_ID};
use crate::meter::InputMeter;
use crate::{demo, AudioError};
use cpal::traits::{DeviceTrait, StreamTrait};
use cpal::{FromSample, Sample, SampleFormat, SizedSample};
use sph_core::plan::Program;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// What the microphone recorded (mono: first input channel).
#[derive(Clone, Debug)]
pub struct Capture {
    pub samples: Vec<f32>,
    pub input_rate: f64,
    /// Number of buffer under/overruns reported by the backend.
    pub xruns: usize,
    /// True if the recording ring buffer overflowed (samples were lost).
    pub overflowed: bool,
}

/// Extra recording after playback finished (latency + room decay margin).
const POST_ROLL_S: f64 = 1.5;
const BUILD_TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Default)]
struct Status {
    out_pos: AtomicUsize,
    in_frames: AtomicUsize,
    xruns: AtomicUsize,
    overflow: AtomicBool,
    fatal: Mutex<Option<String>>,
}

impl Status {
    fn on_error(&self, e: cpal::Error) {
        match e.kind() {
            cpal::ErrorKind::Xrun => {
                self.xruns.fetch_add(1, Ordering::Relaxed);
            }
            cpal::ErrorKind::RealtimeDenied | cpal::ErrorKind::DeviceChanged => {}
            _ => {
                if let Ok(mut f) = self.fatal.lock() {
                    f.get_or_insert_with(|| e.to_string());
                }
            }
        }
    }
}

/// Extra options for [`play_and_record_with`].
#[derive(Clone, Default)]
pub struct RunOptions {
    /// Also feed everything the microphone records into this level meter.
    pub meter: Option<Arc<InputMeter>>,
    /// Demo device only: play back in real time (for the level check) instead of quickly.
    pub demo_realtime: bool,
}

/// Play `program` on `output_id` while recording `input_id`.
///
/// `progress` receives values in 0..=1. Set `cancel` to abort.
pub fn play_and_record(
    input_id: &str,
    output_id: &str,
    program: Arc<Program>,
    progress: &mut dyn FnMut(f32),
    cancel: &AtomicBool,
) -> Result<Capture, AudioError> {
    play_and_record_with(input_id, output_id, program, progress, cancel, &RunOptions::default())
}

/// [`play_and_record`] with a live level meter and other [`RunOptions`].
pub fn play_and_record_with(
    input_id: &str,
    output_id: &str,
    program: Arc<Program>,
    progress: &mut dyn FnMut(f32),
    cancel: &AtomicBool,
    options: &RunOptions,
) -> Result<Capture, AudioError> {
    let (in_demo, out_demo) = (input_id == DEMO_ID, is_demo_id(output_id));
    if in_demo || out_demo {
        if in_demo != out_demo {
            return Err(AudioError::DemoMismatch);
        }
        return demo::run(&program, output_id, progress, cancel, options);
    }

    let in_dev = find_device(input_id)?;
    let out_dev = find_device(output_id)?;
    let out_cfg = choose_output_config(&out_dev)?;
    if out_cfg.sample_rate() != program.fs {
        return Err(AudioError::Backend(format!(
            "the output device now runs at {} Hz (expected {} Hz); refresh devices and try again",
            out_cfg.sample_rate(),
            program.fs
        )));
    }
    let out_channels = out_cfg.channels() as usize;
    if let Some(max) = program.max_channel() {
        if max >= out_channels {
            return Err(AudioError::NotEnoughChannels { requested: max + 1, available: out_channels });
        }
    }
    let in_cfg = choose_input_config(&in_dev, program.fs)?;
    let in_rate = in_cfg.sample_rate();

    let status = Arc::new(Status::default());
    let (producer, mut consumer) = rtrb::RingBuffer::<f32>::new(in_rate as usize * 30);

    let in_stream = build_input(&in_dev, &in_cfg, producer, status.clone(), options.meter.clone())?;
    in_stream.play()?;

    let mut samples: Vec<f32> = Vec::with_capacity(((program.duration_s() + 4.0) * in_rate as f64) as usize);
    let mut drain = |samples: &mut Vec<f32>| {
        let n = consumer.slots();
        if n > 0 {
            if let Ok(chunk) = consumer.read_chunk(n) {
                let (a, b) = chunk.as_slices();
                samples.extend_from_slice(a);
                samples.extend_from_slice(b);
                chunk.commit_all();
            }
        }
    };

    // Wait until the microphone actually delivers data.
    let t0 = Instant::now();
    while status.in_frames.load(Ordering::Relaxed) == 0 {
        if cancel.load(Ordering::Relaxed) {
            return Err(AudioError::Cancelled);
        }
        if let Some(msg) = status.fatal.lock().ok().and_then(|f| f.clone()) {
            return Err(AudioError::Backend(msg));
        }
        if t0.elapsed() > Duration::from_secs(3) {
            return Err(AudioError::NoInputData);
        }
        std::thread::sleep(Duration::from_millis(5));
    }

    let out_stream = build_output(&out_dev, &out_cfg, program.clone(), status.clone())?;
    out_stream.play()?;

    let total = program.len();
    let post_frames = (POST_ROLL_S * in_rate as f64) as usize;
    let deadline = Instant::now() + Duration::from_secs_f64(program.duration_s() + 15.0);
    let mut finished_at: Option<usize> = None;
    loop {
        drain(&mut samples);
        if let Some(msg) = status.fatal.lock().ok().and_then(|f| f.clone()) {
            return Err(AudioError::Backend(msg));
        }
        if cancel.load(Ordering::Relaxed) {
            return Err(AudioError::Cancelled);
        }
        let pos = status.out_pos.load(Ordering::Relaxed);
        progress((pos as f32 / total.max(1) as f32).min(1.0) * 0.95);
        if pos >= total && finished_at.is_none() {
            finished_at = Some(samples.len());
        }
        if let Some(f) = finished_at {
            if samples.len() >= f + post_frames {
                break;
            }
        }
        if Instant::now() > deadline {
            return Err(AudioError::Timeout);
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    drop(out_stream);
    drop(in_stream);
    drain(&mut samples);
    progress(1.0);

    Ok(Capture {
        samples,
        input_rate: in_rate as f64,
        xruns: status.xruns.load(Ordering::Relaxed),
        overflowed: status.overflow.load(Ordering::Relaxed),
    })
}

macro_rules! with_sample_type {
    ($fmt:expr, $func:ident, ( $($arg:expr),* )) => {
        match $fmt {
            SampleFormat::F32 => $func::<f32>($($arg),*),
            SampleFormat::I16 => $func::<i16>($($arg),*),
            SampleFormat::I32 => $func::<i32>($($arg),*),
            SampleFormat::I24 => $func::<cpal::I24>($($arg),*),
            SampleFormat::U16 => $func::<u16>($($arg),*),
            SampleFormat::I8 => $func::<i8>($($arg),*),
            SampleFormat::U8 => $func::<u8>($($arg),*),
            SampleFormat::F64 => $func::<f64>($($arg),*),
            other => Err(AudioError::UnsupportedFormat(other.to_string())),
        }
    };
}

fn build_input(
    dev: &cpal::Device,
    cfg: &cpal::SupportedStreamConfig,
    producer: rtrb::Producer<f32>,
    status: Arc<Status>,
    meter: Option<Arc<InputMeter>>,
) -> Result<cpal::Stream, AudioError> {
    with_sample_type!(cfg.sample_format(), build_input_typed, (dev, cfg.config(), producer, status, meter))
}

fn build_input_typed<T>(
    dev: &cpal::Device,
    config: cpal::StreamConfig,
    mut producer: rtrb::Producer<f32>,
    status: Arc<Status>,
    meter: Option<Arc<InputMeter>>,
) -> Result<cpal::Stream, AudioError>
where
    T: SizedSample + Send + 'static,
    f32: FromSample<T>,
{
    let channels = (config.channels as usize).max(1);
    let fs = config.sample_rate as f64;
    let st = status.clone();
    let stream = dev.build_input_stream::<T, _, _>(
        config,
        move |data: &[T], _: &cpal::InputCallbackInfo| {
            let frames = data.len() / channels;
            for f in 0..frames {
                let v = <f32 as Sample>::from_sample(data[f * channels]);
                if producer.push(v).is_err() {
                    status.overflow.store(true, Ordering::Relaxed);
                    break;
                }
            }
            status.in_frames.fetch_add(frames, Ordering::Relaxed);
            if let Some(m) = &meter {
                m.feed(data.iter().step_by(channels).map(|v| <f32 as Sample>::from_sample(*v)), fs);
            }
        },
        move |e| st.on_error(e),
        Some(BUILD_TIMEOUT),
    )?;
    Ok(stream)
}

fn build_output(
    dev: &cpal::Device,
    cfg: &cpal::SupportedStreamConfig,
    program: Arc<Program>,
    status: Arc<Status>,
) -> Result<cpal::Stream, AudioError> {
    with_sample_type!(cfg.sample_format(), build_output_typed, (dev, cfg.config(), program, status))
}

fn build_output_typed<T>(
    dev: &cpal::Device,
    config: cpal::StreamConfig,
    program: Arc<Program>,
    status: Arc<Status>,
) -> Result<cpal::Stream, AudioError>
where
    T: SizedSample + FromSample<f32> + Send + 'static,
{
    let channels = (config.channels as usize).max(1);
    let st = status.clone();
    let mut pos = 0usize;
    let mut cursor = 0usize;
    let stream = dev.build_output_stream::<T, _, _>(
        config,
        move |data: &mut [T], _: &cpal::OutputCallbackInfo| {
            for frame in data.chunks_mut(channels) {
                frame.fill(T::EQUILIBRIUM);
                if let Some((ch, v)) = program.sample_at(pos, &mut cursor) {
                    if ch < frame.len() {
                        frame[ch] = T::from_sample(v);
                    }
                }
                pos += 1;
            }
            status.out_pos.store(pos, Ordering::Relaxed);
        },
        move |e| st.on_error(e),
        Some(BUILD_TIMEOUT),
    )?;
    Ok(stream)
}
