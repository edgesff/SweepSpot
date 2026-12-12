//! Runtime model: takes with their reports, positions with their assessment, and the ranking.
//!
//! Everything here is derived from the stored [`TakeData`] and the current analysis options,
//! so changing an option (EQ plan, crossover, target, calibration, temperature) simply
//! re-derives it — never a silent mix of old and new numbers.

use crate::session::{PositionData, TakeData, TakeKind};
use sph_core::analysis::Measurement;
use sph_core::assess::{assess, within_run_scale, AssessOptions, Assessment, TakeInput};
use sph_core::calibration::Calibration;
use sph_core::channels::Role;
use sph_core::crossover::{recommend_crossover, CrossoverRecommendation, DEFAULT_CANDIDATES_HZ};
use sph_core::groupdelay::{group_delay, time_frequency_map, GroupDelay, TimeFrequencyMap};
use sph_core::insights::{build_report, build_report_reference_last, MeasurementReport, ReportOptions, SpeakerReport};
use sph_core::linking::{link, link_with_min_hz, propagate_distances, Link};
use sph_core::ranking::{common_points, from_pair, from_repeats, pooled_sigma, rank, Candidate, NoiseSample, Ranked};
use sph_core::response::log_grid;
use sph_core::stereo_sub::StereoSubKind;
use std::cell::RefCell;
use std::collections::BTreeMap;

/// Everything that shapes reports and assessments.
#[derive(Clone, Debug, PartialEq)]
pub struct Options {
    pub report: ReportOptions,
    pub assess: AssessOptions,
}

impl Options {
    fn report_for(&self, data: &TakeData) -> ReportOptions {
        ReportOptions {
            channel_count: data.channel_count,
            roles: data.roles.clone(),
            ref_distance_m: data.ref_distance_m,
            stereo_sub: data.stereo_sub,
            ..self.report.clone()
        }
    }

    pub fn assess_for(&self, data: &TakeData) -> AssessOptions {
        let mut ao = self.assess.clone();
        match data.stereo_sub {
            StereoSubKind::None => {}
            StereoSubKind::Combined => {
                ao.shared_sub = true;
                ao.crossover_hz = None;
            }
            StereoSubKind::Separated => {
                // The hardware crossover is already baked into the separated mains & sub captures.
                ao.crossover_hz = None;
                ao.align_crossover_hz = data.stereo_sub_crossover_hz;
            }
        }
        ao
    }

    pub fn speed_of_sound(&self) -> f64 {
        self.report.speed_of_sound
    }
}

pub struct Take {
    pub data: TakeData,
    pub report: MeasurementReport,
    /// The same run with the reference speaker's last sweep (within-run noise).
    pub alt: Option<(Measurement, MeasurementReport)>,
    /// Comparison with the previous placement (new placements) or the first take at the same
    /// point (repeats).
    pub link: Option<Link>,
    /// Absolute mic → speaker distances, m (typed for this take, or carried through an anchor).
    pub distances: BTreeMap<usize, f64>,
    /// Score of this take alone, and with the reference's last sweep.
    pub single: Option<(f64, Option<f64>)>,
}

impl Take {
    pub fn new(data: TakeData, cal: Option<&Calibration>, opts: &Options) -> Self {
        let ro = opts.report_for(&data);
        let report = build_report(&data.measurement, cal, &ro);
        let mut t = Self { report, data, alt: None, link: None, distances: BTreeMap::new(), single: None };
        t.derive(cal, opts, &ro);
        t
    }

    /// Re-derive the reports and single-take scores with new options / calibration.
    pub fn rebuild(&mut self, cal: Option<&Calibration>, opts: &Options) {
        let ro = opts.report_for(&self.data);
        self.report = build_report(&self.data.measurement, cal, &ro);
        self.derive(cal, opts, &ro);
    }

    fn derive(&mut self, cal: Option<&Calibration>, opts: &Options, ro: &ReportOptions) {
        self.alt = build_report_reference_last(&self.data.measurement, &self.report, cal, ro);
        let ao = opts.assess_for(&self.data);
        let a = assess(&[self.input(cal)], &ao).score;
        let b = self.alt_input(cal).map(|t| assess(&[t], &ao).score);
        self.single = Some((a, b));
        if let Some(d) = self.data.ref_distance_m {
            let c = opts.speed_of_sound();
            self.distances = self.data.measurement.speakers.iter().map(|s| (s.channel, d + s.delay_s * c)).collect();
        }
    }

