//! Recommended subwoofer/mains crossover calculation.
//!
//! Evaluates standard crossover frequencies on raw (full-range) multi-speaker measurements by
//! running the exact same coherent bass assessment ([`crate::assess::assess`]) at each candidate
//! frequency, combined with acoustic guardrails:
//!
//! - **Mains low-end roll-off**: crossing below ~1.25× the mains' −6 dB extension stacks the
//!   speakers' natural roll-off onto the LR4 filter and risks over-excursion.
//! - **Subwoofer upper limit**: crossing near or above where the sub rolls off leaves a hole or
//!   excess upper-bass strain.
//! - **Localization**: above ~90–100 Hz a single off-center subwoofer becomes progressively
//!   localizable, so higher crossovers must earn a real bass improvement to win.
//! - **Mains bass distortion**: when harmonic distortion measurements from the log sweep show
//!   high THD in the bass, crossing above that band relieves the mains.
//! - **Crossover summation**: penalises crossovers where mains and sub still cancel around `fc`
//!   even after delay/polarity optimisation.
//!
//! All existing DSP and assessment math is called as-is without modification.

use crate::assess::{assess, bass_members, AssessOptions, TakeInput};
use crate::insights::{bass_grid, correlation};
use crate::response::band_mean_db;
use crate::sum::{median, Alignment};
use std::collections::BTreeMap;

/// Standard receiver / DSP crossover candidates, Hz.
pub const DEFAULT_CANDIDATES_HZ: [f64; 7] = [50.0, 60.0, 70.0, 80.0, 90.0, 100.0, 120.0];

/// Multiplier above the mains' −6 dB extension used as the safe minimum crossover floor.
const MAINS_FLOOR_FACTOR: f64 = 1.25;

/// Divisor below the subwoofer's upper −6 dB roll-off used as the safe maximum crossover ceiling.
const SUB_CEILING_DIVISOR: f64 = 1.15;

/// Margin (points) within which the user's current crossover is considered practically tied
/// with the recommended one (provided the current crossover has no physical caution).
pub const NEAR_TIE_PTS: f64 = 1.0;

/// Specific physical caution that applies to a candidate crossover frequency.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CrossoverCaution {
    /// Crossover is below ~1.25× the mains' −6 dB low-end extension.
    BelowMainsRollOff,
    /// Crossover is near or above the subwoofer's upper usable limit.
    AboveSubLimit,
    /// Mains showed elevated harmonic distortion (≥ 5 % THD) in the band left to them.
    MainsBassDistortion,
    /// Single-sub crossover above 100 Hz may make the sub's physical location audible.
    LocalizationRisk,
    /// Mains and sub still cancel in the crossover region after alignment.
    PoorSummation,
}

impl CrossoverCaution {
    /// Short badge text for compact UI chips.
    pub fn short_label(self) -> &'static str {
        match self {
            Self::BelowMainsRollOff => "Low",
            Self::AboveSubLimit => "Sub limit",
            Self::MainsBassDistortion => "THD",
            Self::LocalizationRisk => "High",
            Self::PoorSummation => "Cancel",
        }
    }
}

/// Evaluation of one candidate crossover frequency.
#[derive(Clone, Debug)]
pub struct CrossoverCandidate {
    pub freq_hz: f64,
    /// Exact placement score (0–100) from [`crate::assess::assess`] at this crossover.
    pub assess_score: f64,
    /// Composite ranking score (placement score minus physical guardrail penalties).
    pub rank_score: f64,
    /// Summed bass roughness (EQ-aware, dB).
    pub roughness_db: f64,
    /// Seat-to-seat bass standard deviation across mic points, if ≥ 2 points, dB.
    pub consistency_db: Option<f64>,
    /// Longest summed bass ringing above the system low edge, ms.
    pub ringing_ms: Option<f64>,
    /// Coherent vs incoherent summation around the crossover, dB (from `align_subs`).
    pub summation_db: Option<f64>,
    /// Optimal subwoofer alignment found at this crossover (when `opts.align_subs` is enabled).
    pub alignment: Option<Alignment>,
    /// Total guardrail penalty applied (points, ≥ 0).
    pub penalty_pts: f64,
    /// Physical cautions that apply to this frequency (empty = clean).
    pub cautions: Vec<CrossoverCaution>,
    /// Human-readable one-line breakdown of cautions, if any.
    pub caution_detail: Option<String>,
}

/// Elevated bass harmonic distortion found on the reference main speaker.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BassThdAlert {
    pub freq_hz: f64,
    pub percent: f64,
}

