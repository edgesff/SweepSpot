//! Manual speaker-to-speaker and speaker-to-head distance entry and UI callbacks.

use super::distance_locks::{
    bisector_to_seat_unit, clamp_speaker_z_to_ceiling, clamp_z_to_ceiling, lr_baseline_unit, lr_indices, seat_fits_at,
    speaker_fits_at, translate_group,
};
use super::{
    clamp_xy, commit_edit, item_ops, parse_len, prepare_guides_and_markers, schedule_save, Controller, UiPatch,
};
use crate::{AppWindow, Planner};
use slint::ComponentHandle;
use sph_core::planner::{clamp_speaker_pos, AimFrame, Analysis, Layout, PlannedSpeaker};
use sph_core::room::{Point3, RoomDims};
use sph_core::units;
use std::cell::RefCell;
use std::rc::Rc;

const MIN_HORIZ_M: f64 = 0.05;
const MIN_BISECTOR_M: f64 = 0.05;

/// Snapshot of stereo-triangle geometry pushed to the Slint `Planner` global.
#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct StereoGeometryPatch {
    pub(super) has_lr_pair: bool,
    pub(super) has_any_speaker: bool,
    pub(super) lr_distance_text: String,
    pub(super) head_distance_text: String,
    pub(super) head_distance_note: String,
    pub(super) stereo_angle_text: String,
    pub(super) stereo_angle_good: bool,
}

/// Result of a manual distance edit, with an optional user-facing clamp notice.
#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct DistanceEditOutcome {
    pub(super) changed: bool,
    pub(super) clamped_note: Option<String>,
}

/// Build the stereo geometry readout for the Properties panel.
pub(super) fn build_stereo_geometry(layout: &Layout, analysis: &Analysis) -> StereoGeometryPatch {
    let has_any_speaker = !layout.speakers.is_empty();
    if let Some((li, ri)) = lr_indices(layout) {
        let (l, r) = (layout.speakers[li].pos, layout.speakers[ri].pos);
        let (dl, dr) = (l.dist(&layout.seat), r.dist(&layout.seat));
        let angle_deg = analysis.stereo_angle_deg.unwrap_or_else(|| {
            let a = (l.x - layout.seat.x).atan2(layout.seat.y - l.y);
            let b = (r.x - layout.seat.x).atan2(layout.seat.y - r.y);
            let mut diff = (b - a).abs();
            if diff > std::f64::consts::PI {
                diff = 2.0 * std::f64::consts::PI - diff;
            }
            diff.to_degrees()
        });
        return StereoGeometryPatch {
            has_lr_pair: true,
            has_any_speaker,
            lr_distance_text: units::field(l.dist(&r)),
            head_distance_text: units::field(0.5 * (dl + dr)),
            head_distance_note: if (dl - dr).abs() >= 0.015 {
                format!("L {} · R {}", units::len(dl), units::len(dr))
            } else {
                String::new()
            },
            stereo_angle_text: format!("{angle_deg:.0}°"),
            stereo_angle_good: analysis.scores.image.is_some_and(|v| v >= 80.0),
        };
    }
    let single = layout.speakers.iter().find(|s| !s.role.is_sub()).or_else(|| layout.speakers.first());
    StereoGeometryPatch {
        has_any_speaker,
        head_distance_text: single.map(|sp| units::field(sp.pos.dist(&layout.seat))).unwrap_or_default(),
        ..StereoGeometryPatch::default()
    }
}

pub(super) fn apply_stereo_geometry(p: &Planner<'_>, g: StereoGeometryPatch) {
    p.set_has_lr_pair(g.has_lr_pair);
    p.set_has_any_speaker(g.has_any_speaker);
    p.set_lr_distance_text(g.lr_distance_text.into());
    p.set_head_distance_text(g.head_distance_text.into());
    p.set_head_distance_note(g.head_distance_note.into());
    p.set_stereo_angle_text(g.stereo_angle_text.into());
    p.set_stereo_angle_good(g.stereo_angle_good);
}

