//! Listener-preference estimate and the preferred in-room target curve.
//!
//! ## Preference score (Olive, Harman 2004)
//!
//! Sean Olive's regression model predicts how much trained listeners prefer a loudspeaker
//! from four measurement features:
//!
//! ```text
//! Pref = 12.69 − 2.49·NBD_ON − 2.99·NBD_PIR − 4.31·LFX + 2.32·SM_PIR
//! ```
//!
//! - **NBD** (narrow-band deviation): in ½-octave bands from 100 Hz to 12 kHz, the mean
//!   absolute deviation (dB) of the response from the band's own mean, averaged over bands.
//!   Penalizes peaks and dips; ignores broad tilt.
//! - **LFX** (low-frequency extension): log10 of the first frequency below 300 Hz where the
//!   response falls 6 dB below its 300 Hz–10 kHz mean.
//! - **SM** (smoothness): r² of a straight-line fit (dB vs log frequency) from 100 Hz to
//!   16 kHz. A smooth, steadily *sloping* curve scores high, which is how a good speaker's
//!   in-room response looks.
//!
//! The original model uses anechoic "spinorama" data at 1/20-octave resolution (ON =
//! on-axis, PIR = predicted in-room response). This app has a single measurement at the
//! listening seat instead, so it adapts the model:
//!
//! - **PIR** ← the in-room response at the seat.
//! - **ON** ← a quasi-anechoic response: the impulse response gated to the first 5 ms
//!   (direct sound plus the earliest desk/floor bounce), valid above ~400 Hz.
//! - All features use **1/6-octave** smoothing instead of 1/20. A single-point in-room
//!   measurement is full of fine comb filtering from reflections that a 1/20-octave NBD
//!   counts at roughly 4× its anechoic value, while hearing resolves it far less.
//! - **LFX** is the frequency below which the response *stays* 6 dB down (the band from 20 Hz
//!   up to it averages below the threshold), so one room-mode dip at 120 Hz does not count as
//!   the speaker's bass limit; dips are already penalized through NBD.
//!
//! Olive's coefficients are kept, so the result is an *estimate* on his scale (a perfect
//! speaker ≈ 10). In-room values come out lower than anechoic ratings of the same speaker.
//! Use it to compare positions in the same room, not as an absolute speaker rating.
//!
//! ## Target curve (Harman in-room preference)
//!
//! Listeners do not prefer a flat in-room response. In Harman's in-room studies (Olive, Welti
//! & McMullin, 2013) the preferred response falls gently with frequency and has a bass shelf
//! (the amount of boost varies with taste and training). [`TargetCurve`] models that as a
//! −0.8 dB/octave tilt through 1 kHz plus an adjustable low shelf centred near 105 Hz.

use crate::response::{log_grid, Spectrum};
use crate::window::fade_out;

/// Smooth low shelf + constant tilt. Values are dB relative to 1 kHz.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TargetCurve {
    /// Bass shelf gain, dB (positive = more bass).
    pub bass_shelf_db: f64,
    /// Shelf mid-point frequency, Hz.
    pub shelf_hz: f64,
    /// Broadband tilt, dB per octave (negative = falling toward treble).
    pub tilt_db_per_oct: f64,
    /// Half-width of the preferred range in the midrange, dB.
    pub tolerance_db: f64,
    /// How far listeners' preferred bass level spreads around `bass_shelf_db`, dB (±).
    pub bass_spread_db: f64,
}

impl Default for TargetCurve {
    fn default() -> Self {
        Self::harman(4.0)
    }
}

impl TargetCurve {
    /// Harman-style in-room target with the given bass shelf.
    pub fn harman(bass_shelf_db: f64) -> Self {
        Self { bass_shelf_db, shelf_hz: 105.0, tilt_db_per_oct: -0.8, tolerance_db: 1.5, bass_spread_db: 3.0 }
    }

    fn shelf(&self, f: f64, gain: f64) -> f64 {
        gain / (1.0 + (f / self.shelf_hz).powi(2))
    }

