//! Live input level metering.
//!
//! [`InputMeter`] accumulates peak, RMS and frequency-weighted RMS of whatever the
//! microphone delivers; the UI drains it ~30 times a second with [`InputMeter::take`].
//! It is fed from three places so the meter never goes dark:
//!
//! * [`Monitor`]: a lightweight input-only stream that runs while the app is idle,
//! * [`crate::play_and_record_with`]: the recording stream of a measurement / level check,
//! * the demo device (simulated noise floor, then the simulated recording).
//!
//! The audio callback only ever `try_lock`s, so it never blocks on the UI.

use crate::devices::{choose_input_config, find_device, DEMO_ID, DEMO_RATE};
use crate::AudioError;
use cpal::traits::{DeviceTrait, StreamTrait};
use cpal::{FromSample, Sample, SampleFormat, SizedSample};
use sph_core::level::{Weighting, WeightingFilter};
use sph_core::rng::Rng;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

/// A sample at or above this magnitude counts as clipping (≈ −0.1 dBFS).
pub const CLIP_LEVEL: f32 = 0.989;

/// What the meter saw since the previous [`InputMeter::take`].
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct MeterReading {
    /// Number of frames accumulated (0 = no data arrived).
    pub frames: usize,
    /// Mean square of the raw signal (full-scale sine = 0.5).
    pub mean_square: f64,
    /// Mean square after the selected frequency weighting.
    pub weighted_mean_square: f64,
    /// Largest |sample|.
    pub peak: f32,
    /// Number of clipped samples.
    pub clipped: usize,
    pub sample_rate: f64,
}

struct Acc {
    reading: MeterReading,
    sum: f64,
    wsum: f64,
    filter: WeightingFilter,
    filter_fs: f64,
    weighting: Weighting,
    error: Option<String>,
}

/// Shared, thread-safe level meter.
pub struct InputMeter {
    acc: Mutex<Acc>,
}

impl Default for InputMeter {
    fn default() -> Self {
        Self::new()
    }
}

impl InputMeter {
    pub fn new() -> Self {
        Self {
            acc: Mutex::new(Acc {
                reading: MeterReading::default(),
                sum: 0.0,
                wsum: 0.0,
                filter: WeightingFilter::new(Weighting::Z, 48_000.0),
                filter_fs: 48_000.0,
                weighting: Weighting::Z,
                error: None,
            }),
        }
    }

    /// Choose the frequency weighting of `weighted_mean_square`.
    pub fn set_weighting(&self, w: Weighting) {
        if let Ok(mut a) = self.acc.lock() {
            if a.weighting != w {
                a.weighting = w;
                a.filter = WeightingFilter::new(w, a.filter_fs);
            }
        }
    }

    /// Add mono samples at `fs`. Never blocks: drops the block if the UI holds the lock.
    pub fn feed(&self, samples: impl Iterator<Item = f32>, fs: f64) {
        let Ok(mut a) = self.acc.try_lock() else { return };
        if (a.filter_fs - fs).abs() > 0.5 {
            a.filter_fs = fs;
            a.filter = WeightingFilter::new(a.weighting, fs);
        }
        let (mut sum, mut wsum, mut peak, mut clipped, mut n) = (0.0f64, 0.0f64, a.reading.peak, 0usize, 0usize);
        for v in samples {
            let x = v as f64;
            sum += x * x;
            let y = a.filter.tick(x);
            wsum += y * y;
            let m = v.abs();
            if m > peak {
                peak = m;
            }
            if m >= CLIP_LEVEL {
                clipped += 1;
            }
            n += 1;
        }
        a.sum += sum;
        a.wsum += wsum;
        a.reading.frames += n;
        a.reading.peak = peak;
        a.reading.clipped += clipped;
        a.reading.sample_rate = fs;
    }

    /// Record a stream error (shown by the UI).
    pub fn set_error(&self, e: Option<String>) {
        if let Ok(mut a) = self.acc.lock() {
            a.error = e;
        }
    }

    pub fn error(&self) -> Option<String> {
        self.acc.lock().ok().and_then(|a| a.error.clone())
    }

    /// Drain the accumulated reading.
    pub fn take(&self) -> MeterReading {
        let Ok(mut a) = self.acc.lock() else { return MeterReading::default() };
        let mut r = a.reading;
        if r.frames > 0 {
            r.mean_square = a.sum / r.frames as f64;
            r.weighted_mean_square = a.wsum / r.frames as f64;
        }
        a.reading = MeterReading { sample_rate: r.sample_rate, ..Default::default() };
        a.sum = 0.0;
        a.wsum = 0.0;
        r
    }
}