fn search_toward<T>(start: f64, goal: f64, mut eval: impl FnMut(f64) -> Option<T>) -> Option<T> {
    let growing = goal >= start;
    let (mut lo, mut hi) = if growing { (start, goal) } else { (goal, start) };
    let mut best = None;
    for _ in 0..24 {
        let mid = 0.5 * (lo + hi);
        if let Some(val) = eval(mid) {
            best = Some(val);
            if growing {
                lo = mid;
            } else {
                hi = mid;
            }
        } else if growing {
            hi = mid;
        } else {
            lo = mid;
        }
    }
    best
}

fn max_speaker_reach_along(
    room: RoomDims,
    seat: Point3,
    frame: AimFrame,
    sp: &PlannedSpeaker,
    origin: (f64, f64),
    dir: (f64, f64),
) -> f64 {
    if !speaker_fits_at(room, seat, frame, sp, origin.0, origin.1) {
        return 0.0;
    }
    let span = room.width.hypot(room.length);
    search_toward(0.0, span, |d| {
        speaker_fits_at(room, seat, frame, sp, origin.0 + d * dir.0, origin.1 + d * dir.1).then_some(d)
    })
    .unwrap_or(0.0)
}

/// Set the 3D distance between Left and Right speakers to `target_m`.
pub(super) fn set_lr_distance(layout: &mut Layout, target_m: f64, head_locked: bool) -> DistanceEditOutcome {
    let Some((li, ri)) = lr_indices(layout) else {
        return DistanceEditOutcome::default();
    };
    let before = layout.clone();
    let (room, seat, frame) = (layout.room, layout.seat, layout.aim_frame());
    let (l, r) = (layout.speakers[li].pos, layout.speakers[ri].pos);
    let dz = r.z - l.z;
    let target_h = (target_m * target_m - dz * dz).max(MIN_HORIZ_M * MIN_HORIZ_M).sqrt();
    if head_locked {
        return set_lr_preserving_head(layout, li, ri, target_m, target_h, dz);
    }

    let u = lr_baseline_unit(layout, l, r);
    let m = (0.5 * (l.x + r.x), 0.5 * (l.y + r.y));
    let half = 0.5 * target_h;
    let (lx_s, ly_s) = (m.0 - half * u.0, m.1 - half * u.1);
    let (rx_s, ry_s) = (m.0 + half * u.0, m.1 + half * u.1);

    if speaker_fits_at(room, seat, frame, &layout.speakers[li], lx_s, ly_s)
        && speaker_fits_at(room, seat, frame, &layout.speakers[ri], rx_s, ry_s)
    {
        layout.speakers[li].pos.x = lx_s;
        layout.speakers[li].pos.y = ly_s;
        layout.speakers[ri].pos.x = rx_s;
        layout.speakers[ri].pos.y = ry_s;
    } else {
        let t_neg = max_speaker_reach_along(room, seat, frame, &layout.speakers[li], m, (-u.0, -u.1));
        let t_pos = max_speaker_reach_along(room, seat, frame, &layout.speakers[ri], m, u);
        let (off_l, off_r) = if target_h <= t_neg + t_pos {
            if half > t_neg {
                (-t_neg, -t_neg + target_h)
            } else if half > t_pos {
                (t_pos - target_h, t_pos)
            } else {
                (-half, half)
            }
        } else {
            (-t_neg, t_pos)
        };
        layout.speakers[li].pos.x = m.0 + off_l * u.0;
        layout.speakers[li].pos.y = m.1 + off_l * u.1;
        layout.speakers[ri].pos.x = m.0 + off_r * u.0;
        layout.speakers[ri].pos.y = m.1 + off_r * u.1;
    }
    layout.clamp_speaker(li);
    layout.clamp_speaker(ri);

    let achieved = layout.speakers[li].pos.dist(&layout.speakers[ri].pos);
    let clamped_note = ((achieved - target_m).abs() > 0.015)
        .then(|| format!("L ↔ R clamped to {} by room walls", units::len(achieved)));
    DistanceEditOutcome { changed: *layout != before, clamped_note }
}

