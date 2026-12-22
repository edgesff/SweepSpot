//! Precomputed per-speaker modal bass breakdown for the Room planner.

use super::planner_sub::{eval_bass_for_layout, source_factors_for_mode, sub_align_dt, SubEvalMode};
use super::{
    bass_roles, layout_points, listener_facing, manual_sub_tune_for, safe_room, safe_xover, same_bass_geometry,
    smooth_sixth_oct, snap8, speaker_bass_pos_in, sub_driver_wall_gap_in, sub_wall_loading_factor, BassGrid, BassRole,
    Layout, RoomKernel, CURVE_HI_HZ, CURVE_LO_HZ, FINE_POINTS, OUT_POINTS,
};
use crate::bass_breakdown::{
    disambiguate_labels, summarize_impact, summarize_interference, BassBreakdown, BassComponent, ComponentOverride,
};
use crate::score::{bass_target_roughness, EqPlan};
use crate::seat_weights;
use crate::sub_config::{CrossoverFilterMode, SubTune};
use crate::units::len;
use rustfft::num_complex::Complex64;
use std::ops::Range;

pub(super) use super::planner_bass_components::compute_planner_components;

/// Multi-seat min/max bass envelope `(lo, hi)` on the 20–250 Hz output grid.
pub type SeatSpread = (Vec<(f64, f64)>, Vec<(f64, f64)>);

/// One active bass component's live predicted curve in [`super::Analysis`] for inspecting
/// individual speakers and subwoofers directly inside the Room planner.
#[derive(Clone, Debug, PartialEq)]
pub struct PlannerBassComponent {
    pub speaker_index: usize,
    pub label: String,
    pub short_label: String,
    pub is_sub: bool,
    /// 1/6-octave smoothed response (20–250 Hz), aligned to the same 0 dB reference as
    /// [`super::Analysis::curve`] so individual curves overlay directly with the combined sum.
    pub curve: Vec<(f64, f64)>,
    /// RMS deviation against the user's preference curve over the component's passband inside the
    /// configured rating range, dB (`None` when the passband lies outside the rating range).
    pub rough_db: Option<f64>,
}

/// Precomputed per-speaker modal transfer functions for a [`Layout`], enabling sub-millisecond
/// per-component bass overlay, leave-one-out impact, interference, and phase analysis.
#[derive(Clone, Debug)]
pub struct PlannerBassContext {
    source_label: String,
    grid_fine: [f64; FINE_POINTS],
    grid_out: [f64; OUT_POINTS],
    score_range: Range<usize>,
    norm_range: Range<usize>,
    target_db: [f64; OUT_POINTS],
    eq: EqPlan,
    default_crossover_hz: f64,
    crossover_mode: CrossoverFilterMode,
    auto_align_subs: bool,
    align_dt: f64,
    seat_weights: [f64; 5],
    n_mains: usize,
    n_subs: usize,
    ids: Vec<usize>,
    labels: Vec<(String, String)>,
    is_sub: Vec<bool>,
    base_tunes: Vec<SubTune>,
    raw: Vec<Vec<[Complex64; FINE_POINTS]>>,
}

