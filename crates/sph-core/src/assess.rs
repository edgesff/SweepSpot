//! Position assessment: the score that decides which placement is best.
//!
//! A *position* is one arrangement of the speakers. It may have several *takes*: repeats at the
//! same mic point (to average out noise) and takes at other mic points around the seat (to judge
//! the listening area, not one spot in space). The assessment scores **the system as it will be
//! heard**:
//!
//! | component        | weight | measured on                                                          |
//! |------------------|-------:|----------------------------------------------------------------------|
//! | Bass smoothness  | 30 %   | coherent sum of the speakers that play the bass, area average, after the planned EQ; plus seat-to-seat consistency |
//! | Bass decay       | 15 %   | ringing of the summed response (room modes), same band as smoothness |
//! | Bass level       | 10 %   | summed bass vs your target's shelf, relative to the mains' midrange   |
//! | Reflections      | 15 %   | strongest reflection and early energy, each main speaker               |
//! | Tonal balance    | 15 %   | 300 Hz–12 kHz vs your target (toe-in, distance) and narrow-band peaks |
//! | Image            | 15 %   | symmetry of every mirror pair; stereo angle if known                 |
//!
//! Bass appears once, on the sum: the per-speaker bass of [`crate::insights`] is diagnostic only.
//! Parts that do not apply (no pair, no subwoofer) drop out and the rest are re-weighted.

use crate::analysis::Measurement;
use crate::calibration::Calibration;
use crate::channels::Role;
use crate::groupdelay::{bass_ringing_decays, longest_ringing_above, Ringing};
use crate::insights::{bass_grid, MeasurementReport};
use crate::preference::TargetCurve;
use crate::response::{log_grid, Spectrum};
use crate::score::{angle_quality, bass_low_edge_hz, bass_roughness, ramp, ringing_quality, roughness_quality, EqPlan};
use crate::sum::{align_subs, Alignment, MemberCfg, Prepared, Xover};
use std::collections::BTreeMap;

/// Component weights (sum to 1).
pub const W_BASS: f64 = 0.30;
pub const W_DECAY: f64 = 0.15;
pub const W_LEVEL: f64 = 0.10;
pub const W_REFLECTIONS: f64 = 0.15;
pub const W_TONAL: f64 = 0.15;
pub const W_IMAGE: f64 = 0.15;

/// Upper edge of the band where the coherent sum decides the bass, Hz.
pub const BASS_TOP_HZ: f64 = 250.0;

/// One mic point of a listening-area pattern, relative to the main seat.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MicPoint {
    pub index: usize,
    /// To the right (seen from the seat, facing the speakers), m.
    pub dx_m: f64,
    /// Toward the back of the room (away from the speakers), m.
    pub dy_m: f64,
    pub label: &'static str,
}

/// Mic points for a listening area of `count` points (1, 3 or 5) `spacing` apart.
pub fn mic_pattern(count: usize, spacing_m: f64) -> Vec<MicPoint> {
    let s = spacing_m;
    let all = [
        MicPoint { index: 0, dx_m: 0.0, dy_m: 0.0, label: "the seat (centre)" },
        MicPoint { index: 1, dx_m: -s, dy_m: 0.0, label: "left of the seat" },
        MicPoint { index: 2, dx_m: s, dy_m: 0.0, label: "right of the seat" },
        MicPoint { index: 3, dx_m: 0.0, dy_m: -s, label: "in front of the seat" },
        MicPoint { index: 4, dx_m: 0.0, dy_m: s, label: "behind the seat" },
    ];
    let n = match count {
        0 | 1 => 1,
        2 | 3 => 3,
        _ => 5,
    };
    all[..n].to_vec()
}