fn set_lr_preserving_head(
    layout: &mut Layout,
    li: usize,
    ri: usize,
    target_m: f64,
    target_h: f64,
    dz_lr: f64,
) -> DistanceEditOutcome {
    let before = layout.clone();
    let (room, seat, frame) = (layout.room, layout.seat, layout.aim_frame());
    let (l, r) = (layout.speakers[li].pos, layout.speakers[ri].pos);
    let d_head_h = 0.5 * ((l.x - seat.x).hypot(l.y - seat.y) + (r.x - seat.x).hypot(r.y - seat.y));
    let max_geom_h = (2.0 * (d_head_h * d_head_h - MIN_BISECTOR_M * MIN_BISECTOR_M).max(0.0).sqrt()).max(MIN_HORIZ_M);
    let capped_h = target_h.min(max_geom_h);
    let geom_clamped = target_h > max_geom_h + 1e-3;

    let u = lr_baseline_unit(layout, l, r);
    let n = bisector_to_seat_unit(layout, (0.5 * (l.x + r.x), 0.5 * (l.y + r.y)), u);
    let f = (-n.0, -n.1);
    let fits_h = |h: f64| -> Option<((f64, f64), (f64, f64))> {
        let half = 0.5 * h;
        let depth = (d_head_h * d_head_h - half * half).max(0.0).sqrt();
        let (lx, ly) = (seat.x + depth * f.0 - half * u.0, seat.y + depth * f.1 - half * u.1);
        let (rx, ry) = (seat.x + depth * f.0 + half * u.0, seat.y + depth * f.1 + half * u.1);
        (speaker_fits_at(room, seat, frame, &layout.speakers[li], lx, ly)
            && speaker_fits_at(room, seat, frame, &layout.speakers[ri], rx, ry))
        .then_some(((lx, ly), (rx, ry)))
    };

    let cur_h = (r.x - l.x).hypot(r.y - l.y);
    if let Some(((lx, ly), (rx, ry))) = fits_h(capped_h).or_else(|| search_toward(cur_h, capped_h, fits_h)) {
        layout.speakers[li].pos.x = lx;
        layout.speakers[li].pos.y = ly;
        layout.speakers[ri].pos.x = rx;
        layout.speakers[ri].pos.y = ry;
        clamp_speaker_z_to_ceiling(room, &mut layout.speakers[li]);
        clamp_speaker_z_to_ceiling(room, &mut layout.speakers[ri]);
    }

    let achieved = layout.speakers[li].pos.dist(&layout.speakers[ri].pos);
    let clamped_note = if geom_clamped {
        Some(format!("Max L ↔ R at locked Head–Spk distance is {}", units::len(max_geom_h.hypot(dz_lr))))
    } else if (achieved - target_m).abs() > 0.015 {
        Some(format!("L ↔ R clamped to {} by room walls", units::len(achieved)))
    } else {
        None
    };
    DistanceEditOutcome { changed: *layout != before, clamped_note }
}