/// Complete crossover recommendation for a measured position.
#[derive(Clone, Debug)]
pub struct CrossoverRecommendation {
    /// Recommended crossover frequency, Hz.
    pub recommended_hz: f64,
    /// Index of the recommended frequency in `candidates`.
    pub recommended_index: usize,
    /// Index of the currently active crossover in `candidates`, if it matches one.
    pub current_index: Option<usize>,
    /// Whether the currently active crossover is already optimal or within [`NEAR_TIE_PTS`]
    /// with no physical cautions.
    pub current_is_good: bool,
    /// Measured −6 dB low-end extension of the main speakers, Hz.
    pub mains_extension_hz: f64,
    /// Recommended minimum crossover floor from mains' extension, Hz.
    pub mains_safe_floor_hz: f64,
    /// Measured upper −6 dB roll-off of the subwoofer(s), Hz (capped at 250 Hz when flat past it).
    pub sub_upper_hz: f64,
    /// Recommended maximum crossover ceiling from subwoofer's upper limit, Hz.
    pub sub_safe_ceiling_hz: f64,
    /// Highest-frequency bass THD alert (≥ 5 %) on the reference main speaker, if any.
    pub mains_thd_alert: Option<BassThdAlert>,
    /// True if mains' deep bass matches the sub's modal fingerprint (AVR "Small" setting).
    pub bass_management_suspected: bool,
    /// Number of subwoofers included in the system.
    pub sub_count: usize,
    /// All evaluated candidates in ascending frequency order.
    pub candidates: Vec<CrossoverCandidate>,
    /// Short speaker-range capability line (e.g. "Mains reach 54 Hz (−6 dB) · safe floor ~68 Hz").
    pub capability_line: String,
    /// Plain-language explanation of why `recommended_hz` was chosen.
    pub summary: String,
    /// Optional warning line (e.g., AVR bass management suspected or elevated mains THD).
    pub warning: Option<String>,
}

impl CrossoverRecommendation {
    pub fn recommended(&self) -> &CrossoverCandidate {
        &self.candidates[self.recommended_index]
    }

    pub fn current(&self) -> Option<&CrossoverCandidate> {
        self.current_index.and_then(|i| self.candidates.get(i))
    }
}

