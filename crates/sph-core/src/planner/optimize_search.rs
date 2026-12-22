//! Global and diagonal coordinate-search layout optimization.

use super::*;
use std::sync::atomic::{AtomicBool, Ordering};

/// Search for a better layout (higher [`Scores::overall`]) keeping the way it faces: mirror
/// pairs stay symmetric about the mirror axis, mains stay in front of the seat, nothing closer
/// than 0.1 m to a wall. A layout facing a wall is turned so it faces the front wall, searched,
/// and turned back; one aimed into a corner keeps its seat on the corner's diagonal. Returns
/// the best layout found (the input if nothing is better), or `None` if cancelled.
pub fn optimize(layout: &Layout, what: OptimizeWhat, cancel: &AtomicBool) -> Option<Layout> {
    optimize_keeping(layout, what, KeepDistances::default(), cancel)
}

/// [`optimize`] keeping the distances in `keep` as they are in `layout`: the listening triangle
/// keeps its size and moves as a whole.
pub fn optimize_keeping(
    layout: &Layout,
    what: OptimizeWhat,
    keep: KeepDistances,
    cancel: &AtomicBool,
) -> Option<Layout> {
    optimize_ruled(layout, layout, what, keep, None, cancel)
}

/// [`optimize_keeping`] that only takes layouts that keep to `rules`; `layout` as it is if there is
/// none. The distances to keep are those of `measured`, the layout before it was turned.
pub(super) fn optimize_ruled(
    layout: &Layout,
    measured: &Layout,
    what: OptimizeWhat,
    keep: KeepDistances,
    rules: Option<SpacingRules>,
    cancel: &AtomicBool,
) -> Option<Layout> {
    let kept = KeptLengths::of(measured, keep, rules);
    if cancel.load(Ordering::Relaxed) {
        return None;
    }
    // Pinned things stay put: drop whatever has nothing left to move.
    let groups = classify_speakers(layout);
    // A lock with no Left and Right to keep it by holds the seat and the main speakers.
    let frozen = KeptLengths::freezes(layout, keep);
    let what = OptimizeWhat {
        seat: what.seat && !layout.seat_pinned && !frozen,
        mains: what.mains
            && !frozen
            && (groups.front_lr.is_some() || !groups.other_pairs.is_empty() || !groups.solo_mains.is_empty()),
        subs: what.subs && !groups.subs.is_empty(),
    };
    if layout.speakers.is_empty() || (!what.seat && !what.mains && !what.subs) {
        return Some(layout.clone());
    }
    // Speakers it may move whose cabinets poke through a wall go back inside first: the search
    // only accepts layouts where every movable cabinet fits.
    let init_frame = layout.aim_frame();
    let fitted;
    let layout = if layout.speakers.iter().any(|sp| {
        let movable = !sp.pinned && !sp.disabled && if sp.role.is_sub() { what.subs } else { what.mains };
        movable && !cabinet_fits_oriented(safe_room(layout.room), layout.seat, init_frame, sp)
    }) {
        let room = safe_room(layout.room);
        let mut l = layout.clone();
        for sp in &mut l.speakers {
            let movable = !sp.pinned && !sp.disabled && if sp.role.is_sub() { what.subs } else { what.mains };
            if movable {
                sp.pos = fit_cabinet_oriented(room, l.seat, init_frame, sp);
            }
        }
        // Fitting moves each speaker on its own: bring back the locked lengths.
        if !KeptTriangle::new(&l, kept, &classify_speakers(&l), what).apply(&mut l, what) {
            l = layout.clone();
        }
        fitted = l;
        &fitted
    } else {
        layout
    };
    match Frame::of(layout.mirror_axis()) {
        Some(Frame::Front) => optimize_front(layout, what, kept, cancel),
        Some(frame) => {
            let canon = frame.layout_to(layout);
            let out = optimize_front(&canon, what, kept, cancel)?;
            Some(frame.layout_from(&out, layout))
        }
        None => optimize_diagonal(layout, what, kept, cancel),
    }
}

