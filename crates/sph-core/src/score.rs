//! Scoring building blocks: 0..1 quality ramps, the EQ-aware bass roughness metric, and the
//! per-speaker diagnostic score.
//!
//! Two different questions get two different scores:
//!
//! - **Per speaker** ([`SpeakerScore`]): how is *this speaker on its own* doing at the seat?
//!   Diagnostic — it tells you which speaker got better or worse after a move.
//! - **Per position** ([`crate::assess`]): how good is the *system as you will hear it*? Bass is
//!   judged on the coherent sum of the speakers that play it together, over the listening area,
//!   after the EQ you plan to use; mid/treble on reflections, tonal balance and imaging. Only
//!   this one decides which position is best.
//!
//! The ramps are deliberately simple and monotonic so a user can reason about them ("the
//! reflection got 4 dB weaker, the score went up"). They are for comparing positions in the
//! same room, not for rating speakers.

use serde::{Deserialize, Serialize};

/// Bass ringing (20 dB decay, ms) that scores 100 and 0.
pub const RINGING_GOOD_MS: f64 = 80.0;
pub const RINGING_BAD_MS: f64 = 350.0;

/// Bass roughness (dB) that scores 100 and 0.
pub const ROUGH_GOOD_DB: f64 = 1.5;
pub const ROUGH_BAD_DB: f64 = 6.0;

/// Lowest frequency the bass metrics (smoothness and ringing) look at, Hz: a little above the
/// system's −6 dB extension, kept within 25–60 Hz. Below it the speakers barely play, so peaks,
/// dips and "ringing" there are mostly noise and not something a placement can fix.
pub fn bass_low_edge_hz(extension_hz: f64) -> f64 {
    (extension_hz * 1.15).clamp(25.0, 60.0)
}

/// 0..1: shorter bass ringing scores higher.
pub fn ringing_quality(decay_ms: f64) -> f64 {
    ramp(decay_ms, RINGING_GOOD_MS, RINGING_BAD_MS)
}

/// 0..1: smoother bass scores higher.
pub fn roughness_quality(rough_db: f64) -> f64 {
    ramp(rough_db, ROUGH_GOOD_DB, ROUGH_BAD_DB)
}

/// Linear ramp: 1 at `good`, 0 at `bad`, clamped. Works for either direction.
pub fn ramp(x: f64, good: f64, bad: f64) -> f64 {
    if !x.is_finite() || (good - bad).abs() < 1e-12 {
        return 0.0;
    }
    ((x - bad) / (good - bad)).clamp(0.0, 1.0)
}

/// What the user will do after placing the speakers. It changes what a "bad" bass curve is:
/// equalizers remove peaks easily, but cannot fill a cancellation dip (boosting into a null
/// mostly wastes amplifier power and excursion), so with EQ the placement should above all
/// avoid dips.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum EqPlan {
    /// No EQ: everything counts, narrow dips a little less than peaks (they are less audible).
    #[default]
    None,
    /// EQ that only cuts (the safe kind): peaks are fixable, dips are not.
    CutOnly,
    /// Full room EQ with up to +6 dB of boost: peaks are fixable, dips up to 6 dB deep too.
    Full,
}

impl EqPlan {
    pub fn from_index(i: i32) -> Self {
        match i {
            1 => EqPlan::CutOnly,
            2 => EqPlan::Full,
            _ => EqPlan::None,
        }
    }

    pub fn index(self) -> i32 {
        match self {
            EqPlan::None => 0,
            EqPlan::CutOnly => 1,
            EqPlan::Full => 2,
        }
    }

    /// What remains of a deviation `d` (dB from the trend) after this plan's EQ.
    pub fn residual(self, d: f64) -> f64 {
        match self {
            // Narrow dips are less audible than peaks (Bücklein); a −30 dB null at one exact
            // point is mostly an artefact of measuring at a single spot.
            EqPlan::None => {
                if d < 0.0 {
                    0.7 * d.max(-15.0)
                } else {
                    d
                }
            }
            EqPlan::CutOnly => d.clamp(-20.0, 0.0),
            EqPlan::Full => (d + 6.0).clamp(-20.0, 0.0),
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            EqPlan::None => "no EQ",
            EqPlan::CutOnly => "EQ cuts only",
            EqPlan::Full => "full room EQ",
        }
    }
}