impl PlannerBassContext {
    pub fn new(layout: &Layout) -> Option<Self> {
        let room = safe_room(layout.room);
        let grid = BassGrid::for_limits(layout.rating_limits);
        let (b_roles, n_mains, n_subs) = bass_roles(&layout.speakers);
        let active_indices: Vec<usize> =
            b_roles.iter().enumerate().filter(|(_, r)| !matches!(r, BassRole::None)).map(|(i, _)| i).collect();
        if active_indices.is_empty() {
            return None;
        }

        let kernel = RoomKernel::for_layout(room, layout, &grid);
        let (pts_arr, n_pts) = layout_points(room, layout);
        let pts = &pts_arr[..n_pts];
        let seat_weights = seat_weights::normalize(layout.seat_weights, n_pts);
        let target_db = grid.target_curve(layout.bass_shelf_db);
        let sub_res = eval_bass_for_layout(&kernel, layout, pts, &target_db, &grid, SubEvalMode::FullAuto);
        let align_dt =
            if !layout.sub_use_delay || pts.is_empty() { 0.0 } else { sub_align_dt(room, pts[0], &layout.speakers) };
        let axis = if pts.is_empty() { (0.0, -1.0) } else { snap8(listener_facing(pts[0], &layout.speakers)) };
        let walls = if room.is_rectangular() { Vec::new() } else { room.wall_segments() };
        let n_modes = kernel.model.modes.len();

        let mut tx = vec![0.0; kernel.nx_count];
        let mut ty = vec![0.0; kernel.ny_count];
        let mut tz = vec![0.0; kernel.nz_count];
        let mut sp_shapes: Vec<Vec<f64>> = Vec::with_capacity(active_indices.len());
        let mut sp_loads: Vec<Option<[Complex64; FINE_POINTS]>> = Vec::with_capacity(active_indices.len());
        for &idx in &active_indices {
            let sp = &layout.speakers[idx];
            let mut s = vec![0.0; n_modes];
            let pos = speaker_bass_pos_in(room, &walls, axis, sp);
            kernel.shapes_into(pos, &mut s, &mut tx, &mut ty, &mut tz);
            sp_shapes.push(s);
            let load = sp.role.is_sub().then(|| {
                let gap = sub_driver_wall_gap_in(room, &walls, axis, sp).1;
                std::array::from_fn(|fi| sub_wall_loading_factor(grid.fine[fi], sp.depth(), gap))
            });
            sp_loads.push(load);
        }

        let mut r_shp = vec![0.0; n_modes];
        let mut raw = Vec::with_capacity(pts.len());
        for &pt in pts {
            kernel.shapes_into(pt, &mut r_shp, &mut tx, &mut ty, &mut tz);
            let mut pt_comp = Vec::with_capacity(active_indices.len());
            for (s, load) in sp_shapes.iter().zip(&sp_loads) {
                let mut arr = [Complex64::new(0.0, 0.0); FINE_POINTS];
                for fi in 0..FINE_POINTS {
                    let kr = &kernel.k_re[fi * n_modes..(fi + 1) * n_modes];
                    let ki = &kernel.k_im[fi * n_modes..(fi + 1) * n_modes];
                    let (mut re, mut im) = (0.0, 0.0);
                    for m in 0..n_modes {
                        let c = r_shp[m] * s[m];
                        re += c * kr[m];
                        im += c * ki[m];
                    }
                    let mut h = Complex64::new(re, im);
                    if let Some(l) = load {
                        h *= l[fi];
                    }
                    arr[fi] = h;
                }
                pt_comp.push(arr);
            }
            raw.push(pt_comp);
        }

        let raw_labels: Vec<(String, String, bool)> = active_indices
            .iter()
            .map(|&idx| {
                let sp = &layout.speakers[idx];
                if let Some(custom) = layout.speaker_custom_name(idx) {
                    (custom.to_string(), super::truncate_label(custom, 12), sp.role.is_sub())
                } else if sp.role.is_sub() {
                    ("Subwoofer".to_string(), "Sub".to_string(), true)
                } else if sp.is_tower() {
                    (format!("{} tower", sp.role.name()), format!("{} tower", sp.role.short()), false)
                } else {
                    (sp.role.name().to_string(), sp.role.short().to_string(), false)
                }
            })
            .collect();
        let labels = disambiguate_labels(&raw_labels);
        let is_sub: Vec<bool> = active_indices.iter().map(|&idx| layout.speakers[idx].role.is_sub()).collect();
        let base_tunes: Vec<SubTune> = active_indices
            .iter()
            .map(|&idx| {
                sub_res.alignments.iter().find(|a| a.speaker_index == idx).map_or_else(SubTune::default, |a| a.tune())
            })
            .collect();

        let score_range = grid.score_range(n_subs > 0).unwrap_or(0..0);
        let area_note = seat_weights::summary_text(layout.seat_weights, layout.area);
        let source_label = format!("Room planner · {} × {} ({area_note})", len(room.width), len(room.length));

        Some(Self {
            source_label,
            grid_fine: grid.fine,
            grid_out: grid.out,
            score_range,
            norm_range: grid.norm_range,
            target_db,
            eq: layout.eq,
            default_crossover_hz: sub_res.effective_crossover_hz,
            crossover_mode: layout.crossover_mode,
            auto_align_subs: layout.auto_align_subs,
            align_dt,
            seat_weights,
            n_mains,
            n_subs,
            ids: active_indices,
            labels,
            is_sub,
            base_tunes,
            raw,
        })
    }

