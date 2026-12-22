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

/// The locked distances of [`KeepDistances`], measured before the search, m.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) struct KeptLengths {
    /// Left–Right spacing across the floor.
    spacing: Option<f64>,
    /// Mean distance from the seat to Left and Right.
    head: Option<f64>,
    /// With `head`: the distance from the seat to a centre speaker (it keeps it too).
    centre: Option<f64>,
    /// How far apart the pair and the seat must stand, for what is not locked.
    rules: Option<SpacingRules>,
}

impl KeptLengths {
    pub(super) fn head(&self) -> Option<f64> {
        self.head
    }

    /// The lengths `keep` locks in `layout`. Without an active Left and Right pair there are
    /// none: then [`Self::freezes`] tells whether the seat and speakers must stay put.
    pub(super) fn of(layout: &Layout, keep: KeepDistances, rules: Option<SpacingRules>) -> Self {
        let Some((li, ri)) = active_lr(layout).filter(|_| keep.lr || keep.head) else {
            return Self { rules, ..Self::default() };
        };
        let (l, r, seat) = (layout.speakers[li].pos, layout.speakers[ri].pos, layout.seat);
        let centre = layout.speakers.iter().find(|s| s.role == Role::Center && !s.disabled);
        Self {
            spacing: keep.lr.then(|| (l.x - r.x).hypot(l.y - r.y)),
            head: keep.head.then(|| 0.5 * (l.dist(&seat) + r.dist(&seat))),
            centre: centre.filter(|_| keep.head).map(|c| c.pos.dist(&seat)),
            rules,
        }
    }

    /// Whether Left, Right and the seat of `layout` stand at the locked lengths.
    pub(super) fn hold_in(&self, layout: &Layout) -> bool {
        let keep = KeepDistances { lr: self.spacing.is_some(), head: self.head.is_some() };
        let now = Self::of(layout, keep, None);
        let same = |a: Option<f64>, b: Option<f64>| a.zip(b).is_none_or(|(a, b)| (a - b).abs() < 0.01);
        same(self.spacing, now.spacing) && same(self.head, now.head)
    }

    /// The head lock is on but there is no active Left and Right to keep it by: the seat and the
    /// main speakers stay where they are, as dragging them with the lock on keeps them together.
    /// (The Left–Right lock alone holds nothing without both of them.)
    pub(super) fn freezes(layout: &Layout, keep: KeepDistances) -> bool {
        keep.head && active_lr(layout).is_none()
    }
}

/// The active Left and Right speakers.
pub(super) fn active_lr(layout: &Layout) -> Option<(usize, usize)> {
    let find = |role: Role| layout.speakers.iter().position(|s| s.role == role && !s.disabled);
    Some((find(Role::Left)?, find(Role::Right)?))
}

/// The square of the distance across the floor at which two speakers the same way off, `za` and `zb`
/// above the seat, are `d` from it on average.
fn floor_dist_sq(d: f64, za: f64, zb: f64) -> f64 {
    let (a, b) = (za * za, zb * zb);
    d * d - 0.5 * (a + b) + (a - b).powi(2) / (16.0 * d * d).max(1e-9)
}

/// Whether a search of `what` in `layout` may move Left and Right, and the seat.
pub(super) fn moves(layout: &Layout, what: OptimizeWhat) -> (bool, bool) {
    let lr = active_lr(layout);
    (what.mains && lr.is_some() && classify_speakers(layout).front_lr == lr, what.seat && !layout.seat_pinned)
}

/// `rules` for a search of `what` in `layout` that keeps the distances in `keep`; `None` if it can
/// change nothing they are about. `head`: the locked distance to the seat, if it is not that of `layout`.
pub(super) fn limits_of(
    layout: &Layout,
    what: OptimizeWhat,
    keep: KeepDistances,
    rules: SpacingRules,
    head: Option<f64>,
) -> Option<SpacingLimits> {
    let lr = active_lr(layout)?;
    let (pair_moves, seat_moves) = moves(layout, what);
    let apart = pair_moves && !keep.lr;
    let ratio = (pair_moves || seat_moves) && !(keep.head && !apart);
    let axis = snap8(layout.mirror_axis());
    let corner = axis.0.abs() > 0.1 && axis.1.abs() > 0.1;
    let room = safe_room(layout.room);
    let mut start = measure(layout, room, lr)?;
    if let Some(d) = head {
        let z = |i: usize| layout.speakers[i].pos.z - layout.seat.z;
        start.to_seat = floor_dist_sq(d, z(lr.0), z(lr.1)).max(0.0).sqrt();
    }
    let usable = |r: RoomRules| Usable::new(layout, room, r, lr, (pair_moves, seat_moves));
    (pair_moves || seat_moves).then(|| SpacingLimits {
        rules,
        lr,
        apart,
        ratio,
        corner,
        start,
        head: keep.head,
        usable: rules.room.map(usable),
    })
}

