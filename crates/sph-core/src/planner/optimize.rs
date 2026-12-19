//! Optimization objective evaluation, speaker grouping, validity checks, and local refinement.

use super::*;
use crate::channels::Role;
use crate::room::RoomDims;
use std::sync::atomic::{AtomicBool, Ordering};

pub(super) fn eval_overall_with_kernel(layout: &Layout, kernel: &RoomKernel, grid: &BassGrid) -> f64 {
    eval_overall_impl(layout, kernel, grid, SubEvalMode::Fixed)
}

pub(super) fn eval_overall_with_kernel_align(layout: &Layout, kernel: &RoomKernel, grid: &BassGrid) -> f64 {
    eval_overall_impl(layout, kernel, grid, SubEvalMode::AlignFast)
}

pub(super) fn eval_overall_with_kernel_full(layout: &Layout, kernel: &RoomKernel, grid: &BassGrid) -> f64 {
    eval_overall_impl(layout, kernel, grid, SubEvalMode::FullAuto)
}

pub(super) fn eval_overall_impl(layout: &Layout, kernel: &RoomKernel, grid: &BassGrid, eval_mode: SubEvalMode) -> f64 {
    if layout.speakers.is_empty() {
        return 0.0;
    }
    let room = kernel.model.room;
    let seat = room.clamp(layout.seat, 0.05);
    let (pts_arr, n_pts) = layout_points(room, layout);
    let target_db = grid.target_curve(layout.bass_shelf_db);
    let sub_res = planner_sub::eval_bass_for_layout(kernel, layout, &pts_arr[..n_pts], &target_db, grid, eval_mode);
    let obstacles = direct_obstacles(room, &layout.objects);
    let image_01 = find_lr(&layout.speakers)
        .map(|(li, ri)| image_from_lr(room, seat, layout.speakers[li].pos, layout.speakers[ri].pos, &obstacles).0);
    let los_01 = direct_los_factor(room, seat, &layout.speakers, |i| layout.speakers[i].pos, &obstacles);
    let b_band = effective_boundary_band(layout, sub_res.effective_crossover_hz);
    let boundary_01 = eval_boundary_all(room, &layout.speakers, seat, b_band);
    let reflections_01 = ReflectionCache::new(room, layout).eval(layout, &obstacles, seat, |i| layout.speakers[i].pos);
    combine_overall(sub_res.bass_01, sub_res.consistency_01, image_01, boundary_01, reflections_01, los_01)
}

// ---------------------------------------------------------------------------
// Public API: optimize
// ---------------------------------------------------------------------------

/// Group speakers into mirror pairs, single mains and subs so the optimiser moves mirror pairs
/// symmetrically about `seat.x`.
pub(super) struct SpeakerGroups {
    pub(super) front_lr: Option<(usize, usize)>,
    pub(super) other_pairs: Vec<(usize, usize)>,
    pub(super) solo_mains: Vec<usize>,
    pub(super) subs: Vec<usize>,
}

pub(super) fn classify_speakers(layout: &Layout) -> SpeakerGroups {
    let mut paired = vec![false; layout.speakers.len()];
    let mut front_lr = None;
    let mut other_pairs = Vec::new();
    let mut solo_mains = Vec::new();
    let mut subs = Vec::new();

    for (i, sp) in layout.speakers.iter().enumerate() {
        if paired[i] {
            continue;
        }
        // Pinned speakers stay put. A mirror pair moves together or not at all, so pinning
        // either half holds both.
        if sp.pinned || sp.disabled {
            paired[i] = true;
            if let Some(j) = layout.mirror_of(i) {
                paired[j] = true;
            }
            continue;
        }
        if sp.role.is_sub() {
            subs.push(i);
            paired[i] = true;
            continue;
        }
        if let Some(j) = layout.mirror_of(i) {
            if layout.speakers[j].pinned || layout.speakers[j].disabled {
                paired[i] = true;
                continue;
            }
            if !paired[j] {
                let (l, r) = if sp.role.is_left_side() { (i, j) } else { (j, i) };
                if layout.speakers[l].role == Role::Left && layout.speakers[r].role == Role::Right && front_lr.is_none()
                {
                    front_lr = Some((l, r));
                } else {
                    other_pairs.push((l, r));
                }
                paired[i] = true;
                paired[j] = true;
                continue;
            }
        }
        solo_mains.push(i);
        paired[i] = true;
    }

    SpeakerGroups { front_lr, other_pairs, solo_mains, subs }
}

