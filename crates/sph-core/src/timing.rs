//! Sub-sample arrival-time estimation.
//!
//! The arrival time of an impulse response is taken as the maximum of its Hilbert envelope.
//! The envelope is computed on an 8×(by default) band-limited upsampled version of a short
//! segment around the coarse peak, then refined with parabolic interpolation. At 48 kHz this
//! resolves well below 1 µs on clean data (≈ 0.3 mm of path length).

use crate::fft::{ifft_complex, rfft};
use crate::window::tukey;
use rustfft::num_complex::Complex64;

/// Index of the largest |x| in `x[lo..hi]` (clamped). `None` if the range is empty.
pub fn abs_argmax(x: &[f64], lo: usize, hi: usize) -> Option<usize> {
    let hi = hi.min(x.len());
    if lo >= hi {
        return None;
    }
    let mut best = lo;
    let mut best_v = x[lo].abs();
    for (i, v) in x.iter().enumerate().take(hi).skip(lo + 1) {
        if v.abs() > best_v {
            best_v = v.abs();
            best = i;
        }
    }
    Some(best)
}

/// Hilbert envelope of `x`, band-limited upsampled by `upsample` (1 = no upsampling).
/// Output has `x.len() * upsample` samples; output index `j` is at input time `j / upsample`.
pub fn analytic_envelope(x: &[f64], upsample: usize) -> Vec<f64> {
    let upsample = upsample.max(1);
    if x.is_empty() {
        return Vec::new();
    }
    // Pad 2× to keep the circular wrap-around away from the data.
    let m = (x.len() * 2).next_power_of_two().max(4);
    let spec = rfft(x, m);
    let u = m * upsample;
    let mut z = vec![Complex64::new(0.0, 0.0); u];
    z[0] = spec[0];
    for k in 1..m / 2 {
        z[k] = spec[k] * 2.0;
    }
    z[m / 2] = spec[m / 2];
    ifft_complex(&mut z);
    let scale = 1.0 / m as f64;
    z.iter().take(x.len() * upsample).map(|c| c.norm() * scale).collect()
}

/// A refined peak: fractional sample position and envelope amplitude.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PeakEstimate {
    pub position: f64,
    pub amplitude: f64,
}

/// Vertex offset (in samples, within ±0.5) of the parabola through three equally spaced points.
pub fn parabolic_offset(a: f64, b: f64, c: f64) -> f64 {
    let d = a - 2.0 * b + c;
    if d.abs() < 1e-300 {
        0.0
    } else {
        (0.5 * (a - c) / d).clamp(-0.5, 0.5)
    }
}

/// Refine a coarse peak index to sub-sample precision using the upsampled Hilbert envelope
/// of `h[approx - half_width .. approx + half_width]`.
pub fn refine_peak(h: &[f64], approx: usize, half_width: usize, upsample: usize) -> PeakEstimate {
    let lo = approx.saturating_sub(half_width);
    let hi = (approx + half_width).min(h.len());
    if hi <= lo + 2 {
        return PeakEstimate { position: approx as f64, amplitude: h.get(approx).map_or(0.0, |v| v.abs()) };
    }
    let mut seg = h[lo..hi].to_vec();
    tukey(&mut seg, 0.1);
    let env = analytic_envelope(&seg, upsample);
    let (j, amp) = env.iter().enumerate().fold((0usize, 0.0f64), |acc, (i, &v)| if v > acc.1 { (i, v) } else { acc });
    let delta = if j > 0 && j + 1 < env.len() { parabolic_offset(env[j - 1], env[j], env[j + 1]) } else { 0.0 };
    PeakEstimate { position: lo as f64 + (j as f64 + delta) / upsample.max(1) as f64, amplitude: amp }
}

/// How far below the strongest envelope peak the direct sound may be and still be taken as
/// the first arrival, dB.
pub const FIRST_ARRIVAL_DB: f64 = -9.0;