/// Set the 3D distance from the listener's head to the L/R stereo pair (or sole main speaker)
/// to `target_m`, preserving L ↔ R spacing.
pub(super) fn set_head_to_lr_distance(
    layout: &mut Layout,
    target_m: f64,
    prefer_move_speakers: bool,
) -> DistanceEditOutcome {
    let before = layout.clone();
    let Some((li, ri)) = lr_indices(layout) else {
        let Some(sp_idx) = layout
            .speakers
            .iter()
            .position(|s| !s.role.is_sub())
            .or_else(|| (!layout.speakers.is_empty()).then_some(0))
        else {
            return DistanceEditOutcome::default();
        };
        return set_single_speaker_or_seat_distance(layout, sp_idx, target_m, prefer_move_speakers);
    };

    let (room, s) = (layout.room, layout.seat);
    let (l, r) = (layout.speakers[li].pos, layout.speakers[ri].pos);
    let m = (0.5 * (l.x + r.x), 0.5 * (l.y + r.y));
    let u = lr_baseline_unit(layout, l, r);
    let n = bisector_to_seat_unit(layout, m, u);
    let half_lr_h = 0.5 * (r.x - l.x).hypot(r.y - l.y);
    let dz = 0.5 * (l.z + r.z) - s.z;
    let min_safe_3d = half_lr_h.hypot(MIN_BISECTOR_M).hypot(dz);

    let too_close = target_m < min_safe_3d - 1e-4;
    let eff_target = target_m.max(min_safe_3d);
    let target_h = (eff_target * eff_target - dz * dz).max(half_lr_h * half_lr_h).sqrt();
    let want_perp = (target_h * target_h - half_lr_h * half_lr_h).max(MIN_BISECTOR_M * MIN_BISECTOR_M).sqrt();
    let sp_group = [li, ri];

    if prefer_move_speakers {
        let cur_perp = (s.x - m.0) * n.0 + (s.y - m.1) * n.1;
        let lat_err = (s.x - m.0) * u.0 + (s.y - m.1) * u.1;
        translate_group(
            layout,
            false,
            &sp_group,
            lat_err * u.0 - (want_perp - cur_perp) * n.0,
            lat_err * u.1 - (want_perp - cur_perp) * n.1,
        );
        let m2 = (
            0.5 * (layout.speakers[li].pos.x + layout.speakers[ri].pos.x),
            0.5 * (layout.speakers[li].pos.y + layout.speakers[ri].pos.y),
        );
        let got_perp = (layout.seat.x - m2.0) * n.0 + (layout.seat.y - m2.1) * n.1;
        if !layout.seat_pinned && (got_perp - want_perp).abs() > 1e-3 {
            let (nx, ny) = clamp_xy(room, m2.0 + want_perp * n.0, m2.1 + want_perp * n.1);
            layout.seat.x = nx;
            layout.seat.y = ny;
            clamp_z_to_ceiling(room, &mut layout.seat);
        }
    } else {
        let rem_perp = slide_seat_on_bisector(layout, m, n, want_perp);
        if rem_perp.abs() > 1e-3 {
            translate_group(layout, false, &sp_group, -rem_perp * n.0, -rem_perp * n.1);
        }
    }

    if layout.seat != before.seat {
        let (new_frame, new_seat) = (layout.aim_frame(), layout.seat);
        for (i, sp) in layout.speakers.iter_mut().enumerate() {
            if i != li && i != ri {
                sp.pos = clamp_speaker_pos(room, new_seat, new_frame, sp, 0.0);
            }
        }
    }

    let avg = 0.5 * (layout.speakers[li].pos.dist(&layout.seat) + layout.speakers[ri].pos.dist(&layout.seat));
    let clamped_note = if too_close {
        Some(format!(
            "Minimum Head–Spk distance for {} L–R spacing is {}",
            units::len(l.dist(&r)),
            units::len(min_safe_3d)
        ))
    } else if (avg - target_m).abs() > 0.015 {
        Some(format!("Head–Spk distance clamped to {} by room walls", units::len(avg)))
    } else {
        None
    };
    DistanceEditOutcome { changed: *layout != before, clamped_note }
}

fn slide_seat_on_bisector(layout: &mut Layout, m: (f64, f64), n: (f64, f64), want_perp: f64) -> f64 {
    let (room, s) = (layout.room, layout.seat);
    if layout.seat_pinned {
        return want_perp - ((s.x - m.0) * n.0 + (s.y - m.1) * n.1);
    }
    let (want_sx, want_sy) = (m.0 + want_perp * n.0, m.1 + want_perp * n.1);
    if seat_fits_at(room, s, want_sx, want_sy) {
        layout.seat.x = want_sx;
        layout.seat.y = want_sy;
        clamp_z_to_ceiling(room, &mut layout.seat);
        return 0.0;
    }
    if let Some(best_p) =
        search_toward(0.0, want_perp, |p| seat_fits_at(room, s, m.0 + p * n.0, m.1 + p * n.1).then_some(p))
    {
        layout.seat.x = m.0 + best_p * n.0;
        layout.seat.y = m.1 + best_p * n.1;
        clamp_z_to_ceiling(room, &mut layout.seat);
        want_perp - best_p
    } else {
        let (nx, ny) = clamp_xy(room, want_sx, want_sy);
        layout.seat.x = nx;
        layout.seat.y = ny;
        clamp_z_to_ceiling(room, &mut layout.seat);
        want_perp - ((layout.seat.x - m.0) * n.0 + (layout.seat.y - m.1) * n.1)
    }
}