#[derive(Clone, Debug, PartialEq)]
pub struct AssessOptions {
    pub target: TargetCurve,
    pub eq_plan: EqPlan,
    /// Virtual crossover between mains and subwoofers (LR4), Hz. `None` = the measurement path
    /// already contains the crossover (an AV receiver, a sub's own low-pass, a DSP).
    pub crossover_hz: Option<f64>,
    /// Crossover frequency used for subwoofer alignment when `crossover_hz` is `None` (e.g.
    /// estimated hardware crossover in two-pass stereo 2.1). Defaults to 80 Hz when `None`.
    pub align_crossover_hz: Option<f64>,
    /// True when measuring a stereo 2.1 system in single-pass combined mode (L and R both feed
    /// a shared mono subwoofer without a separate sub channel).
    pub shared_sub: bool,
    /// Optimise subwoofer delay / polarity / level before scoring.
    pub align_subs: bool,
    /// Stereo angle of the front pair, degrees, if the geometry is known.
    pub stereo_angle_deg: Option<f64>,
    /// Smoothing of the displayed system curve (1/N octave).
    pub display_smoothing: f64,
}

impl Default for AssessOptions {
    fn default() -> Self {
        Self {
            target: TargetCurve::default(),
            eq_plan: EqPlan::None,
            crossover_hz: Some(80.0),
            align_crossover_hz: None,
            shared_sub: false,
            align_subs: true,
            stereo_angle_deg: None,
            display_smoothing: 12.0,
        }
    }
}

/// One take of a position.
#[derive(Clone, Copy)]
pub struct TakeInput<'a> {
    pub measurement: &'a Measurement,
    pub report: &'a MeasurementReport,
    pub calibration: Option<&'a Calibration>,
    /// Mic point index (see [`mic_pattern`]).
    pub point: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum ComponentKind {
    BassSmoothness,
    BassDecay,
    BassLevel,
    Reflections,
    Tonal,
    Image,
}