    pub fn input<'a>(&'a self, cal: Option<&'a Calibration>) -> TakeInput<'a> {
        TakeInput {
            measurement: &self.data.measurement,
            report: &self.report,
            calibration: cal,
            point: self.data.point,
        }
    }

    pub fn alt_input<'a>(&'a self, cal: Option<&'a Calibration>) -> Option<TakeInput<'a>> {
        self.alt.as_ref().map(|(m, r)| TakeInput {
            measurement: m,
            report: r,
            calibration: cal,
            point: self.data.point,
        })
    }

    pub fn subs(&self) -> Vec<usize> {
        self.report.speakers.iter().filter(|s| s.is_sub).map(|s| s.channel).collect()
    }
}

/// The ranking's view of a position.
#[derive(Clone, Debug)]
pub struct Eval {
    /// Assessment on the mic points every position shares (the fair comparison).
    pub assessment: Assessment,
    /// Recommended crossover evaluation across standard frequencies (when mains + sub exist
    /// and a virtual crossover is active).
    pub crossover: Option<CrossoverRecommendation>,
    pub sigma: f64,
    pub p_best: f64,
    pub verdict: sph_core::ranking::Verdict,
    /// This position also has points that not every position has (not used for ranking).
    pub extra_points: bool,
}

pub struct Position {
    pub name: String,
    pub note: String,
    pub speaker_notes: BTreeMap<usize, String>,
    pub takes: Vec<Take>,
    pub eval: Option<Eval>,
    /// (mic points used, options version, take count) the eval was made with.
    eval_key: Option<(Vec<usize>, u64, usize)>,
    gd_cache: RefCell<Option<(u64, Vec<GroupDelay>)>>,
    tf_cache: RefCell<Option<((usize, i32), TimeFrequencyMap)>>,
}

impl Position {
    pub fn new(name: String, first: Take) -> Self {
        Self {
            name,
            note: String::new(),
            speaker_notes: BTreeMap::new(),
            takes: vec![first],
            eval: None,
            eval_key: None,
            gd_cache: RefCell::new(None),
            tf_cache: RefCell::new(None),
        }
    }

    pub fn from_data(d: PositionData, cal: Option<&Calibration>, opts: &Options) -> Option<Self> {
        let mut takes = d.takes.into_iter().map(|t| Take::new(t, cal, opts));
        let first = takes.next()?;
        let mut p = Self::new(d.name, first);
        p.note = d.note;
        p.speaker_notes = d.speaker_notes;
        p.takes.extend(takes);
        Some(p)
    }

    pub fn to_data(&self) -> PositionData {
        PositionData {
            name: self.name.clone(),
            note: self.note.clone(),
            speaker_notes: self.speaker_notes.clone(),
            takes: self.takes.iter().map(|t| t.data.clone()).collect(),
        }
    }

    /// The take shown in detail: the first one at the seat.
    pub fn main_index(&self) -> usize {
        self.takes.iter().position(|t| t.data.point == 0).unwrap_or(0)
    }

    pub fn main(&self) -> &Take {
        &self.takes[self.main_index()]
    }

    pub fn report(&self) -> &MeasurementReport {
        &self.main().report
    }

    pub fn points(&self) -> Vec<usize> {
        let mut p: Vec<usize> = self.takes.iter().map(|t| t.data.point).collect();
        p.sort_unstable();
        p.dedup();
        p
    }

    pub fn speaker(&self, channel: usize) -> Option<&SpeakerReport> {
        self.report().speakers.iter().find(|s| s.channel == channel)
    }

    /// A speaker's diagnostic score, averaged over the takes at the seat.
    pub fn speaker_score(&self, channel: usize) -> Option<f64> {
        let v: Vec<f64> = self
            .takes
            .iter()
            .filter(|t| t.data.point == 0)
            .filter_map(|t| t.report.speakers.iter().find(|s| s.channel == channel).map(|s| s.score.total))
            .collect();
        (!v.is_empty()).then(|| v.iter().sum::<f64>() / v.len() as f64)
    }

    pub fn score(&self) -> Option<f64> {
        self.eval.as_ref().map(|e| e.assessment.score)
    }