/// Clearance kept between a blocking object and each listening point, m (the chair or sofa).
pub(super) const OBJECT_SEAT_GAP_M: f64 = 0.3;
/// Clearance kept between a blocking object and a speaker's reference point / cabinet, m.
pub(super) const OBJECT_SPEAKER_GAP_M: f64 = 0.12;

/// Whether everything [`optimize`] may move keeps clear of the active blocking objects.
pub(super) fn movable_clear_of_objects(layout: &Layout, room: RoomDims, what: OptimizeWhat) -> bool {
    if !layout.objects.iter().any(|o| o.blocks_speakers()) {
        return true;
    }
    if what.seat {
        let (pts, n) = layout_points(room, layout);
        // The floor each object takes up, worked out once for all the points.
        let taken: Vec<RoomObject> =
            layout.objects.iter().filter(|o| o.blocks_seat()).map(|o| crate::mounting::occupied(room, o)).collect();
        let blocked = pts[..n].iter().any(|p| {
            taken
                .iter()
                .any(|o| o.blocks_seat_for(p.z, layout.seat_style) && o.gap(p.x, p.y) < OBJECT_SEAT_GAP_M - 1e-9)
        });
        if blocked {
            return false;
        }
    }
    let frame = layout.aim_frame();
    layout.speakers.iter().all(|sp| {
        let moved = !sp.pinned && !sp.disabled && if sp.role.is_sub() { what.subs } else { what.mains };
        !moved || speaker_clear_of_objects(room, &layout.objects, layout.seat, frame, sp)
    })
}

/// Whether something Auto-place may move (the seat unless pinned, unpinned speakers) stands on
/// or too close to a bed, desk, cabinet or door. [`optimize`] moves it off even if that costs
/// points.
pub fn blocked_by_objects(layout: &Layout) -> bool {
    let what = OptimizeWhat { seat: !layout.seat_pinned, mains: true, subs: true };
    !movable_clear_of_objects(layout, safe_room(layout.room), what)
}

/// Check geometric constraints for an optimiser candidate (only enforcing rules for things that
/// are allowed to move, so pre-existing out-of-bounds unmoved items do not block optimisation).
pub(super) fn candidate_valid(layout: &Layout, room: RoomDims, what: OptimizeWhat) -> bool {
    let seat = layout.seat;
    if what.seat
        && (room.signed_wall_distance_xy(seat.x, seat.y) < 0.3 - 1e-9
            || !room.fits_under_ceiling(seat.x, seat.y, seat.z, 0.05))
    {
        return false;
    }
    let mut frame: Option<AimFrame> = None;
    for sp in &layout.speakers {
        let p = sp.pos;
        let moved =
            !sp.pinned && !sp.disabled && ((sp.role.is_sub() && what.subs) || (!sp.role.is_sub() && what.mains));
        if moved
            && (room.signed_wall_distance_xy(p.x, p.y) < 0.1 - 1e-9 || !room.fits_under_ceiling(p.x, p.y, p.z, 0.05))
        {
            return false;
        }
        if moved && !cabinet_fits_oriented(room, seat, *frame.get_or_insert_with(|| layout.aim_frame()), sp) {
            return false;
        }
        let min_sep = if moved { 0.7 } else { 0.6 };
        if (moved || what.seat) && (p.x - seat.x).hypot(p.y - seat.y) < min_sep - 1e-9 {
            return false;
        }
        // Front speakers stay at least 0.5 m in front of the listener (whichever way it faces).
        if is_front_main(sp.role) && (what.mains || what.seat) {
            let axis = frame.get_or_insert_with(|| layout.aim_frame()).listener;
            if (p.x - seat.x) * axis.0 + (p.y - seat.y) * axis.1 < 0.5 - 1e-9 {
                return false;
            }
        }
    }
    movable_clear_of_objects(layout, room, what)
}