/// The listening triangle a search keeps: [`KeptLengths`] for the layout it searches, whose
/// Left and Right stay mirrored about the mirror axis `axis` through the seat.
#[derive(Clone, Debug, Default)]
pub(super) struct KeptTriangle {
    lengths: KeptLengths,
    rules: Option<SpacingRules>,
    lr: Option<(usize, usize)>,
    /// Whether the search may move Left and Right (not pinned).
    pair_moves: bool,
    /// A centre speaker the search may move.
    centre: Option<usize>,
    axis: Dir,
    limits: Option<SpacingLimits>,
    /// With rules for a usable room but nothing else to limit: the ways past the subwoofers.
    ways: Option<Usable>,
    /// Whether the subwoofers are clear of the ways, and are to stay so.
    subs_clear: bool,
}

impl KeptTriangle {
    pub(super) fn new(layout: &Layout, lengths: KeptLengths, groups: &SpeakerGroups, what: OptimizeWhat) -> Self {
        let keep = KeepDistances { lr: lengths.spacing.is_some(), head: lengths.head.is_some() };
        let limits = lengths.rules.and_then(|rules| limits_of(layout, what, keep, rules, lengths.head));
        let room = safe_room(layout.room);
        let ways = lengths.rules.and_then(|r| r.room).filter(|_| limits.is_none()).zip(active_lr(layout));
        let ways = ways.map(|(r, lr)| Usable::new(layout, room, r, lr, (false, false)));
        let bare = Self { rules: lengths.rules, limits, ways, ..Self::default() };
        if !keep.lr && !keep.head {
            return bare;
        }
        let lr = active_lr(layout);
        Self {
            lengths,
            lr,
            pair_moves: lr.is_some() && groups.front_lr == lr,
            centre: groups.solo_mains.iter().copied().find(|&i| layout.speakers[i].role == Role::Center),
            axis: layout.mirror_axis(),
            ..bare
        }
    }

    /// The rules for how far apart Left, Right and the seat stand.
    pub(super) fn limits(&self) -> Option<&SpacingLimits> {
        self.limits.as_ref()
    }

    /// [`candidate_valid`] for a `cand` whose subwoofers were moved: they are not in the way from a
    /// door to the seat.
    pub(super) fn allows_subs(&self, cand: &Layout, room: RoomDims, what: OptimizeWhat) -> bool {
        candidate_valid(cand, room, what) && self.clear_of_subs(cand)
    }

    pub(super) fn clear_of_subs(&self, cand: &Layout) -> bool {
        let usable = self.limits.as_ref().and_then(|l| l.usable.as_ref()).or(self.ways.as_ref());
        usable.is_none_or(|u| u.clear_of_subs(cand))
    }

    /// The same for refining `seed`: subwoofers that are clear of the ways there stay so.
    fn refining(&self, seed: &Layout) -> Self {
        Self { subs_clear: self.clear_of_subs(seed), ..self.clone() }
    }

    /// What is left to keep to when only the subwoofers move.
    pub(super) fn for_subs(&self) -> KeptLengths {
        KeptLengths { rules: self.rules, ..KeptLengths::default() }
    }

    /// [`candidate_valid`], and `cand` keeps to the rules for how far apart things stand.
    pub(super) fn allows(&self, cand: &Layout, room: RoomDims, what: OptimizeWhat) -> bool {
        candidate_valid(cand, room, what)
            && self.limits.as_ref().is_none_or(|l| l.allow(cand, room))
            && (!self.subs_clear || self.clear_of_subs(cand))
    }

    /// Whether the layout the search starts from may stay as its result: with lengths kept, only
    /// if it is a valid candidate (putting back the kept lengths may have put a cabinet back
    /// through a wall); otherwise as before, if nothing it may move stands on furniture. Either way
    /// it has to have the kept lengths and keep to the rules for how far apart things stand.
    pub(super) fn start_counts(&self, layout: &Layout, room: RoomDims, what: OptimizeWhat) -> bool {
        movable_clear_of_objects(layout, room, what)
            && self.lengths.hold_in(layout)
            && ((self.lr.is_none() && self.limits.is_none()) || candidate_valid(layout, room, what))
            && self.limits.as_ref().is_none_or(|l| l.allow(layout, room))
    }

    /// Whether the search must not move speaker `idx` on its own (a centre speaker kept at its
    /// distance to the seat moves only through [`Self::apply`]).
    pub(super) fn holds(&self, idx: usize) -> bool {
        self.lengths.centre.is_some() && self.centre == Some(idx)
    }

