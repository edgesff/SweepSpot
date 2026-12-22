//! Group-level selection actions (rotate 90° clockwise around the group's centre, center together,
//! toggle pin together) and selection capability/state flags for menus and toolbars.

use super::distance_locks::{clamp_speaker_z_to_ceiling, clamp_z_to_ceiling, coupled_move_items, DistanceLocks};
use super::group_tools::{group_offset, is_pinned, shift_items, stays_pinned};
use super::item_edits::{apply_center_for_item, apply_rotate_for_item};
use super::selection::SelectionState;
use super::{apply_item_move_with_locks, item_count, item_locks, main_frame, object_index, Controller, WALL_MARGIN_M};
use sph_core::planner::{Layout, ObjectKind, RoomObject};
use std::collections::{HashMap, HashSet};

/// Aggregate capability and toggle state across the current selection, used by the quick
/// selection bar and context menu so multi-item actions match their keyboard shortcuts.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct SelectionFlags {
    pub(super) can_rotate: bool,
    pub(super) all_locked_x: bool,
    pub(super) all_locked_y: bool,
    pub(super) any_pinnable: bool,
    pub(super) all_pinned: bool,
    pub(super) any_disableable: bool,
    pub(super) all_disabled: bool,
    pub(super) any_removable: bool,
}

/// The seat, the speakers and the acoustic panels: what Auto-place can move.
pub(super) fn is_pinnable(layout: &Layout, idx: usize) -> bool {
    match object_index(layout, idx) {
        Some(k) => layout.objects[k].kind.is_wall_panel(),
        None => idx <= layout.speakers.len(),
    }
}

fn is_disableable(layout: &Layout, idx: usize) -> bool {
    object_index(layout, idx).is_some()
        || idx.checked_sub(1).and_then(|s| layout.speakers.get(s)).is_some_and(|sp| sp.role.is_sub())
}

fn is_item_disabled(layout: &Layout, idx: usize) -> bool {
    if let Some(k) = object_index(layout, idx) {
        layout.objects[k].disabled
    } else {
        idx.checked_sub(1).and_then(|s| layout.speakers.get(s)).is_some_and(|sp| sp.disabled)
    }
}

fn is_item_rotatable_alone(layout: &Layout, idx: usize) -> bool {
    if let Some(k) = object_index(layout, idx) {
        let o = layout.objects[k];
        return o.kind != ObjectKind::Door || sph_core::openings::door_in_corner(layout.room, &o);
    }
    idx.checked_sub(1).and_then(|s| layout.speakers.get(s)).is_some_and(|sp| sp.role.is_sub())
}

fn valid_unique_items(layout: &Layout, items: &[usize]) -> Vec<usize> {
    let count = item_count(layout);
    let mut out = Vec::with_capacity(items.len());
    for &idx in items {
        if idx < count && !out.contains(&idx) {
            out.push(idx);
        }
    }
    out
}

fn selection_bounds(layout: &Layout, items: &[usize]) -> Option<[f64; 4]> {
    let mut bounds: Option<[f64; 4]> = None;
    let mut include = |x0: f64, y0: f64, x1: f64, y1: f64| {
        let b = bounds.get_or_insert([x0, y0, x1, y1]);
        *b = [b[0].min(x0), b[1].min(y0), b[2].max(x1), b[3].max(y1)];
    };
    for &idx in items {
        if idx == 0 {
            include(layout.seat.x, layout.seat.y, layout.seat.x, layout.seat.y);
        } else if let Some(k) = object_index(layout, idx) {
            let o = layout.objects[k];
            include(o.x, o.y, o.x + o.w, o.y + o.d);
        } else if let Some(sp) = layout.speakers.get(idx - 1) {
            include(sp.pos.x, sp.pos.y, sp.pos.x, sp.pos.y);
        }
    }
    bounds
}