pub(super) fn push_unique(vec: &mut Vec<f64>, val: f64, lo: f64, hi: f64, tol: f64) {
    if lo <= hi && val >= lo - 1e-9 && val <= hi + 1e-9 {
        let v = val.clamp(lo, hi);
        if vec.iter().all(|&x| (x - v).abs() > tol) {
            vec.push(v);
        }
    }
}

/// Candidate positions for a subwoofer of cabinet depth `sub_depth`: perimeter and corners along
/// all walls (including L/U inner walls) kept clear of the 2 cm cabinet-fit margin.
pub(super) fn sub_coarse_spots(room: RoomDims, sub_depth: f64) -> Vec<(f64, f64)> {
    let min_d = (0.5 * sub_depth + 0.03).max(0.23);
    let mut pts = Vec::new();
    let add = |pts: &mut Vec<(f64, f64)>, x: f64, y: f64| {
        if room.signed_wall_distance_xy(x, y) >= (min_d - 0.015).max(0.1)
            && pts.iter().all(|&(px, py)| (px - x).hypot(py - y) > 0.12)
        {
            pts.push((x, y));
        }
    };
    for seg in room.wall_segments() {
        let len = seg.len();
        if len <= 1e-4 {
            continue;
        }
        let n = ((len / 0.50).round() as usize).clamp(3, 11);
        let t_pad = (min_d / len).min(0.49);
        for &d in &[min_d, min_d + 0.18] {
            for i in 0..=n {
                let frac = i as f64 / n as f64;
                let t = t_pad + frac * (1.0 - 2.0 * t_pad);
                let x = seg.x0 + t * (seg.x1 - seg.x0) + seg.normal[0] * d;
                let y = seg.y0 + t * (seg.y1 - seg.y0) + seg.normal[1] * d;
                add(&mut pts, x, y);
            }
        }
        // Wall quarter/half points.
        for &t in &[0.25, 0.5, 0.75] {
            let x = seg.x0 + t * (seg.x1 - seg.x0) + seg.normal[0] * (min_d + 0.04);
            let y = seg.y0 + t * (seg.y1 - seg.y0) + seg.normal[1] * (min_d + 0.04);
            add(&mut pts, x, y);
        }
    }
    pts
}

pub(super) fn set_pair(layout: &mut Layout, l_idx: usize, r_idx: usize, half_dx: f64, y: f64) {
    let sx = layout.seat.x;
    layout.speakers[l_idx].pos.x = sx - half_dx;
    layout.speakers[l_idx].pos.y = y;
    layout.speakers[r_idx].pos.x = sx + half_dx;
    layout.speakers[r_idx].pos.y = y;
}

