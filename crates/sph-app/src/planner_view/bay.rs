//! Bay window controls for the Room planner: adding, moving and sizing a bay, its glass, and
//! the shapes the plan draws for it.

use super::{commit_room, parse_len, Controller};
use crate::{AppWindow, BayLine, BayPoly, BayRect, Planner};
use slint::{ComponentHandle, SharedString};
use sph_core::planner::Drapes;
use sph_core::room::{
    bay_xy, Bay, RoomDims, SlopeWall, BAY_END_GAP_M, BAY_OPENING_MARGIN_M, MAX_BAY_DEPTH_M, MAX_BAY_HEAD_GAP_M,
    MAX_BAY_SILL_M, MIN_BAY_DEPTH_M, MIN_BAY_FRONT_M, MIN_BAY_OPENING_M,
};
use sph_core::units;
use std::cell::RefCell;
use std::rc::{Rc, Weak};

/// Largest room side the planner allows, m.
const MAX_SIDE_M: f64 = 15.0;

/// `r` made `delta` m longer across `wall` (a bay's depth is part of the overall size).
fn grow_across(mut r: RoomDims, wall: SlopeWall, delta: f64) -> RoomDims {
    match wall {
        SlopeWall::Front | SlopeWall::Back => r.length = (r.length + delta).clamp(1.5, MAX_SIDE_M),
        SlopeWall::Left | SlopeWall::Right => r.width = (r.width + delta).clamp(1.5, MAX_SIDE_M),
    }
    r
}

/// `b` with its depth limited so that the room, whose main room is `main` across `b`'s wall,
/// stays within [`MAX_SIDE_M`]; `None` when not even the shallowest bay fits.
fn fit_depth(b: Bay, main: f64) -> Option<Bay> {
    let max = MAX_SIDE_M - main;
    (max >= MIN_BAY_DEPTH_M).then_some(Bay { depth: b.depth.min(max), ..b })
}

/// The main room's size across `wall`, m.
fn main_across(r: RoomDims, wall: SlopeWall) -> f64 {
    let [x0, y0, x1, y1] = r.main_box();
    match wall {
        SlopeWall::Front | SlopeWall::Back => y1 - y0,
        SlopeWall::Left | SlopeWall::Right => x1 - x0,
    }
}

fn valid(r: RoomDims) -> Option<RoomDims> {
    let r = r.normalized();
    r.is_valid().then_some(r)
}

/// Remaining headroom across `wall` (accounting for the main room and any bay on the opposite wall), m.
fn across_without(r: RoomDims, wall: SlopeWall) -> f64 {
    let cur_d = r.bay_on(wall).map_or(0.0, |b| b.depth);
    match wall {
        SlopeWall::Front | SlopeWall::Back => r.length - cur_d,
        SlopeWall::Left | SlopeWall::Right => r.width - cur_d,
    }
}

/// Add or remove a bay window on one specific `wall`, keeping bays on other walls intact.
pub(super) fn apply_bay_wall_toggle(cur: RoomDims, wall: SlopeWall, on: bool, last: Option<Bay>) -> Option<RoomDims> {
    match (on, cur.bay_on(wall)) {
        (true, None) => {
            let base = last.map(|b| Bay { wall, ..b }).unwrap_or_else(|| Bay::new(wall));
            let b = fit_depth(base, across_without(cur, wall))?;
            valid(grow_across(cur, wall, b.depth).with_bay_on(wall, Some(b)))
        }
        (false, Some(b)) => valid(grow_across(cur, wall, -b.depth).with_bay_on(wall, None)),
        _ => None,
    }
}

/// Add a bay (the room grows by its depth so the main room keeps its size) or take away all bays
/// (the room shrinks back to the main room).
pub(super) fn apply_bay_toggle(cur: RoomDims, on: bool, last: Option<Bay>) -> Option<RoomDims> {
    match (on, cur.has_any_bay()) {
        (true, false) => last.into_iter().chain([Bay::new(SlopeWall::Back)]).find_map(|b| {
            let b = fit_depth(b, main_across(cur, b.wall))?;
            valid(grow_across(cur, b.wall, b.depth).with_bay_on(b.wall, Some(b)))
        }),
        (false, true) => {
            let mut r = cur;
            for b in cur.bays() {
                r = grow_across(r, b.wall, -b.depth).with_bay_on(b.wall, None);
            }
            valid(r)
        }
        _ => None,
    }
}

/// The tip of the switch that adds a bay to `room`: it names the wall the bay will come on (as
/// [`apply_bay_toggle`] adds it: the wall of the bay last taken away, `last`, if that bay still
/// fits, else the back wall), or says that no bay fits.
pub(super) fn bay_add_tip(room: RoomDims, last: Option<Bay>) -> String {
    match apply_bay_toggle(room, true, last).and_then(|r| r.bay) {
        Some(b) => {
            format!("Add a bay window in the {} wall (the room grows by its depth)", b.wall.name().to_lowercase())
        }
        None => "No bay window fits: the room is at its largest size".to_string(),
    }
}

/// Move the single primary bay to `wall`, centred, keeping the main room's size.
#[allow(dead_code)]
pub(super) fn apply_bay_wall(cur: RoomDims, wall: SlopeWall) -> Option<RoomDims> {
    let b = cur.bay?;
    if b.wall == wall {
        return None;
    }
    let moved = fit_depth(Bay { wall, offset: 0.0, ..b }, main_across(cur, wall))?;
    let r = grow_across(grow_across(cur, b.wall, -b.depth), wall, moved.depth);
    valid(r.with_bay(Some(moved)))
}

/// Edit one field of the bay sitting on `wall`.
pub(super) fn apply_bay_field_on(cur: RoomDims, wall: SlopeWall, field: i32, text: &str) -> Option<RoomDims> {
    let cur = cur.normalized();
    let mut b = cur.bay_on(wall)?;
    let [mx0, my0, mx1, my1] = cur.main_box();
    let [along, _] = bay_xy(b.wall, mx1 - mx0, my1 - my0);
    let across_other = across_without(cur, wall);
    let ((p0, p1), _) = cur.bay_stretch_for(wall)?;
    let mut r = cur;
    match field {
        0 => {
            let max = (p1 - p0 - 2.0 * BAY_END_GAP_M).min((along - BAY_OPENING_MARGIN_M).max(MIN_BAY_OPENING_M));
            b.opening = parse_len(text, b.opening, MIN_BAY_OPENING_M.min(max), max)?;
        }
        1 => b.front = parse_len(text, b.front, MIN_BAY_FRONT_M, b.opening)?,
        2 => {
            let max = (MAX_SIDE_M - across_other).clamp(MIN_BAY_DEPTH_M, MAX_BAY_DEPTH_M);
            let depth = parse_len(text, b.depth, MIN_BAY_DEPTH_M, max)?;
            r = grow_across(r, b.wall, depth - b.depth);
            b.depth = depth;
        }
        3 => {
            let half = 0.5 * along - BAY_END_GAP_M - 0.5 * b.opening;
            let offset = parse_len(text, b.offset, -half.max(0.0) - 1e-6, half.max(0.0) + 1e-6)?;
            let kept = cur.with_bay_on(wall, Some(Bay { offset, ..b })).normalized().bay_on(wall)?;
            if (kept.offset - offset).abs() > 1e-6 || (kept.opening - b.opening).abs() > 1e-9 {
                return None;
            }
            b.offset = kept.offset;
        }
        4 => b.glass.sill = parse_len(text, b.glass.sill, 0.0, MAX_BAY_SILL_M)?,
        5 => b.head_gap = parse_len(text, b.head_gap, 0.0, MAX_BAY_HEAD_GAP_M)?,
        _ => return None,
    }
    valid(r.with_bay_on(wall, Some(b)))
}