    /// Target level at `f`, dB relative to 1 kHz.
    pub fn db_at(&self, f: f64) -> f64 {
        self.tilt_db_per_oct * (f / 1000.0).log2() + self.shelf(f, self.bass_shelf_db)
            - self.shelf(1000.0, self.bass_shelf_db)
    }

    /// Allowed tolerance at `f` (± dB): `tolerance_db` from 200 Hz to 5 kHz, widening to
    /// twice that at 20 Hz and 20 kHz.
    fn tolerance_at(&self, f: f64) -> f64 {
        let widen = if f < 200.0 {
            ((200.0 / f).log10() / 1.0).min(1.0)
        } else if f > 5_000.0 {
            ((f / 5_000.0).log2() / 2.0).min(1.0)
        } else {
            0.0
        };
        self.tolerance_db * (1.0 + widen)
    }

    /// Preferred range at `f`: (low, high) dB relative to 1 kHz. In the bass it spans
    /// shelf gains from `bass_shelf_db − bass_spread_db` to `bass_shelf_db + bass_spread_db`.
    pub fn range_at(&self, f: f64) -> (f64, f64) {
        let base = self.db_at(f) - self.shelf(f, self.bass_shelf_db) + self.shelf(1000.0, self.bass_shelf_db);
        let lo_g = (self.bass_shelf_db - self.bass_spread_db).max(0.0);
        let hi_g = self.bass_shelf_db + self.bass_spread_db;
        let lo = base + self.shelf(f, lo_g) - self.shelf(1000.0, lo_g);
        let hi = base + self.shelf(f, hi_g) - self.shelf(1000.0, hi_g);
        let tol = self.tolerance_at(f);
        (lo - tol, hi + tol)
    }

    /// Level offset that aligns the target with `curve` (equal means over 300 Hz–3 kHz).
    pub fn alignment_db(&self, grid: &[f64], curve: &[f64]) -> f64 {
        let mut sum = 0.0;
        let mut n = 0usize;
        for (&f, &y) in grid.iter().zip(curve) {
            if (300.0..=3_000.0).contains(&f) && y.is_finite() {
                sum += y - self.db_at(f);
                n += 1;
            }
        }
        if n == 0 {
            0.0
        } else {
            sum / n as f64
        }
    }
}

/// The components and result of the preference estimate for one speaker.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PreferenceScore {
    /// Olive-model preference estimate (higher is better; ~0–10 in practice).
    pub score: f64,
    /// Narrow-band deviation of the quasi-anechoic (gated) response, dB. `None` if the gate
    /// left no valid band.
    pub nbd_on_db: Option<f64>,
    /// Narrow-band deviation of the in-room response, dB.
    pub nbd_pir_db: f64,
    /// −6 dB low-frequency extension, Hz.
    pub lfx_hz: f64,
    /// Smoothness (r², 0–1) of the in-room response.
    pub sm_pir: f64,
    /// Mean bass level (35–120 Hz) relative to the aligned target, dB (+ = more bass).
    pub bass_vs_target_db: f64,
    /// RMS deviation from the aligned target, 1/3 octave, 35 Hz–16 kHz, dB.
    pub target_rms_db: f64,
}

/// Olive's model with the given features.
pub fn olive_score(nbd_on: f64, nbd_pir: f64, lfx_hz: f64, sm_pir: f64) -> f64 {
    12.69 - 2.49 * nbd_on - 2.99 * nbd_pir - 4.31 * lfx_hz.max(1.0).log10() + 2.32 * sm_pir
}

/// Narrow-band deviation: ½-octave bands from `f_lo` up to `f_hi`; per band the mean
/// |y − band mean|; averaged over bands. `None` if no band has data.
pub fn narrow_band_deviation(grid: &[f64], curve: &[f64], f_lo: f64, f_hi: f64) -> Option<f64> {
    let mut total = 0.0;
    let mut bands = 0usize;
    let mut lo = f_lo;
    while lo * 2f64.sqrt() <= f_hi * 1.0001 {
        let hi = lo * 2f64.sqrt();
        let ys: Vec<f64> =
            grid.iter().zip(curve).filter(|(f, y)| **f >= lo && **f < hi && y.is_finite()).map(|(_, y)| *y).collect();
        if ys.len() >= 2 {
            let mean = ys.iter().sum::<f64>() / ys.len() as f64;
            total += ys.iter().map(|y| (y - mean).abs()).sum::<f64>() / ys.len() as f64;
            bands += 1;
        }
        lo = hi;
    }
    (bands > 0).then(|| total / bands as f64)
}

