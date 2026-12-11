//! Offline arbitrary-ratio resampling (Kaiser-windowed sinc, table-driven).
//!
//! Used for two things:
//! * converting the mic's sample rate to the output's (e.g. 44.1 kHz ↔ 48 kHz), and
//! * correcting the clock drift between the USB mic and the playback DAC
//!   (typically 10–200 ppm), which would otherwise smear timing by up to ~1 ms over a run.

use std::f64::consts::PI;

const HALF_TAPS: f64 = 32.0;
const OVERSAMPLE: usize = 512;
const KAISER_BETA: f64 = 9.0;
/// Passband edge relative to the (output) Nyquist frequency.
const CUTOFF: f64 = 0.95;

/// Modified Bessel function of the first kind, order 0.
fn bessel_i0(x: f64) -> f64 {
    let y = x * x / 4.0;
    let mut sum = 1.0;
    let mut term = 1.0;
    for k in 1..64 {
        term *= y / ((k * k) as f64);
        sum += term;
        if term < 1e-14 * sum {
            break;
        }
    }
    sum
}

/// Resample `input` so that `output[n] = input(n * ratio)` (band-limited interpolation).
///
/// * `ratio > 1` → fewer output samples (input is read faster), anti-aliased.
/// * `ratio < 1` → more output samples.
///
/// Output length is `floor((len - 1) / ratio) + 1`.
pub fn resample(input: &[f64], ratio: f64) -> Vec<f64> {
    assert!(ratio.is_finite() && ratio > 0.0, "resample ratio must be positive");
    if input.is_empty() {
        return Vec::new();
    }
    if (ratio - 1.0).abs() < 1e-12 {
        return input.to_vec();
    }
    let scale = (1.0 / ratio).min(1.0); // < 1 when decimating
    let c = CUTOFF * scale;
    let half = HALF_TAPS / scale; // kernel half-width in input samples
    let table_len = (half * OVERSAMPLE as f64).ceil() as usize + 2;
    let i0b = bessel_i0(KAISER_BETA);
    let table: Vec<f64> = (0..table_len)
        .map(|i| {
            let x = i as f64 / OVERSAMPLE as f64;
            if x >= half {
                return 0.0;
            }
            let s = if x == 0.0 { 1.0 } else { (PI * c * x).sin() / (PI * c * x) };
            let r = x / half;
            let w = bessel_i0(KAISER_BETA * (1.0 - r * r).max(0.0).sqrt()) / i0b;
            c * s * w
        })
        .collect();

    let out_len = ((input.len() - 1) as f64 / ratio).floor() as usize + 1;
    let reach = half.ceil() as isize;
    let len = input.len() as isize;
    let mut out = Vec::with_capacity(out_len);
    for n in 0..out_len {
        let pos = n as f64 * ratio;
        let center = pos.floor() as isize;
        let k_lo = (center - reach + 1).max(0);
        let k_hi = (center + reach).min(len - 1);
        let mut acc = 0.0;
        let mut k = k_lo;
        while k <= k_hi {
            let d = (pos - k as f64).abs() * OVERSAMPLE as f64;
            let i = d as usize;
            if i + 1 < table_len {
                let fr = d - i as f64;
                let w = table[i] + (table[i + 1] - table[i]) * fr;
                acc += input[k as usize] * w;
            }
            k += 1;
        }
        out.push(acc);
    }
    out
}

/// Add a band-limited (windowed-sinc) impulse of `amplitude` at fractional position `pos`.
/// `bandwidth` is the cutoff relative to Nyquist (e.g. 0.9).
pub fn fractional_impulse(buf: &mut [f64], pos: f64, amplitude: f64, bandwidth: f64) {
    const HALF: isize = 32;
    let center = pos.floor() as isize;
    let i0b = bessel_i0(KAISER_BETA);
    for k in (center - HALF + 1)..=(center + HALF) {
        if k < 0 || k as usize >= buf.len() {
            continue;
        }
        let x = k as f64 - pos;
        let r = x / HALF as f64;
        if r.abs() >= 1.0 {
            continue;
        }
        let s = if x == 0.0 { 1.0 } else { (PI * bandwidth * x).sin() / (PI * bandwidth * x) };
        let w = bessel_i0(KAISER_BETA * (1.0 - r * r).sqrt()) / i0b;
        buf[k as usize] += amplitude * bandwidth * s * w;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tone(n: usize, f: f64, fs: f64, t0: f64, step: f64) -> Vec<f64> {
        (0..n).map(|i| (2.0 * PI * f * (t0 + i as f64 * step) / fs).sin()).collect()
    }

    #[test]
    fn small_drift_is_accurate() {
        let fs = 48_000.0;
        let x = tone(20_000, 3_000.0, fs, 0.0, 1.0);
        let ratio = 1.0 + 80e-6;
        let y = resample(&x, ratio);
        // Compare against the analytic signal away from the edges.
        let expect = tone(y.len(), 3_000.0, fs, 0.0, ratio);
        let err = (100..y.len() - 100).map(|i| (y[i] - expect[i]).abs()).fold(0.0, f64::max);
        assert!(err < 1e-4, "max error {err}");
    }

    #[test]
    fn rate_conversion_44k_to_48k() {
        let x = tone(44_100, 1_000.0, 44_100.0, 0.0, 1.0);
        let ratio = 44_100.0 / 48_000.0; // read the 44.1 k input at 48 k output steps
        let y = resample(&x, ratio);
        assert!((y.len() as isize - 48_000).abs() <= 1);
        let expect: Vec<f64> = (0..y.len()).map(|i| (2.0 * PI * 1_000.0 * i as f64 / 48_000.0).sin()).collect();
        let err = (100..y.len() - 100).map(|i| (y[i] - expect[i]).abs()).fold(0.0, f64::max);
        assert!(err < 1e-4, "max error {err}");
    }

    #[test]
    fn identity_ratio_is_copy() {
        let x = vec![1.0, 2.0, 3.0];
        assert_eq!(resample(&x, 1.0), x);
    }
}