/// [`optimize`] for a layout aimed into a corner. The seat slides along the mirror axis (the
/// corner's diagonal), the Left/Right pair stays mirrored about it with its distance and spacing
/// searched, a centre speaker sits between them; subwoofers are searched as usual afterwards.
pub(super) fn optimize_diagonal(
    layout: &Layout,
    what: OptimizeWhat,
    kept: KeptLengths,
    cancel: &AtomicBool,
) -> Option<Layout> {
    let room = safe_room(layout.room);
    let grid = BassGrid::for_limits(layout.rating_limits);
    let kernel = RoomKernel::for_layout(room, layout, &grid);
    let groups = classify_speakers(layout);
    let kept = KeptTriangle::new(layout, kept, &groups, what);
    let a = layout.mirror_axis();
    let lv = left_of(a);
    let o = layout.seat;
    // A layout with something movable standing on a bed or desk loses to any valid candidate.
    // Nor does one whose subwoofer stands in the way from a door.
    let base_score = if kept.start_counts(layout, room, what) && kept.clear_of_subs(layout) {
        eval_overall_with_kernel(layout, &kernel, &grid)
    } else {
        f64::NEG_INFINITY
    };
    let lr = if what.mains { groups.front_lr } else { None };

    let mut best = layout.clone();
    let mut best_score = base_score;

    if what.seat || lr.is_some() {
        // Parameters: seat at o + t·a, pair at o + m·a ± h·lv (current: t = 0, m0, h0).
        let (m0, h0) = lr.map_or((0.0, 0.0), |(li, ri)| {
            let (pl, pr) = (layout.speakers[li].pos, layout.speakers[ri].pos);
            let mid = ((pl.x + pr.x) * 0.5 - o.x, (pl.y + pr.y) * 0.5 - o.y);
            (mid.0 * a.0 + mid.1 * a.1, 0.5 * (pl.x - pr.x).hypot(pl.y - pr.y))
        });
        let build = |t: f64, m: f64, h: f64| -> Option<Layout> {
            let mut cand = layout.clone();
            if what.seat {
                cand.seat.x = o.x + t * a.0;
                cand.seat.y = o.y + t * a.1;
            }
            if let Some((li, ri)) = lr {
                // The pair stays in front of the seat: the layout keeps facing the same corner.
                if h < 0.3 || m - if what.seat { t } else { 0.0 } < 0.5 {
                    return None;
                }
                let (cx, cy) = (o.x + m * a.0, o.y + m * a.1);
                cand.speakers[li].pos.x = cx + h * lv.0;
                cand.speakers[li].pos.y = cy + h * lv.1;
                cand.speakers[ri].pos.x = cx - h * lv.0;
                cand.speakers[ri].pos.y = cy - h * lv.1;
                for &ci in &groups.solo_mains {
                    if cand.speakers[ci].role == Role::Center {
                        cand.speakers[ci].pos.x = cx;
                        cand.speakers[ci].pos.y = cy;
                    }
                }
            }
            (kept.apply(&mut cand, what) && kept.allows(&cand, room, what)).then_some(cand)
        };

        let fwd = ray_to_wall(room, o, a).1;
        let back = ray_to_wall(room, o, (-a.0, -a.1)).1;
        let span = |lo: f64, hi: f64, step: f64| -> Vec<f64> {
            let n = ((hi - lo) / step).floor().max(0.0) as usize;
            (0..=n).map(|k| lo + step * k as f64).collect()
        };
        let mut ts = if what.seat { span(-back, fwd, 0.15) } else { Vec::new() };
        ts.push(0.0);
        let mut ms = if lr.is_some() { span(-back, fwd, 0.15) } else { Vec::new() };
        ms.push(m0);
        let tan30 = 30.0_f64.to_radians().tan();

        // Coarse sweep, one thread per slice of seat positions.
        let n_threads = crate::threads::sim_worker_count(ts.len());
        let chunk = ts.len().div_ceil(n_threads);
        let mut found: Vec<Option<(f64, f64, f64, f64)>> = vec![None; n_threads];
        std::thread::scope(|scope| {
            for (ti, slot) in found.iter_mut().enumerate() {
                let ts_part = &ts[(ti * chunk).min(ts.len())..((ti + 1) * chunk).min(ts.len())];
                let (ms, build, kernel, grid, kept) = (&ms, &build, &kernel, &grid, &kept);
                scope.spawn(move || {
                    crate::threads::lower_current_thread_priority();
                    for &t in ts_part {
                        for &m in ms {
                            if cancel.load(Ordering::Relaxed) {
                                return;
                            }
                            let mut hs = vec![h0];
                            if lr.is_some() {
                                let h60 = (m - t) * tan30;
                                hs.extend([0.7, 0.85, 1.0, 1.15].map(|k| h60 * k));
                                hs.extend(kept.limits().iter().flat_map(|l| l.halves_at(m - t)));
                            }
                            for &h in &hs {
                                if let Some(cand) = build(t, m, h) {
                                    let sc = eval_overall_with_kernel(&cand, kernel, grid);
                                    if slot.is_none_or(|(b, ..)| sc > b) {
                                        *slot = Some((sc, t, m, h));
                                    }
                                }
                            }
                        }
                    }
                });
            }
        });
        if cancel.load(Ordering::Relaxed) {
            return None;
        }

        let (mut sc, mut t, mut m, mut h) = (base_score, 0.0, m0, h0);
        for (s2, t2, m2, h2) in found.into_iter().flatten() {
            if s2 > sc + 1e-9 {
                (sc, t, m, h) = (s2, t2, m2, h2);
            }
        }
        // Local refinement of (t, m, h).
        for step in [0.08, 0.04, 0.02, 0.01] {
            loop {
                if cancel.load(Ordering::Relaxed) {
                    return None;
                }
                let mut moved = false;
                for (dt, dm, dh) in [
                    (step, 0.0, 0.0),
                    (-step, 0.0, 0.0),
                    (0.0, step, 0.0),
                    (0.0, -step, 0.0),
                    (0.0, 0.0, step),
                    (0.0, 0.0, -step),
                ] {
                    if (dt != 0.0 && !what.seat) || ((dm != 0.0 || dh != 0.0) && lr.is_none()) {
                        continue;
                    }
                    if let Some(cand) = build(t + dt, m + dm, h + dh) {
                        let s2 = eval_overall_with_kernel(&cand, &kernel, &grid);
                        if s2 > sc + 1e-9 {
                            (sc, t, m, h) = (s2, t + dt, m + dm, h + dh);
                            moved = true;
                        }
                    }
                }
                if !moved {
                    break;
                }
            }
        }
        if sc > best_score + 1e-9 {
            if let Some(cand) = build(t, m, h) {
                best = cand;
                best_score = sc;
            }
        }
    }

    let use_full_stage2 =
        (layout.auto_align_subs || layout.auto_crossover) && best.speakers.iter().any(PlannedSpeaker::is_active_sub);
    if what.subs && best.speakers.iter().any(PlannedSpeaker::is_active_sub) {
        let subs_only = OptimizeWhat { seat: false, mains: false, subs: true };
        let out = optimize_front(&best, subs_only, kept.for_subs(), cancel)?;
        let eval_final = |l: &Layout| {
            if use_full_stage2 {
                eval_overall_with_kernel_full(l, &kernel, &grid)
            } else {
                eval_overall_with_kernel(l, &kernel, &grid)
            }
        };
        // A subwoofer on furniture or in the way from a door leaves it even if that costs points.
        let stays = movable_clear_of_objects(&best, room, what) && kept.clear_of_subs(&best);
        let cur_sc = if stays { eval_final(&best) } else { f64::NEG_INFINITY };
        let sc = eval_final(&out);
        if sc > cur_sc + 1e-9 {
            best = out;
            best_score = sc;
        }
    }

    let orig_score = if use_full_stage2 && base_score > f64::NEG_INFINITY {
        eval_overall_with_kernel_full(layout, &kernel, &grid)
    } else {
        base_score
    };
    let final_score = if use_full_stage2 && movable_clear_of_objects(&best, room, what) {
        eval_overall_with_kernel_full(&best, &kernel, &grid)
    } else {
        best_score
    };
    Some(if final_score > orig_score + 1e-9 { best } else { layout.clone() })
}