/// Compute aggregate capability and toggle flags for the current selection.
pub(super) fn selection_flags(
    layout: &Layout,
    selection: &SelectionState,
    axis_locks: &HashMap<usize, (bool, bool)>,
) -> SelectionFlags {
    let ids = valid_unique_items(layout, selection.items());
    if ids.is_empty() {
        return SelectionFlags::default();
    }
    let can_rotate = if ids.len() == 1 {
        is_item_rotatable_alone(layout, ids[0])
    } else {
        let movable: Vec<usize> = ids.iter().copied().filter(|&i| !stays_pinned(layout, &ids, None, i)).collect();
        if movable.len() >= 2 {
            true
        } else {
            movable.first().is_some_and(|&i| is_item_rotatable_alone(layout, i))
        }
    };
    let pinnable: Vec<usize> = ids.iter().copied().filter(|&i| is_pinnable(layout, i)).collect();
    let disableable: Vec<usize> = ids.iter().copied().filter(|&i| is_disableable(layout, i)).collect();
    SelectionFlags {
        can_rotate,
        all_locked_x: ids.iter().all(|&i| item_locks(axis_locks, i).0),
        all_locked_y: ids.iter().all(|&i| item_locks(axis_locks, i).1),
        any_pinnable: !pinnable.is_empty(),
        all_pinned: !pinnable.is_empty() && pinnable.iter().all(|&i| is_pinned(layout, i)),
        any_disableable: !disableable.is_empty(),
        all_disabled: !disableable.is_empty() && disableable.iter().all(|&i| is_item_disabled(layout, i)),
        any_removable: ids.iter().any(|&i| i >= 1),
    }
}

/// Shift `(dx, dy)` bounds so every rotated object stays inside `[0, width] × [0, length]` and
/// every rotated seat/speaker stays at least `WALL_MARGIN_M` from the outer walls.
fn group_fit_shift(room_w: f64, room_l: f64, rects: &[(f64, f64, f64, f64)], points: &[(f64, f64)]) -> (f64, f64) {
    let mut lo_x = f64::NEG_INFINITY;
    let mut lo_y = f64::NEG_INFINITY;
    let mut hi_x = f64::INFINITY;
    let mut hi_y = f64::INFINITY;
    for &(x, y, w, d) in rects {
        lo_x = lo_x.max(-x);
        hi_x = hi_x.min(room_w - x - w);
        lo_y = lo_y.max(-y);
        hi_y = hi_y.min(room_l - y - d);
    }
    for &(x, y) in points {
        lo_x = lo_x.max(WALL_MARGIN_M - x);
        hi_x = hi_x.min(room_w - WALL_MARGIN_M - x);
        lo_y = lo_y.max(WALL_MARGIN_M - y);
        hi_y = hi_y.min(room_l - WALL_MARGIN_M - y);
    }
    let sx = if lo_x <= hi_x { 0.0_f64.clamp(lo_x, hi_x) } else { 0.5 * (lo_x + hi_x) };
    let sy = if lo_y <= hi_y { 0.0_f64.clamp(lo_y, hi_y) } else { 0.5 * (lo_y + hi_y) };
    (sx, sy)
}