/// Bass roughness, dB: RMS of the deviations from the straight-line trend (log frequency) of
/// `curve` over `grid`, after the residual EQ of `plan`. The trend is removed so a speaker's
/// natural roll-off and the room's broad tilt do not count; only peaks and dips do.
pub fn bass_roughness(grid: &[f64], curve: &[f64], plan: EqPlan) -> f64 {
    let n = grid.len().min(curve.len());
    if n < 3 {
        return 0.0;
    }
    let xs: Vec<f64> = grid[..n].iter().map(|f| f.log2()).collect();
    let ys = &curve[..n];
    let fit = |mask: &[bool]| -> (f64, f64, f64) {
        let pts = || xs.iter().zip(ys).zip(mask).filter(|(_, m)| **m).map(|(p, _)| p);
        let k = pts().count().max(1) as f64;
        let mx = pts().map(|(x, _)| x).sum::<f64>() / k;
        let my = pts().map(|(_, y)| y).sum::<f64>() / k;
        let sxx: f64 = pts().map(|(x, _)| (x - mx).powi(2)).sum();
        let sxy: f64 = pts().map(|(x, y)| (x - mx) * (y - my)).sum();
        (mx, my, if sxx > 0.0 { sxy / sxx } else { 0.0 })
    };
    let mut mask = vec![true; n];
    let (mut mx, mut my, mut b) = fit(&mask);
    if plan != EqPlan::None {
        // An EQ sets its level by the body of the response, not by the peaks it is going to
        // cut: fit the trend without the peaks (iteratively), so one big mode does not lift
        // the line and make the rest of the curve look like a dip.
        for _ in 0..4 {
            let next: Vec<bool> = xs.iter().zip(ys).map(|(x, y)| y - my - b * (x - mx) < 2.0).collect();
            if next.iter().filter(|m| **m).count() < n / 3 || next == mask {
                break;
            }
            mask = next;
            (mx, my, b) = fit(&mask);
        }
    }
    let r = xs.iter().zip(ys).map(|(x, y)| y - my - b * (x - mx));
    (r.map(|d| plan.residual(d).powi(2)).sum::<f64>() / n as f64).sqrt()
}

/// Early-reflection measurements of one speaker (envelope of the broadband IR).
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct EarlyReflections {
    /// Level of the strongest reflection 1–15 ms after the direct sound, dB re direct.
    pub strongest_db: f64,
    /// Its delay after the direct sound, ms.
    pub strongest_delay_ms: f64,
    /// Its extra path length, m.
    pub strongest_extra_m: f64,
    /// Energy arriving 1–15 ms after the direct sound relative to the direct sound, dB.
    pub energy_db: f64,
    /// Number of distinct reflections stronger than −10 dB in that window.
    pub strong_count: usize,
}

impl EarlyReflections {
    /// 0..1: weaker and fewer early reflections score higher.
    pub fn quality(&self) -> f64 {
        0.6 * ramp(self.strongest_db, -18.0, -4.0) + 0.4 * ramp(self.energy_db, -8.0, 4.0)
    }
}

/// Tonal balance above the bass (300 Hz – 12 kHz), where placement acts through toe-in
/// (off-axis treble), distance (direct-to-reverberant ratio, which tilts the in-room curve)
/// and reflections (comb filtering).
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct TonalFit {
    /// RMS deviation from the aligned target, 1/3 octave, 300 Hz–12 kHz, dB.
    pub target_rms_db: f64,
    /// Narrow-band deviation (peaks and dips within ½-octave bands), 1/6 octave, 300 Hz–12 kHz, dB.
    pub nbd_db: f64,
    /// Broad slope of the response vs the target's slope, dB/octave (+ = brighter than target).
    pub tilt_vs_target_db_oct: f64,
}

impl TonalFit {
    pub fn quality(&self) -> f64 {
        0.5 * ramp(self.target_rms_db, 1.0, 4.5) + 0.5 * ramp(self.nbd_db, 0.8, 3.0)
    }
}

/// Weights of the per-speaker diagnostic score.
pub const SW_BASS: f64 = 0.30;
pub const SW_RINGING: f64 = 0.20;
pub const SW_REFLECTIONS: f64 = 0.25;
pub const SW_TONAL: f64 = 0.25;

/// One speaker's diagnostic score and its parts (each 0..1, `None` if not applicable).
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct SpeakerScore {
    /// 0–100.
    pub total: f64,
    pub bass: f64,
    pub ringing: Option<f64>,
    pub reflections: Option<f64>,
    pub tonal: Option<f64>,
}

impl SpeakerScore {
    pub fn new(
        is_sub: bool,
        bass_rough_db: f64,
        ringing_ms: Option<f64>,
        reflections: Option<&EarlyReflections>,
        tonal: Option<&TonalFit>,
    ) -> Self {
        let bass = roughness_quality(bass_rough_db);
        let ringing = ringing_ms.map(ringing_quality);
        if is_sub {
            let total = weighted(&[(Some(bass), 0.6), (ringing, 0.4)]);
            return Self { total, bass, ringing, reflections: None, tonal: None };
        }
        let reflections = reflections.map(|r| r.quality());
        let tonal = tonal.map(|t| t.quality());
        let total =
            weighted(&[(Some(bass), SW_BASS), (ringing, SW_RINGING), (reflections, SW_REFLECTIONS), (tonal, SW_TONAL)]);
        Self { total, bass, ringing, reflections, tonal }
    }
}

