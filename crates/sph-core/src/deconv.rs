//! Regularized frequency-domain deconvolution (Kirkeby-style).
//!
//! `H(f) = Y(f) X*(f) / (|X(f)|² + ε(f))`
//!
//! ε is tiny inside the sweep band and large outside it, with raised-cosine transitions on a
//! log-frequency axis, so out-of-band noise is not amplified and there is no hard band edge
//! that would cause ringing. Because it divides by the *actual* stimulus spectrum, sweep fades
//! and any stimulus shape are handled automatically.

use crate::fft::{irfft, rfft};
use std::f64::consts::PI;

/// Regularization inside the band, relative to max |X|².
const IN_BAND_REG: f64 = 1e-6;
/// Regularization outside the band, relative to max |X|².
const OUT_BAND_REG: f64 = 1.0;

/// Weight in [0, 1]: 1 inside `[lo, hi]`, raised-cosine roll-off over one octave below `lo`
/// and between `hi` and Nyquist.
fn band_weight(f: f64, lo: f64, hi: f64, nyquist: f64) -> f64 {
    if f <= 0.0 {
        return 0.0;
    }
    if f < lo {
        let o = (lo / f).log2();
        if o >= 1.0 {
            0.0
        } else {
            0.5 * (1.0 + (PI * o).cos())
        }
    } else if f > hi {
        let span = (nyquist / hi).log2().max(1e-3);
        let o = (f / hi).log2() / span;
        if o >= 1.0 {
            0.0
        } else {
            0.5 * (1.0 + (PI * o).cos())
        }
    } else {
        1.0
    }
}

/// Deconvolve `recording` by `stimulus`. Returns an impulse-response-like signal of the same
/// length as `recording`, where index `i` means "the stimulus started `i` samples into the
/// recording". Harmonic-distortion products land *before* each main impulse.
pub fn deconvolve(recording: &[f64], stimulus: &[f64], fs: f64, band: (f64, f64)) -> Vec<f64> {
    if recording.is_empty() || stimulus.is_empty() {
        return vec![0.0; recording.len()];
    }
    let n = (recording.len() + stimulus.len()).next_power_of_two();
    let x = rfft(stimulus, n);
    let mut y = rfft(recording, n);
    let max_p = x.iter().map(|c| c.norm_sqr()).fold(0.0, f64::max).max(1e-300);
    let nyquist = fs / 2.0;
    let df = fs / n as f64;
    for (k, (yk, xk)) in y.iter_mut().zip(x.iter()).enumerate() {
        let w = band_weight(k as f64 * df, band.0, band.1, nyquist);
        let eps = max_p * (IN_BAND_REG * w + OUT_BAND_REG * (1.0 - w));
        *yk = *yk * xk.conj() / (xk.norm_sqr() + eps);
    }
    let mut h = irfft(y, n);
    h.truncate(recording.len());
    h
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fft::fft_convolve;
    use crate::sweep::{Sweep, SweepSpec};

    #[test]
    fn recovers_delayed_impulse() {
        let fs = 48_000.0;
        let sweep = Sweep::synchronized(&SweepSpec { duration_s: 1.0, ..Default::default() }, fs);
        let mut ir = vec![0.0; 2000];
        ir[1234] = 0.5;
        ir[1500] = -0.2;
        let mut rec = fft_convolve(&sweep.samples, &ir);
        rec.extend(std::iter::repeat_n(0.0, 1000));
        let h = deconvolve(&rec, &sweep.samples, fs, (sweep.f_start, sweep.f_end));
        let (imax, vmax) =
            h.iter().enumerate().fold((0, 0.0f64), |acc, (i, v)| if v.abs() > acc.1.abs() { (i, *v) } else { acc });
        assert_eq!(imax, 1234);
        // Band-limited to ~10 Hz–20 kHz of a 24 kHz Nyquist, so the peak is ≈ 0.5 × 20/24.
        let expect = 0.5 * (sweep.f_end - sweep.f_start) / (fs / 2.0);
        assert!((vmax - expect).abs() < 0.03, "peak {vmax}, expected ≈ {expect}");
    }
}