/// Rotate the current selection 90° clockwise. A single item (or a single unpinned item in a
/// mixed selection) rotates in place via [`apply_rotate_for_item`]; two or more unpinned items
/// rotate rigidly together around their shared bounding-box centre and shift into the room as a
/// group so their relative arrangement stays intact.
pub(super) fn rotate_selected(c: &mut Controller) -> bool {
    let ids = valid_unique_items(&c.layout, c.selection.items());
    if ids.is_empty() {
        return false;
    }
    if ids.len() == 1 {
        return apply_rotate_for_item(c, ids[0]);
    }
    let before = c.layout.clone();
    let movable: Vec<usize> = ids.iter().copied().filter(|&i| !stays_pinned(&before, &ids, None, i)).collect();
    if movable.is_empty() {
        return false;
    }
    if movable.len() == 1 {
        return apply_rotate_for_item(c, movable[0]);
    }
    let Some([x0, y0, x1, y1]) = selection_bounds(&before, &movable) else { return false };
    let (px, py) = (0.5 * (x0 + x1), 0.5 * (y0 + y1));
    // 90° clockwise in top-down plan coordinates (+x right, +y down), matching `Wall::cw`.
    let rot_cw = |x: f64, y: f64| (px - (y - py), py + (x - px));

    let mut rot_seat: Option<(f64, f64)> = None;
    let mut rot_speakers: Vec<(usize, f64, f64)> = Vec::new();
    let mut rot_objects: Vec<(usize, f64, f64, f64, f64)> = Vec::new();
    let mut rects = Vec::new();
    let mut points = Vec::new();

    for &idx in &movable {
        if idx == 0 {
            let p = rot_cw(before.seat.x, before.seat.y);
            rot_seat = Some(p);
            points.push(p);
        } else if let Some(k) = object_index(&before, idx) {
            let o = before.objects[k];
            let (cx, cy) = o.centre();
            let (ncx, ncy) = rot_cw(cx, cy);
            let (nw, nd) = (o.d, o.w);
            let (nx, ny) = (ncx - 0.5 * nw, ncy - 0.5 * nd);
            rot_objects.push((k, nx, ny, nw, nd));
            rects.push((nx, ny, nw, nd));
        } else if let Some(sp) = before.speakers.get(idx - 1) {
            let p = rot_cw(sp.pos.x, sp.pos.y);
            rot_speakers.push((idx - 1, p.0, p.1));
            points.push(p);
        }
    }

    let room = before.room;
    let (sx, sy) = group_fit_shift(room.width, room.length, &rects, &points);

    if let Some((nx, ny)) = rot_seat {
        let clamped = room.clamp(sph_core::room::Point3::new(nx + sx, ny + sy, c.layout.seat.z), WALL_MARGIN_M);
        c.layout.seat.x = clamped.x;
        c.layout.seat.y = clamped.y;
        clamp_z_to_ceiling(room, &mut c.layout.seat);
    }
    // Update objects before clamping speakers so speakers check against the rotated footprints.
    for (k, nx, ny, nw, nd) in rot_objects {
        let o = before.objects[k];
        let side_wall = if o.kind == ObjectKind::Door { !o.side_wall } else { o.side_wall };
        let next = RoomObject { x: nx + sx, y: ny + sy, w: nw, d: nd, facing: (o.facing + 1) & 3, side_wall, ..o }
            .clamped(room)
            .with_bottom_under_ceiling(room);
        c.layout.objects[k] = next;
    }
    for &(sp_idx, nx, ny) in &rot_speakers {
        let sp = &mut c.layout.speakers[sp_idx];
        sp.pos.x = nx + sx;
        sp.pos.y = ny + sy;
        if sp.role.is_sub() {
            sp.sub_facing = Some(before.sub_facing_wall(sp_idx).cw());
        }
        clamp_speaker_z_to_ceiling(room, sp);
        c.layout.clamp_speaker(sp_idx);
    }
    if rot_seat.is_some() {
        let moved_sp: Vec<usize> = rot_speakers.iter().map(|&(i, _, _)| i).collect();
        for sp_idx in 0..c.layout.speakers.len() {
            if !moved_sp.contains(&sp_idx) {
                c.layout.clamp_speaker(sp_idx);
            }
        }
    }

    c.layout != before
}

/// Center the current selection horizontally (`axis == 0`) or vertically (`axis == 1`) on the main
/// room's centre line. A single item centers itself; multiple items shift together so they keep
/// their relative arrangement and stop together at walls (skipping pinned seat/speakers).
pub(super) fn center_selected(c: &mut Controller, axis: i32) -> bool {
    let ids = valid_unique_items(&c.layout, c.selection.items());
    if ids.is_empty() {
        return false;
    }
    if ids.len() == 1 {
        return apply_center_for_item(c, ids[0], axis);
    }
    let before = c.layout.clone();
    let movable: Vec<usize> = ids.iter().copied().filter(|&i| !stays_pinned(&before, &ids, None, i)).collect();
    if movable.is_empty() {
        return false;
    }
    let Some([x0, y0, x1, y1]) = selection_bounds(&before, &movable) else { return false };
    let room = before.room;
    let (mx, my, mw, ml) = main_frame(room);
    let (raw_dx, raw_dy) =
        if axis == 0 { (mx + 0.5 * mw - 0.5 * (x0 + x1), 0.0) } else { (0.0, my + 0.5 * ml - 0.5 * (y0 + y1)) };
    let no_locks = HashMap::new();
    let (mut dx, mut dy) = group_offset(&before, &movable, None, raw_dx, raw_dy, &no_locks);
    let mut lo_x = f64::NEG_INFINITY;
    let mut hi_x = f64::INFINITY;
    let mut lo_y = f64::NEG_INFINITY;
    let mut hi_y = f64::INFINITY;
    for &idx in &movable {
        if object_index(&before, idx).is_some() {
            continue;
        }
        let p = if idx == 0 { Some(before.seat) } else { before.speakers.get(idx - 1).map(|sp| sp.pos) };
        if let Some(p) = p {
            lo_x = lo_x.max(WALL_MARGIN_M - p.x);
            hi_x = hi_x.min(room.width - WALL_MARGIN_M - p.x);
            lo_y = lo_y.max(WALL_MARGIN_M - p.y);
            hi_y = hi_y.min(room.length - WALL_MARGIN_M - p.y);
        }
    }
    if lo_x <= hi_x {
        dx = dx.clamp(lo_x, hi_x);
    }
    if lo_y <= hi_y {
        dy = dy.clamp(lo_y, hi_y);
    }
    if dx.abs() < 1e-12 && dy.abs() < 1e-12 {
        return false;
    }
    let maxis = c.layout.mirror_axis();
    let collapses_mirror = if axis == 0 { maxis.1.abs() >= maxis.0.abs() } else { maxis.0.abs() > maxis.1.abs() };
    let mirror = c.mirror_lock && !collapses_mirror;
    shift_items(&mut c.layout, &before, &movable, None, dx, dy, mirror, &no_locks);
    c.layout != before
}