/// Edit one field of the primary bay (compatibility helper for tests).
#[allow(dead_code)]
pub(super) fn apply_bay_field(cur: RoomDims, field: i32, text: &str) -> Option<RoomDims> {
    let wall = cur.bay?.wall;
    apply_bay_field_on(cur, wall, field, text)
}

/// Push the bays' state (selected wall + all walls' drawn shapes) to Slint.
pub(super) fn push_bay(p: &Planner, r: RoomDims, active_wall: SlopeWall) {
    let [mx0, my0, mx1, my1] = r.main_box();
    p.set_main_x0(mx0 as f32);
    p.set_main_y0(my0 as f32);
    p.set_main_x1(mx1 as f32);
    p.set_main_y1(my1 as f32);
    let r = r.normalized();
    let [right, back, corner] = resize_handles(r);
    p.set_handle_right_x(right[0] as f32);
    p.set_handle_right_y(right[1] as f32);
    p.set_handle_back_x(back[0] as f32);
    p.set_handle_back_y(back[1] as f32);
    p.set_handle_corner_x(corner[0] as f32);
    p.set_handle_corner_y(corner[1] as f32);
    let (wings, covers, lines) = bay_shapes(r);
    super::sync_model(p.get_bay_wings(), |m| p.set_bay_wings(m), wings);
    super::sync_model(p.get_bay_covers(), |m| p.set_bay_covers(m), covers);
    super::sync_model(p.get_bay_lines(), |m| p.set_bay_lines(m), lines);
    let all = r.all_bays();
    let count = all.iter().filter(|b| b.is_some()).count();
    let wall_flags: Vec<bool> = all.iter().map(Option::is_some).collect();
    p.set_has_bay(count > 0);
    p.set_bay_count(count as i32);
    super::sync_model(p.get_bay_walls(), |m| p.set_bay_walls(m), wall_flags);
    p.set_bay_wall(active_wall.index() as i32);
    let Some(b) = all[active_wall.index()] else {
        p.set_active_bay_enabled(false);
        p.set_bay_info(SharedString::default());
        return;
    };
    p.set_active_bay_enabled(true);
    p.set_bay_opening_text(units::field(b.opening).into());
    p.set_bay_front_text(units::field(b.front).into());
    p.set_bay_depth_text(units::field(b.depth).into());
    p.set_bay_offset_text(units::field(b.offset).into());
    p.set_bay_sill_text(units::field(b.glass.sill).into());
    p.set_bay_gap_text(units::field(b.head_gap).into());
    p.set_bay_double(b.glass.double);
    p.set_bay_drapes(b.glass.drapes as i32);
    p.set_bay_drapes_closed(b.glass.drapes_closed);
    let bay_area = r.bay_outlines().into_iter().find(|(ob, _)| ob.wall == active_wall).map_or(0.0, |(_, q)| {
        let mut s = 0.0;
        for i in 0..4 {
            let [x0, y0] = q[i];
            let [x1, y1] = q[(i + 1) % 4];
            s += x0 * y1 - x1 * y0;
        }
        0.5 * s.abs()
    });
    let area =
        if units::imperial() { format!("{:.0} sq ft", bay_area * 10.76391) } else { format!("{bay_area:.2} m²") };
    let glass = bay_glass_on(r, active_wall)
        .map_or("no glass (the gap leaves none)".to_string(), |(z0, z1)| format!("glass {} high", units::len(z1 - z0)));
    p.set_bay_info(
        format!(
            "Side panes at {:.0}° to the wall · {area} of floor · {glass}. Width and length above are the main room's.",
            b.side_angle_deg()
        )
        .into(),
    );
}

/// Where the plan's wall resize handles go, m, as `[right wall, back wall, back-right corner]`.
fn resize_handles(r: RoomDims) -> [[f64; 2]; 3] {
    let [mx0, my0, mx1, my1] = r.main_box();
    let mut right = [mx1, 0.5 * (my0 + my1)];
    let mut back = [0.5 * (mx0 + mx1), my1];
    let inside = |v: f64, a: f64, b: f64| v > a.min(b) && v < a.max(b);
    for (b, q) in r.bay_outlines() {
        match b.wall {
            SlopeWall::Right if inside(right[1], q[0][1], q[3][1]) => right = [q[1][0], 0.5 * (q[1][1] + q[2][1])],
            SlopeWall::Back if inside(back[0], q[0][0], q[3][0]) => back = [0.5 * (q[1][0] + q[2][0]), q[1][1]],
            _ => {}
        }
    }
    [right, back, [mx1, my1]]
}

/// Bottom and top of a bay's glass above the floor, m, measured at the middle of `wall`'s bay.
fn bay_glass_on(r: RoomDims, wall: SlopeWall) -> Option<(f64, f64)> {
    let (_, q) = r.bay_outlines().into_iter().find(|(b, _)| b.wall == wall)?;
    let (cx, cy) = (0.25 * q.iter().map(|p| p[0]).sum::<f64>(), 0.25 * q.iter().map(|p| p[1]).sum::<f64>());
    sph_core::openings::bay_glass_z(r, cx, cy)
}

#[allow(dead_code)]
fn bay_glass(r: RoomDims) -> Option<(f64, f64)> {
    bay_glass_on(r, r.bay?.wall)
}