/// Weighted mean (0–100) of the parts that are present, re-normalized over their weights.
pub fn weighted(parts: &[(Option<f64>, f64)]) -> f64 {
    let (sum, wsum) =
        parts.iter().filter_map(|(v, w)| v.map(|v| (v * w, *w))).fold((0.0, 0.0), |(s, ws), (v, w)| (s + v, ws + w));
    if wsum > 0.0 {
        sum / wsum * 100.0
    } else {
        0.0
    }
}

/// Left/right symmetry of a mirror pair, 0..1.
pub fn symmetry_quality(distance_diff_cm: f64, level_diff_db: f64, response_diff_db: f64) -> f64 {
    (ramp(distance_diff_cm.abs(), 1.0, 15.0) + ramp(level_diff_db.abs(), 0.3, 3.0) + ramp(response_diff_db, 1.0, 5.0))
        / 3.0
}

/// 0..1: how close the stereo angle is to the ±30° of ITU-R BS.775 / the equilateral triangle.
pub fn angle_quality(angle_deg: f64) -> f64 {
    ramp((angle_deg - 60.0).abs(), 5.0, 25.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ramps() {
        assert_eq!(ramp(1.0, 1.0, 5.0), 1.0);
        assert_eq!(ramp(5.0, 1.0, 5.0), 0.0);
        assert!((ramp(3.0, 1.0, 5.0) - 0.5).abs() < 1e-12);
        assert!((ramp(-11.0, -18.0, -4.0) - 0.5).abs() < 1e-12);
        assert_eq!(ramp(f64::NAN, 0.0, 1.0), 0.0);
    }

    fn grid() -> Vec<f64> {
        crate::response::log_grid(35.0, 250.0, 60)
    }

    #[test]
    fn roughness_depends_on_the_eq_plan() {
        let g = grid();
        let bump = |f: f64, c: f64, h: f64| h * (-((f / c).log2() * 6.0).powi(2)).exp();
        let peaky: Vec<f64> = g.iter().map(|&f| bump(f, 60.0, 8.0)).collect();
        let dippy: Vec<f64> = g.iter().map(|&f| bump(f, 60.0, -8.0)).collect();
        let flat: Vec<f64> = g.iter().map(|_| 0.0).collect();
        assert!(bass_roughness(&g, &flat, EqPlan::None) < 1e-9);
        // Without EQ a peak is worse than an equal dip; with EQ the peak is fixable.
        assert!(bass_roughness(&g, &peaky, EqPlan::None) > bass_roughness(&g, &dippy, EqPlan::None));
        assert!(bass_roughness(&g, &peaky, EqPlan::CutOnly) < 0.5);
        assert!(bass_roughness(&g, &dippy, EqPlan::CutOnly) > 1.0);
        assert!(bass_roughness(&g, &dippy, EqPlan::Full) < bass_roughness(&g, &dippy, EqPlan::CutOnly));
        // A straight slope is not rough.
        let slope: Vec<f64> = g.iter().map(|f| 3.0 * f.log2()).collect();
        assert!(bass_roughness(&g, &slope, EqPlan::None) < 1e-9);
    }

    #[test]
    fn speaker_score_parts() {
        let refl = EarlyReflections {
            strongest_db: -14.0,
            strongest_delay_ms: 2.0,
            strongest_extra_m: 0.7,
            energy_db: -4.0,
            strong_count: 0,
        };
        let tonal = TonalFit { target_rms_db: 1.5, nbd_db: 1.2, tilt_vs_target_db_oct: 0.0 };
        let a = SpeakerScore::new(false, 4.0, Some(200.0), Some(&refl), Some(&tonal));
        let b = SpeakerScore::new(false, 2.0, Some(200.0), Some(&refl), Some(&tonal));
        assert!(b.total > a.total);
        let sub = SpeakerScore::new(true, 1.5, Some(400.0), None, None);
        assert!((sub.total - 60.0).abs() < 1e-9, "{}", sub.total);
        assert!(symmetry_quality(0.0, 0.0, 0.5) > 0.99);
        assert!(symmetry_quality(20.0, 4.0, 6.0) < 0.01);
        assert_eq!(angle_quality(60.0), 1.0);
        assert_eq!(angle_quality(90.0), 0.0);
    }
}