fn front_seat_grid(
    layout: &Layout,
    room: RoomDims,
    what: OptimizeWhat,
    lock_seat_x: bool,
    kept: &KeptTriangle,
) -> Vec<(f64, f64)> {
    let mut seat_xs = Vec::new();
    if what.seat {
        if lock_seat_x {
            seat_xs.push(room.width * 0.5);
        } else {
            push_unique(&mut seat_xs, room.width * 0.5, 0.3, room.width - 0.3, 0.05);
            push_unique(&mut seat_xs, layout.seat.x, 0.3, room.width - 0.3, 0.05);
            for k in 0..5 {
                let x = 0.3 + (room.width - 0.6).max(0.0) * (k as f64 / 4.0);
                push_unique(&mut seat_xs, x, 0.3, room.width - 0.3, 0.15);
            }
        }
    } else {
        seat_xs.push(layout.seat.x);
    }
    let usable = kept.limits().and_then(|l| l.usable.as_ref());
    if let Some(usable) = usable.filter(|_| what.seat && !lock_seat_x) {
        for x in usable.middles(room, &seat_xs) {
            push_unique(&mut seat_xs, x, 0.3, room.width - 0.3, 1e-3);
        }
    }

    let mut seat_ys = Vec::new();
    if what.seat {
        let min_sy = if !what.mains {
            layout
                .speakers
                .iter()
                .filter(|s| is_front_main(s.role))
                .map(|s| s.pos.y + 0.6)
                .reduce(f64::max)
                .unwrap_or(0.3)
                .max(0.3)
        } else {
            (room.length * 0.28).max(0.85)
        };
        let max_sy = (room.length - 0.35).max(min_sy);
        push_unique(&mut seat_ys, layout.seat.y, min_sy, max_sy, 0.03);
        push_unique(&mut seat_ys, room.length * 0.62, min_sy, max_sy, 0.03);
        push_unique(&mut seat_ys, room.length * 0.38, min_sy, max_sy, 0.03);
        // Where the rules have the seat, for speakers that stay as far apart as they are.
        if let Some(limits) = kept.limits().filter(|l| !l.apart) {
            let (l, r) = (layout.speakers[limits.lr.0].pos, layout.speakers[limits.lr.1].pos);
            let tol = if limits.one_ratio() { 1e-6 } else { 0.03 };
            for depth in limits.depths(0.5 * limits.start.apart) {
                push_unique(&mut seat_ys, 0.5 * (l.y + r.y) + depth, min_sy, max_sy, tol);
            }
        }
        let n_steps = if what.mains { 10 } else { 20 };
        for k in 0..=n_steps {
            let y = min_sy + (max_sy - min_sy) * (k as f64 / n_steps as f64);
            push_unique(&mut seat_ys, y, min_sy, max_sy, 0.06);
        }
    } else {
        seat_ys.push(layout.seat.y);
    }

    seat_xs.iter().flat_map(|&sx| seat_ys.iter().map(move |&sy| (sx, sy))).collect()
}

