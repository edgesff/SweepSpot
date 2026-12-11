//! Frequency responses: IR windowing, spectra, fractional-octave smoothing on a log grid.

use crate::calibration::Calibration;
use crate::fft::rfft;
use crate::window::{fade_in, fade_out};

/// Log-spaced frequency grid from `f_min` to `f_max` inclusive.
pub fn log_grid(f_min: f64, f_max: f64, points: usize) -> Vec<f64> {
    let points = points.max(2);
    let (l0, l1) = (f_min.ln(), f_max.ln());
    (0..points).map(|i| (l0 + (l1 - l0) * i as f64 / (points - 1) as f64).exp()).collect()
}

/// Cut a window out of a long impulse response around its main peak.
///
/// The window starts `pre_s` before the peak (first half of that faded in) and ends `post_s`
/// after it (last 30 % faded out). Returns the segment and the peak's position inside it.
pub fn window_ir(h: &[f64], peak: f64, fs: f64, pre_s: f64, post_s: f64) -> (Vec<f64>, f64) {
    if h.is_empty() {
        return (Vec::new(), 0.0);
    }
    let center = (peak.round().max(0.0) as usize).min(h.len() - 1);
    let pre = (pre_s * fs).round() as usize;
    let post = (post_s * fs).round() as usize;
    let start = center.saturating_sub(pre);
    let end = (center + post).min(h.len());
    let mut seg = h[start..end].to_vec();
    fade_in(&mut seg, (center - start) / 2);
    let n_out = ((end - center) as f64 * 0.3) as usize;
    fade_out(&mut seg, n_out);
    (seg, peak - start as f64)
}

/// Power spectrum |H(f)|² of a (windowed) impulse response, with prefix sums for fast
/// band averaging.
#[derive(Clone, Debug)]
pub struct Spectrum {
    pub df: f64,
    pub power: Vec<f64>,
    prefix: Vec<f64>,
}

impl Spectrum {
    /// FFT length is the next power of two ≥ max(ir length, `min_fft`).
    pub fn from_ir(ir: &[f64], fs: f64, min_fft: usize) -> Self {
        let n = ir.len().max(min_fft).next_power_of_two().max(2);
        let power: Vec<f64> = rfft(ir, n).iter().map(|c| c.norm_sqr()).collect();
        let mut prefix = Vec::with_capacity(power.len() + 1);
        prefix.push(0.0);
        let mut acc = 0.0;
        for p in &power {
            acc += p;
            prefix.push(acc);
        }
        Self { df: fs / n as f64, power, prefix }
    }

    /// From a power spectrum with bin spacing `df` (bin k at frequency k·df).
    pub fn from_power(power: Vec<f64>, df: f64) -> Self {
        let mut prefix = Vec::with_capacity(power.len() + 1);
        prefix.push(0.0);
        let mut acc = 0.0;
        for p in &power {
            acc += p;
            prefix.push(acc);
        }
        Self { df, power, prefix }
    }

    /// Linearly interpolated power at frequency `f`.
    pub fn power_at(&self, f: f64) -> f64 {
        let x = (f / self.df).max(0.0);
        let i = x.floor() as usize;
        if i + 1 >= self.power.len() {
            return *self.power.last().unwrap_or(&0.0);
        }
        let t = x - i as f64;
        self.power[i] * (1.0 - t) + self.power[i + 1] * t
    }

    /// Smoothed magnitude in dB at each grid frequency.
    ///
    /// `octave_fraction` = N means 1/N-octave smoothing (power average over the band);
    /// 0 disables smoothing. The calibration correction (if any) is subtracted.
    pub fn smoothed_db(&self, grid: &[f64], octave_fraction: f64, cal: Option<&Calibration>) -> Vec<f64> {
        grid.iter()
            .map(|&f| {
                let p = if octave_fraction > 0.0 {
                    let k = 2f64.powf(1.0 / (2.0 * octave_fraction));
                    let lo = ((f / k) / self.df).ceil() as usize;
                    let hi = (((f * k) / self.df).floor() as usize).min(self.power.len() - 1);
                    if hi > lo {
                        (self.prefix[hi + 1] - self.prefix[lo]) / (hi + 1 - lo) as f64
                    } else {
                        self.power_at(f)
                    }
                } else {
                    self.power_at(f)
                };
                10.0 * p.max(1e-30).log10() - cal.map_or(0.0, |c| c.gain_db(f))
            })
            .collect()
    }
}

/// Power-average level (dB) of `curve` over grid frequencies within [lo, hi].
pub fn band_mean_db(grid: &[f64], curve: &[f64], lo: f64, hi: f64) -> Option<f64> {
    let mut sum = 0.0;
    let mut n = 0usize;
    for (f, db) in grid.iter().zip(curve) {
        if *f >= lo && *f <= hi {
            sum += 10f64.powf(db / 10.0);
            n += 1;
        }
    }
    (n > 0).then(|| 10.0 * (sum / n as f64).max(1e-30).log10())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn grid_endpoints() {
        let g = log_grid(20.0, 20_000.0, 31);
        assert!((g[0] - 20.0).abs() < 1e-9);
        assert!((g[30] - 20_000.0).abs() < 1e-6);
        assert!((g[10] - 200.0).abs() < 1e-6);
    }

    #[test]
    fn unit_impulse_is_flat_zero_db() {
        let mut ir = vec![0.0; 4096];
        ir[100] = 1.0;
        let s = Spectrum::from_ir(&ir, 48_000.0, 8192);
        let g = log_grid(20.0, 20_000.0, 50);
        for db in s.smoothed_db(&g, 6.0, None) {
            assert!(db.abs() < 1e-6, "{db}");
        }
    }

    #[test]
    fn window_keeps_peak_position() {
        let mut h = vec![0.0; 10_000];
        h[5000] = 1.0;
        let (seg, p) = window_ir(&h, 5000.0, 48_000.0, 0.01, 0.05);
        assert_eq!(seg[p as usize], 1.0);
        assert_eq!(p, 480.0);
    }
}
