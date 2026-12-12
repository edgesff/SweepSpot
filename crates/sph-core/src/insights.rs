//! Per-measurement report: every speaker's own response, metrics and plain-language hints,
//! mirror-pair symmetry, channel settings for an AV receiver, and signal-chain checks.
//!
//! Everything here describes **one run at one mic position**. Combining speakers (coherent
//! sums), several runs and mic positions into the score that decides the best placement is
//! [`crate::assess`]'s job.
//!
//! Hints are heuristic and deliberately conservative: they point at likely causes (boundary
//! interference, room modes, early reflections, left/right asymmetry) so a user knows *which
//! way* to move a speaker, then re-measures to confirm.

use crate::analysis::{Measurement, SpeakerCapture};
use crate::calibration::Calibration;
use crate::channels::{default_role, role_label, Role};
use crate::groupdelay::{bass_ringing, Ringing};
use crate::preference::{narrow_band_deviation, score_speaker, PreferenceScore, TargetCurve};
use crate::response::{band_mean_db, log_grid, Spectrum};
use crate::score::{
    bass_low_edge_hz, bass_roughness, symmetry_quality, EarlyReflections, EqPlan, SpeakerScore, TonalFit,
};
use crate::stereo_sub::{detect_shared_sub, SharedSubDetection, StereoSubKind};
use crate::timing::analytic_envelope;
use crate::{lin_to_db, SPEED_OF_SOUND};

/// Grid of the stored bass curves (1/6-octave smoothed), Hz.
pub fn bass_grid() -> Vec<f64> {
    log_grid(20.0, 320.0, 96)
}

#[derive(Clone, Debug, PartialEq)]
pub struct ReportOptions {
    /// Display smoothing as an octave fraction N (1/N octave). 0 = none.
    pub smoothing: f64,
    pub grid_points: usize,
    pub f_min: f64,
    pub f_max: f64,
    /// Absolute distance from the mic to the reference speaker in this run, if known.
    pub ref_distance_m: Option<f64>,
    pub speed_of_sound: f64,
    /// Total channels of the output device (for channel labels).
    pub channel_count: usize,
    /// Role per output channel (index = channel). Missing entries use the default layout.
    pub roles: Vec<Role>,
    /// Preferred in-room response used for the target comparison.
    pub target: TargetCurve,
    pub eq_plan: EqPlan,
    /// Stereo 2.1 handling when a subwoofer is fed automatically from L/R.
    pub stereo_sub: StereoSubKind,
}

impl Default for ReportOptions {
    fn default() -> Self {
        Self {
            smoothing: 12.0,
            grid_points: 400,
            f_min: 20.0,
            f_max: 20_000.0,
            ref_distance_m: None,
            speed_of_sound: SPEED_OF_SOUND,
            channel_count: 2,
            roles: Vec::new(),
            target: TargetCurve::default(),
            eq_plan: EqPlan::None,
            stereo_sub: StereoSubKind::None,
        }
    }
}