#[allow(clippy::too_many_arguments)]
fn sweep_front_seat_chunk(
    layout: &Layout,
    room: RoomDims,
    what: OptimizeWhat,
    groups: &SpeakerGroups,
    seat_chunk: &[(f64, f64)],
    kept: &KeptTriangle,
    kernel: &RoomKernel,
    grid: &BassGrid,
    cancel: &AtomicBool,
) -> Vec<(f64, Layout)> {
    crate::threads::lower_current_thread_priority();
    let mut best_all: Option<(f64, Layout)> = None;
    let mut best_near: Option<(f64, Layout)> = None;
    let mut best_far: Option<(f64, Layout)> = None;

    for &(sx, sy) in seat_chunk {
        if cancel.load(Ordering::Relaxed) {
            return Vec::new();
        }
        if let (true, Some((li, ri))) = (what.mains, groups.front_lr) {
            let max_py = (sy - 0.55).min(room.length - 0.15);
            if max_py < 0.12 {
                continue;
            }
            let mut pys = Vec::new();
            for &p in &[0.14, 0.20, 0.24, 0.50, 0.80, 1.15, 1.35, 1.55, 1.85] {
                push_unique(&mut pys, p, 0.12, max_py, 0.04);
            }
            push_unique(&mut pys, layout.speakers[li].pos.y, 0.12, max_py, 0.04);
            if let Some(usable) = kept.limits().and_then(|l| l.usable.as_ref()) {
                for row in usable.rows(room, sx, sy) {
                    push_unique(&mut pys, row, 0.12, max_py, 0.08);
                }
            }
            // The widest spacings the rules allow with the seat here, and how far ahead they go.
            let wide = |py: f64| {
                let mut probe = layout.clone();
                (probe.seat.x, probe.seat.y) = (sx, sy);
                set_pair(&mut probe, li, ri, 0.30, py);
                kept.limits().map_or(Vec::new(), |l| l.halves(&probe, room))
            };
            if let Some(limits) = kept.limits() {
                let tol = if limits.one_ratio() { 1e-6 } else { 0.04 };
                for half in pys.get(pys.len() / 2).map_or(Vec::new(), |&py| wide(py)) {
                    for depth in limits.depths(half) {
                        push_unique(&mut pys, sy - depth, 0.12, max_py, tol);
                    }
                }
            }

            let max_hd = (sx - 0.12).min(room.width - 0.12 - sx);
            if max_hd < 0.30 {
                continue;
            }

            for &py in &pys {
                if cancel.load(Ordering::Relaxed) {
                    return Vec::new();
                }
                let mut hds = Vec::new();
                let hd60 = (sy - py) * 30.0_f64.to_radians().tan();
                for half in wide(py) {
                    push_unique(&mut hds, half, 0.30, max_hd, 0.01);
                }
                push_unique(&mut hds, hd60, 0.30, max_hd, 0.03);
                for k in 0..7 {
                    let hd = 0.30 + (max_hd - 0.30) * (k as f64 / 6.0);
                    push_unique(&mut hds, hd, 0.30, max_hd, 0.08);
                }
                for &hd in &hds {
                    let mut cand = layout.clone();
                    cand.seat.x = sx;
                    cand.seat.y = sy;
                    set_pair(&mut cand, li, ri, hd, py);
                    for &ci in &groups.solo_mains {
                        if cand.speakers[ci].role == Role::Center {
                            cand.speakers[ci].pos.x = sx;
                            cand.speakers[ci].pos.y = py.min(sy - 0.55).max(0.12);
                        }
                    }
                    if !kept.apply(&mut cand, what) || !kept.allows(&cand, room, what) {
                        continue;
                    }
                    let sc = eval_overall_with_kernel(&cand, kernel, grid);
                    if best_all.as_ref().is_none_or(|(b, _)| sc > *b) {
                        best_all = Some((sc, cand.clone()));
                    }
                    if py <= 0.26 && best_near.as_ref().is_none_or(|(b, _)| sc > *b) {
                        best_near = Some((sc, cand.clone()));
                    }
                    if py >= 1.25 && best_far.as_ref().is_none_or(|(b, _)| sc > *b) {
                        best_far = Some((sc, cand));
                    }
                }
            }
        } else {
            let mut cand = layout.clone();
            cand.seat.x = sx;
            cand.seat.y = sy;
            if kept.apply(&mut cand, what) && kept.allows(&cand, room, what) {
                let sc = eval_overall_with_kernel(&cand, kernel, grid);
                if best_all.as_ref().is_none_or(|(b, _)| sc > *b) {
                    best_all = Some((sc, cand));
                }
            }
        }
    }

    [best_all, best_near, best_far].into_iter().flatten().collect()
}