/// What the plan draws for all active bays of the normalized room `r`.
fn bay_shapes(r: RoomDims) -> (Vec<BayPoly>, Vec<BayRect>, Vec<BayLine>) {
    let outlines = r.bay_outlines();
    if outlines.is_empty() {
        return Default::default();
    }
    let f = |v: f64| v as f32;
    let wings = r
        .bay_wings()
        .into_iter()
        .map(|w| BayPoly {
            ax: f(w[0][0]),
            ay: f(w[0][1]),
            bx: f(w[1][0]),
            by: f(w[1][1]),
            cx: f(w[2][0]),
            cy: f(w[2][1]),
            dx: f(w[3][0]),
            dy: f(w[3][1]),
        })
        .collect();
    let mut covers = Vec::new();
    let mut wall_lines: Vec<(SlopeWall, f64, [[f64; 2]; 4])> = Vec::new();
    for (b, q) in &outlines {
        let fb = matches!(b.wall, SlopeWall::Front | SlopeWall::Back);
        let perp_of = |p: [f64; 2]| if fb { p[1] } else { p[0] };
        let (m, e) = (perp_of(q[0]), perp_of(q[1]));
        let end = if fb { r.width } else { r.length };
        let (start_pad, end_pad) = if fb { (0, 1) } else { (2, 3) };
        let rect = |a0: f64, a1: f64, p0: f64, p1: f64, pads: &[usize]| {
            let mut pad = [false; 4];
            for &i in pads {
                pad[i] = true;
            }
            match b.wall {
                SlopeWall::Left => pad[0] = true,
                SlopeWall::Right => pad[1] = true,
                SlopeWall::Front => pad[2] = true,
                SlopeWall::Back => pad[3] = true,
            }
            let (x0, x1, y0, y1) = if fb { (a0, a1, p0.min(p1), p0.max(p1)) } else { (p0.min(p1), p0.max(p1), a0, a1) };
            BayRect {
                x0: f(x0),
                y0: f(y0),
                x1: f(x1),
                y1: f(y1),
                pad_l: pad[0],
                pad_r: pad[1],
                pad_t: pad[2],
                pad_b: pad[3],
                label: SharedString::default(),
            }
        };
        covers.push(rect(0.0, 0.0, m, e, &[start_pad]));
        covers.push(rect(end, end, m, e, &[end_pad]));
        covers.push(rect(0.0, end, e, e, &[start_pad, end_pad]));
        wall_lines.push((b.wall, m, *q));
    }
    let lines = r
        .wall_segments()
        .into_iter()
        .filter_map(|s| {
            if s.bay {
                let b = r.bay_for_point(0.5 * (s.x0 + s.x1), 0.5 * (s.y0 + s.y1));
                return Some(BayLine {
                    x0: f(s.x0),
                    y0: f(s.y0),
                    x1: f(s.x1),
                    y1: f(s.y1),
                    glass: true,
                    lo_in: 0.0,
                    lo_out: 0.0,
                    hi_in: 0.0,
                    hi_out: 0.0,
                    out_sign: 0.0,
                    drapes: b.map_or(0, |b| b.glass.drapes as i32),
                    drapes_closed: b.is_some_and(|b| b.glass.drapes_closed),
                });
            }
            if !s.is_axis() {
                return None;
            }
            let matching = wall_lines.iter().find(|&&(w, m, _)| {
                let fb = matches!(w, SlopeWall::Front | SlopeWall::Back);
                let perp = |x: f64, y: f64| if fb { y } else { x };
                (perp(s.x0, s.y0) - m).abs() < 1e-6 && (perp(s.x1, s.y1) - m).abs() < 1e-6
            })?;
            let (w, _, q) = *matching;
            let fb = matches!(w, SlopeWall::Front | SlopeWall::Back);
            let along_of = |p: [f64; 2]| if fb { p[0] } else { p[1] };
            let perp_of = |p: [f64; 2]| if fb { p[1] } else { p[0] };
            let end = |x: f64, y: f64| -> (f32, f32) {
                for (corner, next) in [(q[0], q[1]), (q[3], q[2])] {
                    if (corner[0] - x).hypot(corner[1] - y) < 1e-6 {
                        let run = (along_of(next) - along_of(corner)).abs();
                        let rise = (perp_of(next) - perp_of(corner)).abs().max(1e-6);
                        return (0.0, (run / rise) as f32);
                    }
                }
                (1.0, 1.0)
            };
            let (lo, hi) =
                if (s.x0, s.y0) <= (s.x1, s.y1) { ((s.x0, s.y0), (s.x1, s.y1)) } else { ((s.x1, s.y1), (s.x0, s.y0)) };
            let ((lo_in, lo_out), (hi_in, hi_out)) = (end(lo.0, lo.1), end(hi.0, hi.1));
            let out_sign = if matches!(w, SlopeWall::Front | SlopeWall::Left) { -1.0 } else { 1.0 };
            Some(BayLine {
                x0: f(s.x0),
                y0: f(s.y0),
                x1: f(s.x1),
                y1: f(s.y1),
                glass: false,
                lo_in,
                lo_out,
                hi_in,
                hi_out,
                out_sign,
                drapes: 0,
                drapes_closed: false,
            })
        })
        .collect();
    (wings, covers, lines)
}

/// Apply `f` to the room with the currently active bay wall as one undo step.
fn edit(ctrl: &Weak<RefCell<Controller>>, f: impl FnOnce(RoomDims, SlopeWall) -> Option<RoomDims>) {
    let Some(ctrl) = ctrl.upgrade() else { return };
    let (cur, wall) = {
        let c = ctrl.borrow();
        (c.layout.room, c.active_bay_wall)
    };
    commit_room(&ctrl, f(cur, wall));
}

/// Change the active bay's glass or drapes as one undo step.
fn edit_glass(ctrl: &Weak<RefCell<Controller>>, f: impl FnOnce(&mut Bay)) {
    edit(ctrl, |r, wall| {
        let mut b = r.bay_on(wall)?;
        f(&mut b);
        valid(r.with_bay_on(wall, Some(b)))
    });
}