/// Like [`refine_peak`], but returns the **first** envelope maximum within
/// [`FIRST_ARRIVAL_DB`] of the strongest one in the 5 ms before it.
///
/// Distances come from arrival times, and the strongest peak is not always the direct sound:
/// a speaker toed out, or one with a desk or a glass table in front of it, can produce a
/// reflection that is louder than the direct sound. The peak then sits on the reflection and
/// the speaker reads up to a metre farther away than it is. The direct sound is always the
/// first strong arrival, so take the earliest clear local maximum instead. For a clean impulse
/// this is the same point as [`refine_peak`] (same sub-sample interpolation).
pub fn refine_first_arrival(h: &[f64], approx: usize, half_width: usize, upsample: usize, fs: f64) -> PeakEstimate {
    let upsample = upsample.max(1);
    let lo = approx.saturating_sub(half_width);
    let hi = (approx + half_width).min(h.len());
    if hi <= lo + 2 {
        return refine_peak(h, approx, half_width, upsample);
    }
    let mut seg = h[lo..hi].to_vec();
    tukey(&mut seg, 0.1);
    let env = analytic_envelope(&seg, upsample);
    let (j_max, amp_max) =
        env.iter().enumerate().fold((0usize, 0.0f64), |acc, (i, &v)| if v > acc.1 { (i, v) } else { acc });
    let threshold = amp_max * crate::db_to_lin(FIRST_ARRIVAL_DB);
    let back = (0.005 * fs * upsample as f64) as usize;
    // A maximum must dominate ±0.15 ms, so ripple on the rising edge does not count.
    let nb = ((0.000_15 * fs * upsample as f64) as usize).max(1);
    let is_local_max = |j: usize| {
        let a = j.saturating_sub(nb);
        let b = (j + nb).min(env.len() - 1);
        env[a..=b].iter().all(|&w| w <= env[j])
    };
    let j = (j_max.saturating_sub(back)..=j_max).find(|&j| env[j] >= threshold && is_local_max(j)).unwrap_or(j_max);
    let delta = if j > 0 && j + 1 < env.len() { parabolic_offset(env[j - 1], env[j], env[j + 1]) } else { 0.0 };
    PeakEstimate { position: lo as f64 + (j as f64 + delta) / upsample as f64, amplitude: env[j] }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::resample::fractional_impulse;

    #[test]
    fn first_arrival_ignores_louder_reflection() {
        let mut h = vec![0.0; 4096];
        fractional_impulse(&mut h, 1000.3, 0.6, 0.9);
        // A reflection 1.5 ms later that is *louder* than the direct sound.
        fractional_impulse(&mut h, 1072.3, 1.0, 0.9);
        let peak = refine_peak(&h, 1072, 400, 8);
        assert!((peak.position - 1072.3).abs() < 0.05, "{}", peak.position);
        let first = refine_first_arrival(&h, 1072, 400, 8, 48_000.0);
        assert!((first.position - 1000.3).abs() < 0.05, "{}", first.position);
        // A clean impulse gives the same answer as the peak.
        let mut c = vec![0.0; 4096];
        fractional_impulse(&mut c, 2000.6, 1.0, 0.9);
        let a = refine_peak(&c, 2000, 400, 8).position;
        let b = refine_first_arrival(&c, 2000, 400, 8, 48_000.0).position;
        assert!((a - b).abs() < 1e-9, "{a} {b}");
    }

    #[test]
    fn finds_fractional_peak() {
        for &true_pos in &[500.0, 500.25, 500.5, 500.8, 731.137] {
            let mut h = vec![0.0; 2048];
            fractional_impulse(&mut h, true_pos, 1.0, 0.9);
            let est = refine_peak(&h, true_pos.round() as usize, 256, 8);
            assert!((est.position - true_pos).abs() < 0.02, "true {true_pos} est {}", est.position);
        }
    }

    #[test]
    fn argmax_works() {
        let x = [0.0, -3.0, 2.0, 1.0];
        assert_eq!(abs_argmax(&x, 0, 4), Some(1));
        assert_eq!(abs_argmax(&x, 2, 4), Some(2));
        assert_eq!(abs_argmax(&x, 4, 4), None);
    }
}