#[allow(clippy::too_many_arguments)]
fn refine_seat_step(
    best: &mut Layout,
    best_score: &mut f64,
    groups: &SpeakerGroups,
    what: OptimizeWhat,
    lock_seat_x: bool,
    step: f64,
    room: RoomDims,
    eval_cand: &impl Fn(&Layout) -> f64,
) -> bool {
    let mut seat_trials: Vec<(f64, f64)> = vec![(0.0, -step), (0.0, step)];
    if !lock_seat_x {
        seat_trials.extend([(-step, 0.0), (step, 0.0), (-step, -step), (step, -step), (-step, step), (step, step)]);
    }
    let mut next_best = best.clone();
    let mut next_score = *best_score;
    for (dx, dy) in seat_trials {
        let mut cand = best.clone();
        cand.seat.x += dx;
        cand.seat.y += dy;
        if what.mains && dx != 0.0 {
            if let Some((l, r)) = groups.front_lr {
                let hd = 0.5 * (cand.speakers[r].pos.x - cand.speakers[l].pos.x).abs();
                let py = cand.speakers[l].pos.y;
                set_pair(&mut cand, l, r, hd, py);
            }
            for &(l, r) in &groups.other_pairs {
                let hd = 0.5 * (cand.speakers[r].pos.x - cand.speakers[l].pos.x).abs();
                let py = cand.speakers[l].pos.y;
                set_pair(&mut cand, l, r, hd, py);
            }
            for &ci in &groups.solo_mains {
                if cand.speakers[ci].role == Role::Center {
                    cand.speakers[ci].pos.x = cand.seat.x;
                }
            }
        }
        if candidate_valid(&cand, room, what) {
            let s = eval_cand(&cand);
            if s > next_score + 1e-9 {
                next_score = s;
                next_best = cand;
            }
        }
        if what.mains && dy != 0.0 {
            if let Some((l, r)) = groups.front_lr {
                let mut cand2 = best.clone();
                cand2.seat.x += dx;
                cand2.seat.y += dy;
                let py = cand2.speakers[l].pos.y;
                let max_hd = (cand2.seat.x - 0.1).min(room.width - 0.1 - cand2.seat.x);
                let hd60 = ((cand2.seat.y - py) * 30.0_f64.to_radians().tan()).clamp(0.3, max_hd.max(0.3));
                set_pair(&mut cand2, l, r, hd60, py);
                if dx != 0.0 {
                    for &(ol, or) in &groups.other_pairs {
                        let hw = 0.5 * (cand2.speakers[or].pos.x - cand2.speakers[ol].pos.x).abs();
                        cand2.speakers[ol].pos.x = (cand2.seat.x - hw).clamp(0.1, room.width - 0.1);
                        cand2.speakers[or].pos.x = (cand2.seat.x + hw).clamp(0.1, room.width - 0.1);
                    }
                    for &ci in &groups.solo_mains {
                        if cand2.speakers[ci].role == Role::Center {
                            cand2.speakers[ci].pos.x = cand2.seat.x;
                        }
                    }
                }
                if candidate_valid(&cand2, room, what) {
                    let s = eval_cand(&cand2);
                    if s > next_score + 1e-9 {
                        next_score = s;
                        next_best = cand2;
                    }
                }
            }
        }
    }
    if next_score > *best_score + 1e-9 {
        *best = next_best;
        *best_score = next_score;
        true
    } else {
        false
    }
}

#[allow(clippy::too_many_arguments)]
fn refine_mains_step(
    best: &mut Layout,
    best_score: &mut f64,
    groups: &SpeakerGroups,
    what: OptimizeWhat,
    step: f64,
    room: RoomDims,
    eval_cand: &impl Fn(&Layout) -> f64,
    cancel: &AtomicBool,
) -> Option<bool> {
    let mut improved = false;
    let dirs8 = [
        (-step, 0.0),
        (step, 0.0),
        (0.0, -step),
        (0.0, step),
        (-step, -step),
        (step, -step),
        (-step, step),
        (step, step),
    ];

    let all_pairs = groups.front_lr.into_iter().chain(groups.other_pairs.iter().copied());
    for (l, r) in all_pairs {
        if cancel.load(Ordering::Relaxed) {
            return None;
        }
        let cur_hd = 0.5 * (best.speakers[r].pos.x - best.speakers[l].pos.x).abs();
        let cur_y = 0.5 * (best.speakers[l].pos.y + best.speakers[r].pos.y);
        let max_hd = (best.seat.x - 0.1).min(room.width - 0.1 - best.seat.x);
        let mut next_best = best.clone();
        let mut next_score = *best_score;
        for &(dhd, dy) in &dirs8 {
            let hd = cur_hd + dhd;
            let y = cur_y + dy;
            if hd < 0.3 - 1e-9 || hd > max_hd + 1e-9 {
                continue;
            }
            let mut cand = best.clone();
            set_pair(&mut cand, l, r, hd.clamp(0.3, max_hd.max(0.3)), y);
            if candidate_valid(&cand, room, what) {
                let s = eval_cand(&cand);
                if s > next_score + 1e-9 {
                    next_score = s;
                    next_best = cand;
                }
            }
        }
        if next_score > *best_score + 1e-9 {
            *best = next_best;
            *best_score = next_score;
            improved = true;
        }
    }

    for &idx in &groups.solo_mains {
        if cancel.load(Ordering::Relaxed) {
            return None;
        }
        let is_center = best.speakers[idx].role == Role::Center;
        let moves: &[(f64, f64)] = if is_center {
            &[(0.0, -step), (0.0, step)]
        } else {
            &[(-step, 0.0), (step, 0.0), (0.0, -step), (0.0, step)]
        };
        let mut next_best = best.clone();
        let mut next_score = *best_score;
        for &(dx, dy) in moves {
            let mut cand = best.clone();
            if is_center {
                cand.speakers[idx].pos.x = cand.seat.x;
            } else {
                cand.speakers[idx].pos.x += dx;
            }
            cand.speakers[idx].pos.y += dy;
            if candidate_valid(&cand, room, what) {
                let s = eval_cand(&cand);
                if s > next_score + 1e-9 {
                    next_score = s;
                    next_best = cand;
                }
            }
        }
        if next_score > *best_score + 1e-9 {
            *best = next_best;
            *best_score = next_score;
            improved = true;
        }
    }
    Some(improved)
}