    /// The position note, or the speaker notes if there is no position note.
    pub fn display_note(&self) -> String {
        if !self.note.trim().is_empty() {
            return self.note.trim().to_string();
        }
        self.speaker_notes
            .iter()
            .filter(|(_, n)| !n.trim().is_empty())
            .map(|(ch, n)| {
                let label = self.speaker(*ch).map_or_else(|| format!("Ch {}", ch + 1), |s| s.label.clone());
                format!("{label}: {}", n.trim())
            })
            .collect::<Vec<_>>()
            .join(" · ")
    }

    /// Assess again at the next evaluation (e.g. its geometry changed).
    pub fn force_reassess(&mut self) {
        self.eval_key = None;
    }

    pub fn invalidate_caches(&self) {
        *self.gd_cache.borrow_mut() = None;
        *self.tf_cache.borrow_mut() = None;
    }

    /// Group delay of every speaker of the main take on its report grid at `smoothing`.
    pub fn group_delays(&self, smoothing: f64) -> Vec<GroupDelay> {
        let key = smoothing.to_bits();
        if let Some((k, v)) = &*self.gd_cache.borrow() {
            if *k == key {
                return v.clone();
            }
        }
        let t = self.main();
        let m = &t.data.measurement;
        let v: Vec<GroupDelay> = m
            .speakers
            .iter()
            .map(|cap| group_delay(&cap.ir, cap.peak_in_ir, m.fs, &t.report.grid, smoothing))
            .collect();
        *self.gd_cache.borrow_mut() = Some((key, v.clone()));
        v
    }

    /// Time–frequency map of speaker `index` (main take) over `range` Hz.
    pub fn time_frequency(
        &self,
        index: usize,
        key: i32,
        range: (f64, f64),
        params: (f64, f64, f64),
    ) -> TimeFrequencyMap {
        if let Some((k, map)) = &*self.tf_cache.borrow() {
            if *k == (index, key) {
                return map.clone();
            }
        }
        let m = &self.main().data.measurement;
        let Some(cap) = m.speakers.get(index) else { return TimeFrequencyMap::default() };
        let freqs = log_grid(range.0, range.1, 220);
        let map = time_frequency_map(&cap.ir, cap.peak_in_ir, m.fs, &freqs, params.0, params.1, 200, params.2);
        *self.tf_cache.borrow_mut() = Some(((index, key), map.clone()));
        map
    }
}

/// Link a new take to what it should be compared with, and carry distances through the anchor.
pub fn link_take(new: &mut Take, prev: Option<&Take>, cal: Option<&Calibration>, opts: &Options) {
    let Some(prev) = prev else { return };
    if prev.data.point != new.data.point {
        return;
    }
    let declared: Vec<usize> = match (&new.data.moved, new.data.kind) {
        (_, TakeKind::Repeat) => Vec::new(),
        (Some(m), _) => m.clone(),
        // Not said: expect nothing, detect everything.
        (None, _) => new.data.measurement.speakers.iter().map(|s| s.channel).collect(),
    };
    let c = opts.speed_of_sound();
    let combined_sub =
        new.data.stereo_sub == StereoSubKind::Combined || prev.data.stereo_sub == StereoSubKind::Combined;
    let l = if combined_sub {
        link_with_min_hz(&prev.data.measurement, cal, &new.data.measurement, cal, &declared, &new.subs(), c, 250.0)
    } else {
        link(&prev.data.measurement, cal, &new.data.measurement, cal, &declared, &new.subs(), c)
    };
    if new.data.ref_distance_m.is_none() && !prev.distances.is_empty() {
        if let Some(d) = propagate_distances(&prev.distances, &l, &new.data.measurement, c) {
            new.distances = d;
        }
    }
    new.link = Some(l);
}

/// Mirror-pair geometry for the image score.
fn stereo_angle(take: &Take) -> Option<f64> {
    let g = take.data.geometry.as_ref()?;
    let ch = |r: Role| take.report.speakers.iter().find(|s| s.role == r).map(|s| s.channel);
    g.stereo_angle_deg(ch(Role::Left)?, ch(Role::Right)?)
}

/// Session-wide ranking state.
#[derive(Clone, Debug, Default)]
pub struct Ranking {
    /// σ of one take's score (pooled evidence + prior), points.
    pub sigma_take: f64,
    /// Noise observations behind it (degrees of freedom).
    pub evidence: f64,
    pub ranked: Option<Ranked>,
}