impl ComponentKind {
    pub fn label(self) -> &'static str {
        match self {
            ComponentKind::BassSmoothness => "Bass smoothness",
            ComponentKind::BassDecay => "Bass decay",
            ComponentKind::BassLevel => "Bass level",
            ComponentKind::Reflections => "Early reflections",
            ComponentKind::Tonal => "Tonal balance",
            ComponentKind::Image => "Image",
        }
    }

    pub fn weight(self) -> f64 {
        match self {
            ComponentKind::BassSmoothness => W_BASS,
            ComponentKind::BassDecay => W_DECAY,
            ComponentKind::BassLevel => W_LEVEL,
            ComponentKind::Reflections => W_REFLECTIONS,
            ComponentKind::Tonal => W_TONAL,
            ComponentKind::Image => W_IMAGE,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Component {
    pub kind: ComponentKind,
    /// 0..1, `None` if it does not apply.
    pub value: Option<f64>,
    pub detail: String,
}

/// The bass system as heard: coherent sum of the speakers that play the bass together.
#[derive(Clone, Debug)]
pub struct SystemView {
    /// e.g. "Left + Right + Subwoofer".
    pub label: String,
    pub channels: Vec<usize>,
    /// Display grid (≤ 500 Hz) and the area-average curve on it (display smoothing), dB.
    pub grid: Vec<f64>,
    pub curve_db: Vec<f64>,
    /// Same with the subwoofer settings as measured (only if alignment changed them).
    pub curve_as_measured_db: Option<Vec<f64>>,
    /// Lowest / highest level across the mic points (only with ≥ 2 points), dB.
    pub spread_db: Option<(Vec<f64>, Vec<f64>)>,
    /// Power sum of the members (no interference), dB — shows where they help or cancel.
    pub power_sum_db: Vec<f64>,
    pub alignment: Option<Alignment>,
    /// Band the bass metrics use, Hz.
    pub band: (f64, f64),
    /// Low-frequency extension (−6 dB) of the sum, Hz.
    pub extension_hz: f64,
    pub roughness_db: f64,
    /// Mean standard deviation across mic points in the band, dB (≥ 2 points).
    pub consistency_db: Option<f64>,
    pub level_vs_target_db: Option<f64>,
    pub ringing: Option<Ringing>,
    pub notes: Vec<String>,
}

#[derive(Clone, Debug)]
pub struct Assessment {
    /// 0–100.
    pub score: f64,
    pub components: Vec<Component>,
    pub system: Option<SystemView>,
    /// Mic points that contributed.
    pub points: Vec<usize>,
    pub takes: usize,
}

impl Assessment {
    pub fn component(&self, kind: ComponentKind) -> Option<&Component> {
        self.components.iter().find(|c| c.kind == kind)
    }
}

fn mean(v: impl IntoIterator<Item = f64>) -> Option<f64> {
    let (s, n) = v.into_iter().fold((0.0, 0usize), |(s, n), x| (s + x, n + 1));
    (n > 0).then(|| s / n as f64)
}

/// −6 dB extension of a bass curve: scanning down from 250 Hz, the first frequency that is 6 dB
/// below the 80–250 Hz mean and below which the response stays down on average.
pub fn extension_hz(grid: &[f64], db: &[f64]) -> f64 {
    extension_hz_from(grid, db, 80.0, 250.0)
}

/// [`extension_hz`] with the reference band `ref_lo..=ref_hi` (scanning down from `ref_hi`), e.g.
/// 40–100 Hz for a subwoofer that is already rolled off above its crossover.
pub fn extension_hz_from(grid: &[f64], db: &[f64], ref_lo: f64, ref_hi: f64) -> f64 {
    let reference = mean(grid.iter().zip(db).filter(|(f, _)| (ref_lo..=ref_hi).contains(*f)).map(|(_, y)| *y));
    let Some(reference) = reference else { return grid.first().copied().unwrap_or(20.0) };
    let thr = reference - 6.0;
    let mut running = Vec::with_capacity(db.len());
    let mut acc = 0.0;
    for (i, y) in db.iter().enumerate() {
        acc += y;
        running.push(acc / (i + 1) as f64);
    }
    for i in (0..grid.len()).rev() {
        if grid[i] > ref_hi {
            continue;
        }
        if db[i] < thr && running[i] < thr {
            return grid[i];
        }
    }
    grid.first().copied().unwrap_or(20.0)
}

/// Which channels play the bass together in this report: the front pair (or the one main
/// speaker there is) plus every subwoofer. Returns (mains, subs).
pub fn bass_members(report: &MeasurementReport) -> (Vec<usize>, Vec<usize>) {
    let has = |r: Role| report.speakers.iter().find(|s| s.role == r).map(|s| s.channel);
    let mains: Vec<usize> = match (has(Role::Left), has(Role::Right)) {
        (Some(l), Some(r)) => vec![l, r],
        _ => report
            .speakers
            .iter()
            .find(|s| !s.is_sub && matches!(s.role, Role::Center | Role::Other | Role::Left | Role::Right))
            .or_else(|| report.speakers.iter().find(|s| !s.is_sub))
            .map(|s| vec![s.channel])
            .unwrap_or_default(),
    };
    let subs = report.speakers.iter().filter(|s| s.is_sub).map(|s| s.channel).collect();
    (mains, subs)
}

/// Assess a position from its takes.
pub fn assess(takes: &[TakeInput], opts: &AssessOptions) -> Assessment {
    let mut points: Vec<usize> = takes.iter().map(|t| t.point).collect();
    points.sort_unstable();
    points.dedup();
    let system = takes.first().and_then(|t0| {
        let (mains, subs) = bass_members(t0.report);
        let members: Vec<usize> = mains.iter().chain(&subs).copied().collect();
        if members.is_empty() {
            return None;
        }
        system_view(takes, &mains, &subs, opts)
    });

    // Main-speaker metrics, averaged over every take and main speaker.
    let mains = || takes.iter().flat_map(|t| t.report.speakers.iter().filter(|s| !s.is_sub));
    let refl = mean(mains().filter_map(|s| s.early.map(|e| e.quality())));
    let strongest = mains().filter_map(|s| s.early.map(|e| e.strongest_db)).fold(f64::NEG_INFINITY, f64::max);
    let tonal = mean(mains().filter_map(|s| s.tonal.map(|t| t.quality())));
    let tonal_rms = mean(mains().filter_map(|s| s.tonal.map(|t| t.target_rms_db)));
    let tilt = mean(mains().filter_map(|s| s.tonal.map(|t| t.tilt_vs_target_db_oct)));
    let sym = mean(takes.iter().flat_map(|t| t.report.pairs.iter().map(|p| p.symmetry)));
    let image = match (sym, opts.stereo_angle_deg) {
        (Some(s), Some(a)) => Some(0.75 * s + 0.25 * angle_quality(a)),
        (Some(s), None) => Some(s),
        (None, _) => None,
    };
    let pair_detail = {
        let fp = takes.first().and_then(|t| t.report.front_pair());
        let mut d = match fp {
            Some(p) => format!(
                "Δ {:.1} cm · Δ {:.1} dB · response Δ {:.1} dB",
                p.distance_diff_cm.abs(),
                p.level_diff_db.abs(),
                p.response_diff_db
            ),
            None => "needs a mirror pair (left + right)".to_string(),
        };
        if let Some(a) = opts.stereo_angle_deg {
            d.push_str(&format!(" · angle {a:.0}°"));
        }
        d
    };

    let mut components = Vec::new();
    match &system {
        Some(sv) => {
            let mut q = roughness_quality(sv.roughness_db);
            let mut detail = format!(
                "±{:.1} dB, {:.0}–{:.0} Hz, {} ({})",
                sv.roughness_db,
                sv.band.0,
                sv.band.1,
                sv.label,
                opts.eq_plan.label()
            );
            if let Some(c) = sv.consistency_db {
                q = 0.7 * q + 0.3 * ramp(c, 1.5, 6.0);
                detail.push_str(&format!(" · seats differ ±{c:.1} dB"));
            }
            components.push(Component { kind: ComponentKind::BassSmoothness, value: Some(q), detail });
            components.push(Component {
                kind: ComponentKind::BassDecay,
                value: sv.ringing.map(|r| ringing_quality(r.decay_ms)),
                detail: sv.ringing.map_or_else(
                    || "not available".to_string(),
                    |r| {
                        format!(
                            "{:.0} Hz rings {}{:.0} ms (together)",
                            r.freq_hz,
                            if r.open { "> " } else { "" },
                            r.decay_ms
                        )
                    },
                ),
            });
            components.push(Component {
                kind: ComponentKind::BassLevel,
                value: sv.level_vs_target_db.map(|d| ramp(d.abs(), 1.0, 6.0)),
                detail: sv.level_vs_target_db.map_or_else(
                    || "needs a main speaker".to_string(),
                    |d| format!("{d:+.1} dB vs your shelf (+{:.0} dB)", opts.target.bass_shelf_db),
                ),
            });
        }
        None => {
            for kind in [ComponentKind::BassSmoothness, ComponentKind::BassDecay, ComponentKind::BassLevel] {
                components.push(Component { kind, value: None, detail: "not available".to_string() });
            }
        }
    }
    components.push(Component {
        kind: ComponentKind::Reflections,
        value: refl,
        detail: if strongest.is_finite() {
            format!("strongest {strongest:.0} dB re direct sound")
        } else {
            "needs a main speaker".to_string()
        },
    });
    components.push(Component {
        kind: ComponentKind::Tonal,
        value: tonal,
        detail: match (tonal_rms, tilt) {
            (Some(r), Some(t)) => format!("{r:.1} dB from target above 300 Hz · tilt {t:+.1} dB/oct"),
            _ => "needs a main speaker".to_string(),
        },
    });
    components.push(Component { kind: ComponentKind::Image, value: image, detail: pair_detail });

    let (sum, wsum) = components
        .iter()
        .filter_map(|c| c.value.map(|v| (v * c.kind.weight(), c.kind.weight())))
        .fold((0.0, 0.0), |(s, w), (a, b)| (s + a, w + b));
    let score = if wsum > 0.0 { sum / wsum * 100.0 } else { 0.0 };
    Assessment { score, components, system, points, takes: takes.len() }
}

/// Variance-inflation factor (as a standard-deviation multiplier `√K_eff`) when extrapolating
/// single-channel reference re-sweep noise to a full-system assessment score.
///
/// Replacing only the reference speaker's sweep exercises 1 of `K` independent channels (and none
/// of the subwoofer channels below crossover), so the unscaled difference underestimates full-take
/// score variance by ~`K + S` (where `S` is the number of subwoofers).
pub fn within_run_scale(report: &MeasurementReport) -> f64 {
    let n_total = report.speakers.len().max(1);
    let n_subs = report.speakers.iter().filter(|s| s.is_sub).count();
    ((n_total + n_subs) as f64).sqrt()
}

/// Score noise from the reference speaker's two sweeps in each run: the same assessment with
/// every take's reference replaced by its last sweep. Returns the estimated standard deviation of
/// the full-take assessment score, scaled by [`within_run_scale`] to account for unvaried channels.
pub fn within_run_sigma(takes: &[TakeInput], alternates: &[TakeInput], opts: &AssessOptions) -> Option<f64> {
    if takes.is_empty() || takes.len() != alternates.len() {
        return None;
    }
    let a = assess(takes, opts).score;
    let b = assess(alternates, opts).score;
    let scale = within_run_scale(takes[0].report);
    Some((a - b).abs() / std::f64::consts::SQRT_2 * scale)
}

fn system_view(takes: &[TakeInput], mains: &[usize], subs: &[usize], opts: &AssessOptions) -> Option<SystemView> {
    let members: Vec<usize> = mains.iter().chain(subs).copied().collect();
    let prepared: Vec<(usize, &TakeInput, Prepared)> = takes
        .iter()
        .enumerate()
        .filter_map(|(i, t)| Prepared::new(t.measurement, &members).map(|p| (i, t, p)))
        .collect();
    if prepared.is_empty() {
        return None;
    }
    let fc = opts.crossover_hz.filter(|_| !subs.is_empty());
    let base: Vec<MemberCfg> = members
        .iter()
        .map(|ch| {
            let is_sub = subs.contains(ch);
            let xover = match (fc, is_sub) {
                (Some(f), true) => Xover::LowPass(f),
                (Some(f), false) => Xover::HighPass(f),
                (None, _) => Xover::None,
            };
            MemberCfg { xover, ..Default::default() }
        })
        .collect();
    let is_sub: Vec<bool> = members.iter().map(|ch| subs.contains(ch)).collect();
    let align_fc = fc.or(opts.align_crossover_hz).unwrap_or(80.0);
    let alignment = if opts.align_subs && !subs.is_empty() && !mains.is_empty() {
        let pts: Vec<&Prepared> = prepared.iter().map(|(_, _, p)| p).collect();
        align_subs(&pts, &base, &is_sub, align_fc, &opts.target)
    } else {
        None
    };
    let cfg = alignment.as_ref().map_or_else(|| base.clone(), |a| a.cfg.clone());

    let bgrid = bass_grid();
    let report_grid = &takes[0].report.grid;
    let dgrid: Vec<f64> = report_grid.iter().copied().filter(|f| *f <= 500.0).collect();

    struct PerTake {
        point: usize,
        bass: Vec<f64>,
        display: Vec<f64>,
        display_measured: Option<Vec<f64>>,
        power_sum: Vec<f64>,
        /// Ringing at every bass frequency; the band's low edge is only known later.
        ringing: Vec<Ringing>,
    }
    let per: Vec<PerTake> = prepared
        .iter()
        .map(|(_, t, p)| {
            let df = p.df();
            let spec_of =
                |c: &[MemberCfg]| Spectrum::from_power(p.combine(c).iter().map(|v| v.norm_sqr()).collect(), df);
            let s = spec_of(&cfg);
            let display_measured =
                alignment.as_ref().map(|_| spec_of(&base).smoothed_db(&dgrid, opts.display_smoothing, t.calibration));
            // Incoherent sum of the members with the same settings.
            let mut inc = vec![0.0; p.bins()];
            for (k, c) in cfg.iter().enumerate() {
                let mut single = vec![MemberCfg { gain_db: -300.0, ..Default::default() }; cfg.len()];
                single[k] = *c;
                for (acc, v) in inc.iter_mut().zip(p.combine(&single)) {
                    *acc += v.norm_sqr();
                }
            }
            let inc = Spectrum::from_power(inc, df);
            let (ir, peak) = p.impulse_response(&cfg);
            PerTake {
                point: t.point,
                bass: s.smoothed_db(&bgrid, 6.0, t.calibration),
                display: s.smoothed_db(&dgrid, opts.display_smoothing, t.calibration),
                display_measured,
                power_sum: inc.smoothed_db(&dgrid, opts.display_smoothing, t.calibration),
                ringing: bass_ringing_decays(&ir, peak, p.fs),
            }
        })
        .collect();

    // Average repeats per point (power), then across points (power) for the area curve.
    let power_avg = |curves: &[&Vec<f64>]| -> Vec<f64> {
        let n = curves.len().max(1) as f64;
        (0..curves[0].len())
            .map(|i| 10.0 * (curves.iter().map(|c| 10f64.powf(c[i] / 10.0)).sum::<f64>() / n).max(1e-30).log10())
            .collect()
    };
    let mut by_point: BTreeMap<usize, Vec<&PerTake>> = BTreeMap::new();
    for t in &per {
        by_point.entry(t.point).or_default().push(t);
    }
    let point_bass: Vec<Vec<f64>> =
        by_point.values().map(|v| power_avg(&v.iter().map(|t| &t.bass).collect::<Vec<_>>())).collect();
    let point_display: Vec<Vec<f64>> =
        by_point.values().map(|v| power_avg(&v.iter().map(|t| &t.display).collect::<Vec<_>>())).collect();
    let area_bass = power_avg(&point_bass.iter().collect::<Vec<_>>());
    let curve_db = power_avg(&point_display.iter().collect::<Vec<_>>());
    let curve_as_measured_db =
        per.iter().map(|t| t.display_measured.as_ref()).collect::<Option<Vec<_>>>().map(|v| power_avg(&v));
    let power_sum_db = power_avg(&per.iter().map(|t| &t.power_sum).collect::<Vec<_>>());
    let spread_db = (point_display.len() >= 2).then(|| {
        let lo = (0..dgrid.len()).map(|i| point_display.iter().map(|c| c[i]).fold(f64::INFINITY, f64::min)).collect();
        let hi =
            (0..dgrid.len()).map(|i| point_display.iter().map(|c| c[i]).fold(f64::NEG_INFINITY, f64::max)).collect();
        (lo, hi)
    });

    let extension = extension_hz(&bgrid, &area_bass);
    let lo = bass_low_edge_hz(extension);
    let band = (lo, BASS_TOP_HZ);
    let sel: Vec<usize> = (0..bgrid.len()).filter(|&i| bgrid[i] >= band.0 && bgrid[i] <= band.1).collect();
    let g: Vec<f64> = sel.iter().map(|&i| bgrid[i]).collect();
    let y: Vec<f64> = sel.iter().map(|&i| area_bass[i]).collect();
    let roughness_db = bass_roughness(&g, &y, opts.eq_plan);
    let consistency_db = (point_bass.len() >= 2).then(|| {
        mean(sel.iter().map(|&i| {
            let vals: Vec<f64> = point_bass.iter().map(|c| c[i]).collect();
            let m = vals.iter().sum::<f64>() / vals.len() as f64;
            (vals.iter().map(|v| (v - m).powi(2)).sum::<f64>() / (vals.len() - 1) as f64).sqrt()
        }))
        .unwrap_or(0.0)
    });

    // Bass level vs target, relative to the mains' midrange as they play together (power sum).
    let level_vs_target_db = if mains.is_empty() {
        None
    } else {
        let mids: Vec<f64> = takes
            .iter()
            .filter_map(|t| {
                let p: f64 = mains
                    .iter()
                    .filter_map(|ch| t.report.speaker(*ch))
                    .map(|s| 10f64.powf(s.level_abs_db / 10.0))
                    .sum();
                (p > 0.0).then(|| 10.0 * p.log10())
            })
            .collect();
        let mid = mean(mids.iter().copied())?;
        let mid_grid = log_grid(300.0, 3_000.0, 24);
        let t_mid = mean(mid_grid.iter().map(|f| opts.target.db_at(*f)))?;
        let lo = band.0.max(35.0);
        // Median, like the subwoofer trim: dips (which no level setting fills) and narrow
        // modal peaks do not move the level estimate.
        let dev: Vec<f64> = bgrid
            .iter()
            .zip(&area_bass)
            .filter(|(f, _)| **f >= lo && **f <= 120.0)
            .map(|(f, y)| y - opts.target.db_at(*f))
            .collect();
        (!dev.is_empty()).then(|| crate::sum::median(dev) - (mid - t_mid))
    };

    let ringing = {
        // Only frequencies the system reproduces (the same band as bass smoothness).
        let decays: Vec<Ringing> = per.iter().filter_map(|t| longest_ringing_above(&t.ringing, band.0)).collect();
        decays
            .iter()
            .max_by(|a, b| a.decay_ms.total_cmp(&b.decay_ms))
            .map(|r| Ringing { decay_ms: decays.iter().map(|d| d.decay_ms).sum::<f64>() / decays.len() as f64, ..*r })
    };

    // Where interference helps or hurts (coherent sum vs power sum), in the bass.
    let mut notes = Vec::new();
    if members.len() >= 2 {
        let gain: Vec<(f64, f64)> = dgrid
            .iter()
            .zip(curve_db.iter().zip(&power_sum_db))
            .filter(|(f, _)| **f >= band.0 && **f <= 200.0)
            .map(|(f, (a, b))| (*f, a - b))
            .collect();
        if let Some(&(f, g)) = gain.iter().min_by(|a, b| a.1.total_cmp(&b.1)) {
            if g <= -6.0 {
                notes.push(format!(
                    "At {f:.0} Hz the speakers cancel each other: together they are {:.0} dB below what they \
                     give separately. That is a dip no EQ can fill — moving one of them changes it.",
                    -g
                ));
            }
        }
        if mains.len() == 2 && subs.is_empty() && opts.shared_sub {
            notes.push(
                "Stereo-fed subwoofer (combined): this coherent sum is what you hear on mono bass. \
                 Move the subwoofer or adjust its phase/gain knobs and compare positions, or switch \
                 Setup → Shared sub (2.1) to \u{201c}Separate (2 passes)\u{201d} to isolate and align it."
                    .to_string(),
            );
        } else if mains.len() == 2 && subs.is_empty() {
            // The odd width modes: symmetric L/R cancel them, so compare with the speakers alone.
            let lr_alone: Vec<f64> =
                mains.iter().filter_map(|ch| takes[0].report.speaker(*ch).map(|s| s.bass_rough_db)).collect();
            if let Some(alone) = mean(lr_alone.iter().copied()) {
                if roughness_db + 1.0 < alone {
                    notes.push(format!(
                        "Playing together, left and right smooth each other's bass: ±{roughness_db:.1} dB \
                         together vs ±{alone:.1} dB each alone (interference cancels some room modes)."
                    ));
                } else if roughness_db > alone + 1.0 {
                    notes.push(format!(
                        "Playing together, left and right make the bass rougher: ±{roughness_db:.1} dB together \
                         vs ±{alone:.1} dB each alone. Their distances to the room boundaries differ in a way that \
                         makes them fight; mirror-symmetric placement usually helps."
                    ));
                }
            }
        }
    }
    if let Some(a) = &alignment {
        for s in &a.subs {
            let label =
                takes[0].report.speaker(s.channel).map_or_else(|| format!("Ch {}", s.channel + 1), |r| r.label.clone());
            notes.push(format!(
                "{label}: delay {:+.2} ms{}, level {:+.1} dB. Crossover region ±{:.1} → ±{:.1} dB, summation {:+.1} → {:+.1} dB.",
                s.delay_ms,
                if s.invert { ", polarity inverted" } else { "" },
                s.gain_db,
                a.rms_before_db,
                a.rms_after_db,
                a.efficiency_before_db,
                a.efficiency_after_db
            ));
        }
    }

    let mut label = members
        .iter()
        .map(|ch| takes[0].report.speaker(*ch).map_or_else(|| format!("Ch {}", ch + 1), |s| s.role.name().to_string()))
        .collect::<Vec<_>>()
        .join(" + ");
    if opts.shared_sub && subs.is_empty() && !mains.is_empty() {
        label.push_str(" + Subwoofer (shared)");
    }
    Some(SystemView {
        label,
        channels: members,
        grid: dgrid,
        curve_db,
        curve_as_measured_db,
        spread_db,
        power_sum_db,
        alignment,
        band,
        extension_hz: extension,
        roughness_db,
        consistency_db,
        level_vs_target_db,
        ringing,
        notes,
    })
}
