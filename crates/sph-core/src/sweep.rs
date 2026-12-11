//! Exponential (logarithmic) sine sweep generation.
//!
//! Uses the *synchronized* swept-sine of Novak, Simon & Lotton (JAES 63(10), 2015,
//! doi:10.17743/jaes.2015.0071): the sweep rate `L` is rounded so that `f1 * L` is an
//! integer, which keeps the harmonic distortion products phase-synchronized. That isn't
//! needed for positioning, but it costs nothing and makes later distortion analysis possible.
//!
//! `x(t) = sin(2π f1 L (exp(t / L) - 1))`, `0 <= t < L ln(f2 / f1)`.

use crate::window::{fade_in, fade_out};
use std::f64::consts::PI;

/// User-facing sweep parameters.
#[derive(Clone, Debug, PartialEq)]
pub struct SweepSpec {
    /// Start frequency in Hz.
    pub f_start: f64,
    /// End frequency in Hz (clamped to 0.45 × sample rate).
    pub f_end: f64,
    /// Requested duration in seconds (the synchronized sweep rounds it slightly).
    pub duration_s: f64,
    /// Raised-cosine fade-in length in seconds.
    pub fade_in_s: f64,
    /// Raised-cosine fade-out length in seconds.
    pub fade_out_s: f64,
}

impl Default for SweepSpec {
    fn default() -> Self {
        Self { f_start: 10.0, f_end: 20_000.0, duration_s: 3.0, fade_in_s: 0.02, fade_out_s: 0.01 }
    }
}

/// A generated sweep at a given sample rate (unit peak amplitude).
#[derive(Clone, Debug)]
pub struct Sweep {
    pub samples: Vec<f64>,
    pub fs: f64,
    pub f_start: f64,
    pub f_end: f64,
    /// Sweep rate constant `L` in seconds (time per factor-of-e in frequency).
    pub rate: f64,
}

impl Sweep {
    /// Generate a synchronized exponential sweep.
    pub fn synchronized(spec: &SweepSpec, fs: f64) -> Self {
        let f1 = spec.f_start.max(1.0);
        let f2 = spec.f_end.min(0.45 * fs).max(f1 * 2.0);
        let ln = (f2 / f1).ln();
        let rate = (f1 * spec.duration_s / ln).round().max(1.0) / f1;
        let duration = rate * ln;
        let n = (duration * fs).round() as usize;
        let mut samples: Vec<f64> = (0..n)
            .map(|i| {
                let t = i as f64 / fs;
                (2.0 * PI * f1 * rate * ((t / rate).exp() - 1.0)).sin()
            })
            .collect();
        fade_in(&mut samples, (spec.fade_in_s * fs) as usize);
        fade_out(&mut samples, (spec.fade_out_s * fs) as usize);
        Self { samples, fs, f_start: f1, f_end: f2, rate }
    }

    pub fn len(&self) -> usize {
        self.samples.len()
    }

    pub fn is_empty(&self) -> bool {
        self.samples.is_empty()
    }

    pub fn duration_s(&self) -> f64 {
        self.samples.len() as f64 / self.fs
    }

    /// Time (s) before the main impulse at which the k-th harmonic's response appears
    /// after deconvolution: `L ln(k)`.
    pub fn harmonic_advance_s(&self, k: u32) -> f64 {
        self.rate * (k as f64).ln()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn synchronized_rate_is_integer_cycles() {
        let s = Sweep::synchronized(&SweepSpec::default(), 48_000.0);
        let cycles = s.f_start * s.rate;
        assert!((cycles - cycles.round()).abs() < 1e-9);
        assert!((s.duration_s() - 3.0).abs() < 0.3);
        assert!(s.samples.iter().all(|v| v.abs() <= 1.0));
    }

    #[test]
    fn end_frequency_clamped_to_sample_rate() {
        let spec = SweepSpec { f_end: 30_000.0, ..Default::default() };
        let s = Sweep::synchronized(&spec, 44_100.0);
        assert!(s.f_end <= 0.45 * 44_100.0 + 1e-9);
    }
}