/// Assess every position on the common mic points, estimate the noise and rank.
///
/// `version` identifies the options and calibration: a position is only re-assessed when its
/// takes, the common mic points or the version changed.
pub fn evaluate(positions: &mut [Position], cal: Option<&Calibration>, opts: &Options, version: u64) -> Ranking {
    let sets: Vec<Vec<usize>> = positions.iter().map(|p| p.points()).collect();
    let common = common_points(&sets);
    let mut samples: Vec<NoiseSample> = Vec::new();
    for p in positions.iter_mut() {
        let use_points: Vec<usize> = if common.is_empty() { p.points() } else { common.clone() };
        let key = (use_points.clone(), version, p.takes.len());
        if p.eval.is_none() || p.eval_key.as_ref() != Some(&key) {
            let takes: Vec<TakeInput> =
                p.takes.iter().filter(|t| use_points.contains(&t.data.point)).map(|t| t.input(cal)).collect();
            let mut ao = opts.assess_for(&p.main().data);
            ao.stereo_angle_deg = stereo_angle(p.main());
            let assessment = assess(&takes, &ao);
            let crossover = recommend_crossover(&takes, &ao, &DEFAULT_CANDIDATES_HZ);
            let extra_points = p.points().iter().any(|pt| !use_points.contains(pt));
            p.eval = Some(Eval {
                assessment,
                crossover,
                sigma: 0.0,
                p_best: 0.0,
                verdict: sph_core::ranking::Verdict::Only,
                extra_points,
            });
            p.eval_key = Some(key);
        }
        // Noise evidence on the Assessment::score scale:
        // 1. Within-run reference re-sweep, inflated by √K_eff to extrapolate 1 re-swept channel
        //    to full-system variance (with reduced weight so true repeats dominate when present).
        for t in &p.takes {
            if let Some((a, Some(b))) = t.single {
                let scale = within_run_scale(&t.report);
                let mut s = from_pair(a, b);
                s.sigma *= scale;
                s.weight = 1.0 / scale;
                samples.push(s);
            }
        }
        // 2. True repeated takes at the same mic point.
        let mut per_point: BTreeMap<usize, Vec<f64>> = BTreeMap::new();
        for t in &p.takes {
            if let Some((a, _)) = t.single {
                per_point.entry(t.data.point).or_default().push(a);
            }
        }
        samples.extend(per_point.values().filter_map(|v| from_repeats(v)));
    }
    let sigma_take = pooled_sigma(&samples);
    let evidence = samples.iter().map(|s| s.weight).sum();
    let cands: Vec<Candidate> = positions
        .iter()
        .map(|p| {
            let e = p.eval.as_ref().expect("assessed above");
            let pts = e.assessment.points.len().max(1);
            Candidate { score: e.assessment.score, repeats: e.assessment.takes as f64 / pts as f64, points: pts }
        })
        .collect();
    let ranked = rank(&cands, sigma_take, 0x5EED_0F5C);
    if let Some(r) = &ranked {
        for (i, p) in positions.iter_mut().enumerate() {
            if let Some(e) = p.eval.as_mut() {
                e.sigma = r.sigma[i];
                e.p_best = r.p_best[i];
                e.verdict = r.verdict[i];
            }
        }
    }
    Ranking { sigma_take, evidence, ranked }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::{parse, Provenance, SessionFile};
    use sph_core::analysis::{analyze, AnalysisSettings};
    use sph_core::plan::{MeasurementPlan, PlanSettings};
    use sph_core::room::Point3;
    use sph_core::sim::{simulate_recording, SimRoom};

    fn opts() -> Options {
        Options { report: ReportOptions::default(), assess: AssessOptions::default() }
    }

    fn take(room: &SimRoom, roles: &[Role], kind: TakeKind, ref_d: Option<f64>, moved: Option<Vec<usize>>) -> TakeData {
        let chans: Vec<usize> = (0..roles.len()).collect();
        let plan = MeasurementPlan::new(48_000, &chans, &PlanSettings::default()).unwrap();
        let rec = simulate_recording(&plan.program(), room);
        let measurement = analyze(&rec, room.input_rate, &plan, &AnalysisSettings::default()).unwrap();
        TakeData {
            measurement,
            kind,
            point: 0,
            channel_count: roles.len(),
            roles: roles.to_vec(),
            moved,
            ref_distance_m: ref_d,
            geometry: Some(room.geometry()),
            stereo_sub: StereoSubKind::None,
            stereo_sub_crossover_hz: None,
            provenance: Provenance { input_name: "sim".into(), ..Default::default() },
        }
    }

    /// Move speaker `ch` `by` metres toward the mic.
    fn approach(room: &mut SimRoom, ch: usize, by: f64) {
        let (m, p) = (room.mic, room.speakers[ch].pos);
        let l = p.dist(&m);
        let d = (l - by) / l;
        room.speakers[ch].pos = Point3::new(m.x + (p.x - m.x) * d, m.y + (p.y - m.y) * d, m.z + (p.z - m.z) * d);
    }

    /// The whole app-side chain: takes → links → carried distances → assessment → ranking →
    /// session file → the same numbers after reopening.
    #[test]
    fn session_flow_links_ranks_and_round_trips() {
        let roles = [Role::Left, Role::Right, Role::Sub];
        let o = opts();
        let mut room = SimRoom::with_roles(&roles, 77);
        let d0 = room.speakers[0].pos.dist(&room.mic);

        // Position 1 with the left distance typed in, then a repeat.
        let mut p1 =
            Position::new("Position 1".into(), Take::new(take(&room, &roles, TakeKind::New, Some(d0), None), None, &o));
        room.seed += 1;
        let mut rep = Take::new(take(&room, &roles, TakeKind::Repeat, Some(d0), None), None, &o);
        link_take(&mut rep, Some(&p1.takes[0]), None, &o);
        let rl = rep.link.as_ref().unwrap();
        assert!(!rl.mic_moved_suspected && rl.changes.iter().all(|c| c.unchanged), "{rl:?}");
        p1.takes.push(rep);

        // Position 2: Right 15 cm closer, said so; no distance typed.
        approach(&mut room, 1, 0.15);
        room.seed += 1;
        let mut t2 = Take::new(take(&room, &roles, TakeKind::New, None, Some(vec![1])), None, &o);
        link_take(&mut t2, Some(&p1.takes[0]), None, &o);
        let l = t2.link.as_ref().unwrap();
        assert!(!l.mic_moved_suspected, "{l:?}");
        assert_eq!(l.anchor, Some(0));
        assert!((l.displacement_m[&1] + 0.15).abs() < 0.005, "{:?}", l.displacement_m);
        // Distances carried through the anchor match the geometry.
        for ch in 0..2 {
            let truth = room.speakers[ch].pos.dist(&room.mic);
            assert!((t2.distances[&ch] - truth).abs() < 0.01, "ch {ch}: {} vs {truth}", t2.distances[&ch]);
        }
        let mut positions = vec![p1, Position::new("Position 2".into(), t2)];
        let ranking = evaluate(&mut positions, None, &o, 1);
        let r = ranking.ranked.as_ref().unwrap();
        assert!(ranking.sigma_take > 0.0 && ranking.sigma_take < 10.0, "{}", ranking.sigma_take);
        assert!(ranking.evidence >= 1.0);
        assert!((r.p_best.iter().sum::<f64>() - 1.0).abs() < 1e-9);
        // The repeated position is the more certain one.
        assert!(positions[0].eval.as_ref().unwrap().sigma < positions[1].eval.as_ref().unwrap().sigma);
        let sys = positions[0].eval.as_ref().unwrap().assessment.system.as_ref().unwrap();
        assert!(sys.label.contains("Sub"), "{}", sys.label);
        assert!(sys.alignment.is_some());
        let xrec = positions[0].eval.as_ref().unwrap().crossover.as_ref().unwrap();
        assert_eq!(xrec.candidates.len(), DEFAULT_CANDIDATES_HZ.len());
        assert!(DEFAULT_CANDIDATES_HZ.contains(&xrec.recommended_hz));
        assert!(!xrec.summary.is_empty());

        // Save, reopen, re-derive: identical scores.
        let file = SessionFile::new(positions.iter().map(|p| p.to_data()).collect(), 3, None, None);
        let json = serde_json::to_vec(&file).unwrap();
        let back = parse(&json).unwrap();
        let mut reopened: Vec<Position> =
            back.positions.into_iter().filter_map(|d| Position::from_data(d, None, &o)).collect();
        for p in &mut reopened {
            for k in 1..p.takes.len() {
                let (a, b) = p.takes.split_at_mut(k);
                link_take(&mut b[0], Some(&a[0]), None, &o);
            }
        }
        let (a, b) = reopened.split_at_mut(1);
        link_take(&mut b[0].takes[0], Some(&a[0].takes[0]), None, &o);
        let again = evaluate(&mut reopened, None, &o, 1);
        for (x, y) in positions.iter().zip(&reopened) {
            let (sx, sy) = (x.score().unwrap(), y.score().unwrap());
            assert!((sx - sy).abs() < 1e-6, "{sx} vs {sy}");
        }
        // Impulse responses are stored as f32: agreement to float precision, not bit-exact.
        assert!((again.sigma_take - ranking.sigma_take).abs() < 1e-6, "{} vs {}", again.sigma_take, ranking.sigma_take);
    }

    #[test]
    fn stereo_21_separated_and_combined_round_trip_in_model() {
        use sph_core::stereo_sub::extract_stereo_sub;

        let o = opts();
        let mut room = SimRoom::stereo_shared_sub(88);
        let plan = MeasurementPlan::new(48_000, &[0, 1], &PlanSettings::default()).unwrap();

        // Pass 1 (sub off) & Pass 2 (sub on) for Position 1.
        let mut pass1_room = room.clone();
        pass1_room.shared_sub.as_mut().unwrap().muted = true;
        pass1_room.seed += 1;
        let m_mains = analyze(
            &simulate_recording(&plan.program(), &pass1_room),
            pass1_room.input_rate,
            &plan,
            &AnalysisSettings::default(),
        )
        .unwrap();
        let m_full1 =
            analyze(&simulate_recording(&plan.program(), &room), room.input_rate, &plan, &AnalysisSettings::default())
                .unwrap();
        let sep1 = extract_stereo_sub(&m_mains, &m_full1, 0, 1, 2).expect("sep1");

        // Position 2: move only the sub, reuse mains-only baseline (sub crawl!).
        room.shared_sub.as_mut().unwrap().speaker.pos = Point3::new(3.8, 5.1, 0.3);
        room.seed += 2;
        let m_full2 =
            analyze(&simulate_recording(&plan.program(), &room), room.input_rate, &plan, &AnalysisSettings::default())
                .unwrap();
        let sep2 = extract_stereo_sub(&m_mains, &m_full2, 0, 1, 2).expect("sep2");

        let make_sep = |sep: sph_core::stereo_sub::SeparateSubResult, moved: Option<Vec<usize>>| TakeData {
            measurement: sep.measurement,
            kind: TakeKind::New,
            point: 0,
            channel_count: 3,
            roles: vec![Role::Left, Role::Right, Role::Sub],
            moved,
            ref_distance_m: Some(2.5),
            geometry: Some(room.geometry()),
            stereo_sub: StereoSubKind::Separated,
            stereo_sub_crossover_hz: Some(sep.estimated_crossover_hz),
            provenance: Provenance { input_name: "sim".into(), ..Default::default() },
        };

        let p1 = Position::new("Position 1".into(), Take::new(make_sep(sep1, None), None, &o));
        let mut t2 = Take::new(make_sep(sep2, Some(vec![2])), None, &o);
        link_take(&mut t2, Some(&p1.takes[0]), None, &o);
        assert!(!t2.link.as_ref().unwrap().mic_moved_suspected);
        assert!(t2.link.as_ref().unwrap().anchor.is_some());

        let mut positions = vec![p1, Position::new("Position 2".into(), t2)];
        evaluate(&mut positions, None, &o, 1);
        let e0 = positions[0].eval.as_ref().unwrap();
        assert!(e0.crossover.is_none(), "separated stereo 2.1 must not run virtual crossover rec");
        let sv = e0.assessment.system.as_ref().unwrap();
        assert_eq!(sv.channels, vec![0, 1, 2]);
        assert!(sv.alignment.is_some());

        // Session round-trip preserves StereoSubKind::Separated and identical scores.
        let file = SessionFile::new(positions.iter().map(|p| p.to_data()).collect(), 3, None, None);
        let back = parse(&serde_json::to_vec(&file).unwrap()).unwrap();
        let mut reopened: Vec<Position> =
            back.positions.into_iter().filter_map(|d| Position::from_data(d, None, &o)).collect();
        evaluate(&mut reopened, None, &o, 1);
        assert_eq!(reopened[0].main().data.stereo_sub, StereoSubKind::Separated);
        assert!((reopened[0].score().unwrap() - positions[0].score().unwrap()).abs() < 1e-6);
    }
}