    pub fn component_count(&self) -> usize {
        self.ids.len()
    }

    pub fn base_phase_deg(&self, component_index: usize) -> f64 {
        self.base_tunes.get(component_index).map_or(0.0, |t| t.effective_phase_deg())
    }

    pub fn has_subs(&self) -> bool {
        self.n_subs > 0
    }

    pub fn has_mains(&self) -> bool {
        self.n_mains > 0
    }

    pub fn default_crossover_hz(&self) -> f64 {
        self.default_crossover_hz
    }

    pub fn auto_align_subs(&self) -> bool {
        self.auto_align_subs
    }

    pub fn try_update_manual_tuning(&mut self, prev: &Layout, next: &Layout) -> bool {
        if next.auto_align_subs || next.auto_crossover || !same_bass_geometry(prev, next) {
            return false;
        }
        let room = safe_room(next.room);
        let (pts, n_pts) = layout_points(room, next);
        self.align_dt = if next.sub_use_delay && n_pts > 0 { sub_align_dt(room, pts[0], &next.speakers) } else { 0.0 };
        self.default_crossover_hz = safe_xover(next.crossover_hz);
        self.crossover_mode = next.crossover_mode;
        self.auto_align_subs = false;
        for (slot, &idx) in self.base_tunes.iter_mut().zip(&self.ids) {
            *slot = manual_sub_tune_for(&next.speakers[idx], next.sub_use_delay);
        }
        true
    }

    fn build_eval_factors(
        &self,
        fc: f64,
        ovs: &[ComponentOverride],
    ) -> (Vec<[Complex64; FINE_POINTS]>, Vec<[Complex64; FINE_POINTS]>) {
        let n_comp = self.ids.len();
        let mut g_main = [Complex64::new(0.0, 0.0); FINE_POINTS];
        let mut g_sub_base = [Complex64::new(0.0, 0.0); FINE_POINTS];
        for fi in 0..FINE_POINTS {
            let (gm, gs) = source_factors_for_mode(
                self.grid_fine[fi],
                self.n_mains,
                self.n_subs,
                fc,
                self.crossover_mode,
                self.align_dt,
            );
            g_main[fi] = gm;
            g_sub_base[fi] = gs;
        }

        let mut base_factors: Vec<[Complex64; FINE_POINTS]> = Vec::with_capacity(n_comp);
        let mut ov_factors: Vec<[Complex64; FINE_POINTS]> = Vec::with_capacity(n_comp);
        for (k, ov) in ovs.iter().enumerate().take(n_comp) {
            let mut bf = [Complex64::new(0.0, 0.0); FINE_POINTS];
            if self.is_sub[k] {
                let t = self.base_tunes[k];
                for fi in 0..FINE_POINTS {
                    bf[fi] = g_sub_base[fi] * t.factor(self.grid_fine[fi]);
                }
            } else {
                bf = g_main;
            }
            base_factors.push(bf);

            let mut of = [Complex64::new(1.0, 0.0); FINE_POINTS];
            if !ov.is_default() {
                for (dst, &f) in of.iter_mut().zip(&self.grid_fine) {
                    *dst = ov.factor(f);
                }
            }
            ov_factors.push(of);
        }
        (base_factors, ov_factors)
    }