/// r² of the least-squares line through (log10 f, dB) for f in [f_lo, f_hi].
pub fn smoothness_r2(grid: &[f64], curve: &[f64], f_lo: f64, f_hi: f64) -> f64 {
    let pts: Vec<(f64, f64)> = grid
        .iter()
        .zip(curve)
        .filter(|(f, y)| **f >= f_lo && **f <= f_hi && y.is_finite())
        .map(|(f, y)| (f.log10(), *y))
        .collect();
    let n = pts.len() as f64;
    if n < 3.0 {
        return 0.0;
    }
    let mx = pts.iter().map(|p| p.0).sum::<f64>() / n;
    let my = pts.iter().map(|p| p.1).sum::<f64>() / n;
    let sxy: f64 = pts.iter().map(|(x, y)| (x - mx) * (y - my)).sum();
    let sxx: f64 = pts.iter().map(|(x, _)| (x - mx).powi(2)).sum();
    let syy: f64 = pts.iter().map(|(_, y)| (y - my).powi(2)).sum();
    if sxx <= 0.0 || syy <= 0.0 {
        return 0.0;
    }
    (sxy * sxy / (sxx * syy)).clamp(0.0, 1.0)
}

/// −6 dB extension: scanning down from 300 Hz, the first grid frequency whose level is 6 dB
/// below the 300 Hz–10 kHz mean *and* below which the response stays down on average (mean
/// of the grid points from the bottom up to it). The lowest grid frequency if none.
pub fn low_frequency_extension(grid: &[f64], curve: &[f64]) -> f64 {
    let mut sum = 0.0;
    let mut n = 0usize;
    for (&f, &y) in grid.iter().zip(curve) {
        if (300.0..=10_000.0).contains(&f) && y.is_finite() {
            sum += y;
            n += 1;
        }
    }
    let Some(first) = grid.first() else { return 20.0 };
    if n == 0 {
        return *first;
    }
    let threshold = sum / n as f64 - 6.0;
    // Running mean from the bottom of the grid.
    let mut below_mean = Vec::with_capacity(curve.len());
    let mut acc = 0.0;
    for (i, &y) in curve.iter().enumerate() {
        acc += y;
        below_mean.push(acc / (i + 1) as f64);
    }
    for (i, (&f, &y)) in grid.iter().zip(curve).enumerate().rev() {
        if f >= 300.0 {
            continue;
        }
        if y < threshold && below_mean[i] < threshold {
            return f;
        }
    }
    *first
}

/// Octave fraction used for the score features (1/N octave).
pub const FEATURE_SMOOTHING: f64 = 6.0;
/// Gate (s) for the quasi-anechoic "on-axis" stand-in.
pub const ON_GATE_S: f64 = 0.005;
/// Lowest band edge used for the gated response, Hz (≈ 2 / gate).
pub const ON_F_MIN: f64 = 400.0;