/// An input-only stream that feeds an [`InputMeter`] while no measurement runs.
///
/// The stream lives on its own thread (cpal streams are not `Send` on every platform);
/// dropping the `Monitor` stops it and waits for the thread.
pub struct Monitor {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Monitor {
    pub fn start(input_id: &str, meter: Arc<InputMeter>) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let id = input_id.to_string();
        let st = stop.clone();
        let thread = std::thread::Builder::new()
            .name("sph-input-monitor".into())
            .spawn(move || {
                meter.set_error(None);
                let result = if id == DEMO_ID { run_demo(&meter, &st) } else { run_device(&id, &meter, &st) };
                if let Err(e) = result {
                    meter.set_error(Some(e.to_string()));
                }
            })
            .ok();
        Self { stop, thread }
    }
}

impl Drop for Monitor {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

fn run_device(id: &str, meter: &Arc<InputMeter>, stop: &AtomicBool) -> Result<(), AudioError> {
    let dev = find_device(id)?;
    let cfg = choose_input_config(&dev, 48_000)?;
    let failed = Arc::new(Mutex::new(None::<String>));
    let stream = build_monitor(&dev, &cfg, meter.clone(), failed.clone())?;
    stream.play()?;
    while !stop.load(Ordering::Relaxed) {
        if let Some(msg) = failed.lock().ok().and_then(|f| f.clone()) {
            return Err(AudioError::Backend(msg));
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    Ok(())
}

/// The demo microphone's quiet room: pink-ish noise around −75 dBFS.
fn run_demo(meter: &Arc<InputMeter>, stop: &AtomicBool) -> Result<(), AudioError> {
    let mut rng = Rng::new(0x00F1_00D5);
    let fs = DEMO_RATE as f64;
    let block = (fs * 0.02) as usize;
    let mut lp = 0.0f64;
    let mut drift = 0.0f64;
    while !stop.load(Ordering::Relaxed) {
        drift = (drift + rng.range(-0.08, 0.08)).clamp(-1.0, 1.0);
        let g = 10f64.powf((-72.0 + 3.0 * drift) / 20.0) * 2.5;
        let samples: Vec<f32> = (0..block)
            .map(|_| {
                lp = 0.97 * lp + 0.03 * rng.gaussian();
                ((lp * 4.0 + 0.15 * rng.gaussian()) * g) as f32
            })
            .collect();
        meter.feed(samples.into_iter(), fs);
        std::thread::sleep(Duration::from_millis(20));
    }
    Ok(())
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

fn build_monitor(
    dev: &cpal::Device,
    cfg: &cpal::SupportedStreamConfig,
    meter: Arc<InputMeter>,
    failed: Arc<Mutex<Option<String>>>,
) -> Result<cpal::Stream, AudioError> {
    with_sample_type!(cfg.sample_format(), build_monitor_typed, (dev, cfg.config(), meter, failed))
}

fn build_monitor_typed<T>(
    dev: &cpal::Device,
    config: cpal::StreamConfig,
    meter: Arc<InputMeter>,
    failed: Arc<Mutex<Option<String>>>,
) -> Result<cpal::Stream, AudioError>
where
    T: SizedSample + Send + 'static,
    f32: FromSample<T>,
{
    let channels = (config.channels as usize).max(1);
    let fs = config.sample_rate as f64;
    let stream = dev.build_input_stream::<T, _, _>(
        config,
        move |data: &[T], _: &cpal::InputCallbackInfo| {
            meter.feed(data.iter().step_by(channels).map(|v| <f32 as Sample>::from_sample(*v)), fs);
        },
        move |e: cpal::Error| {
            if !matches!(e.kind(), cpal::ErrorKind::Xrun | cpal::ErrorKind::RealtimeDenied) {
                if let Ok(mut f) = failed.lock() {
                    f.get_or_insert_with(|| e.to_string());
                }
            }
        },
        Some(Duration::from_secs(5)),
    )?;
    Ok(stream)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn meter_accumulates_and_resets() {
        let m = InputMeter::new();
        let sine: Vec<f32> = (0..4800).map(|i| (i as f32 * 0.13).sin() * 0.5).collect();
        m.feed(sine.iter().copied(), 48_000.0);
        let r = m.take();
        assert_eq!(r.frames, 4800);
        assert!((r.mean_square - 0.125).abs() < 0.005, "{}", r.mean_square);
        assert!((r.peak - 0.5).abs() < 0.01);
        assert_eq!(r.clipped, 0);
        m.feed([1.0f32, -1.0, 0.0].into_iter(), 48_000.0);
        let r = m.take();
        assert_eq!(r.clipped, 2);
        assert_eq!(m.take().frames, 0);
    }
}