fn select_diverse_seeds(
    mut seeds: Vec<(f64, Layout)>,
    front_lr: Option<(usize, usize)>,
    fallback: (f64, Layout),
) -> Vec<(f64, Layout)> {
    seeds.sort_by(|a, b| b.0.total_cmp(&a.0));
    let mut top_seeds: Vec<(f64, Layout)> = Vec::new();
    for (sc, lay) in seeds {
        let distinct = top_seeds.iter().all(|(_, ex)| {
            let sd = (ex.seat.x - lay.seat.x).hypot(ex.seat.y - lay.seat.y);
            let md = front_lr.map_or(0.0, |(li, _)| {
                (ex.speakers[li].pos.x - lay.speakers[li].pos.x).hypot(ex.speakers[li].pos.y - lay.speakers[li].pos.y)
            });
            sd > 0.25 || md > 0.25
        });
        if distinct {
            top_seeds.push((sc, lay));
            if top_seeds.len() >= 4 {
                break;
            }
        }
    }
    if top_seeds.is_empty() {
        top_seeds.push(fallback);
    }
    top_seeds
}

#[allow(clippy::too_many_arguments)]
fn sweep_subs_for_seed(
    seed_lay: &Layout,
    seed_sc: f64,
    room: RoomDims,
    what: OptimizeWhat,
    subs: &[usize],
    spots: &[(f64, f64)],
    use_sub_align: bool,
    kept: &KeptTriangle,
    kernel: &RoomKernel,
    grid: &BassGrid,
    cancel: &AtomicBool,
) -> Option<(f64, Layout)> {
    crate::threads::lower_current_thread_priority();
    let eval_sub = |c: &Layout| {
        if use_sub_align {
            eval_overall_with_kernel_align(c, kernel, grid)
        } else {
            eval_overall_with_kernel(c, kernel, grid)
        }
    };
    let mut cur = seed_lay.clone();
    let start_sc = if use_sub_align && movable_clear_of_objects(&cur, room, what) { eval_sub(&cur) } else { seed_sc };
    // A subwoofer in the way from a door goes elsewhere, if there is a place for it.
    let mut cur_sc = if kept.clear_of_subs(&cur) { start_sc } else { f64::NEG_INFINITY };

    if subs.len() == 2 {
        let (s0, s1) = (subs[0], subs[1]);
        for &(x, y) in spots {
            if cancel.load(Ordering::Relaxed) {
                return None;
            }
            let mx = room.width - x;
            for (x1, y1) in [(mx, y), (mx, room.length - y)] {
                let mut cand = cur.clone();
                cand.speakers[s0].pos.x = x;
                cand.speakers[s0].pos.y = y;
                cand.speakers[s1].pos.x = x1;
                cand.speakers[s1].pos.y = y1;
                if kept.allows_subs(&cand, room, what) {
                    let sc = eval_sub(&cand);
                    if sc > cur_sc + 1e-9 {
                        cur_sc = sc;
                        cur = cand;
                    }
                }
            }
        }
    }

    let rounds = if subs.len() > 1 { 2 } else { 1 };
    for _ in 0..rounds {
        let mut changed = false;
        for &si in subs {
            if cancel.load(Ordering::Relaxed) {
                return None;
            }
            let mut best_sub = cur.clone();
            let mut best_sub_sc = cur_sc;
            for &(x, y) in spots {
                let mut cand = cur.clone();
                cand.speakers[si].pos.x = x;
                cand.speakers[si].pos.y = y;
                if kept.allows_subs(&cand, room, what) {
                    let sc = eval_sub(&cand);
                    if sc > best_sub_sc + 1e-9 {
                        best_sub_sc = sc;
                        best_sub = cand;
                    }
                }
            }
            if best_sub_sc > cur_sc + 1e-9 {
                cur = best_sub;
                cur_sc = best_sub_sc;
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }
    Some((if cur_sc > f64::NEG_INFINITY { cur_sc } else { start_sc }, cur))
}

/// [`optimize`] for a layout facing the front wall: mirror pairs stay symmetric about the
/// seat's x.
pub(super) fn optimize_front(
    layout: &Layout,
    what: OptimizeWhat,
    kept: KeptLengths,
    cancel: &AtomicBool,
) -> Option<Layout> {
    if cancel.load(Ordering::Relaxed) {
        return None;
    }
    if layout.speakers.is_empty() || (!what.seat && !what.mains && !what.subs) {
        return Some(layout.clone());
    }

    let room = safe_room(layout.room);
    let grid = BassGrid::for_limits(layout.rating_limits);
    let kernel = RoomKernel::for_layout(room, layout, &grid);
    let groups = classify_speakers(layout);
    let kept = KeptTriangle::new(layout, kept, &groups, what);

    // Nor does one whose subwoofer stands in the way from a door.
    let base_score = if kept.start_counts(layout, room, what) && kept.clear_of_subs(layout) {
        eval_overall_with_kernel(layout, &kernel, &grid)
    } else {
        f64::NEG_INFINITY
    };
    let seat_blocked = !movable_clear_of_objects(layout, room, OptimizeWhat { seat: true, mains: false, subs: false });
    let mains_centered = what.mains
        || groups.front_lr.is_none_or(|(l, r)| {
            (0.5 * (layout.speakers[l].pos.x + layout.speakers[r].pos.x) - room.width * 0.5).abs() <= 0.05
        });
    let lock_seat_x =
        room.is_rectangular() && mains_centered && (layout.seat.x - room.width * 0.5).abs() <= 0.05 && !seat_blocked;
    let seat_grid = front_seat_grid(layout, room, what, lock_seat_x, &kept);

    let mut seeds: Vec<(f64, Layout)> = vec![(base_score, layout.clone())];
    if what.seat || what.mains {
        let n_threads = crate::threads::sim_worker_count(seat_grid.len());
        let chunk = seat_grid.len().div_ceil(n_threads);
        let mut thread_results: Vec<Vec<(f64, Layout)>> = vec![Vec::new(); n_threads];
        let (kernel_ref, grid_ref, groups_ref, seat_grid_ref, kept_ref) = (&kernel, &grid, &groups, &seat_grid, &kept);

        std::thread::scope(|scope| {
            for (ti, out_vec) in thread_results.iter_mut().enumerate() {
                let start = ti * chunk;
                let end = (start + chunk).min(seat_grid_ref.len());
                if start >= end {
                    continue;
                }
                scope.spawn(move || {
                    *out_vec = sweep_front_seat_chunk(
                        layout,
                        room,
                        what,
                        groups_ref,
                        &seat_grid_ref[start..end],
                        kept_ref,
                        kernel_ref,
                        grid_ref,
                        cancel,
                    );
                });
            }
        });
        if cancel.load(Ordering::Relaxed) {
            return None;
        }
        for v in thread_results {
            seeds.extend(v);
        }
    }

    // A layout that breaks the rules for how far apart things stand is nowhere to start from: the
    // steps that move only a subwoofer or a centre speaker would keep it as it is.
    let ruled = |l: &Layout| kept.limits().is_none_or(|limits| limits.allow(l, room));
    seeds.retain(|(_, l)| ruled(l));
    if seeds.is_empty() {
        return Some(layout.clone());
    }
    let mut top_seeds = select_diverse_seeds(seeds, groups.front_lr, (base_score, layout.clone()));

    if what.subs && !groups.subs.is_empty() {
        let max_sub_depth = groups.subs.iter().map(|&si| layout.speakers[si].depth()).fold(SUB_SIZE_M, f64::max);
        let spots = sub_coarse_spots(room, max_sub_depth);
        let (kernel_ref, grid_ref, subs_ref, spots_ref, kept_ref) = (&kernel, &grid, &groups.subs, &spots, &kept);
        let use_sub_align = layout.auto_align_subs;
        let mut updated: Vec<Option<(f64, Layout)>> = vec![None; top_seeds.len()];
        std::thread::scope(|scope| {
            for ((seed_sc, seed_lay), slot) in top_seeds.iter().zip(updated.iter_mut()) {
                let seed_sc = *seed_sc;
                scope.spawn(move || {
                    *slot = sweep_subs_for_seed(
                        seed_lay,
                        seed_sc,
                        room,
                        what,
                        subs_ref,
                        spots_ref,
                        use_sub_align,
                        kept_ref,
                        kernel_ref,
                        grid_ref,
                        cancel,
                    );
                });
            }
        });
        if cancel.load(Ordering::Relaxed) {
            return None;
        }
        for (dst, src) in top_seeds.iter_mut().zip(updated) {
            if let Some(v) = src {
                *dst = v;
            }
        }
    }

    top_seeds.sort_by(|a, b| b.0.total_cmp(&a.0));
    top_seeds.truncate(3);
    if ruled(layout) && kept.clear_of_subs(layout) && top_seeds.iter().all(|(_, l)| l != layout) {
        top_seeds.push((base_score, layout.clone()));
    }

    let mut refined: Vec<Option<(Layout, f64)>> = vec![None; top_seeds.len()];
    let (kernel_ref, grid_ref, groups_ref, kept_ref) = (&kernel, &grid, &groups, &kept);
    std::thread::scope(|scope| {
        for ((_, seed), slot) in top_seeds.iter().zip(refined.iter_mut()) {
            scope.spawn(move || {
                crate::threads::lower_current_thread_priority();
                *slot = refine_local(seed, groups_ref, what, lock_seat_x, kept_ref, kernel_ref, grid_ref, cancel);
            });
        }
    });
    if cancel.load(Ordering::Relaxed) {
        return None;
    }

    let use_full_stage2 =
        (layout.auto_align_subs || layout.auto_crossover) && layout.speakers.iter().any(PlannedSpeaker::is_active_sub);
    let mut best_layout = layout.clone();
    let mut best_score = if use_full_stage2 && base_score > f64::NEG_INFINITY {
        eval_overall_with_kernel_full(layout, &kernel, &grid)
    } else {
        base_score
    };
    for (cand, coarse_sc) in refined.into_iter().flatten() {
        let sc = if use_full_stage2 { eval_overall_with_kernel_full(&cand, &kernel, &grid) } else { coarse_sc };
        if sc > best_score + 1e-9 {
            best_score = sc;
            best_layout = cand;
        }
    }
    Some(best_layout)
}