/// Pin all pinnable items in the selection if any is unpinned; otherwise unpin all of them.
/// Matches `apply_pin_for_item`: a mirrored speaker pair is pinned or unpinned together.
pub(super) fn toggle_pin_selected(c: &mut Controller) -> bool {
    let pinnable: Vec<usize> =
        valid_unique_items(&c.layout, c.selection.items()).into_iter().filter(|&i| is_pinnable(&c.layout, i)).collect();
    if pinnable.is_empty() {
        return false;
    }
    let next_pin = pinnable.iter().any(|&i| !is_pinned(&c.layout, i));
    let before = c.layout.clone();
    for idx in pinnable {
        if idx == 0 {
            c.layout.seat_pinned = next_pin;
        } else if let Some(k) = object_index(&c.layout, idx) {
            c.layout.objects[k].pinned = next_pin;
        } else {
            let sp_idx = idx - 1;
            let partner = c.layout.mirror_of(sp_idx);
            for k in std::iter::once(sp_idx).chain(partner) {
                c.layout.speakers[k].pinned = next_pin;
            }
        }
    }
    c.layout != before
}

/// Move a multi-selection by `(dx, dy)` relative to `start`, applying `DistanceLocks` identically
/// for both drag (`dragged = Some(idx)`) and arrow-key nudge (`dragged = None`). When either
/// distance lock is active, seat/speaker coordinates are reset from `start` before applying
/// coupled moves so repeated drag ticks stay idempotent with zero compounding or drift.
#[allow(clippy::too_many_arguments)]
pub(super) fn shift_selection_with_locks(
    layout: &mut Layout,
    start: &Layout,
    selected: &[usize],
    dragged: Option<usize>,
    dx: f64,
    dy: f64,
    mirror: bool,
    locks: DistanceLocks,
    axis_locks: &HashMap<usize, (bool, bool)>,
) {
    let (dx, dy) = group_offset(start, selected, dragged, dx, dy, axis_locks);
    if !locks.lr && !locks.head {
        shift_items(layout, start, selected, dragged, dx, dy, mirror, axis_locks);
        return;
    }
    let object_items: Vec<usize> = selected.iter().copied().filter(|&i| object_index(start, i).is_some()).collect();
    shift_items(layout, start, &object_items, dragged, dx, dy, mirror, axis_locks);
    layout.seat = start.seat;
    layout.speakers.clone_from(&start.speakers);

    let mut moved_items = HashSet::new();
    let seat_first = selected
        .iter()
        .copied()
        .filter(|&i| i == 0)
        .chain(selected.iter().copied().filter(|&i| i != 0 && object_index(start, i).is_none()));
    for idx in seat_first {
        if moved_items.contains(&idx) || stays_pinned(start, selected, dragged, idx) {
            continue;
        }
        let is_speaker = idx > 0;
        let partner_selected =
            is_speaker && start.mirror_of(idx - 1).is_some_and(|partner| selected.contains(&(partner + 1)));
        let eff_mirror = mirror && !partner_selected;
        let coupled = coupled_move_items(start, idx, eff_mirror, locks);
        if coupled.iter().any(|&m| stays_pinned(start, selected, dragged, m)) {
            continue;
        }
        let (mut lx, mut ly) = (false, false);
        for &m in &coupled {
            let (mx, my) = if dragged == Some(m) { (false, false) } else { item_locks(axis_locks, m) };
            lx |= mx;
            ly |= my;
        }
        let (step_x, step_y) = (if lx { 0.0 } else { dx }, if ly { 0.0 } else { dy });
        if step_x == 0.0 && step_y == 0.0 {
            continue;
        }
        let cur = if idx == 0 {
            Some((start.seat.x, start.seat.y))
        } else {
            start.speakers.get(idx - 1).map(|sp| (sp.pos.x, sp.pos.y))
        };
        let Some((cur_x, cur_y)) = cur else { continue };
        for m in coupled {
            moved_items.insert(m);
        }
        apply_item_move_with_locks(layout, idx, cur_x + step_x, cur_y + step_y, eff_mirror, locks);
    }
}
