//! # sph-audio
//!
//! Audio I/O for SweepSpot.
//!
//! * [`list_devices`] / [`suggest_microphone`]: device discovery (UMIK-1/2 auto-detected).
//! * [`output_format`]: the sample rate / channel count a measurement will run at.
//! * [`play_and_record`]: play a [`sph_core::plan::Program`] on the output device while
//!   recording the microphone, on independent clocks (the analysis corrects the drift).
//! * [`InputMeter`] / [`Monitor`]: live input level (peak, RMS, A/C weighting, clipping).
//! * Built-in **demo** devices (stereo and 5.1) that run the same workflow against a
//!   physically simulated room ([`demo`]), whose speakers can be moved between runs.
//! * [`media`]: pause other players (Spotify, browsers, …) while measuring, resume them after.
//!
//! Streams are created, run and dropped on the calling thread; run it on a worker thread.

pub mod demo;
mod devices;
mod engine;
pub mod media;
mod meter;

pub use devices::{
    find_device, is_demo_id, list_devices, output_format, suggest_microphone, DeviceInfo, OutputFormat, DEMO_ID,
    DEMO_STEREO_SUB_ID, DEMO_SURROUND_ID,
};
pub use engine::{play_and_record, play_and_record_with, Capture, RunOptions};
pub use meter::{InputMeter, MeterReading, Monitor, CLIP_LEVEL};

#[derive(Debug, thiserror::Error)]
pub enum AudioError {
    #[error("audio device not found ({0}). It may have been unplugged: refresh the device list.")]
    DeviceNotFound(String),
    #[error("audio error: {0}")]
    Backend(String),
    #[error("the device uses a sample format this app can't handle ({0})")]
    UnsupportedFormat(String),
    #[error("cancelled")]
    Cancelled,
    #[error("the microphone is not delivering audio. Check it is plugged in and not used exclusively by another app.")]
    NoInputData,
    #[error("the measurement did not finish in time (audio device stalled?)")]
    Timeout,
    #[error("the demo microphone and the demo speakers must be selected together")]
    DemoMismatch,
    #[error("the output device has only {available} channel(s), but channel {requested} was requested")]
    NotEnoughChannels { requested: usize, available: usize },
}

impl From<cpal::Error> for AudioError {
    fn from(e: cpal::Error) -> Self {
        AudioError::Backend(e.to_string())
    }
}