#[allow(clippy::too_many_arguments)]
fn refine_subs_step(
    best: &mut Layout,
    best_score: &mut f64,
    subs: &[usize],
    what: OptimizeWhat,
    step: f64,
    room: RoomDims,
    eval_cand: &impl Fn(&Layout) -> f64,
    cancel: &AtomicBool,
) -> Option<bool> {
    let mut improved = false;
    let dirs8 = [
        (-step, 0.0),
        (step, 0.0),
        (0.0, -step),
        (0.0, step),
        (-step, -step),
        (step, -step),
        (-step, step),
        (step, step),
    ];
    for &idx in subs {
        if cancel.load(Ordering::Relaxed) {
            return None;
        }
        let mut next_best = best.clone();
        let mut next_score = *best_score;
        for &(dx, dy) in &dirs8 {
            let mut cand = best.clone();
            cand.speakers[idx].pos.x += dx;
            cand.speakers[idx].pos.y += dy;
            if candidate_valid(&cand, room, what) {
                let s = eval_cand(&cand);
                if s > next_score + 1e-9 {
                    next_score = s;
                    next_best = cand;
                }
            }
        }
        if next_score > *best_score + 1e-9 {
            *best = next_best;
            *best_score = next_score;
            improved = true;
        }
    }
    Some(improved)
}

/// Fast coordinate + pattern search refinement around a seed layout.
pub(super) fn refine_local(
    seed: &Layout,
    groups: &SpeakerGroups,
    what: OptimizeWhat,
    lock_seat_x: bool,
    kernel: &RoomKernel,
    grid: &BassGrid,
    cancel: &AtomicBool,
) -> Option<(Layout, f64)> {
    let room = kernel.model.room;
    let use_sub_align = seed.auto_align_subs && seed.speakers.iter().any(PlannedSpeaker::is_active_sub);
    let eval_cand = |c: &Layout| {
        if use_sub_align {
            eval_overall_with_kernel_align(c, kernel, grid)
        } else {
            eval_overall_with_kernel(c, kernel, grid)
        }
    };
    let mut best = seed.clone();
    let mut best_score = if movable_clear_of_objects(&best, room, what) { eval_cand(&best) } else { f64::NEG_INFINITY };

    for &step in &[0.40, 0.20, 0.10, 0.05, 0.02] {
        for _pass in 0..3 {
            if cancel.load(Ordering::Relaxed) {
                return None;
            }
            let mut improved = false;
            if what.seat {
                improved |=
                    refine_seat_step(&mut best, &mut best_score, groups, what, lock_seat_x, step, room, &eval_cand);
            }
            if what.mains {
                improved |=
                    refine_mains_step(&mut best, &mut best_score, groups, what, step, room, &eval_cand, cancel)?;
            }
            if what.subs {
                improved |=
                    refine_subs_step(&mut best, &mut best_score, &groups.subs, what, step, room, &eval_cand, cancel)?;
            }
            if !improved {
                break;
            }
        }
    }

    Some((best, best_score))
}