/// Evaluate `candidates` (Hz) for a measured position and return a ranked crossover recommendation.
///
/// Returns `None` when:
/// - `takes` or `candidates` is empty,
/// - the position does not have both at least one main speaker and at least one subwoofer, or
/// - `opts.crossover_hz` is `None` ("In the chain": hardware already filters the speakers, so
///   stacking a virtual crossover would misrepresent the system).
pub fn recommend_crossover(
    takes: &[TakeInput],
    opts: &AssessOptions,
    candidates_hz: &[f64],
) -> Option<CrossoverRecommendation> {
    if takes.is_empty() || candidates_hz.is_empty() {
        return None;
    }
    // Never apply virtual crossovers on top of an already-filtered hardware chain.
    let active_fc = opts.crossover_hz?;

    let (mains, subs) = bass_members(takes[0].report);
    if mains.is_empty() || subs.is_empty() {
        return None;
    }

    let mut sorted_freqs: Vec<f64> =
        candidates_hz.iter().copied().filter(|f| f.is_finite() && *f >= 30.0 && *f <= 200.0).collect();
    sorted_freqs.sort_by(f64::total_cmp);
    sorted_freqs.dedup_by(|a, b| (*a - *b).abs() < 0.5);
    if sorted_freqs.is_empty() {
        return None;
    }

    let bgrid = bass_grid();
    let mains_bass = average_channel_bass(takes, &mains);
    let subs_bass = average_channel_bass(takes, &subs);

    let mains_ext = mains_bass.as_deref().map_or(40.0, |db| low_extension_hz(&bgrid, db));
    let mains_safe_floor_hz = (mains_ext * MAINS_FLOOR_FACTOR).clamp(35.0, 140.0);

    let sub_upper = subs_bass.as_deref().map_or(250.0, |db| high_extension_hz(&bgrid, db));
    let sub_safe_ceiling_hz = (sub_upper / SUB_CEILING_DIVISOR).clamp(60.0, 220.0);

    let thd_points = averaged_bass_thd(takes);
    let mains_thd_alert =
        thd_points.iter().filter(|t| t.percent >= 5.0).max_by(|a, b| a.freq_hz.total_cmp(&b.freq_hz)).copied();

    let bass_management_suspected = detect_bass_management(takes, &mains, &subs);

    let sub_loc_scale = if subs.len() >= 2 { 0.5 } else { 1.0 };

    let mut candidates = Vec::with_capacity(sorted_freqs.len());
    for &fc in &sorted_freqs {
        let mut cand_opts = opts.clone();
        cand_opts.crossover_hz = Some(fc);
        let a = assess(takes, &cand_opts);
        let Some(sv) = a.system else {
            continue;
        };

        let mut penalty = 0.0;
        let mut cautions = Vec::new();
        let mut reasons = Vec::new();

        // 1. Mains low-end roll-off floor.
        if fc < mains_safe_floor_hz - 0.5 {
            let oct = (mains_safe_floor_hz / fc).log2().max(0.0);
            penalty += 18.0 * oct.powf(1.2);
            cautions.push(CrossoverCaution::BelowMainsRollOff);
            reasons
                .push(format!("below mains' safe floor (~{mains_safe_floor_hz:.0} Hz; mains reach {mains_ext:.0} Hz)"));
        }

        // 2. Subwoofer upper roll-off ceiling.
        if fc > sub_safe_ceiling_hz + 0.5 {
            let oct = (fc / sub_safe_ceiling_hz).log2().max(0.0);
            penalty += 16.0 * oct.powf(1.2);
            cautions.push(CrossoverCaution::AboveSubLimit);
            reasons.push(format!("near subwoofer's upper roll-off ({sub_upper:.0} Hz)"));
        }

        // 3. Mains harmonic distortion in the bass band left to them.
        let mut worst_thd_pen = 0.0_f64;
        let mut worst_thd_pt: Option<BassThdAlert> = None;
        for &tp in &thd_points {
            if tp.percent >= 5.0 && fc < tp.freq_hz * 1.25 {
                let oct = (tp.freq_hz * 1.25 / fc).log2().max(0.0);
                let severity = ((tp.percent - 4.0) / 8.0).clamp(0.0, 1.5);
                let p = 5.0 * severity * oct.min(1.0);
                if p > worst_thd_pen {
                    worst_thd_pen = p;
                    worst_thd_pt = Some(tp);
                }
            }
        }
        if let Some(tp) = worst_thd_pt {
            if worst_thd_pen > 0.25 {
                penalty += worst_thd_pen;
                cautions.push(CrossoverCaution::MainsBassDistortion);
                reasons.push(format!("mains show {:.0} % THD at {:.0} Hz", tp.percent, tp.freq_hz));
            }
        }

        // 4. Subwoofer localization preference above 90 Hz.
        if fc > 90.0 {
            let norm = ((fc - 90.0) / 30.0).clamp(0.0, 1.5);
            penalty += sub_loc_scale * norm.powf(1.3) * 1.8;
            if fc > 100.0 && subs.len() == 1 {
                cautions.push(CrossoverCaution::LocalizationRisk);
                reasons.push("above 100 Hz a single subwoofer can become localizable".to_string());
            }
        }

        // 5. Crossover-band summation quality (coherent vs incoherent power sum).
        let summation_db = sv.alignment.as_ref().map(|al| al.efficiency_after_db);
        let eff_bonus = match summation_db {
            Some(eff) if eff < 0.0 => {
                penalty += (-eff).min(4.0) * 1.2;
                if eff <= -1.5 {
                    cautions.push(CrossoverCaution::PoorSummation);
                    reasons.push(format!("mains and sub partially cancel around {fc:.0} Hz ({eff:+.1} dB)"));
                }
                0.0
            }
            Some(eff) => eff.min(3.0) * 0.25,
            None => 0.0,
        };

        // When roughness saturates below ROUGH_GOOD_DB (1.5 dB), preserve a gentle preference for
        // genuinely flatter bass rather than treating 0.7 dB and 1.4 dB as identical.
        let flat_tiebreak = (1.5 - sv.roughness_db).max(0.0) * 1.0;

        let rank_score = a.score - penalty + eff_bonus + flat_tiebreak;
        let caution_detail = (!reasons.is_empty()).then(|| reasons.join("; "));

        candidates.push(CrossoverCandidate {
            freq_hz: fc,
            assess_score: a.score,
            rank_score,
            roughness_db: sv.roughness_db,
            consistency_db: sv.consistency_db,
            ringing_ms: sv.ringing.map(|r| r.decay_ms),
            summation_db,
            alignment: sv.alignment,
            penalty_pts: penalty,
            cautions,
            caution_detail,
        });
    }

    if candidates.is_empty() {
        return None;
    }

    // Pick the highest-ranking candidate; break near-exact ties by preferring closer to 80 Hz.
    let recommended_index = candidates
        .iter()
        .enumerate()
        .max_by(|(_, a), (_, b)| {
            let diff = a.rank_score - b.rank_score;
            if diff.abs() > 1e-6 {
                a.rank_score.total_cmp(&b.rank_score)
            } else {
                (b.freq_hz - 80.0).abs().total_cmp(&(a.freq_hz - 80.0).abs())
            }
        })?
        .0;

    let current_index = candidates.iter().position(|c| (c.freq_hz - active_fc).abs() < 0.5);
    let best = &candidates[recommended_index];
    let current = current_index.and_then(|i| candidates.get(i));

    let current_is_good = match current {
        Some(_) if current_index == Some(recommended_index) => true,
        Some(cur) => {
            let no_hard_caution = !cur.cautions.iter().any(|c| {
                matches!(
                    c,
                    CrossoverCaution::BelowMainsRollOff
                        | CrossoverCaution::AboveSubLimit
                        | CrossoverCaution::MainsBassDistortion
                        | CrossoverCaution::PoorSummation
                )
            });
            no_hard_caution && (best.rank_score - cur.rank_score) < NEAR_TIE_PTS
        }
        None => false,
    };

    let sub_cap = if sub_upper >= 200.0 {
        "sub clean past 200 Hz".to_string()
    } else {
        format!("sub rolls off around {sub_upper:.0} Hz")
    };
    let capability_line =
        format!("Mains reach {mains_ext:.0} Hz (−6 dB, safe floor ~{mains_safe_floor_hz:.0} Hz) · {sub_cap}.");

    let summary = build_summary(
        best,
        current,
        current_index == Some(recommended_index),
        current_is_good,
        mains_ext,
        mains_safe_floor_hz,
        sub_upper,
    );

    let warning = build_warning(bass_management_suspected, mains_thd_alert, best);

    Some(CrossoverRecommendation {
        recommended_hz: best.freq_hz,
        recommended_index,
        current_index,
        current_is_good,
        mains_extension_hz: mains_ext,
        mains_safe_floor_hz,
        sub_upper_hz: sub_upper,
        sub_safe_ceiling_hz,
        mains_thd_alert,
        bass_management_suspected,
        sub_count: subs.len(),
        candidates,
        capability_line,
        summary,
        warning,
    })
}

