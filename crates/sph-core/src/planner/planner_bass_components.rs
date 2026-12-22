//! Fast per-component bass curves for [`super::analyze`].

use super::planner_bass::PlannerBassComponent;
use super::planner_sub::{source_factors_for_mode, sub_align_dt, PlannedSubAlignment};
use super::{
    bass_roles, listener_facing, smooth_sixth_oct, snap8, speaker_bass_pos_in, sub_driver_wall_gap_in,
    sub_wall_loading_factor, BassGrid, BassRole, Layout, RoomKernel, BOOKSHELF_SCORE_LO_HZ, CURVE_LO_HZ, FINE_POINTS,
    OUT_POINTS, SCORE_HI_HZ, SCORE_LO_HZ,
};
use crate::bass_breakdown::disambiguate_labels;
use crate::room::Point3;
use crate::score::bass_target_roughness;
use crate::seat_weights;
use crate::sub_config::{CrossoverFilterMode, SubTune};
use rustfft::num_complex::Complex64;
use std::ops::Range;

/// Fast per-component bass curves for [`super::analyze`], reusing the already-built `kernel`,
/// seat weights, effective crossover, and subwoofer alignments.
#[allow(clippy::too_many_arguments)]
pub(super) fn compute_planner_components(
    kernel: &RoomKernel,
    layout: &Layout,
    pts: &[Point3],
    eff_xo: f64,
    alignments: &[PlannedSubAlignment],
    target_db: &[f64; OUT_POINTS],
    norm_mean: f64,
    grid: &BassGrid,
) -> Vec<PlannerBassComponent> {
    let (b_roles, n_mains, n_subs) = bass_roles(&layout.speakers);
    let active_indices: Vec<usize> =
        b_roles.iter().enumerate().filter(|(_, r)| !matches!(r, BassRole::None)).map(|(i, _)| i).collect();
    if active_indices.is_empty() || pts.is_empty() {
        return Vec::new();
    }

    let room = kernel.model.room;
    let seat_w = seat_weights::normalize(layout.seat_weights, pts.len());
    let align_dt = if layout.sub_use_delay { sub_align_dt(room, pts[0], &layout.speakers) } else { 0.0 };
    let axis = snap8(listener_facing(pts[0], &layout.speakers));
    let walls = if room.is_rectangular() { Vec::new() } else { room.wall_segments() };
    let n_modes = kernel.model.modes.len();
    let mut tx = vec![0.0; kernel.nx_count];
    let mut ty = vec![0.0; kernel.ny_count];
    let mut tz = vec![0.0; kernel.nz_count];
    let mut r_shapes: Vec<Vec<f64>> = Vec::with_capacity(pts.len());
    for &pt in pts {
        let mut r_shp = vec![0.0; n_modes];
        kernel.shapes_into(pt, &mut r_shp, &mut tx, &mut ty, &mut tz);
        r_shapes.push(r_shp);
    }

    let mut g_main = [Complex64::new(0.0, 0.0); FINE_POINTS];
    let mut g_sub_base = [Complex64::new(0.0, 0.0); FINE_POINTS];
    for (fi, &f) in grid.fine.iter().enumerate() {
        let (gm, gs) = source_factors_for_mode(f, n_mains, n_subs, eff_xo, layout.crossover_mode, align_dt);
        g_main[fi] = gm;
        g_sub_base[fi] = gs;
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

    let mut sp_shp = vec![0.0; n_modes];
    let mut out = Vec::with_capacity(active_indices.len());
    for (k, &sp_idx) in active_indices.iter().enumerate() {
        let sp = &layout.speakers[sp_idx];
        let is_sub = sp.role.is_sub();
        let pos = speaker_bass_pos_in(room, &walls, axis, sp);
        kernel.shapes_into(pos, &mut sp_shp, &mut tx, &mut ty, &mut tz);

        let mut factor = g_main;
        if is_sub {
            let tune =
                alignments.iter().find(|a| a.speaker_index == sp_idx).map_or_else(SubTune::default, |a| a.tune());
            let gap = sub_driver_wall_gap_in(room, &walls, axis, sp).1;
            for fi in 0..FINE_POINTS {
                factor[fi] = g_sub_base[fi]
                    * tune.factor(grid.fine[fi])
                    * sub_wall_loading_factor(grid.fine[fi], sp.depth(), gap);
            }
        }

        let mut comp_pow = [0.0; FINE_POINTS];
        for (pi, r_shp) in r_shapes.iter().enumerate() {
            let w_pt = seat_w[pi];
            if w_pt <= 0.0 {
                continue;
            }
            for fi in 0..FINE_POINTS {
                let kr = &kernel.k_re[fi * n_modes..(fi + 1) * n_modes];
                let ki = &kernel.k_im[fi * n_modes..(fi + 1) * n_modes];
                let (mut re, mut im) = (0.0, 0.0);
                for m in 0..n_modes {
                    let c = r_shp[m] * sp_shp[m];
                    re += c * kr[m];
                    im += c * ki[m];
                }
                let p = Complex64::new(re, im) * factor[fi];
                comp_pow[fi] += p.norm_sqr() * w_pt;
            }
        }

        let raw_db = smooth_sixth_oct(&comp_pow);
        let shifted: [f64; OUT_POINTS] = std::array::from_fn(|i| raw_db[i] - norm_mean);
        let score_range = component_score_range(is_sub, n_subs > 0, eff_xo, layout.crossover_mode, grid);
        let rough_db = (!score_range.is_empty())
            .then(|| bass_target_roughness(&shifted[score_range.clone()], &target_db[score_range], layout.eq));
        let curve = grid.out.iter().zip(&shifted).map(|(&f, &db)| (f, db)).collect();
        out.push(PlannerBassComponent {
            speaker_index: sp_idx,
            label: labels[k].0.clone(),
            short_label: labels[k].1.clone(),
            is_sub,
            curve,
            rough_db,
        });
    }
    out
}

fn component_score_range(
    is_sub: bool,
    has_sub: bool,
    eff_xo: f64,
    mode: CrossoverFilterMode,
    grid: &BassGrid,
) -> Range<usize> {
    let base = if is_sub {
        (SCORE_LO_HZ, eff_xo.clamp(45.0, 180.0))
    } else if has_sub && mode == CrossoverFilterMode::Lr24Both {
        (eff_xo.clamp(45.0, 180.0), SCORE_HI_HZ)
    } else {
        (BOOKSHELF_SCORE_LO_HZ, SCORE_HI_HZ)
    };
    let lo = if is_sub || !(has_sub && mode == CrossoverFilterMode::Lr24Both) {
        grid.limits.min_hz.unwrap_or(base.0).max(CURVE_LO_HZ)
    } else {
        grid.limits.min_hz.map_or(base.0, |m| base.0.max(m))
    };
    let hi = grid.limits.max_hz.map_or(base.1, |m| base.1.min(m));
    let start = grid.out.iter().position(|&f| f >= lo).unwrap_or(OUT_POINTS);
    let end = grid.out.iter().rposition(|&f| f <= hi).map_or(0, |i| i + 1);
    if end >= start + 3 {
        start..end
    } else {
        0..0
    }
}
