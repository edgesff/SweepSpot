//! # sph-core
//!
//! Measurement DSP for SweepSpot. This crate has no audio-I/O or GUI
//! dependencies, so everything in it can be unit-tested (and simulated) headless.
//!
//! Pipeline overview (see `docs/MEASUREMENT.md` in the repository for the full story):
//!
//! 1. [`plan::MeasurementPlan`] builds one continuous output *program*:
//!    `reference sweep → sweep per speaker → reference sweep again`.
//! 2. The audio layer plays it and records the USB microphone at the same time.
//! 3. [`analysis::analyze`] deconvolves the recording, locates every sweep, estimates the
//!    clock drift between the DAC and the USB mic from the two reference sweeps, corrects
//!    it by resampling, and extracts per-speaker impulse responses and relative delays.
//! 4. [`insights::build_report`] turns that into curves, metrics and plain-language hints,
//!    including a Harman/Olive-style preference estimate ([`preference`]).
//! 5. [`groupdelay`] provides group delay (total / minimum phase / excess) and a
//!    time–frequency map for the advanced timing views.
//!
//! Before measuring, [`planner`] predicts a layout's bass from a modal room model and
//! [`acoustics`] simulates the rest of the spectrum in 3D: reverberation, clarity and the
//! reflections off (and shadows of) the furniture, rugs and panels in the room.

pub mod acoustics;
pub mod analysis;
pub mod assess;
pub mod calibration;
pub mod chain;
pub mod channels;
pub mod codec;
pub mod crossover;
pub mod deconv;
pub mod fft;
pub mod filters;
pub mod groupdelay;
pub mod insights;
pub mod level;
pub mod linking;
pub(crate) mod modal2d;
pub(crate) mod modal_fem;
pub mod plan;
pub mod planner;
pub mod preference;
pub mod ranking;
pub mod resample;
pub mod response;
pub mod rng;
pub mod room;
pub mod score;
pub mod sim;
pub mod stereo_sub;
pub mod sum;
pub mod sweep;
pub mod timing;
pub mod units;
pub mod window;

/// Speed of sound in air at ~20 °C, in m/s.
pub const SPEED_OF_SOUND: f64 = 343.2;

/// Convert decibels to a linear amplitude factor.
#[inline]
pub fn db_to_lin(db: f64) -> f64 {
    10f64.powf(db / 20.0)
}

/// Convert a linear amplitude to decibels (floored at -300 dB).
#[inline]
pub fn lin_to_db(lin: f64) -> f64 {
    20.0 * lin.abs().max(1e-15).log10()
}