/// Estimate the preference score of one speaker from its windowed impulse response.
pub fn score_speaker(
    ir: &[f64],
    peak_in_ir: f64,
    fs: f64,
    spec: &Spectrum,
    cal: Option<&crate::calibration::Calibration>,
    target: &TargetCurve,
) -> PreferenceScore {
    // In-room (PIR stand-in), see the module docs for the smoothing.
    let grid = log_grid(20.0, 20_000.0, 480);
    let pir = spec.smoothed_db(&grid, FEATURE_SMOOTHING, cal);
    let nbd_pir_db = narrow_band_deviation(&grid, &pir, 100.0, 12_000.0).unwrap_or(0.0);
    let sm_pir = smoothness_r2(&grid, &pir, 100.0, 16_000.0);
    let third = spec.smoothed_db(&grid, 3.0, cal);
    let lfx_hz = low_frequency_extension(&grid, &third);

    // Quasi-anechoic: 1 ms before the direct sound to ON_GATE_S after it, half-Hann fade-out.
    let nbd_on_db = {
        let p = peak_in_ir.round().max(0.0) as usize;
        let start = p.saturating_sub((0.001 * fs) as usize);
        let end = (p + (ON_GATE_S * fs) as usize).min(ir.len());
        if end > start + 16 {
            let mut g = ir[start..end].to_vec();
            let fade = (end - p) / 2;
            fade_out(&mut g, fade);
            let gs = Spectrum::from_ir(&g, fs, 32_768);
            let on = gs.smoothed_db(&grid, FEATURE_SMOOTHING, cal);
            narrow_band_deviation(&grid, &on, ON_F_MIN, 12_000.0)
        } else {
            None
        }
    };

    // Target comparison (1/3 octave).
    let off = target.alignment_db(&grid, &third);
    let dev: Vec<f64> = grid.iter().zip(&third).map(|(&f, &y)| y - (target.db_at(f) + off)).collect();
    let bass_vs_target_db = {
        let v: Vec<f64> = grid.iter().zip(&dev).filter(|(f, _)| (35.0..=120.0).contains(*f)).map(|(_, d)| *d).collect();
        v.iter().sum::<f64>() / v.len().max(1) as f64
    };
    let target_rms_db = {
        let v: Vec<f64> =
            grid.iter().zip(&dev).filter(|(f, _)| (35.0..=16_000.0).contains(*f)).map(|(_, d)| *d).collect();
        (v.iter().map(|d| d * d).sum::<f64>() / v.len().max(1) as f64).sqrt()
    };

    let score = olive_score(nbd_on_db.unwrap_or(nbd_pir_db), nbd_pir_db, lfx_hz, sm_pir);
    PreferenceScore { score, nbd_on_db, nbd_pir_db, lfx_hz, sm_pir, bass_vs_target_db, target_rms_db }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn target_shape() {
        let t = TargetCurve::harman(6.0);
        assert!(t.db_at(1000.0).abs() < 1e-9);
        // Falls toward treble, rises toward bass.
        assert!(t.db_at(10_000.0) < -2.0 && t.db_at(10_000.0) > -4.0);
        assert!(t.db_at(20.0) > 8.0, "{}", t.db_at(20.0));
        let (lo, hi) = t.range_at(40.0);
        assert!(lo < t.db_at(40.0) && hi > t.db_at(40.0));
        let (lo, hi) = t.range_at(1000.0);
        assert!((hi - lo - 3.0).abs() < 0.2, "{lo} {hi}");
    }

    #[test]
    fn nbd_and_smoothness() {
        let grid = log_grid(20.0, 20_000.0, 400);
        let flat: Vec<f64> = grid.iter().map(|_| 0.0).collect();
        assert!(narrow_band_deviation(&grid, &flat, 100.0, 12_000.0).unwrap() < 1e-12);
        let sloped: Vec<f64> = grid.iter().map(|f| -f.log2()).collect();
        assert!(smoothness_r2(&grid, &sloped, 100.0, 16_000.0) > 0.999);
        let rippled: Vec<f64> = grid.iter().enumerate().map(|(i, _)| if i % 2 == 0 { 3.0 } else { -3.0 }).collect();
        let nbd = narrow_band_deviation(&grid, &rippled, 100.0, 12_000.0).unwrap();
        assert!((nbd - 3.0).abs() < 0.2, "{nbd}");
    }

    #[test]
    fn lfx_finds_rolloff() {
        let grid = log_grid(20.0, 20_000.0, 400);
        // Second-order high-pass at 50 Hz.
        let c: Vec<f64> = grid.iter().map(|f| -10.0 * (1.0 + (50.0 / f).powi(4)).log10()).collect();
        let x = low_frequency_extension(&grid, &c);
        assert!(x > 35.0 && x < 45.0, "{x}");
    }

    #[test]
    fn olive_reference_values() {
        // A perfect speaker: no deviation, 14.5 Hz extension, perfectly smooth → ~10.
        let s = olive_score(0.0, 0.0, 14.5, 1.0);
        assert!((s - 10.0).abs() < 0.05, "{s}");
    }
}