fn build_summary(
    best: &CrossoverCandidate,
    current: Option<&CrossoverCandidate>,
    is_same: bool,
    current_is_good: bool,
    mains_ext: f64,
    mains_floor: f64,
    sub_upper: f64,
) -> String {
    let fc = best.freq_hz;
    if is_same {
        let mut s =
            format!("{fc:.0} Hz is the best match for this placement (bass smoothness ±{:.1} dB", best.roughness_db);
        if let Some(eff) = best.summation_db {
            if eff >= 0.5 {
                s.push_str(&format!(", clean {eff:+.1} dB summation"));
            }
        }
        s.push_str(").");
        if best.cautions.contains(&CrossoverCaution::LocalizationRisk) {
            s.push_str(" Higher than 100 Hz to stay above the mains' roll-off or room dips.");
        }
        return s;
    }

    let Some(cur) = current else {
        return format!(
            "{fc:.0} Hz gives the smoothest overall integration (±{:.1} dB bass smoothness).",
            best.roughness_db
        );
    };

    if current_is_good {
        let diff = (best.assess_score - cur.assess_score).abs();
        return format!(
            "Your current {:.0} Hz crossover is already a great fit (within {diff:.1} pts of {fc:.0} Hz). Click any frequency below to compare.",
            cur.freq_hz
        );
    }

    let mut reasons: Vec<String> = Vec::new();
    if cur.cautions.contains(&CrossoverCaution::BelowMainsRollOff)
        && !best.cautions.contains(&CrossoverCaution::BelowMainsRollOff)
    {
        reasons.push(format!("keeps mains above their {mains_ext:.0} Hz roll-off (safe floor ~{mains_floor:.0} Hz)"));
    }
    if cur.cautions.contains(&CrossoverCaution::AboveSubLimit)
        && !best.cautions.contains(&CrossoverCaution::AboveSubLimit)
    {
        reasons.push(format!("stays below the subwoofer's {sub_upper:.0} Hz upper limit"));
    }
    if cur.cautions.contains(&CrossoverCaution::MainsBassDistortion)
        && !best.cautions.contains(&CrossoverCaution::MainsBassDistortion)
    {
        reasons.push("takes bass distortion strain off the main speakers".to_string());
    }
    if cur.roughness_db - best.roughness_db >= 0.25 {
        reasons.push(format!("smooths bass (±{:.1} → ±{:.1} dB)", cur.roughness_db, best.roughness_db));
    }
    if let (Some(ce), Some(be)) = (cur.summation_db, best.summation_db) {
        if be - ce >= 1.0 {
            reasons.push(format!("improves crossover summation ({ce:+.1} → {be:+.1} dB)"));
        }
    }
    if let (Some(cr), Some(br)) = (cur.ringing_ms, best.ringing_ms) {
        if cr - br >= 15.0 {
            reasons.push(format!("reduces bass ringing ({cr:.0} → {br:.0} ms)"));
        }
    }

    let score_delta = best.assess_score - cur.assess_score;
    let delta_str = if score_delta >= 0.5 {
        format!(" (+{score_delta:.1} pts vs {:.0} Hz)", cur.freq_hz)
    } else if score_delta <= -0.5 {
        format!(" (safer acoustic margin than {:.0} Hz)", cur.freq_hz)
    } else {
        String::new()
    };

    if reasons.is_empty() {
        format!("{fc:.0} Hz offers the best balance of bass smoothness, summation and speaker headroom{delta_str}.")
    } else {
        format!("{fc:.0} Hz {}{delta_str}.", reasons.join(" and "))
    }
}

fn build_warning(
    bass_management_suspected: bool,
    thd: Option<BassThdAlert>,
    best: &CrossoverCandidate,
) -> Option<String> {
    if bass_management_suspected {
        return Some(
            "Mains' deep bass matches the subwoofer's room pattern (receiver likely set to “Small”). \
             Set mains to “Large” (crossover off) and re-measure for an accurate crossover recommendation."
                .to_string(),
        );
    }
    if let Some(t) = thd {
        if best.freq_hz >= t.freq_hz * 1.25 {
            return Some(format!(
                "Reference main showed {:.0} % THD at {:.0} Hz during the sweep — crossing at {:.0} Hz relieves it.",
                t.percent, t.freq_hz, best.freq_hz
            ));
        } else {
            return Some(format!(
                "Reference main showed {:.0} % THD at {:.0} Hz — consider crossing higher or checking volume.",
                t.percent, t.freq_hz
            ));
        }
    }
    if best.cautions.contains(&CrossoverCaution::BelowMainsRollOff) {
        return Some(
            "Your main speakers roll off high enough that even 120 Hz is near their low-end limit.".to_string(),
        );
    }
    None
}

/// Power-average the 1/6-octave `bass_db` curves of `channels` across takes per mic point,
/// then across mic points, then across channels.
fn average_channel_bass(takes: &[TakeInput], channels: &[usize]) -> Option<Vec<f64>> {
    let mut by_point: BTreeMap<usize, Vec<&Vec<f64>>> = BTreeMap::new();
    for t in takes {
        for &ch in channels {
            if let Some(sp) = t.report.speaker(ch) {
                if !sp.bass_db.is_empty() {
                    by_point.entry(t.point).or_default().push(&sp.bass_db);
                }
            }
        }
    }
    if by_point.is_empty() {
        return None;
    }
    let point_curves: Vec<Vec<f64>> = by_point.values().map(|v| power_avg(v)).collect();
    let refs: Vec<&Vec<f64>> = point_curves.iter().collect();
    Some(power_avg(&refs))
}