/// Wire the bay's callbacks.
pub(super) fn connect_bay_callbacks(ui: &AppWindow, ctrl: &Rc<RefCell<Controller>>) {
    let p = ui.global::<Planner>();
    let w = || Rc::downgrade(ctrl);
    p.on_bay_toggled({
        let w = w();
        move |on| {
            let Some(ctrl) = w.upgrade() else { return };
            let (cur, last) = {
                let mut c = ctrl.borrow_mut();
                let last = c.last_bay;
                if !on && c.layout.room.has_any_bay() {
                    c.last_bay = c.layout.room.bay_on(c.active_bay_wall).or(c.layout.room.bay);
                    for b in c.layout.room.bays() {
                        c.last_bays[b.wall.index()] = Some(b);
                    }
                }
                (c.layout.room, last)
            };
            let next = apply_bay_toggle(cur, on, last);
            if let Some(nr) = next {
                if let Some(b) = nr.bay {
                    ctrl.borrow_mut().active_bay_wall = b.wall;
                }
            }
            commit_room(&ctrl, next);
        }
    });
    p.on_bay_wall_chosen({
        let w = w();
        move |i| {
            let Some(ctrl) = w.upgrade() else { return };
            let wall = SlopeWall::from_index(i.clamp(0, 3) as usize);
            let (ui, r) = {
                let mut c = ctrl.borrow_mut();
                c.active_bay_wall = wall;
                (c.ui.upgrade(), c.layout.room)
            };
            if let Some(ui) = ui {
                push_bay(&ui.global::<Planner>(), r, wall);
            }
        }
    });
    p.on_bay_wall_toggled({
        let w = w();
        move |i, on| {
            let Some(ctrl) = w.upgrade() else { return };
            let wall = SlopeWall::from_index(i.clamp(0, 3) as usize);
            let (cur, last) = {
                let mut c = ctrl.borrow_mut();
                c.active_bay_wall = wall;
                if !on {
                    if let Some(b) = c.layout.room.bay_on(wall) {
                        c.last_bays[wall.index()] = Some(b);
                        c.last_bay = Some(b);
                    }
                }
                (c.layout.room, c.last_bays[wall.index()])
            };
            let next = apply_bay_wall_toggle(cur, wall, on, last);
            commit_room(&ctrl, next);
        }
    });
    p.on_bay_field_entered({
        let w = w();
        move |field, text| edit(&w, |r, wall| apply_bay_field_on(r, wall, field, text.as_str()))
    });
    p.on_bay_double_toggled({
        let w = w();
        move || edit_glass(&w, |b| b.glass.double = !b.glass.double)
    });
    p.on_bay_drapes_chosen({
        let w = w();
        move |i| edit_glass(&w, |b| b.glass.drapes = Drapes::from_index(i))
    });
    p.on_bay_drapes_closed_toggled({
        let w = w();
        move || edit_glass(&w, |b| b.glass.drapes_closed = !b.glass.drapes_closed)
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bay_edits_keep_the_main_room_and_follow_the_wall() {
        let _units = crate::planner_view::test_units::metric();
        let room = RoomDims::new(4.5, 6.0, 2.5);
        let on = apply_bay_toggle(room, true, None).unwrap();
        assert!((on.length - 6.6).abs() < 1e-9 && on.main_box() == [0.0, 0.0, 4.5, 6.0]);
        let left = apply_bay_wall(on, SlopeWall::Left).unwrap();
        assert!((left.width - 5.1).abs() < 1e-9 && (left.length - 6.0).abs() < 1e-9);
        assert_eq!(left.main_box(), [0.6, 0.0, 5.1, 6.0]);
        let deeper = apply_bay_field(left, 2, "90").unwrap();
        assert!((deeper.width - 5.4).abs() < 1e-9 && (deeper.bay.unwrap().depth - 0.9).abs() < 1e-9);
        let narrow = apply_bay_field(deeper, 0, "100").unwrap();
        let b = narrow.bay.unwrap();
        assert!((b.opening - 1.0).abs() < 1e-9 && b.front <= b.opening + 1e-9);
        let shifted = apply_bay_field(narrow, 3, "-30").unwrap();
        assert!((shifted.bay.unwrap().offset + 0.3).abs() < 1e-9);
        let off = apply_bay_toggle(narrow, false, None).unwrap();
        assert!(off.bay.is_none() && (off.width - 4.5).abs() < 1e-9 && off.is_rectangular());
        // Turned back on, the bay taken away returns as it was, trimmed to fit if too wide.
        assert_eq!(apply_bay_toggle(off, true, narrow.bay).unwrap(), narrow);
        let wide = apply_bay_toggle(off, true, Some(Bay { opening: 9.0, ..narrow.bay.unwrap() })).unwrap();
        assert!(wide.bay.unwrap().wall == SlopeWall::Left && wide.bay.unwrap().opening < 6.0);
        // The plan's shapes: two wings, three wall covers, the wall stubs and three panes.
        let (wings, covers, lines) = bay_shapes(on.normalized());
        assert_eq!((wings.len(), covers.len()), (2, 3));
        assert_eq!(lines.iter().filter(|l| l.glass).count(), 3);
        assert_eq!(lines.iter().filter(|l| !l.glass).count(), 2);
        // Each stretch of wall beside the bay runs on into the corner at its outer end, and at the
        // opening its outer face follows the glass: the default bay's side panes run 0.5 m along
        // the wall over 0.6 m out.
        for l in lines.iter().filter(|l| !l.glass) {
            let (corner, opening) = if l.lo_in == 1.0 {
                ((l.lo_in, l.lo_out), (l.hi_in, l.hi_out))
            } else {
                ((l.hi_in, l.hi_out), (l.lo_in, l.lo_out))
            };
            assert_eq!(corner, (1.0, 1.0), "{l:?}");
            assert!(opening.0 == 0.0 && (opening.1 - 0.5 / 0.6).abs() < 1e-5, "{l:?}");
        }
    }

    #[test]
    fn resize_handles_sit_on_the_main_rooms_walls_or_the_bays_front_pane() {
        let _units = crate::planner_view::test_units::metric();
        let near = |a: [[f64; 2]; 3], b: [[f64; 2]; 3]| {
            a.iter().flatten().zip(b.iter().flatten()).all(|(x, y)| (x - y).abs() < 1e-9)
        };
        let room = RoomDims::new(4.5, 6.0, 2.5);
        assert!(near(resize_handles(room), [[4.5, 3.0], [2.25, 6.0], [4.5, 6.0]]));
        // The default back bay (opening x 1.05 to 3.45, front pane 1.55 to 2.95, 0.6 m deep)
        // takes the middle of the back wall: that handle goes on the front pane. The corner
        // handle stays at the main room's corner, not in the blank area beside the bay.
        let on = apply_bay_toggle(room, true, None).unwrap().normalized();
        assert!(near(resize_handles(on), [[4.5, 3.0], [2.25, 6.6], [4.5, 6.0]]));
        // Moved 1 m right (front pane 2.55 to 3.95): the handle follows the front pane.
        let moved = apply_bay_field(on, 3, "100").unwrap().normalized();
        assert!(near(resize_handles(moved), [[4.5, 3.0], [3.25, 6.6], [4.5, 6.0]]));
        // A 1 m opening at x 3.25 to 4.25 leaves the middle of the back wall as wall.
        let narrow = apply_bay_field(apply_bay_field(on, 0, "100").unwrap(), 3, "150").unwrap().normalized();
        assert!(near(resize_handles(narrow), [[4.5, 3.0], [2.25, 6.0], [4.5, 6.0]]));
        // A right bay takes the middle of the right wall; a left bay moves the main room right.
        let right = apply_bay_wall(on, SlopeWall::Right).unwrap().normalized();
        assert!(near(resize_handles(right), [[5.1, 3.0], [2.25, 6.0], [4.5, 6.0]]));
        let left = apply_bay_wall(on, SlopeWall::Left).unwrap().normalized();
        assert!(near(resize_handles(left), [[5.1, 3.0], [2.85, 6.0], [5.1, 6.0]]));
    }

    #[test]
    fn the_add_tip_names_the_wall_the_bay_comes_back_on() {
        let room = RoomDims::new(4.5, 6.0, 2.5);
        assert_eq!(bay_add_tip(room, None), "Add a bay window in the back wall (the room grows by its depth)");
        let left = Bay::new(SlopeWall::Left);
        assert!(bay_add_tip(room, Some(left)).contains("in the left wall"));
        // A remembered left bay that no longer fits across a 15 m wide room comes back on the
        // back wall, and the tip says so; with no room for any bay, it says that.
        let wide = RoomDims::new(15.0, 6.0, 2.5);
        assert!(bay_add_tip(wide, Some(left)).contains("in the back wall"));
        assert!(bay_add_tip(RoomDims::new(15.0, 15.0, 2.5), Some(left)).starts_with("No bay window fits"));
        // That is the wall turning the bay on uses.
        let on = apply_bay_toggle(RoomDims::new(4.5, 6.0, 2.5), true, Some(left)).unwrap();
        assert_eq!(on.bay.unwrap().wall, SlopeWall::Left);
    }

    #[test]
    fn bay_near_the_size_limit_is_made_shallower_and_the_main_room_kept() {
        // No room for any bay past a 15 m main room: nothing is added.
        assert_eq!(apply_bay_toggle(RoomDims::new(4.5, 15.0, 2.5), true, None), None);
        // 14.7 m leaves 0.3 m for the default 0.6 m bay; turning it off gives the 14.7 m back.
        let main = RoomDims::new(4.5, 14.7, 2.5);
        let on = apply_bay_toggle(main, true, None).unwrap();
        assert!((on.bay.unwrap().depth - 0.3).abs() < 1e-9 && (on.length - 15.0).abs() < 1e-9);
        assert!((on.main_box()[3] - 14.7).abs() < 1e-9);
        let off = apply_bay_toggle(on, false, None).unwrap();
        assert!((off.length - 14.7).abs() < 1e-9 && (off.width - 4.5).abs() < 1e-9);
        // A remembered 3 m bay on a 13 m main room comes back 2 m deep.
        let last = Bay { depth: 3.0, ..Bay::new(SlopeWall::Back) };
        let on = apply_bay_toggle(RoomDims::new(4.5, 13.0, 2.5), true, Some(last)).unwrap();
        assert!((on.bay.unwrap().depth - 2.0).abs() < 1e-9 && (on.main_box()[3] - 13.0).abs() < 1e-9);
        let off = apply_bay_toggle(on, false, None).unwrap();
        assert!((off.length - 13.0).abs() < 1e-9);
        // Moved to a wall across a 14.8 m main width, the bay is cut to 0.2 m.
        let wide = apply_bay_toggle(RoomDims::new(14.8, 6.0, 2.5), true, None).unwrap();
        let side = apply_bay_wall(wide, SlopeWall::Right).unwrap();
        assert!((side.bay.unwrap().depth - 0.2).abs() < 1e-9 && (side.width - 15.0).abs() < 1e-9);
        assert_eq!(side.main_box(), [0.0, 0.0, 14.8, 6.0]);
        assert!((side.length - 6.0).abs() < 1e-9);
        // Across a 15 m main width there is no room: the bay stays where it was.
        let full = apply_bay_toggle(RoomDims::new(15.0, 6.0, 2.5), true, None).unwrap();
        assert_eq!(apply_bay_wall(full, SlopeWall::Left), None);
    }

    #[test]
    fn bay_glass_is_measured_under_the_bays_ceiling() {
        use sph_core::room::Ceiling;
        // Sloped ceiling, low (2.2 m) at the back, 3.4 m at the front; default back bay.
        let room = RoomDims::new(4.5, 6.0, 2.2)
            .with_ceiling(Ceiling::Slanted { high_wall: SlopeWall::Front, high_height: 3.4 });
        let on = apply_bay_toggle(room, true, None).unwrap().normalized();
        let b = on.bay.unwrap();
        let [x0, _, x1, y1] = on.main_box();
        // The bay's flat ceiling is the main room's height at its opening, 2.2 m at the back wall.
        let bay_ceiling = on.ceiling_height_at(0.5 * (x0 + x1), y1 + 0.5 * b.depth);
        assert!((bay_ceiling - 2.2).abs() < 1e-6, "{bay_ceiling}");
        let (z0, z1) = bay_glass(on).unwrap();
        assert!(z0.abs() < 1e-9 && (z1 - (bay_ceiling - b.head_gap)).abs() < 1e-9, "{z1}");
        // Not the glass the main room's centre would give (its ceiling there is 2.8 m).
        assert!(z1 < on.ceiling_height_at(0.5 * (x0 + x1), 0.5 * y1) - b.head_gap - 0.5);
    }

    #[test]
    fn panel_values_describe_the_bay_that_is_built_beside_a_cutout() {
        use sph_core::room::{CutoutCorner, Footprint};
        // L room with a 2.5 m wide cutout at the front left; the default bay on the front wall
        // fits on the 2.0 m stretch of wall beside the cutout.
        let room = RoomDims {
            footprint: Footprint::LShape { corner: CutoutCorner::FrontLeft, cut_width: 2.5, cut_length: 2.0 },
            ..RoomDims::new(4.5, 6.0, 2.5)
        };
        let on = apply_bay_wall(apply_bay_toggle(room, true, None).unwrap(), SlopeWall::Front).unwrap();
        // The panel shows the normalized room's bay (push_bay normalizes before reading it).
        let r = on.normalized();
        let b = r.bay.unwrap();
        let q = r.bay_outline().unwrap();
        assert!((b.opening - (q[3][0] - q[0][0])).abs() < 1e-9, "{b:?} {q:?}");
        assert!((b.front - (q[2][0] - q[1][0])).abs() < 1e-9, "{b:?} {q:?}");
        assert!(q[0][0] >= 2.5 - 1e-9 && b.opening < 2.0);
        let [x0, _, x1, _] = r.main_box();
        assert!((b.offset - (0.5 * (q[0][0] + q[3][0]) - 0.5 * (x0 + x1))).abs() < 1e-9, "{b:?}");
        let angle = (q[1][1] - q[0][1]).abs().atan2(q[1][0] - q[0][0]).to_degrees();
        assert!((b.side_angle_deg() - angle).abs() < 1e-6, "{angle}");
    }

    #[test]
    fn opening_and_offset_fields_take_only_what_fits_beside_a_cutout() {
        let _units = crate::planner_view::test_units::metric();
        use sph_core::room::{CutoutCorner, Footprint};
        // 4.5 m front wall with a 2.5 m cutout at its left end: the front bay sits on the 2.0 m
        // of wall from x = 2.5 to 4.5, so its opening is at most 1.9 m.
        let room = RoomDims {
            footprint: Footprint::LShape { corner: CutoutCorner::FrontLeft, cut_width: 2.5, cut_length: 2.0 },
            ..RoomDims::new(4.5, 6.0, 2.5)
        };
        let on = apply_bay_wall(apply_bay_toggle(room, true, None).unwrap(), SlopeWall::Front).unwrap();
        assert_eq!(on.bay_stretch().map(|(s, _)| s), Some((2.5, 4.5)));
        for text in ["200", "300", "400"] {
            assert_eq!(apply_bay_field(on, 0, text), None, "{text}");
        }
        let widest = apply_bay_field(on, 0, "190").unwrap().bay.unwrap();
        assert!((widest.opening - 1.9).abs() < 1e-9);
        // A 1.0 m opening: its centre can be from 0.8 m to 1.7 m right of the wall's middle.
        let narrow = apply_bay_field(on, 0, "100").unwrap();
        for text in ["0", "-100", "75", "175", "200"] {
            assert_eq!(apply_bay_field(narrow, 3, text), None, "{text}");
        }
        for (text, want) in [("80", 0.8), ("120", 1.2), ("1.7m", 1.7)] {
            let b = apply_bay_field(narrow, 3, text).unwrap().bay.unwrap();
            assert!((b.offset - want).abs() < 1e-9 && (b.opening - 1.0).abs() < 1e-9, "{text}: {b:?}");
        }
        // Beside a centred 1.6 m notch in a 5.2 m front wall the bay can go on either stretch
        // (1.8 m each), but not across the notch.
        let u = RoomDims {
            footprint: Footprint::UShape {
                side: SlopeWall::Front,
                notch_width: 1.6,
                notch_depth: 1.5,
                notch_offset: 0.0,
            },
            ..RoomDims::new(5.2, 6.0, 2.5)
        };
        let u = apply_bay_field(
            apply_bay_wall(apply_bay_toggle(u, true, None).unwrap(), SlopeWall::Front).unwrap(),
            0,
            "100",
        )
        .unwrap();
        for (text, want) in [("-160", -1.6), ("160", 1.6), ("-205", -2.05), ("205", 2.05)] {
            let b = apply_bay_field(u, 3, text).unwrap().bay.unwrap();
            assert!((b.offset - want).abs() < 1e-6 && (b.opening - 1.0).abs() < 1e-9, "{text}: {b:?}");
        }
        for text in ["0", "50", "-90", "220"] {
            assert_eq!(apply_bay_field(u, 3, text), None, "{text}");
        }
        // On a plain wall the limits are the whole wall, as before: the default 2.4 m opening's
        // centre can be up to 1.0 m either side of the middle.
        let plain = apply_bay_toggle(RoomDims::new(4.5, 6.0, 2.5), true, None).unwrap();
        assert!(apply_bay_field(plain, 0, "430").is_some() && apply_bay_field(plain, 0, "440").is_none());
        assert!(apply_bay_field(plain, 3, "-100").is_some() && apply_bay_field(plain, 3, "110").is_none());
    }

    #[test]
    fn with_a_front_bay_distances_are_from_the_main_rooms_walls() {
        let _units = crate::planner_view::test_units::metric();
        use super::super::{analyze, build_selection_card_with_locks, main_frame, object_item, parse_room_dims};
        use sph_core::planner::{Layout, LayoutPreset, ObjectKind, RoomObject};
        use std::collections::HashMap;
        let main = RoomDims::new(4.5, 6.0, 2.5);
        let mut lay = Layout::preset(main, LayoutPreset::Stereo);
        lay.objects.push(RoomObject::new(ObjectKind::Cabinet, 2.25, 1.0));
        let before = lay.clone();
        // A 1 m deep front bay; everything moves back with the main room.
        let bayed = apply_bay_wall(
            apply_bay_field(apply_bay_toggle(main, true, None).unwrap(), 2, "100").unwrap(),
            SlopeWall::Front,
        )
        .unwrap();
        assert_eq!(main_frame(bayed), (0.0, 1.0, 4.5, 6.0));
        lay.shift_contents(main, 0.0, 1.0);
        lay.room = bayed;
        lay.clamp_into_room();
        let a = analyze(&lay);
        let card = |idx: usize| build_selection_card_with_locks(&lay, &a, Some(idx), false, &HashMap::new());
        // The seat, a speaker and the cabinet read as they did before the bay (to the field's
        // rounding: 1 cm).
        let near = |text: String, want: f64| (text.parse::<f64>().unwrap() * 0.01 - want).abs() <= 0.0051;
        assert!(near(card(0).y, before.seat.y) && near(card(0).x, before.seat.x));
        assert!(near(card(1).y, before.speakers[0].pos.y) && near(card(1).x, before.speakers[0].pos.x));
        let k = object_item(&lay, 0);
        assert!(near(card(k).y, before.objects[0].y) && near(card(k).x, before.objects[0].x));
        // The room size fields are the main room's; typed values keep the bay.
        let same = parse_room_dims(&units::field(4.5), &units::field(6.0), &units::field(2.5), bayed).unwrap();
        assert_eq!(same, bayed.normalized());
        let longer = parse_room_dims(&units::field(4.5), &units::field(6.5), &units::field(2.5), bayed).unwrap();
        assert!((longer.length - 7.5).abs() < 1e-9 && main_frame(longer).3 == 6.5);
    }

    #[test]
    fn wall_guides_stop_at_the_main_wall_across_a_bay_opening() {
        let _units = crate::planner_view::test_units::metric();
        use super::super::{analyze, build_guides_and_markers, object_item};
        use sph_core::planner::{Layout, LayoutPreset, ObjectKind, RoomObject};
        // A 1 m front bay; a panel 2 m behind the main front wall, right in front of the opening.
        let room = apply_bay_wall(
            apply_bay_field(apply_bay_toggle(RoomDims::new(4.5, 6.0, 2.5), true, None).unwrap(), 2, "100").unwrap(),
            SlopeWall::Front,
        )
        .unwrap();
        let mut lay = Layout::preset(room, LayoutPreset::Stereo);
        lay.objects.push(RoomObject::new(ObjectKind::Panel10, 2.25, 1.0 + 2.0 + 0.3));
        let o = lay.objects[0];
        let a = analyze(&lay);
        let (guides, ..) = build_guides_and_markers(&lay, &a, Some(object_item(&lay, 0)), false, None);
        // The front-wall guide: straight up from the panel's front-left corner.
        let front = guides
            .iter()
            .find(|g| g.kind == 0 && (g.x1 - g.x2).abs() < 1e-6 && (g.y2 - o.y as f32).abs() < 1e-6)
            .expect("a front-wall guide");
        assert!((front.y1 - 1.0).abs() < 1e-5, "{}", front.y1);
        assert_eq!(front.label.as_str(), units::len(o.y - 1.0));
    }

    #[test]
    fn a_reflection_off_an_angled_pane_takes_no_panel() {
        use super::super::item_ops::toggle_reflection_panel_in_layout;
        use super::super::{analyze, build_guides_and_markers, MarkerAction};
        use sph_core::planner::{Layout, LayoutPreset, Wall};
        use sph_core::treatment::covers_wall_reflection;
        // A bay near the front end of the left wall of a 4.5 x 6.0 m room: the left speaker's
        // left-wall reflection is on its angled pane.
        let bay = Bay { front: 0.8, offset: -2.0, ..Bay::new(SlopeWall::Left) };
        let room = RoomDims::new(5.1, 6.0, 2.5).with_bay(Some(bay)).normalized();
        let lay = Layout::preset(room, LayoutPreset::Stereo);
        let walls = room.wall_segments();
        let on_angled =
            |x: f32, y: f32| walls.iter().any(|s| !s.is_axis() && s.contains_xy(f64::from(x), f64::from(y), 0.03));
        let a = analyze(&lay);
        let (_, markers, actions) = build_guides_and_markers(&lay, &a, None, true, None);
        assert_eq!(markers.len(), actions.len());
        let mut angled = 0;
        let mut clickable = 0;
        for (m, action) in markers.iter().zip(&actions) {
            if on_angled(m.x, m.y) {
                // Shown, named as the bay, and clicking it does nothing.
                assert!(m.kind == 4 && matches!(action, MarkerAction::None), "{}", m.label);
                assert!(m.label.ends_with("reflection off the bay window"), "{}", m.label);
                angled += 1;
            } else if let MarkerAction::TogglePanel { wall, coord, panel, through, x, y, z, .. } = *action {
                assert!(m.kind == 0 && m.label.ends_with(" wall"), "{}", m.label);
                // One click puts a wall panel over the point, the next takes it away again.
                let mut l = lay.clone();
                toggle_reflection_panel_in_layout(&mut l, wall, coord, (panel, through), x, y, z);
                l.clamp_into_room();
                assert_eq!(l.objects.len(), 1);
                let wall_coord = coord.unwrap_or(match wall {
                    Wall::Left | Wall::Front => 0.0,
                    Wall::Right => l.room.width,
                    Wall::Back => l.room.length,
                });
                assert!(covers_wall_reflection(l.room, &l.objects, wall, wall_coord, x, y, z).is_some(), "{}", m.label);
                toggle_reflection_panel_in_layout(&mut l, wall, coord, (panel, through), x, y, z);
                assert!(l.objects.is_empty(), "{}", m.label);
                clickable += 1;
            }
        }
        assert!(angled >= 1 && clickable >= 2, "{angled} {clickable}");
    }

    #[test]
    fn a_reflection_off_a_flat_bay_pane_takes_no_panel() {
        use super::super::{analyze, build_guides_and_markers, MarkerAction};
        use sph_core::planner::{Layout, LayoutPreset};
        // Wide shallow bay on the left wall so Left speaker's left-wall bounce hits the flat bay pane.
        let bay = Bay { opening: 4.0, front: 3.6, depth: 0.6, offset: 0.0, ..Bay::new(SlopeWall::Left) };
        let room = RoomDims::new(5.1, 6.0, 2.5).with_bay(Some(bay)).normalized();
        let lay = Layout::preset(room, LayoutPreset::Stereo);
        let walls = room.wall_segments();
        let on_flat_bay = |x: f32, y: f32| {
            walls.iter().any(|s| s.bay && s.is_axis() && s.contains_xy(f64::from(x), f64::from(y), 0.03))
        };
        let a = analyze(&lay);
        let (_, markers, actions) = build_guides_and_markers(&lay, &a, None, true, None);
        let mut flat_bay_hits = 0;
        for (m, action) in markers.iter().zip(&actions) {
            if on_flat_bay(m.x, m.y) {
                assert!(m.kind == 4 && matches!(action, MarkerAction::None), "{}", m.label);
                assert!(m.label.ends_with("reflection off the bay window"), "{}", m.label);
                flat_bay_hits += 1;
            }
        }
        assert!(flat_bay_hits >= 1, "expected at least one reflection on the flat bay pane");
    }

    #[test]
    fn bay_panes_and_the_wall_beside_them_are_named_for_what_they_are() {
        use super::super::{analyze, build_selection_card_with_locks, is_inner_wall};
        use sph_core::planner::{Layout, LayoutPreset};
        use sph_core::room::{CutoutCorner, Footprint};
        use std::collections::HashMap;
        let _units = crate::planner_view::test_units::metric();
        let main = RoomDims::new(4.5, 6.0, 2.5);
        let detail = |lay: &Layout| {
            build_selection_card_with_locks(lay, &analyze(lay), Some(1), false, &HashMap::new()).detail.to_string()
        };
        let mut lay = Layout::preset(main, LayoutPreset::Stereo);
        let plain = detail(&lay);
        assert!(plain.contains("Back of the cabinet ≈ 53 cm from the front wall"), "{plain}");
        assert!(plain.contains("(front wall 80 cm, left wall 113 cm, floor"), "{plain}");
        // The default bay in the front wall, the speakers 0.8 m from the main front wall beside
        // its opening: the cabinet's back is nearest that wall, and the woofer's first surface
        // towards the front is the bay's angled pane.
        let bayed = apply_bay_wall(apply_bay_toggle(main, true, None).unwrap(), SlopeWall::Front).unwrap();
        lay.shift_contents(main, 0.0, 0.6);
        lay.room = bayed;
        lay.clamp_into_room();
        let with_bay = detail(&lay);
        // With the bay cut into the front wall behind the toed-in rear-right corner, the closest
        // rear point still facing the solid front wall is the rear centre (0.57 m).
        assert!(with_bay.contains("Back of the cabinet ≈ 57 cm from the front wall"), "{with_bay}");
        assert!(with_bay.contains("(bay window 89 cm, left wall 113 cm, floor"), "{with_bay}");
        assert!(!with_bay.contains("inner wall"), "{with_bay}");

        // Only an L or U room's cutout walls count as inner walls.
        assert!(bayed.wall_segments().iter().all(|s| !is_inner_wall(bayed, s)));
        let l_room = RoomDims::new(4.5, 6.6, 2.5)
            .with_footprint(Footprint::LShape { corner: CutoutCorner::BackRight, cut_width: 1.5, cut_length: 2.0 })
            .with_bay(Some(Bay::new(SlopeWall::Front)))
            .normalized();
        assert_eq!(l_room.wall_segments().iter().filter(|s| is_inner_wall(l_room, s)).count(), 2);
    }

    #[test]
    fn shape_edits_take_their_limits_from_the_main_room() {
        use super::super::{apply_shape_edit, main_frame};
        use sph_core::room::{CutoutCorner, Footprint};
        let _units = crate::planner_view::test_units::metric();
        let back = SlopeWall::Back.index() as i32;
        // A 1.8 m wide room is widened to 2.4 m for a U notch in its back wall.
        let narrow = RoomDims::new(1.8, 6.0, 2.5);
        let notched = apply_shape_edit(narrow, 2, back, "", "").unwrap();
        assert!((notched.width - 2.4).abs() < 1e-9);
        // With a bay in the left wall the main room is widened the same, and the bay kept.
        let bayed = apply_bay_wall(apply_bay_toggle(narrow, true, None).unwrap(), SlopeWall::Left).unwrap();
        assert!((bayed.width - 2.4).abs() < 1e-9 && (main_frame(bayed).2 - 1.8).abs() < 1e-9);
        let notched = apply_shape_edit(bayed, 2, back, "", "").unwrap();
        assert!((main_frame(notched).2 - 2.4).abs() < 1e-9 && (notched.width - 3.0).abs() < 1e-9, "{notched:?}");
        assert!(matches!(notched.footprint, Footprint::UShape { notch_width, .. } if (notch_width - 0.8).abs() < 1e-9));
        assert_eq!(notched.bay.unwrap().wall, SlopeWall::Left);

        // An L cutout is at most the main room's width less 0.8 m (3.7 m here), with or without a
        // bay in the right wall.
        let corner = CutoutCorner::FrontLeft.index() as i32;
        let l_room = apply_shape_edit(RoomDims::new(4.5, 6.0, 2.5), 1, corner, "", "").unwrap();
        let l_bay = apply_bay_wall(apply_bay_toggle(l_room, true, None).unwrap(), SlopeWall::Right).unwrap();
        assert!((l_bay.width - 5.1).abs() < 1e-9);
        for room in [l_room, l_bay] {
            let Footprint::LShape { cut_length, .. } = room.footprint else { panic!("{room:?}") };
            let cl = units::field(cut_length);
            assert_eq!(apply_shape_edit(room, 1, corner, "400", &cl), None, "{room:?}");
            let cut = apply_shape_edit(room, 1, corner, "370", &cl).unwrap();
            assert!(matches!(cut.footprint, Footprint::LShape { cut_width, .. } if (cut_width - 3.7).abs() < 1e-9));
        }
    }

    #[test]
    fn multi_wall_bay_toggles_and_notch_offset_edits() {
        use super::super::{apply_cutout_resize_on, apply_notch_offset_edit, apply_notch_wall_toggle, room_summary};
        let _units = crate::planner_view::test_units::metric();
        let base = RoomDims::new(5.5, 6.0, 2.5);
        // Add bays independently on Back and Left walls.
        let b1 = apply_bay_wall_toggle(base, SlopeWall::Back, true, None).unwrap();
        let b2 = apply_bay_wall_toggle(b1, SlopeWall::Left, true, None).unwrap();
        assert_eq!(b2.bays().len(), 2);
        assert!(room_summary(b2).contains("2 bays"), "{}", room_summary(b2));
        // Editing Left bay's depth leaves Back bay untouched.
        let b2_edit = apply_bay_field_on(b2, SlopeWall::Left, 2, "90").unwrap();
        assert!((b2_edit.bay_on(SlopeWall::Left).unwrap().depth - 0.90).abs() < 1e-9);
        assert!((b2_edit.bay_on(SlopeWall::Back).unwrap().depth - 0.60).abs() < 1e-9);
        // bay_shapes assigns outward signs per wall (-1 for Left, +1 for Back).
        let (_, _, lines) = bay_shapes(b2_edit);
        assert!(lines.iter().any(|l| !l.glass && l.out_sign < 0.0));
        assert!(lines.iter().any(|l| !l.glass && l.out_sign > 0.0));
        // Removing Back bay keeps Left bay intact.
        let b_left_only = apply_bay_wall_toggle(b2_edit, SlopeWall::Back, false, None).unwrap();
        assert_eq!(b_left_only.bays().len(), 1);
        assert!(b_left_only.bay_on(SlopeWall::Left).is_some());

        // Add notches independently on Front and Right walls, and slide Front notch offset.
        let n1 = apply_notch_wall_toggle(b_left_only, SlopeWall::Front, true).unwrap();
        let n2 = apply_notch_wall_toggle(n1, SlopeWall::Right, true).unwrap();
        assert_eq!(n2.all_notches().iter().filter(|n| n.is_some()).count(), 2);
        assert!(room_summary(n2).contains("2-notch"), "{}", room_summary(n2));
        let shifted = apply_notch_offset_edit(n2, SlopeWall::Front, "75").unwrap();
        assert!((shifted.notch_on(SlopeWall::Front).unwrap().offset - 0.75).abs() < 1e-9);
        assert!((shifted.notch_on(SlopeWall::Right).unwrap().offset).abs() < 1e-9);
        // Live canvas drag adjusts only the selected wall's notch.
        let dragged = apply_cutout_resize_on(shifted, SlopeWall::Right, 1.4, 1.0, -0.5).unwrap();
        assert!((dragged.notch_on(SlopeWall::Right).unwrap().offset + 0.5).abs() < 1e-9);
        assert!((dragged.notch_on(SlopeWall::Front).unwrap().offset - 0.75).abs() < 1e-9);

        // Ceiling edits preserve extra_bays and extra_notches without inflating main room dims.
        use super::super::{apply_ceiling_edit, build_ceiling_contours, main_frame, wall_reach};
        let two_bays_two_notches = apply_bay_wall_toggle(dragged, SlopeWall::Back, true, None).unwrap();
        let (_, _, mw0, ml0) = main_frame(two_bays_two_notches);
        let sloped = apply_ceiling_edit(two_bays_two_notches, 1, SlopeWall::Back.index() as i32, "340").unwrap();
        assert_eq!(sloped.bays().len(), 2);
        assert_eq!(sloped.cutout_rects().len(), 2);
        let (_, _, mw1, ml1) = main_frame(sloped);
        assert!((mw1 - mw0).abs() < 1e-6 && (ml1 - ml0).abs() < 1e-6);
        // Ceiling contours span the full main room without recursively shrinking per bay.
        let contours = build_ceiling_contours(sloped);
        assert!(!contours.is_empty());
        assert!(contours.iter().all(|c| (c.x2 - c.x1 - mw1 as f32).abs() < 1e-3));
        // wall_reach inside the second bay (Back bay) returns positive distances in all 4 directions.
        let (_, q_back) = sloped.bay_outlines().into_iter().find(|(b, _)| b.wall == SlopeWall::Back).unwrap();
        let bx = 0.25 * q_back.iter().map(|p| p[0]).sum::<f64>();
        let by = 0.25 * q_back.iter().map(|p| p[1]).sum::<f64>();
        let reach = wall_reach(sloped, bx, by);
        assert!(reach.iter().all(|&d| d >= 0.0 && d.is_finite()), "negative reach: {reach:?}");
    }
}