    fn accumulate_seat_powers(
        &self,
        ovs: &[ComponentOverride],
        active_count: usize,
        base_factors: &[[Complex64; FINE_POINTS]],
        ov_factors: &[[Complex64; FINE_POINTS]],
    ) -> AccumulatedBass {
        let n_comp = self.ids.len();
        let n_pts = self.raw.len().max(1);
        let mut base_area_pow = [0.0; FINE_POINTS];
        let mut act_area_pow = [0.0; FINE_POINTS];
        let mut inc_area_pow = [0.0; FINE_POINTS];
        let mut act_pt_curves: Vec<[f64; OUT_POINTS]> = Vec::with_capacity(n_pts);
        let mut comp_area_pow = vec![[0.0; FINE_POINTS]; n_comp];
        let mut cmp_sum_area_pow = vec![[0.0; FINE_POINTS]; n_comp];
        let mut phase_vs_rest: Vec<Vec<f64>> = vec![vec![f64::NAN; OUT_POINTS]; n_comp];

        for (pi, pt_raw) in self.raw.iter().enumerate() {
            let w_pt = self.seat_weights.get(pi).copied().unwrap_or(1.0 / n_pts as f64);
            let mut base_p = [Complex64::new(0.0, 0.0); FINE_POINTS];
            let mut act_p = [Complex64::new(0.0, 0.0); FINE_POINTS];
            let mut eff_comp: Vec<[Complex64; FINE_POINTS]> = Vec::with_capacity(n_comp);

            for k in 0..n_comp {
                let mut ec = [Complex64::new(0.0, 0.0); FINE_POINTS];
                for fi in 0..FINE_POINTS {
                    let b = pt_raw[k][fi] * base_factors[k][fi];
                    base_p[fi] += b;
                    let e = b * ov_factors[k][fi];
                    ec[fi] = e;
                    comp_area_pow[k][fi] += e.norm_sqr() * w_pt;
                    if ovs[k].enabled {
                        act_p[fi] += e;
                        inc_area_pow[fi] += e.norm_sqr() * w_pt;
                    }
                }
                eff_comp.push(ec);
            }

            let mut pt_act_pow = [0.0; FINE_POINTS];
            for fi in 0..FINE_POINTS {
                base_area_pow[fi] += base_p[fi].norm_sqr() * w_pt;
                let pw = act_p[fi].norm_sqr();
                pt_act_pow[fi] = pw;
                act_area_pow[fi] += pw * w_pt;
            }
            if active_count > 0 && n_pts >= 2 && w_pt > 1e-6 {
                act_pt_curves.push(smooth_sixth_oct(&pt_act_pow));
            }

            for k in 0..n_comp {
                let has_cmp = (ovs[k].enabled && active_count >= 2) || (!ovs[k].enabled && active_count >= 1);
                if !has_cmp {
                    continue;
                }
                let mut rest_or_with = [Complex64::new(0.0, 0.0); FINE_POINTS];
                for fi in 0..FINE_POINTS {
                    let v = if ovs[k].enabled { act_p[fi] - eff_comp[k][fi] } else { act_p[fi] + eff_comp[k][fi] };
                    rest_or_with[fi] = v;
                    cmp_sum_area_pow[k][fi] += v.norm_sqr() * w_pt;
                }
                if pi == 0 {
                    let rest = if ovs[k].enabled { &rest_or_with } else { &act_p };
                    phase_vs_rest[k] = compute_phase_vs_rest(&eff_comp[k], rest);
                }
            }
        }

        AccumulatedBass {
            base_area_pow,
            act_area_pow,
            inc_area_pow,
            act_pt_curves,
            comp_area_pow,
            cmp_sum_area_pow,
            phase_vs_rest,
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn build_component_breakdowns(
        &self,
        ovs: &[ComponentOverride],
        active_count: usize,
        acc: &AccumulatedBass,
        norm_mean: f64,
        coherent_sum_db: &[f64],
        roughness_db: f64,
        grid_vec: &[f64],
        band: (f64, f64),
    ) -> Vec<BassComponent> {
        let n_comp = self.ids.len();
        let sr = self.score_range.clone();
        let shift = |arr: &[f64; OUT_POINTS]| -> Vec<f64> { arr.iter().map(|&v| v - norm_mean).collect() };
        let mut components = Vec::with_capacity(n_comp);
        for (k, ov) in ovs.iter().enumerate().take(n_comp) {
            let curve_db = shift(&smooth_sixth_oct(&acc.comp_area_pow[k]));
            let has_cmp = (ov.enabled && active_count >= 2) || (!ov.enabled && active_count >= 1);
            let (compare_sum_db, impact_db, roughness_delta_db) = if has_cmp {
                let cmp_db = shift(&smooth_sixth_oct(&acc.cmp_sum_area_pow[k]));
                let cmp_rough = bass_target_roughness(&cmp_db[sr.clone()], &self.target_db[sr.clone()], self.eq);
                let impact: Vec<f64> = if ov.enabled {
                    coherent_sum_db.iter().zip(&cmp_db).map(|(a, b)| a - b).collect()
                } else {
                    cmp_db.iter().zip(coherent_sum_db).map(|(a, b)| a - b).collect()
                };
                let r_delta = if ov.enabled { roughness_db - cmp_rough } else { cmp_rough - roughness_db };
                (cmp_db, impact, Some(r_delta))
            } else {
                let nans = vec![f64::NAN; OUT_POINTS];
                (nans.clone(), nans, None)
            };

            let (worst_cancel, best_boost, verdict) =
                summarize_impact(grid_vec, &impact_db, band, ov.enabled, active_count, roughness_delta_db);

            let bt = self.base_tunes[k];
            components.push(BassComponent {
                id: self.ids[k],
                label: self.labels[k].0.clone(),
                short_label: self.labels[k].1.clone(),
                is_sub: self.is_sub[k],
                enabled: ovs[k].enabled,
                overrides: ovs[k],
                base_delay_ms: bt.delay_ms,
                base_gain_db: bt.gain_db,
                base_invert: (bt.effective_phase_deg() - 180.0).abs() < 0.5,
                curve_db,
                compare_sum_db,
                impact_db,
                phase_vs_rest_deg: acc.phase_vs_rest[k].clone(),
                roughness_delta_db,
                worst_cancel,
                best_boost,
                verdict,
            });
        }
        components
    }

    pub fn evaluate(&self, overrides: &[ComponentOverride], crossover_override: Option<f64>) -> BassBreakdown {
        let n_comp = self.ids.len();
        let fc = safe_xover(crossover_override.unwrap_or(self.default_crossover_hz));
        let ovs: Vec<ComponentOverride> = (0..n_comp).map(|k| overrides.get(k).copied().unwrap_or_default()).collect();
        let active_count = ovs.iter().filter(|o| o.enabled).count();
        let has_overrides = ovs.iter().any(|o| !o.is_default());

        let (base_factors, ov_factors) = self.build_eval_factors(fc, &ovs);
        let acc = self.accumulate_seat_powers(&ovs, active_count, &base_factors, &ov_factors);

        let base_db_raw = smooth_sixth_oct(&acc.base_area_pow);
        let nr = self.norm_range.clone();
        let norm_mean =
            if nr.is_empty() { 0.0 } else { base_db_raw[nr.clone()].iter().sum::<f64>() / (nr.end - nr.start) as f64 };
        let shift = |arr: &[f64; OUT_POINTS]| -> Vec<f64> { arr.iter().map(|&v| v - norm_mean).collect() };

        let baseline_sum_db = shift(&base_db_raw);
        let sr = self.score_range.clone();
        let baseline_roughness_db =
            bass_target_roughness(&baseline_sum_db[sr.clone()], &self.target_db[sr.clone()], self.eq);

        let (coherent_sum_db, power_sum_db, interference_db, spread_db, roughness_db) = if active_count > 0 {
            let act_db = shift(&smooth_sixth_oct(&acc.act_area_pow));
            let pwr_db = shift(&smooth_sixth_oct(&acc.inc_area_pow));
            let interf: Vec<f64> = act_db.iter().zip(&pwr_db).map(|(c, p)| c - p).collect();
            let spread = (acc.act_pt_curves.len() >= 2).then(|| {
                let lo = (0..OUT_POINTS)
                    .map(|i| acc.act_pt_curves.iter().map(|c| c[i] - norm_mean).fold(f64::INFINITY, f64::min))
                    .collect();
                let hi = (0..OUT_POINTS)
                    .map(|i| acc.act_pt_curves.iter().map(|c| c[i] - norm_mean).fold(f64::NEG_INFINITY, f64::max))
                    .collect();
                (lo, hi)
            });
            let rough = bass_target_roughness(&act_db[sr.clone()], &self.target_db[sr.clone()], self.eq);
            (act_db, pwr_db, interf, spread, rough)
        } else {
            let nans = vec![f64::NAN; OUT_POINTS];
            (nans.clone(), nans.clone(), nans, None, 0.0)
        };

        let band = if sr.is_empty() {
            (CURVE_LO_HZ, CURVE_HI_HZ)
        } else {
            (self.grid_out[sr.start], self.grid_out[sr.end - 1])
        };
        let grid_vec = self.grid_out.to_vec();
        let (mean_interference_db, worst_cancellation) = summarize_interference(&grid_vec, &interference_db, band);
        let components = self.build_component_breakdowns(
            &ovs,
            active_count,
            &acc,
            norm_mean,
            &coherent_sum_db,
            roughness_db,
            &grid_vec,
            band,
        );

        BassBreakdown {
            source_label: self.source_label.clone(),
            grid: grid_vec,
            band,
            crossover_hz: (self.n_subs > 0).then_some(fc),
            active_count,
            has_overrides,
            coherent_sum_db,
            power_sum_db,
            interference_db,
            baseline_sum_db,
            spread_db,
            target_db: Some(self.target_db.to_vec()),
            roughness_db,
            baseline_roughness_db,
            mean_interference_db,
            worst_cancellation,
            components,
            note: None,
        }
    }
}

struct AccumulatedBass {
    base_area_pow: [f64; FINE_POINTS],
    act_area_pow: [f64; FINE_POINTS],
    inc_area_pow: [f64; FINE_POINTS],
    act_pt_curves: Vec<[f64; OUT_POINTS]>,
    comp_area_pow: Vec<[f64; FINE_POINTS]>,
    cmp_sum_area_pow: Vec<[f64; FINE_POINTS]>,
    phase_vs_rest: Vec<Vec<f64>>,
}

fn compute_phase_vs_rest(eff: &[Complex64; FINE_POINTS], rest: &[Complex64; FINE_POINTS]) -> Vec<f64> {
    let mut ph = vec![f64::NAN; OUT_POINTS];
    for i in 0..OUT_POINTS {
        let (mut sr, mut si, mut pa, mut pb) = (0.0, 0.0, 0.0, 0.0);
        for j in 0..5 {
            let a = eff[i + j];
            let b = rest[i + j];
            let x = a * b.conj();
            sr += x.re;
            si += x.im;
            pa += a.norm_sqr();
            pb += b.norm_sqr();
        }
        let max_p = pa.max(pb);
        if max_p > 1e-28 && pa >= max_p * 1e-3 && pb >= max_p * 1e-3 && sr * sr + si * si > 1e-36 {
            ph[i] = si.atan2(sr).to_degrees();
        }
    }
    ph
}