fn power_avg(curves: &[&Vec<f64>]) -> Vec<f64> {
    let len = curves[0].len();
    let n = curves.len().max(1) as f64;
    (0..len)
        .map(|i| {
            let p: f64 = curves.iter().map(|c| 10f64.powf(c[i] / 10.0)).sum::<f64>() / n;
            10.0 * p.max(1e-30).log10()
        })
        .collect()
}

/// Mains' −6 dB low-frequency extension using median passband level (120–300 Hz) so a single
/// narrow room dip does not bias the reference or trigger a false roll-off.
fn low_extension_hz(grid: &[f64], db: &[f64]) -> f64 {
    let ref_vals: Vec<f64> =
        grid.iter().zip(db).filter(|(f, _)| (120.0..=300.0).contains(*f)).map(|(_, y)| *y).collect();
    let reference = if !ref_vals.is_empty() { median(ref_vals) } else { median(db.to_vec()) };
    let thr = reference - 6.0;
    let mut running = Vec::with_capacity(db.len());
    let mut acc = 0.0;
    for (i, y) in db.iter().enumerate() {
        acc += y;
        running.push(acc / (i + 1) as f64);
    }
    for i in (0..grid.len()).rev() {
        if grid[i] > 250.0 {
            continue;
        }
        if db[i] < thr && running[i] < thr {
            return grid[i];
        }
    }
    grid.first().copied().unwrap_or(20.0)
}

/// Subwoofer's upper −6 dB roll-off scanning upward from 70 Hz against its 40–80 Hz median.
fn high_extension_hz(grid: &[f64], db: &[f64]) -> f64 {
    let ref_vals: Vec<f64> = grid.iter().zip(db).filter(|(f, _)| (40.0..=80.0).contains(*f)).map(|(_, y)| *y).collect();
    if ref_vals.is_empty() {
        return 250.0;
    }
    let reference = median(ref_vals);
    let thr = reference - 6.0;

    // Limit the upper scan to ≤ 250 Hz so ultrasonic noise never matters.
    let end = grid.iter().rposition(|&f| f <= 250.0).map_or(grid.len(), |i| i + 1);
    if end == 0 {
        return 250.0;
    }
    // Suffix running mean from `i..end`.
    let mut suffix = vec![0.0; end];
    let mut acc = 0.0;
    for i in (0..end).rev() {
        acc += db[i];
        suffix[i] = acc / (end - i) as f64;
    }
    for i in 0..end {
        if grid[i] < 70.0 {
            continue;
        }
        if db[i] < thr && suffix[i] < thr {
            return grid[i];
        }
    }
    250.0
}

/// Average non-noise-limited bass THD points (≤ 100 Hz) across takes.
fn averaged_bass_thd(takes: &[TakeInput]) -> Vec<BassThdAlert> {
    let mut accum: BTreeMap<u32, (f64, usize)> = BTreeMap::new();
    for t in takes {
        for p in &t.measurement.thd {
            if p.freq_hz <= 100.5 && !p.noise_limited && p.percent.is_finite() {
                let key = (p.freq_hz * 10.0).round() as u32;
                let e = accum.entry(key).or_insert((0.0, 0));
                e.0 += p.percent;
                e.1 += 1;
            }
        }
    }
    accum.into_iter().map(|(k, (sum, n))| BassThdAlert { freq_hz: k as f64 / 10.0, percent: sum / n as f64 }).collect()
}