    /// Reshape `cand` so the kept lengths hold: Left and Right, if the search moves them, go
    /// to the kept spacing and distance in front of the seat; otherwise the seat goes to the
    /// kept distance behind them, on the line square to them through their middle. A centre
    /// speaker kept at its distance follows. False if the lengths cannot be kept.
    pub(super) fn apply(&self, cand: &mut Layout, what: OptimizeWhat) -> bool {
        let Some((li, ri)) = self.lr else { return true };
        let (l, r, seat) = (cand.speakers[li].pos, cand.speakers[ri].pos, cand.seat);
        let a = self.axis;
        let mid = (0.5 * (l.x + r.x), 0.5 * (l.y + r.y));
        let half = self.lengths.spacing.map_or(0.5 * (l.x - r.x).hypot(l.y - r.y), |s| 0.5 * s);
        let ahead = match self.lengths.head {
            Some(d) => {
                let f2 = floor_dist_sq(d, l.z - seat.z, r.z - seat.z) - half * half;
                if f2 <= 0.0 {
                    return false;
                }
                f2.sqrt()
            }
            None => (mid.0 - seat.x) * a.0 + (mid.1 - seat.y) * a.1,
        };
        // The way the listener faces Left and Right.
        let facing = if self.pair_moves && what.mains {
            let lv = left_of(a);
            let c = (seat.x + ahead * a.0, seat.y + ahead * a.1);
            cand.speakers[li].pos.x = c.0 + half * lv.0;
            cand.speakers[li].pos.y = c.1 + half * lv.1;
            cand.speakers[ri].pos.x = c.0 - half * lv.0;
            cand.speakers[ri].pos.y = c.1 - half * lv.1;
            a
        } else if what.seat && self.lengths.head.is_some() {
            // Square to the pair (which may stand staggered), towards the way the listener faces.
            let (ux, uy) = (l.x - r.x, l.y - r.y);
            let len = ux.hypot(uy);
            let mut n = if len > 1e-9 { (-uy / len, ux / len) } else { a };
            if n.0 * a.0 + n.1 * a.1 < 0.0 {
                n = (-n.0, -n.1);
            }
            cand.seat.x = mid.0 - ahead * n.0;
            cand.seat.y = mid.1 - ahead * n.1;
            n
        } else {
            return true;
        };
        if let (Some(ci), Some(d), true) = (self.centre, self.lengths.centre, what.mains) {
            let seat = cand.seat;
            let f2 = d * d - (cand.speakers[ci].pos.z - seat.z).powi(2);
            if f2 <= 0.0 {
                return false;
            }
            cand.speakers[ci].pos.x = seat.x + f2.sqrt() * facing.0;
            cand.speakers[ci].pos.y = seat.y + f2.sqrt() * facing.1;
        }
        true
    }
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
    kept: &KeptTriangle,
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
        if kept.apply(&mut cand, what) && kept.allows(&cand, room, what) {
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
                if kept.apply(&mut cand2, what) && kept.allows(&cand2, room, what) {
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
    kept: &KeptTriangle,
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
            if kept.apply(&mut cand, what) && kept.allows(&cand, room, what) {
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

    for &idx in groups.solo_mains.iter().filter(|&&i| !kept.holds(i)) {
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
    kept: &KeptTriangle,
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
            if kept.allows_subs(&cand, room, what) {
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

/// Fast coordinate + pattern search refinement around a seed layout, keeping `kept`.
#[allow(clippy::too_many_arguments)]
pub(super) fn refine_local(
    seed: &Layout,
    groups: &SpeakerGroups,
    what: OptimizeWhat,
    lock_seat_x: bool,
    kept: &KeptTriangle,
    kernel: &RoomKernel,
    grid: &BassGrid,
    cancel: &AtomicBool,
) -> Option<(Layout, f64)> {
    let room = kernel.model.room;
    let kept = &kept.refining(seed);
    let use_sub_align = seed.auto_align_subs && seed.speakers.iter().any(PlannedSpeaker::is_active_sub);
    let eval_cand = |c: &Layout| {
        if use_sub_align {
            eval_overall_with_kernel_align(c, kernel, grid)
        } else {
            eval_overall_with_kernel(c, kernel, grid)
        }
    };
    let mut best = seed.clone();
    let mut best_score = if kept.start_counts(&best, room, what) { eval_cand(&best) } else { f64::NEG_INFINITY };

    for &step in &[0.40, 0.20, 0.10, 0.05, 0.02] {
        for _pass in 0..3 {
            if cancel.load(Ordering::Relaxed) {
                return None;
            }
            let mut improved = false;
            if what.seat {
                improved |= refine_seat_step(
                    &mut best,
                    &mut best_score,
                    groups,
                    what,
                    lock_seat_x,
                    step,
                    room,
                    &eval_cand,
                    kept,
                );
            }
            if what.mains {
                improved |=
                    refine_mains_step(&mut best, &mut best_score, groups, what, step, room, &eval_cand, kept, cancel)?;
            }
            if what.subs {
                improved |= refine_subs_step(
                    &mut best,
                    &mut best_score,
                    &groups.subs,
                    what,
                    step,
                    room,
                    &eval_cand,
                    kept,
                    cancel,
                )?;
            }
            if !improved {
                break;
            }
        }
    }

    Some((best, best_score))
}