/// Set the 3D distance from a specific speaker (`item_idx >= 1`) to the listener's head.
pub(super) fn set_speaker_head_distance(
    layout: &mut Layout,
    item_idx: usize,
    target_m: f64,
    mirror_lock: bool,
    lr_locked: bool,
) -> DistanceEditOutcome {
    let Some(sp_idx) = item_idx.checked_sub(1).filter(|&i| i < layout.speakers.len()) else {
        return DistanceEditOutcome::default();
    };
    if let Some((li, ri)) = lr_indices(layout) {
        if (sp_idx == li || sp_idx == ri) && (mirror_lock || lr_locked) {
            let (l, r) = (layout.speakers[li].pos, layout.speakers[ri].pos);
            let half_lr_h = 0.5 * (r.x - l.x).hypot(r.y - l.y);
            let dz = 0.5 * (l.z + r.z) - layout.seat.z;
            let min_safe_3d = half_lr_h.hypot(MIN_BISECTOR_M).hypot(dz);
            if lr_locked || target_m >= min_safe_3d - 1e-4 {
                return set_head_to_lr_distance(layout, target_m, true);
            }
            return move_speaker_along_head_ray(layout, sp_idx, target_m, true);
        }
    }
    move_speaker_along_head_ray(layout, sp_idx, target_m, mirror_lock)
}

fn move_speaker_along_head_ray(
    layout: &mut Layout,
    sp_idx: usize,
    target_m: f64,
    mirror_lock: bool,
) -> DistanceEditOutcome {
    let before = layout.clone();
    let (room, seat, frame) = (layout.room, layout.seat, layout.aim_frame());
    let sp = layout.speakers[sp_idx];
    let dz = sp.pos.z - seat.z;
    let min_3d = MIN_HORIZ_M.hypot(dz);
    let target_h = (target_m * target_m - dz * dz).max(MIN_HORIZ_M * MIN_HORIZ_M).sqrt();
    let (vx, vy) = (sp.pos.x - seat.x, sp.pos.y - seat.y);
    let vlen = vx.hypot(vy);
    let (ux, uy) = if vlen > 1e-6 { (vx / vlen, vy / vlen) } else { layout.facing() };
    let partner = if mirror_lock { layout.mirror_of(sp_idx) } else { None };

    type RayPos = ((f64, f64), Option<(f64, f64)>);
    let fits_r = |rad: f64| -> Option<RayPos> {
        let (px, py) = (seat.x + rad * ux, seat.y + rad * uy);
        if !speaker_fits_at(room, seat, frame, &layout.speakers[sp_idx], px, py) {
            return None;
        }
        if let Some(p_idx) = partner {
            let mp = layout.mirror_point(Point3::new(px, py, layout.speakers[p_idx].pos.z));
            speaker_fits_at(room, seat, frame, &layout.speakers[p_idx], mp.x, mp.y)
                .then_some(((px, py), Some((mp.x, mp.y))))
        } else {
            Some(((px, py), None))
        }
    };

    if let Some(((px, py), partner_xy)) = fits_r(target_h).or_else(|| search_toward(vlen, target_h, fits_r)) {
        layout.speakers[sp_idx].pos.x = px;
        layout.speakers[sp_idx].pos.y = py;
        clamp_speaker_z_to_ceiling(room, &mut layout.speakers[sp_idx]);
        if let (Some(p_idx), Some((mx, my))) = (partner, partner_xy) {
            layout.speakers[p_idx].pos.x = mx;
            layout.speakers[p_idx].pos.y = my;
            clamp_speaker_z_to_ceiling(room, &mut layout.speakers[p_idx]);
        }
    } else {
        let mut probe = sp;
        probe.pos.x = seat.x + target_h * ux;
        probe.pos.y = seat.y + target_h * uy;
        layout.speakers[sp_idx].pos = clamp_speaker_pos(room, seat, frame, &probe, 0.0);
        if let Some(p_idx) = partner {
            let mp = layout.mirror_point(layout.speakers[sp_idx].pos);
            let mut pp = layout.speakers[p_idx];
            pp.pos.x = mp.x;
            pp.pos.y = mp.y;
            layout.speakers[p_idx].pos = clamp_speaker_pos(room, seat, frame, &pp, 0.0);
        }
    }

    let achieved = layout.speakers[sp_idx].pos.dist(&layout.seat);
    let clamped_note = if target_m < min_3d - 1e-3 {
        Some(format!("Minimum distance at current heights is {}", units::len(min_3d)))
    } else if (achieved - target_m).abs() > 0.015 {
        Some(format!("Distance to head clamped to {} by room walls", units::len(achieved)))
    } else {
        None
    };
    DistanceEditOutcome { changed: *layout != before, clamped_note }
}