impl ReportOptions {
    pub fn role(&self, channel: usize) -> Role {
        self.roles.get(channel).copied().unwrap_or_else(|| default_role(channel, self.channel_count.max(channel + 1)))
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Feature {
    pub freq_hz: f64,
    /// Deviation from the local trend, dB (negative for dips).
    pub level_db: f64,
}

/// What a placement hint is about (lets the UI show an icon / colour per kind).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HintKind {
    Dip,
    Peak,
    Reflection,
    BassLevel,
    Noise,
    Info,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Hint {
    pub kind: HintKind,
    pub text: String,
}

impl Hint {
    fn new(kind: HintKind, text: String) -> Self {
        Self { kind, text }
    }
}

#[derive(Clone, Debug)]
pub struct SpeakerReport {
    pub channel: usize,
    pub label: String,
    pub role: Role,
    pub is_sub: bool,
    pub is_reference: bool,
    /// Response on the report grid with display smoothing, dB.
    pub curve_db: Vec<f64>,
    /// 1/6-octave response on [`bass_grid`], dB (calibrated).
    pub bass_db: Vec<f64>,
    /// 1/3-octave level 300 Hz–3 kHz (subs: 40–100 Hz), dB (calibrated when a mic calibration is supplied).
    pub level_abs_db: f64,
    /// Arrival relative to the reference speaker, ms.
    pub delay_ms: f64,
    /// Absolute distance if the reference distance is known.
    pub distance_m: Option<f64>,
    /// Level relative to the reference speaker (300 Hz–3 kHz; subs 40–100 Hz), dB.
    pub level_db: f64,
    /// This speaker's own bass roughness (alone, after the planned EQ), dB.
    pub bass_rough_db: f64,
    pub dip: Option<Feature>,
    pub peak: Option<Feature>,
    pub snr_db: f64,
    /// Olive/Harman preference estimate (main speakers; information only, not scored).
    pub preference: Option<PreferenceScore>,
    /// Tonal balance above the bass (main speakers).
    pub tonal: Option<TonalFit>,
    /// Early-reflection metrics (main speakers only).
    pub early: Option<EarlyReflections>,
    /// Longest ringing below 300 Hz, above the speaker's own low edge
    /// ([`crate::score::bass_low_edge_hz`]; see [`crate::groupdelay::bass_ringing`]).
    pub ringing: Option<Ringing>,
    /// Diagnostic score of this speaker alone (see [`crate::score`]).
    pub score: SpeakerScore,
    pub notes: Vec<Hint>,
}

#[derive(Clone, Debug)]
pub struct PairReport {
    /// Indices into `MeasurementReport::speakers` (left member first).
    pub left: usize,
    pub right: usize,
    pub name: String,
    /// Right minus left distance, cm.
    pub distance_diff_cm: f64,
    /// Right minus left level, dB.
    pub level_diff_db: f64,
    /// RMS difference of the (level-matched) 1/6-octave responses 200 Hz–5 kHz, dB.
    pub response_diff_db: f64,
    /// Symmetry quality 0..1 (see [`crate::score::symmetry_quality`]).
    pub symmetry: f64,
    pub notes: Vec<String>,
}

/// What to dial into an AV receiver / DSP so every channel arrives together and equally loud.
#[derive(Clone, Debug, PartialEq)]
pub struct ChannelSetting {
    pub channel: usize,
    pub label: String,
    /// Absolute distance (needs the reference distance).
    pub distance_m: Option<f64>,
    /// Delay to add so this channel arrives with the farthest one, ms.
    pub delay_ms: f64,
    /// Level change so this channel matches the reference, dB.
    pub trim_db: f64,
}

#[derive(Clone, Debug)]
pub struct MeasurementReport {
    pub grid: Vec<f64>,
    pub speakers: Vec<SpeakerReport>,
    pub pairs: Vec<PairReport>,
    pub channel_settings: Vec<ChannelSetting>,
    /// Signal-chain observations (bass management, distortion, …).
    pub chain_notes: Vec<String>,
    /// Shared stereo-fed subwoofer detection (when measuring stereo L/R without a discrete sub).
    pub shared_sub: Option<SharedSubDetection>,
    pub clock_drift_ppm: f64,
    pub latency_ms: f64,
    pub repeatability_db: Option<f64>,
    pub min_snr_db: f64,
    pub input_peak_dbfs: f64,
    pub warnings: Vec<String>,
}

impl MeasurementReport {
    pub fn speaker(&self, channel: usize) -> Option<&SpeakerReport> {
        self.speakers.iter().find(|s| s.channel == channel)
    }

    /// The (first) front pair, if both were measured.
    pub fn front_pair(&self) -> Option<&PairReport> {
        self.pairs.iter().find(|p| self.speakers[p.left].role == Role::Left)
    }
}

/// Linear fit y = a + b·log2(f); returns (a, b).
fn log_trend(freqs: &[f64], y: &[f64]) -> (f64, f64) {
    let n = freqs.len() as f64;
    let xs: Vec<f64> = freqs.iter().map(|f| f.log2()).collect();
    let mx = xs.iter().sum::<f64>() / n;
    let my = y.iter().sum::<f64>() / n;
    let sxx: f64 = xs.iter().map(|x| (x - mx).powi(2)).sum();
    let sxy: f64 = xs.iter().zip(y).map(|(x, y)| (x - mx) * (y - my)).sum();
    let b = if sxx > 0.0 { sxy / sxx } else { 0.0 };
    (my - b * mx, b)
}

/// Strongest reflection and early energy 1–15 ms after the direct sound.
///
/// Measured on the 700 Hz–5 kHz band of the IR: that is where comb filtering from early
/// reflections colours the sound and blurs the image most, and band-limiting puts the
/// (broadband) direct sound and the (duller) reflections on an equal footing.
pub fn early_reflections(ir: &[f64], peak: f64, fs: f64, c: f64) -> Option<EarlyReflections> {
    let p = peak.round().max(0.0) as usize;
    let start = p.saturating_sub((0.003 * fs) as usize);
    let end = (p + (0.018 * fs) as usize).min(ir.len());
    if end <= start + 32 {
        return None;
    }
    let mut seg = ir[start..end].to_vec();
    crate::filters::Biquad::highpass(fs, 700.0, 0.707).process(&mut seg);
    crate::filters::Biquad::lowpass(fs, 5_000.0, 0.707).process(&mut seg);
    let env = analytic_envelope(&seg, 1);
    let ms = |t: f64| (t * 0.001 * fs) as usize;
    // The filters delay the direct sound slightly: re-find its peak near the broadband one.
    let guess = p - start;
    let lo = guess.saturating_sub(ms(0.3));
    let hi = (guess + ms(1.0)).min(env.len());
    let pk = (lo..hi).max_by(|&a, &b| env[a].total_cmp(&env[b]))?;
    let direct_lo = pk.saturating_sub(ms(0.5));
    let direct_hi = (pk + ms(1.0)).min(env.len());
    let direct_peak = env[pk];
    let direct_energy: f64 = env[direct_lo..direct_hi].iter().map(|v| v * v).sum();
    if direct_peak <= 0.0 || direct_energy <= 0.0 {
        return None;
    }
    let first = direct_hi;
    let last = (pk + ms(15.0)).min(env.len());
    if last <= first + 2 {
        return None;
    }
    let early_energy: f64 = env[first..last].iter().map(|v| v * v).sum();
    let half = ms(0.25).max(1);
    let mut strongest: Option<(usize, f64)> = None;
    let mut maxima: Vec<(usize, f64)> = Vec::new();
    for i in first.max(half)..last.min(env.len().saturating_sub(half)) {
        let v = env[i];
        if env[i - half..=i + half].iter().all(|&w| w <= v) {
            maxima.push((i, v));
            if strongest.is_none_or(|(_, b)| v > b) {
                strongest = Some((i, v));
            }
        }
    }
    let (si, sv) = strongest.unwrap_or((first, env[first]));
    let threshold = direct_peak * crate::db_to_lin(-10.0);
    let strong_count = maxima.iter().filter(|(_, v)| *v >= threshold).count();
    let delay_s = (si as f64 - pk as f64) / fs;
    Some(EarlyReflections {
        strongest_db: lin_to_db(sv / direct_peak),
        strongest_delay_ms: delay_s * 1000.0,
        strongest_extra_m: delay_s * c,
        energy_db: 10.0 * (early_energy / direct_energy).max(1e-12).log10(),
        strong_count,
    })
}

/// Upper edge of the tonal-balance score, Hz. Above ~12 kHz a measurement says more about the
/// microphone (calibration, aim) than about the placement, and placement barely changes it.
pub const TONAL_TOP_HZ: f64 = 12_000.0;

/// Tonal balance above the bass. `third` is the 1/3-octave and `sixth` the 1/6-octave
/// response on `grid`.
fn tonal_fit(grid: &[f64], third: &[f64], sixth: &[f64], target: &TargetCurve) -> TonalFit {
    let off = target.alignment_db(grid, third);
    let mut dev = Vec::new();
    let mut pts = Vec::new();
    for (&f, &y) in grid.iter().zip(third) {
        if (300.0..=TONAL_TOP_HZ).contains(&f) && y.is_finite() {
            let d = y - (target.db_at(f) + off);
            dev.push(d);
            if f <= 10_000.0 {
                pts.push((f, d));
            }
        }
    }
    let target_rms_db = (dev.iter().map(|d| d * d).sum::<f64>() / dev.len().max(1) as f64).sqrt();
    let (fs, ds): (Vec<f64>, Vec<f64>) = pts.into_iter().unzip();
    let tilt = if fs.len() > 2 { log_trend(&fs, &ds).1 } else { 0.0 };
    let nbd_db = narrow_band_deviation(grid, sixth, 300.0, TONAL_TOP_HZ).unwrap_or(0.0);
    TonalFit { target_rms_db, nbd_db, tilt_vs_target_db_oct: tilt }
}

/// 1/6-octave bass curve of a capture on [`bass_grid`].
pub fn capture_bass_db(cap: &SpeakerCapture, fs: f64, cal: Option<&Calibration>) -> Vec<f64> {
    Spectrum::from_ir(&cap.ir, fs, 32_768).smoothed_db(&bass_grid(), 6.0, cal)
}

/// Report for one speaker. `ref_level` is the reference speaker's absolute level (None while
/// building the reference itself).
fn speaker_report(
    m: &Measurement,
    cap: &SpeakerCapture,
    cal: Option<&Calibration>,
    opts: &ReportOptions,
    grid: &[f64],
    shared_sub_fc: Option<f64>,
) -> SpeakerReport {
    let c = opts.speed_of_sound;
    let role = opts.role(cap.channel);
    let label = if opts.stereo_sub == StereoSubKind::Separated {
        match role {
            Role::Left => "Left".to_string(),
            Role::Right => "Right".to_string(),
            Role::Sub => "Subwoofer (2.1)".to_string(),
            _ => role_label(cap.channel, opts.channel_count.max(cap.channel + 1), role),
        }
    } else {
        role_label(cap.channel, opts.channel_count.max(cap.channel + 1), role)
    };
    let is_sub = role.is_sub();
    let is_reference = cap.channel == m.reference_channel;
    let spec = Spectrum::from_ir(&cap.ir, m.fs, 32_768);
    let curve_db = spec.smoothed_db(grid, opts.smoothing, cal);
    let third = spec.smoothed_db(grid, 3.0, cal);
    let sixth = spec.smoothed_db(grid, 6.0, cal);
    let level_abs_db =
        if is_sub { band_mean_db(grid, &third, 40.0, 100.0) } else { band_mean_db(grid, &third, 300.0, 3_000.0) }
            .unwrap_or(0.0);
    let bgrid = bass_grid();
    let bass_db = spec.smoothed_db(&bgrid, 6.0, cal);

    // Bass analysis of this speaker alone.
    let (lo, hi) = if is_sub { (20.0, 150.0) } else { (35.0, 300.0) };
    let band: Vec<(f64, f64)> =
        bgrid.iter().copied().zip(bass_db.iter().copied()).filter(|(f, _)| *f >= lo && *f <= hi).collect();
    let (bg, bdb): (Vec<f64>, Vec<f64>) = band.into_iter().unzip();
    let bass_rough_db = bass_roughness(&bg, &bdb, opts.eq_plan);
    let (a, b) = log_trend(&bg, &bdb);

    let detail_grid = log_grid(lo, hi, 160);
    let detail: Vec<f64> = spec
        .smoothed_db(&detail_grid, 12.0, cal)
        .iter()
        .zip(&detail_grid)
        .map(|(y, f)| y - (a + b * f.log2()))
        .collect();
    let dip = detail_grid
        .iter()
        .zip(&detail)
        .filter(|(f, _)| **f >= lo.max(40.0))
        .min_by(|x, y| x.1.total_cmp(y.1))
        .filter(|(_, d)| **d <= -6.0)
        .map(|(f, d)| Feature { freq_hz: *f, level_db: *d });
    let peak = detail_grid
        .iter()
        .zip(&detail)
        .filter(|(f, _)| **f <= hi.min(200.0))
        .max_by(|x, y| x.1.total_cmp(y.1))
        .filter(|(_, d)| **d >= 5.0)
        .map(|(f, d)| Feature { freq_hz: *f, level_db: *d });
    let preference = (!is_sub).then(|| score_speaker(&cap.ir, cap.peak_in_ir, m.fs, &spec, cal, &opts.target));
    let tonal = (!is_sub).then(|| tonal_fit(grid, &third, &sixth, &opts.target));
    let early = if is_sub { None } else { early_reflections(&cap.ir, cap.peak_in_ir, m.fs, c) };
    // Ringing only where this speaker actually plays (a sub is judged on its own passband).
    let extension = if is_sub {
        crate::assess::extension_hz_from(&bgrid, &bass_db, 40.0, 100.0)
    } else {
        crate::assess::extension_hz(&bgrid, &bass_db)
    };
    let ringing = bass_ringing(&cap.ir, cap.peak_in_ir, m.fs, bass_low_edge_hz(extension));
    let score = SpeakerScore::new(is_sub, bass_rough_db, ringing.map(|r| r.decay_ms), early.as_ref(), tonal.as_ref());

    let mut notes = Vec::new();
    if let Some(d) = dip {
        let from_shared_sub = !is_sub && shared_sub_fc.is_some_and(|fc| d.freq_hz <= fc * 1.25);
        notes.push(Hint::new(
            HintKind::Dip,
            if let Some(fc) = shared_sub_fc.filter(|_| from_shared_sub) {
                format!(
                    "Dip of {:.0} dB at {:.0} Hz (in the shared subwoofer's range, below ~{fc:.0} Hz). \
                     Moving the subwoofer or adjusting its phase — rather than moving this speaker — \
                     changes this dip; a room-mode null moves with the seat instead.",
                    d.level_db, d.freq_hz
                )
            } else {
                format!(
                    "Dip of {:.0} dB at {:.0} Hz. Typical of a boundary about {:.2} m from the speaker \
                     (wall behind or beside it, or the floor), or of a room-mode null at the seat. \
                     Moving the speaker 15–30 cm toward or away from that boundary moves a boundary dip; \
                     a mode null moves with the seat instead.",
                    d.level_db,
                    d.freq_hz,
                    c / (4.0 * d.freq_hz)
                )
            },
        ));
    }
    if let Some(p) = peak {
        let from_shared_sub = !is_sub && shared_sub_fc.is_some_and(|fc| p.freq_hz <= fc * 1.25);
        notes.push(Hint::new(
            HintKind::Peak,
            if from_shared_sub {
                format!(
                    "Peak of +{:.0} dB at {:.0} Hz: a room mode driven mainly by the shared subwoofer. \
                     Moving the subwoofer or the seat changes how strongly it is excited.",
                    p.level_db, p.freq_hz
                )
            } else {
                format!(
                    "Peak of +{:.0} dB at {:.0} Hz: a room mode. Moving the speaker or the seat changes \
                     how strongly it is excited.",
                    p.level_db, p.freq_hz
                )
            },
        ));
    }
    if let Some(e) = early.filter(|e| e.strongest_db >= -10.0) {
        notes.push(Hint::new(
            HintKind::Reflection,
            format!(
                "Strong early reflection ({:.0} dB) {:.1} ms after the direct sound: a surface with a \
                 {:.2} m longer path (desk, floor, side wall or ceiling). Toe-in, moving the speaker \
                 forward of a desk edge, or absorption at the reflection point weakens it.",
                e.strongest_db, e.strongest_delay_ms, e.strongest_extra_m
            ),
        ));
    }
    if let Some(t) = tonal {
        if t.tilt_vs_target_db_oct >= 0.6 {
            notes.push(Hint::new(
                HintKind::Info,
                format!(
                    "Brighter than your target ({:+.1} dB/octave above 300 Hz). Less toe-in, or more \
                     distance to the seat, softens the treble.",
                    t.tilt_vs_target_db_oct
                ),
            ));
        } else if t.tilt_vs_target_db_oct <= -0.6 {
            notes.push(Hint::new(
                HintKind::Info,
                format!(
                    "Duller than your target ({:+.1} dB/octave above 300 Hz). More toe-in (aim the \
                     tweeter closer to your ears) brings the treble up.",
                    t.tilt_vs_target_db_oct
                ),
            ));
        }
    }
    if cap.snr_db < 35.0 {
        notes.push(Hint::new(
            HintKind::Noise,
            format!("Low signal-to-noise ratio ({:.0} dB). Raise the volume or reduce background noise.", cap.snr_db),
        ));
    }
    if is_sub {
        notes.push(Hint::new(
            HintKind::Info,
            if opts.stereo_sub == StereoSubKind::Separated {
                "Subwoofer (extracted from two-pass stereo 2.1): its phase, polarity and level are \
                 optimised against the mains in the System section."
                    .to_string()
            } else {
                "Subwoofer: its arrival time is approximate (low frequencies only); its delay is set from \
                 the summed response with the mains instead."
                    .to_string()
            },
        ));
    }

    SpeakerReport {
        channel: cap.channel,
        label,
        role,
        is_sub,
        is_reference,
        curve_db,
        bass_db,
        level_abs_db,
        delay_ms: cap.delay_s * 1000.0,
        distance_m: opts.ref_distance_m.map(|d| d + cap.delay_s * c),
        level_db: level_abs_db,
        bass_rough_db,
        dip,
        peak,
        snr_db: cap.snr_db,
        preference,
        tonal,
        early,
        ringing,
        score,
        notes,
    }
}

fn detect_shared_sub_for_report(m: &Measurement, opts: &ReportOptions) -> Option<SharedSubDetection> {
    let has_sub = m.speakers.iter().any(|c| opts.role(c.channel).is_sub());
    if has_sub {
        return None;
    }
    let l = m.speakers.iter().find(|c| opts.role(c.channel) == Role::Left)?.channel;
    let r = m.speakers.iter().find(|c| opts.role(c.channel) == Role::Right)?.channel;
    detect_shared_sub(m, l, r)
}

/// Build the report for one measurement.
pub fn build_report(m: &Measurement, cal: Option<&Calibration>, opts: &ReportOptions) -> MeasurementReport {
    let grid = log_grid(opts.f_min, opts.f_max, opts.grid_points);
    let shared_sub = detect_shared_sub_for_report(m, opts);
    let shared_sub_fc = (opts.stereo_sub == StereoSubKind::Combined)
        .then(|| shared_sub.and_then(|d| d.estimated_crossover_hz).unwrap_or(90.0));
    let mut speakers: Vec<SpeakerReport> =
        m.speakers.iter().map(|cap| speaker_report(m, cap, cal, opts, &grid, shared_sub_fc)).collect();
    let ref_level = speakers.iter().find(|s| s.is_reference).map_or(0.0, |s| s.level_abs_db);
    for s in &mut speakers {
        s.level_db = s.level_abs_db - ref_level;
    }
    finish_report(m, cal, opts, grid, speakers, shared_sub)
}

/// The same report with the reference speaker taken from the run's *last* sweep: used to see
/// how much the result moves from measurement noise alone. Reuses `base` for every other speaker.
pub fn build_report_reference_last(
    m: &Measurement,
    base: &MeasurementReport,
    cal: Option<&Calibration>,
    opts: &ReportOptions,
) -> Option<(Measurement, MeasurementReport)> {
    let alt = m.with_reference_last()?;
    let cap = alt.capture(alt.reference_channel)?;
    let shared_sub_fc = (opts.stereo_sub == StereoSubKind::Combined)
        .then(|| base.shared_sub.and_then(|d| d.estimated_crossover_hz).unwrap_or(90.0));
    let mut sr = speaker_report(&alt, cap, cal, opts, &base.grid, shared_sub_fc);
    sr.level_db = 0.0;
    let mut speakers = base.speakers.clone();
    if let Some(s) = speakers.iter_mut().find(|s| s.channel == alt.reference_channel) {
        *s = sr;
    }
    let report = finish_report(&alt, cal, opts, base.grid.clone(), speakers, base.shared_sub);
    Some((alt, report))
}

fn finish_report(
    m: &Measurement,
    cal: Option<&Calibration>,
    opts: &ReportOptions,
    grid: Vec<f64>,
    speakers: Vec<SpeakerReport>,
    shared_sub: Option<SharedSubDetection>,
) -> MeasurementReport {
    let c = opts.speed_of_sound;
    // Mirror pairs.
    let mut pairs = Vec::new();
    for (li, l) in speakers.iter().enumerate() {
        if !l.role.is_left_side() {
            continue;
        }
        let Some(partner) = l.role.mirror() else { continue };
        if let Some(ri) = speakers.iter().position(|s| s.role == partner) {
            let sixth_l = Spectrum::from_ir(&m.speakers[li].ir, m.fs, 32_768).smoothed_db(&grid, 6.0, cal);
            let sixth_r = Spectrum::from_ir(&m.speakers[ri].ir, m.fs, 32_768).smoothed_db(&grid, 6.0, cal);
            pairs.push(pair_report(&speakers, &sixth_l, &sixth_r, &grid, li, ri, c));
        }
    }

    // Channel settings: align every arrival to the farthest speaker, trims to the reference.
    let max_delay = speakers.iter().filter(|s| !s.is_sub).map(|s| s.delay_ms).fold(f64::NEG_INFINITY, f64::max);
    let channel_settings = speakers
        .iter()
        .map(|s| ChannelSetting {
            channel: s.channel,
            label: s.label.clone(),
            distance_m: s.distance_m,
            delay_ms: if max_delay.is_finite() { (max_delay - s.delay_ms).max(0.0) } else { 0.0 },
            trim_db: -s.level_db,
        })
        .collect();

    let mut chain_notes = Vec::new();
    // Bass management: a main speaker whose deep bass has the *same* modal fingerprint as a
    // subwoofer's is being played by that subwoofer (an AV receiver redirecting the bass of
    // speakers set to "small"). Two different sources at different places never match closely.
    let deep = |s: &SpeakerReport| -> Vec<f64> {
        let g = bass_grid();
        let pts: Vec<(f64, f64)> =
            g.iter().copied().zip(s.bass_db.iter().copied()).filter(|(f, _)| (25.0..=70.0).contains(f)).collect();
        let (fs, ys): (Vec<f64>, Vec<f64>) = pts.into_iter().unzip();
        let (a, b) = log_trend(&fs, &ys);
        fs.iter().zip(&ys).map(|(f, y)| y - (a + b * f.log2())).collect()
    };
    for sub in speakers.iter().filter(|s| s.is_sub) {
        let ds = deep(sub);
        for main in speakers.iter().filter(|s| !s.is_sub) {
            let dm = deep(main);
            let corr = correlation(&ds, &dm);
            let main_deep = band_mean_db(&bass_grid(), &main.bass_db, 28.0, 45.0).unwrap_or(-200.0);
            let rel = main_deep - main.level_abs_db;
            if corr > 0.93 && rel > -8.0 {
                chain_notes.push(format!(
                    "{}'s deep bass looks exactly like {}'s (same room-mode pattern, r = {:.2}): an AV \
                     receiver or DSP is probably sending {}'s bass to the subwoofer (speakers set to \
                     \u{201c}small\u{201d}). That is fine for listening, but to judge {}'s own placement set it \
                     to \u{201c}large\u{201d} while measuring, or measure through an output without bass management.",
                    main.label, sub.label, corr, main.label, main.label
                ));
            }
        }
    }
    if opts.stereo_sub == StereoSubKind::None {
        if let Some(det) = shared_sub.filter(|d| d.detected) {
            let fc = det.estimated_crossover_hz.unwrap_or(80.0);
            chain_notes.push(format!(
                "Left and Right have nearly identical deep bass below ~{fc:.0} Hz (common-mode match, \
                 r = {:.2}): a subwoofer is likely being fed automatically from your stereo output. \
                 Choose \u{201c}Shared sub (2.1)\u{201d} under Setup → Speakers so SweepSpot accounts for it \
                 (or use \u{201c}Separate (2 passes)\u{201d} to isolate and align the subwoofer).",
                det.deep_corr
            ));
        }
    }
    // Distortion at the measurement level.
    let bass_thd =
        m.thd.iter().filter(|p| p.freq_hz <= 100.0 && !p.noise_limited).fold(None::<(f64, f64)>, |acc, p| {
            if acc.is_none_or(|(_, v)| p.percent > v) {
                Some((p.freq_hz, p.percent))
            } else {
                acc
            }
        });
    if let Some((f, pct)) = bass_thd {
        if pct >= 10.0 {
            chain_notes.push(format!(
                "High distortion: {pct:.0} % at {f:.0} Hz on the reference speaker. The speaker is near its \
                 limits; lower the volume a little so bass measurements stay clean."
            ));
        }
    }

    let min_snr_db = speakers.iter().map(|s| s.snr_db).fold(f64::INFINITY, f64::min);
    let mut warnings = Vec::new();
    if m.input_peak_dbfs > -1.0 {
        warnings.push("The microphone signal clipped. Lower the volume and measure again.".to_string());
    }
    if let Some(r) = m.repeatability_db {
        if r > 1.0 {
            warnings.push(format!(
                "The two reference sweeps differ by {r:.1} dB: noise or movement during the run. \
                 Consider measuring again."
            ));
        }
    }
    if m.clock_drift_ppm.abs() > 300.0 {
        warnings
            .push(format!("Unusually large clock difference between mic and playback ({:.0} ppm).", m.clock_drift_ppm));
    }

    MeasurementReport {
        grid,
        speakers,
        pairs,
        channel_settings,
        chain_notes,
        shared_sub,
        clock_drift_ppm: m.clock_drift_ppm,
        latency_ms: m.latency_s * 1000.0,
        repeatability_db: m.repeatability_db,
        min_snr_db,
        input_peak_dbfs: m.input_peak_dbfs,
        warnings,
    }
}

/// Pearson correlation of two equally long series (0 if degenerate).
pub fn correlation(a: &[f64], b: &[f64]) -> f64 {
    let n = a.len().min(b.len());
    if n < 3 {
        return 0.0;
    }
    let ma = a[..n].iter().sum::<f64>() / n as f64;
    let mb = b[..n].iter().sum::<f64>() / n as f64;
    let (mut sab, mut saa, mut sbb) = (0.0, 0.0, 0.0);
    for i in 0..n {
        let (x, y) = (a[i] - ma, b[i] - mb);
        sab += x * y;
        saa += x * x;
        sbb += y * y;
    }
    if saa <= 0.0 || sbb <= 0.0 {
        0.0
    } else {
        sab / (saa * sbb).sqrt()
    }
}

fn pair_report(
    speakers: &[SpeakerReport],
    sixth_l: &[f64],
    sixth_r: &[f64],
    grid: &[f64],
    l: usize,
    r: usize,
    c: f64,
) -> PairReport {
    let (ls, rs) = (&speakers[l], &speakers[r]);
    let distance_diff_cm = (rs.delay_ms - ls.delay_ms) / 1000.0 * c * 100.0;
    let level_diff_db = rs.level_db - ls.level_db;
    let diffs: Vec<f64> = grid
        .iter()
        .zip(sixth_r.iter().zip(sixth_l))
        .filter(|(f, _)| **f >= 200.0 && **f <= 5_000.0)
        .map(|(_, (a, b))| a - b)
        .collect();
    let mean = diffs.iter().sum::<f64>() / diffs.len().max(1) as f64;
    let response_diff_db = (diffs.iter().map(|d| (d - mean).powi(2)).sum::<f64>() / diffs.len().max(1) as f64).sqrt();

    let mut notes = Vec::new();
    if distance_diff_cm.abs() >= 2.0 {
        let (far, near) = if distance_diff_cm > 0.0 { (&rs.label, &ls.label) } else { (&ls.label, &rs.label) };
        notes.push(format!(
            "{far} is {:.1} cm farther from the mic than {near}. Move it about that much closer \
             for a centred image.",
            distance_diff_cm.abs()
        ));
    } else {
        notes.push(format!(
            "{} and {} are equidistant (within {:.1} cm).",
            ls.label,
            rs.label,
            distance_diff_cm.abs().max(0.1)
        ));
    }
    if level_diff_db.abs() >= 1.0 {
        let louder = if level_diff_db > 0.0 { &rs.label } else { &ls.label };
        notes.push(format!(
            "{louder} is {:.1} dB louder (300 Hz–3 kHz). Check toe-in and placement symmetry, \
             or balance the levels.",
            level_diff_db.abs()
        ));
    }
    if response_diff_db >= 2.0 {
        notes.push(format!(
            "{} and {} differ by {response_diff_db:.1} dB RMS (200 Hz–5 kHz): the surroundings of the \
             two speakers are not symmetric.",
            ls.label, rs.label
        ));
    }
    let symmetry = symmetry_quality(distance_diff_cm, level_diff_db, response_diff_db);
    let name = ls.role.pair_name().unwrap_or("Pair").to_string();
    PairReport { left: l, right: r, name, distance_diff_cm, level_diff_db, response_diff_db, symmetry, notes }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tonal_balance_ignores_the_top_octave() {
        let target = TargetCurve::default();
        let grid = log_grid(20.0, 20_000.0, 480);
        let on_target: Vec<f64> = grid.iter().map(|&f| target.db_at(f)).collect();
        // Treble 10 dB off above 13 kHz (mic roll-off, aim) must not change the score.
        let top_off: Vec<f64> =
            grid.iter().zip(&on_target).map(|(&f, &y)| if f > 13_000.0 { y - 10.0 } else { y }).collect();
        let a = tonal_fit(&grid, &on_target, &on_target, &target);
        let b = tonal_fit(&grid, &top_off, &top_off, &target);
        assert!(b.target_rms_db < 0.05, "{b:?}");
        assert!((a.quality() - b.quality()).abs() < 1e-9);
    }
}