/// Detect AVR bass management (mains set to "Small"): mirrors the correlation check in
/// [`crate::insights`] so recommendations stay honest even if bass management was left on.
fn detect_bass_management(takes: &[TakeInput], mains: &[usize], subs: &[usize]) -> bool {
    let g = bass_grid();
    let detrended_deep = |bass_db: &[f64]| -> Vec<f64> {
        let pts: Vec<(f64, f64)> =
            g.iter().copied().zip(bass_db.iter().copied()).filter(|(f, _)| (25.0..=70.0).contains(f)).collect();
        if pts.len() < 3 {
            return Vec::new();
        }
        let xs: Vec<f64> = pts.iter().map(|(f, _)| f.log2()).collect();
        let ys: Vec<f64> = pts.iter().map(|(_, y)| *y).collect();
        let n = xs.len() as f64;
        let mx = xs.iter().sum::<f64>() / n;
        let my = ys.iter().sum::<f64>() / n;
        let sxx: f64 = xs.iter().map(|x| (x - mx).powi(2)).sum();
        let sxy: f64 = xs.iter().zip(&ys).map(|(x, y)| (x - mx) * (y - my)).sum();
        let b = if sxx > 0.0 { sxy / sxx } else { 0.0 };
        let a = my - b * mx;
        xs.iter().zip(&ys).map(|(x, y)| y - (a + b * x)).collect()
    };

    for t in takes {
        for &sch in subs {
            let Some(sub) = t.report.speaker(sch) else { continue };
            let ds = detrended_deep(&sub.bass_db);
            for &mch in mains {
                let Some(main) = t.report.speaker(mch) else { continue };
                let dm = detrended_deep(&main.bass_db);
                let corr = correlation(&ds, &dm);
                let main_deep = band_mean_db(&g, &main.bass_db, 28.0, 45.0).unwrap_or(-200.0);
                let rel = main_deep - main.level_abs_db;
                if corr > 0.93 && rel > -8.0 {
                    return true;
                }
            }
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::analysis::{Measurement, SpeakerCapture, ThdPoint};
    use crate::channels::Role;
    use crate::fft::irfft;
    use crate::insights::{build_report, ReportOptions};
    use crate::sum::Xover;
    use rustfft::num_complex::Complex64;
    use std::f64::consts::PI;

    /// Build a synthetic minimum-phase / zero-phase-friendly impulse response from a complex
    /// transfer function `H(f)`, placed at `delay_s` on the common axis.
    fn synth_capture(channel: usize, fs: f64, delay_s: f64, mut tf: impl FnMut(f64) -> Complex64) -> SpeakerCapture {
        let n = 16_384;
        let peak_idx = (0.03 * fs).round() as usize;
        let df = fs / n as f64;
        let mut spec = vec![Complex64::new(0.0, 0.0); n / 2 + 1];
        for (k, v) in spec.iter_mut().enumerate() {
            let f = k as f64 * df;
            let shift = Complex64::from_polar(1.0, -2.0 * PI * f * (peak_idx as f64 / fs));
            *v = tf(f) * shift;
        }
        let mut ir = irfft(spec, n);
        // Keep ~530 ms window like real captures.
        let keep = ((0.03 + 0.50) * fs) as usize;
        ir.truncate(keep.min(ir.len()));
        let peak_amp = ir.iter().map(|v| v.abs()).fold(0.0_f64, f64::max);
        SpeakerCapture {
            channel,
            ir,
            peak_in_ir: peak_idx as f64,
            delay_s,
            start_s: delay_s - peak_idx as f64 / fs,
            peak_amplitude: peak_amp,
            snr_db: 75.0,
        }
    }

    fn make_measurement(fs: f64, speakers: Vec<SpeakerCapture>, thd: Vec<ThdPoint>) -> Measurement {
        Measurement {
            fs,
            input_rate: fs,
            reference_channel: 0,
            speakers,
            reference_last: None,
            probes: Vec::new(),
            thd,
            clock_drift_ppm: 0.0,
            latency_s: 0.1,
            repeatability_db: Some(0.05),
            input_peak_dbfs: -12.0,
        }
    }

    fn report_opts_21() -> ReportOptions {
        ReportOptions { channel_count: 3, roles: vec![Role::Left, Role::Right, Role::Sub], ..Default::default() }
    }

    /// 2nd-order Butterworth high-pass transfer function.
    fn hp2(f: f64, fc: f64) -> Complex64 {
        let s = Complex64::new(0.0, f / fc);
        (s * s) / (s * s + s * std::f64::consts::SQRT_2 + 1.0)
    }

    /// 2nd-order Butterworth low-pass transfer function.
    fn lp2(f: f64, fc: f64) -> Complex64 {
        let s = Complex64::new(0.0, f / fc);
        Complex64::new(1.0, 0.0) / (s * s + s * std::f64::consts::SQRT_2 + 1.0)
    }

    /// Peaking / notch filter transfer function (minimum-phase biquad shape in s-domain).
    fn notch(f: f64, f0: f64, q: f64, depth_db: f64) -> Complex64 {
        if f <= 0.0 {
            return Complex64::new(1.0, 0.0);
        }
        let g = crate::db_to_lin(depth_db);
        let s = Complex64::new(0.0, f / f0);
        (s * s + s * (g / q) + 1.0) / (s * s + s / q + 1.0)
    }

    #[test]
    fn returns_none_for_in_the_chain_or_without_sub() {
        let fs = 48_000.0;
        let l = synth_capture(0, fs, 0.0, |f| hp2(f, 45.0));
        let r = synth_capture(1, fs, 0.0, |f| hp2(f, 45.0));
        let sub = synth_capture(2, fs, 0.002, |f| lp2(f, 220.0) * hp2(f, 22.0));
        let m = make_measurement(fs, vec![l, r, sub], Vec::new());
        let rep = build_report(&m, None, &report_opts_21());
        let take = TakeInput { measurement: &m, report: &rep, calibration: None, point: 0 };

        // "In the chain" (crossover_hz = None) must not stack a virtual crossover.
        let opts_chain = AssessOptions { crossover_hz: None, ..Default::default() };
        assert!(recommend_crossover(&[take], &opts_chain, &DEFAULT_CANDIDATES_HZ).is_none());

        // Stereo without subwoofer returns None.
        let m2 = make_measurement(fs, vec![m.speakers[0].clone(), m.speakers[1].clone()], Vec::new());
        let rep2 = build_report(
            &m2,
            None,
            &ReportOptions { channel_count: 2, roles: vec![Role::Left, Role::Right], ..Default::default() },
        );
        let t2 = TakeInput { measurement: &m2, report: &rep2, calibration: None, point: 0 };
        assert!(recommend_crossover(&[t2], &AssessOptions::default(), &DEFAULT_CANDIDATES_HZ).is_none());
    }

    #[test]
    fn small_bookshelves_push_crossover_above_rolloff() {
        let fs = 48_000.0;
        // Small mains rolling off sharply at ~78 Hz; clean sub reaching 200 Hz.
        let main_tf = |f: f64| hp2(f, 82.0) * hp2(f, 82.0);
        let sub_tf = |f: f64| hp2(f, 22.0) * lp2(f, 220.0);
        let m = make_measurement(
            fs,
            vec![
                synth_capture(0, fs, 0.0, main_tf),
                synth_capture(1, fs, 0.0, main_tf),
                synth_capture(2, fs, 0.001, sub_tf),
            ],
            Vec::new(),
        );
        let rep = build_report(&m, None, &report_opts_21());
        let take = TakeInput { measurement: &m, report: &rep, calibration: None, point: 0 };
        let opts = AssessOptions { crossover_hz: Some(80.0), ..Default::default() };

        let rec = recommend_crossover(&[take], &opts, &DEFAULT_CANDIDATES_HZ).expect("recommendation");
        assert!(rec.mains_extension_hz >= 70.0, "expected high roll-off, got {}", rec.mains_extension_hz);
        assert!(
            rec.recommended_hz >= 100.0,
            "expected crossover >= 100 Hz for small mains, got {} (candidates: {:?})",
            rec.recommended_hz,
            rec.candidates.iter().map(|c| (c.freq_hz, c.rank_score, &c.cautions)).collect::<Vec<_>>()
        );
        // 50 and 60 Hz must carry the BelowMainsRollOff caution.
        for low_f in [50.0, 60.0, 70.0] {
            let c = rec.candidates.iter().find(|c| (c.freq_hz - low_f).abs() < 0.5).unwrap();
            assert!(c.cautions.contains(&CrossoverCaution::BelowMainsRollOff), "{low_f} Hz should be flagged");
        }
    }

    #[test]
    fn avoids_deep_main_speaker_sbir_dip_by_crossing_higher() {
        let fs = 48_000.0;
        // Capable mains (extend down to ~38 Hz) with a deep -16 dB front-wall dip at 86 Hz
        // plus a mild room mode peak at 52 Hz so roughness stays in the typical in-room range.
        let main_tf = |f: f64| hp2(f, 38.0) * notch(f, 86.0, 1.8, -16.0) * notch(f, 52.0, 3.0, 6.0);
        let sub_tf = |f: f64| hp2(f, 22.0) * lp2(f, 220.0);
        let m = make_measurement(
            fs,
            vec![
                synth_capture(0, fs, 0.0, main_tf),
                synth_capture(1, fs, 0.0, main_tf),
                synth_capture(2, fs, 0.0, sub_tf),
            ],
            Vec::new(),
        );
        let rep = build_report(&m, None, &report_opts_21());
        let take = TakeInput { measurement: &m, report: &rep, calibration: None, point: 0 };
        let opts = AssessOptions { crossover_hz: Some(60.0), ..Default::default() };

        let rec = recommend_crossover(&[take], &opts, &DEFAULT_CANDIDATES_HZ).expect("recommendation");
        let c60 = rec.candidates.iter().find(|c| (c.freq_hz - 60.0).abs() < 0.5).unwrap();
        let best = rec.recommended();
        assert!(
            rec.recommended_hz >= 90.0,
            "crossing higher should hand the 86 Hz dip to the sub, got {} Hz (60 Hz rough {:.2}, best rough {:.2})",
            rec.recommended_hz,
            c60.roughness_db,
            best.roughness_db
        );
        assert!(best.roughness_db < c60.roughness_db - 0.5, "expected smoother bass at recommended crossover");
    }

    #[test]
    fn respects_subwoofer_upper_rolloff_limit() {
        let fs = 48_000.0;
        // Full-range mains down to 35 Hz; sub rolls off steeply above 85 Hz.
        let main_tf = |f: f64| hp2(f, 35.0);
        let sub_tf = |f: f64| hp2(f, 20.0) * lp2(f, 85.0) * lp2(f, 85.0);
        let m = make_measurement(
            fs,
            vec![
                synth_capture(0, fs, 0.0, main_tf),
                synth_capture(1, fs, 0.0, main_tf),
                synth_capture(2, fs, 0.0, sub_tf),
            ],
            Vec::new(),
        );
        let rep = build_report(&m, None, &report_opts_21());
        let take = TakeInput { measurement: &m, report: &rep, calibration: None, point: 0 };
        let opts = AssessOptions { crossover_hz: Some(120.0), ..Default::default() };

        let rec = recommend_crossover(&[take], &opts, &DEFAULT_CANDIDATES_HZ).expect("recommendation");
        assert!(rec.sub_upper_hz <= 105.0, "expected sub upper rolloff <= 105 Hz, got {}", rec.sub_upper_hz);
        assert!(rec.recommended_hz <= 80.0, "should not cross above sub's roll-off, got {} Hz", rec.recommended_hz);
        let c120 = rec.candidates.iter().find(|c| (c.freq_hz - 120.0).abs() < 0.5).unwrap();
        assert!(c120.cautions.contains(&CrossoverCaution::AboveSubLimit));
    }

    #[test]
    fn high_mains_bass_thd_nudges_crossover_upward() {
        let fs = 48_000.0;
        let main_tf = |f: f64| hp2(f, 35.0);
        let sub_tf = |f: f64| hp2(f, 20.0) * lp2(f, 220.0);
        let thd = vec![
            ThdPoint { freq_hz: 50.0, percent: 14.0, noise_limited: false },
            ThdPoint { freq_hz: 63.0, percent: 11.0, noise_limited: false },
            ThdPoint { freq_hz: 80.0, percent: 1.2, noise_limited: false },
        ];
        let m = make_measurement(
            fs,
            vec![
                synth_capture(0, fs, 0.0, main_tf),
                synth_capture(1, fs, 0.0, main_tf),
                synth_capture(2, fs, 0.0, sub_tf),
            ],
            thd,
        );
        let rep = build_report(&m, None, &report_opts_21());
        let take = TakeInput { measurement: &m, report: &rep, calibration: None, point: 0 };
        let opts = AssessOptions { crossover_hz: Some(50.0), ..Default::default() };

        let rec = recommend_crossover(&[take], &opts, &DEFAULT_CANDIDATES_HZ).expect("recommendation");
        assert!(rec.mains_thd_alert.is_some());
        assert!(
            rec.recommended_hz >= 80.0,
            "expected crossover >= 80 Hz to relieve 63 Hz THD, got {} Hz",
            rec.recommended_hz
        );
        let c50 = rec.candidates.iter().find(|c| (c.freq_hz - 50.0).abs() < 0.5).unwrap();
        assert!(c50.cautions.contains(&CrossoverCaution::MainsBassDistortion));
    }

    #[test]
    fn candidate_scores_match_direct_assess_exactly() {
        // Verify zero drift from assess(): every candidate's assess_score must equal assess().score.
        let fs = 48_000.0;
        let main_tf = |f: f64| hp2(f, 45.0) * Xover::None.response(f);
        let sub_tf = |f: f64| hp2(f, 22.0) * lp2(f, 200.0);
        let m = make_measurement(
            fs,
            vec![
                synth_capture(0, fs, 0.0, main_tf),
                synth_capture(1, fs, 0.0002, main_tf),
                synth_capture(2, fs, 0.0015, sub_tf),
            ],
            Vec::new(),
        );
        let rep = build_report(&m, None, &report_opts_21());
        let take = TakeInput { measurement: &m, report: &rep, calibration: None, point: 0 };
        let opts = AssessOptions { crossover_hz: Some(80.0), ..Default::default() };

        let rec = recommend_crossover(&[take], &opts, &DEFAULT_CANDIDATES_HZ).expect("recommendation");
        for c in &rec.candidates {
            let direct = assess(&[take], &AssessOptions { crossover_hz: Some(c.freq_hz), ..opts.clone() });
            assert!(
                (c.assess_score - direct.score).abs() < 1e-9,
                "candidate {} Hz score {} != direct assess {}",
                c.freq_hz,
                c.assess_score,
                direct.score
            );
        }
        // Every candidate score must match direct assess().
    }

    #[test]
    fn detects_avr_bass_management_and_warns() {
        let fs = 48_000.0;
        // Simulate AVR "Small" setting: main shares the sub's exact resonant deep bass pattern.
        let shared_sub_room = |f: f64| hp2(f, 22.0) * notch(f, 44.0, 4.0, 9.0) * notch(f, 58.0, 4.5, -10.0);
        let main_tf = |f: f64| shared_sub_room(f);
        let sub_tf = |f: f64| shared_sub_room(f) * lp2(f, 180.0);
        let m = make_measurement(
            fs,
            vec![
                synth_capture(0, fs, 0.0, main_tf),
                synth_capture(1, fs, 0.0, main_tf),
                synth_capture(2, fs, 0.0005, sub_tf),
            ],
            Vec::new(),
        );
        let rep = build_report(&m, None, &report_opts_21());
        let take = TakeInput { measurement: &m, report: &rep, calibration: None, point: 0 };
        let opts = AssessOptions { crossover_hz: Some(80.0), ..Default::default() };

        let rec = recommend_crossover(&[take], &opts, &DEFAULT_CANDIDATES_HZ).expect("recommendation");
        assert!(rec.bass_management_suspected, "expected AVR bass management detection");
        assert!(rec.warning.as_deref().is_some_and(|w| w.contains("Large")));
    }

    #[test]
    fn smooth_full_range_prefers_non_localized_crossover_near_80hz() {
        let fs = 48_000.0;
        // Identical flat towers down to 35 Hz and clean sub up to 200 Hz: no dips anywhere.
        let main_tf = |f: f64| hp2(f, 35.0);
        let sub_tf = |f: f64| hp2(f, 20.0) * lp2(f, 220.0);
        let m = make_measurement(
            fs,
            vec![
                synth_capture(0, fs, 0.0, main_tf),
                synth_capture(1, fs, 0.0, main_tf),
                synth_capture(2, fs, 0.0, sub_tf),
            ],
            Vec::new(),
        );
        let rep = build_report(&m, None, &report_opts_21());
        let take = TakeInput { measurement: &m, report: &rep, calibration: None, point: 0 };
        let opts = AssessOptions { crossover_hz: Some(80.0), ..Default::default() };

        let rec = recommend_crossover(&[take], &opts, &DEFAULT_CANDIDATES_HZ).expect("recommendation");
        assert!(
            rec.recommended_hz <= 90.0,
            "smooth full-range system should not push crossover into localization zone, got {} Hz",
            rec.recommended_hz
        );
    }
}