fn set_single_speaker_or_seat_distance(
    layout: &mut Layout,
    sp_idx: usize,
    target_m: f64,
    prefer_move_speaker: bool,
) -> DistanceEditOutcome {
    if prefer_move_speaker || layout.seat_pinned {
        return move_speaker_along_head_ray(layout, sp_idx, target_m, false);
    }
    let before = layout.clone();
    let sp = layout.speakers[sp_idx].pos;
    let dz = sp.z - layout.seat.z;
    let target_h = (target_m * target_m - dz * dz).max(MIN_HORIZ_M * MIN_HORIZ_M).sqrt();
    let (vx, vy) = (layout.seat.x - sp.x, layout.seat.y - sp.y);
    let vlen = vx.hypot(vy);
    let (ux, uy) = if vlen > 1e-6 { (vx / vlen, vy / vlen) } else { (-layout.facing().0, -layout.facing().1) };
    let (nx, ny) = clamp_xy(layout.room, sp.x + target_h * ux, sp.y + target_h * uy);
    layout.seat.x = nx;
    layout.seat.y = ny;
    clamp_z_to_ceiling(layout.room, &mut layout.seat);
    let achieved = layout.speakers[sp_idx].pos.dist(&layout.seat);
    let clamped_note = ((achieved - target_m).abs() > 0.015)
        .then(|| format!("Head–Spk distance clamped to {} by room walls", units::len(achieved)));
    DistanceEditOutcome { changed: *layout != before, clamped_note }
}

fn update_distance_locks(ctrl: &Rc<RefCell<Controller>>, lr: bool, head: bool) {
    let (ui, patch, changed) = {
        let mut c = ctrl.borrow_mut();
        let changed = c.lr_distance_lock != lr || c.head_distance_lock != head;
        c.lr_distance_lock = lr;
        c.head_distance_lock = head;
        let mut patch = UiPatch::empty();
        let (guides, markers) = prepare_guides_and_markers(&mut c);
        patch.guides = Some(guides);
        patch.markers = Some(markers);
        (c.ui.upgrade(), patch, changed)
    };
    if let Some(ui) = ui {
        let pg = ui.global::<Planner>();
        pg.set_lr_distance_lock(lr);
        pg.set_head_distance_lock(head);
        patch.apply(&ui);
    }
    if changed {
        // A search that is running keeps to the locks as they were.
        item_ops::cancel_auto_place(ctrl);
        schedule_save(ctrl);
    }
}

fn run_distance_edit(
    ctrl: &Rc<RefCell<Controller>>,
    edit: impl FnOnce(&mut Controller) -> DistanceEditOutcome + 'static,
) {
    let note = Rc::new(RefCell::new(None::<String>));
    let note_slot = note.clone();
    commit_edit(ctrl, None, move |c| {
        let res = edit(c);
        *note_slot.borrow_mut() = res.clamped_note;
        res.changed
    });
    let msg = note.borrow_mut().take();
    if let Some(msg) = msg {
        item_ops::show_toast(ctrl, 2, msg);
    }
}

/// Wire callbacks for manual distance entry and distance-lock toggles.
pub(super) fn connect_distance_callbacks(ui: &AppWindow, ctrl: &Rc<RefCell<Controller>>) {
    let p = ui.global::<Planner>();
    let weak = Rc::downgrade(ctrl);
    p.on_lr_distance_entered(move |text| {
        let Some(ctrl) = weak.upgrade() else { return };
        let (cur, max_span) = {
            let c = ctrl.borrow();
            let cur = lr_indices(&c.layout)
                .map(|(li, ri)| c.layout.speakers[li].pos.dist(&c.layout.speakers[ri].pos))
                .unwrap_or(2.0);
            (cur, c.layout.room.width.hypot(c.layout.room.length))
        };
        let Some(target) = parse_len(&text, cur, MIN_HORIZ_M, max_span) else {
            commit_edit(&ctrl, None, |_| false);
            return;
        };
        run_distance_edit(&ctrl, move |c| set_lr_distance(&mut c.layout, target, c.head_distance_lock));
    });

    let weak = Rc::downgrade(ctrl);
    p.on_head_distance_entered(move |text| {
        let Some(ctrl) = weak.upgrade() else { return };
        let (cur, max_span) = {
            let c = ctrl.borrow();
            let cur = lr_indices(&c.layout)
                .map(|(li, ri)| {
                    0.5 * (c.layout.speakers[li].pos.dist(&c.layout.seat)
                        + c.layout.speakers[ri].pos.dist(&c.layout.seat))
                })
                .or_else(|| c.layout.speakers.first().map(|s| s.pos.dist(&c.layout.seat)))
                .unwrap_or(2.5);
            let r = c.layout.room;
            (cur, r.width.hypot(r.length).hypot(r.max_height()))
        };
        let Some(target) = parse_len(&text, cur, MIN_HORIZ_M, max_span) else {
            commit_edit(&ctrl, None, |_| false);
            return;
        };
        run_distance_edit(&ctrl, move |c| set_head_to_lr_distance(&mut c.layout, target, false));
    });

    let weak = Rc::downgrade(ctrl);
    p.on_item_head_distance_entered(move |index, text| {
        let Some(ctrl) = weak.upgrade() else { return };
        let Ok(idx) = usize::try_from(index) else { return };
        let (cur, max_span) = {
            let c = ctrl.borrow();
            let Some(sp) = idx.checked_sub(1).and_then(|i| c.layout.speakers.get(i)) else { return };
            let r = c.layout.room;
            (sp.pos.dist(&c.layout.seat), r.width.hypot(r.length).hypot(r.max_height()))
        };
        let Some(target) = parse_len(&text, cur, MIN_HORIZ_M, max_span) else {
            commit_edit(&ctrl, None, |_| false);
            return;
        };
        run_distance_edit(&ctrl, move |c| {
            set_speaker_head_distance(&mut c.layout, idx, target, c.mirror_lock, c.lr_distance_lock)
        });
    });

    let weak = Rc::downgrade(ctrl);
    p.on_distance_locks_changed(move |lr, head| {
        if let Some(ctrl) = weak.upgrade() {
            update_distance_locks(&ctrl, lr, head);
        }
    });

    let weak = Rc::downgrade(ctrl);
    p.on_toggle_group_lock(move || {
        let Some(ctrl) = weak.upgrade() else { return };
        let (has_lr, has_sp, cur_lr, cur_head) = {
            let c = ctrl.borrow();
            (lr_indices(&c.layout).is_some(), !c.layout.speakers.is_empty(), c.lr_distance_lock, c.head_distance_lock)
        };
        if !has_sp {
            return;
        }
        let all_locked = if has_lr { cur_lr && cur_head } else { cur_head };
        let (next_lr, next_head) = if all_locked { (false, false) } else { (has_lr, true) };
        update_distance_locks(&ctrl, next_lr, next_head);
        let msg = if next_head && next_lr {
            "Stereo group locked — drag Seat, L, or R to move together"
        } else if next_head {
            "Head–Speaker distance locked — drag Seat to move together"
        } else {
            "Stereo group unlocked"
        };
        item_ops::show_toast(&ctrl, 0, msg);
    });
}
