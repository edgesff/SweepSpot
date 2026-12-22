//! Pure per-item layout mutation helpers (position, centering, rotation, pinning, kind, heights,
//! how high a wall panel hangs, the air gap behind it or above a ceiling panel).

use super::{apply_item_move_with_locks, object_index, parse_len, Controller, WALL_MARGIN_M};
use sph_core::mounting::backing_wall;
use sph_core::object_group::{height_limits, shown_air_gap, size_limits, with_air_gap, with_height};
use sph_core::planner::{ObjectKind, RoomObject, SpeakerKind, Wall};
use sph_core::room::RoomDims;
use sph_core::units;

pub(super) fn apply_position_for_item(c: &mut Controller, idx: usize, x: &str, y: &str, z: &str, depth: &str) -> bool {
    let room = c.layout.room;
    let mirror = c.mirror_lock;
    let (mx, my, ..) = super::main_frame(room);
    let from_left = |text: &str, cur: f64| parse_len(text, cur - mx, -mx, room.width - mx).map(|v| v + mx);
    let from_front = |text: &str, cur: f64| parse_len(text, cur - my, -my, room.length - my).map(|v| v + my);
    if let Some(k) = object_index(&c.layout, idx) {
        let o = c.layout.objects[k];
        let (min_dim, max_w, max_d) = size_limits(room, &o);
        let parsed = (
            from_left(x, o.x),
            from_front(y, o.y),
            parse_len(z, o.w, min_dim, max_w),
            parse_len(depth, o.d, min_dim, max_d),
        );
        let (Some(nx), Some(ny), Some(nw), Some(nd)) = parsed else { return false };
        // A wall panel on the right or the back wall keeps the edge on its wall when its size
        // changes and no new place was typed for it, as on the group card, so it stays mounted.
        // With that size unchanged it stays exactly where it is.
        let wall = if o.is_wall_panel() { backing_wall(room, &o) } else { None };
        let same = |text: &str, shown: f64| text.trim() == units::field(shown);
        let nx = if wall == Some(Wall::Right) && same(x, o.x - mx) && nw != o.w { o.x + o.w - nw } else { nx };
        let ny = if wall == Some(Wall::Back) && same(y, o.y - my) && nd != o.d { o.y + o.d - nd } else { ny };
        // A wall panel's kind goes by its thinner side; a ceiling panel keeps its kind.
        let kind = o.kind_for_footprint(nw, nd);
        let next = RoomObject { kind, x: nx, y: ny, w: nw, d: nd, ..o }.clamped(room);
        // A panel hung at a set height whose new size puts it under a lower ceiling hangs lower.
        let next = if (next.w, next.d) != (o.w, o.d) { next.with_bottom_under_ceiling(room) } else { next };
        c.layout.objects[k] = next;
        return next != o;
    }
    let (cur, cur_depth) = if idx == 0 {
        (c.layout.seat, 0.0)
    } else {
        match c.layout.speakers.get(idx - 1) {
            Some(sp) => (sp.pos, sp.depth()),
            None => return false,
        }
    };
    let max_z = room.ceiling_height_at(cur.x, cur.y);
    let parsed = (from_left(x, cur.x), from_front(y, cur.y), parse_len(z, cur.z, 0.0, room.max_height().max(max_z)));
    let (Some(nx), Some(ny), Some(nz)) = parsed else { return false };
    let ceil_at = room.ceiling_height_at(nx, ny);
    let nz = nz.clamp(WALL_MARGIN_M, (ceil_at - WALL_MARGIN_M).max(WALL_MARGIN_M));
    let before = c.layout.clone();
    let locks = c.distance_locks();
    if nx != cur.x || ny != cur.y {
        apply_item_move_with_locks(&mut c.layout, idx, nx, ny, mirror, locks);
    }
    let partner = if idx > 0 && mirror { c.layout.mirror_of(idx - 1) } else { None };
    if idx == 0 {
        c.layout.seat.z = nz;
    } else {
        let new_depth = if !depth.trim().is_empty() {
            let Some(d) = parse_len(depth, cur_depth, 0.05, 1.5) else { return false };
            Some(d)
        } else {
            None
        };
        let mut z_changed = false;
        for k in std::iter::once(idx - 1).chain(partner) {
            let sp = &mut c.layout.speakers[k];
            let prev_support_z = sp.support_z();
            if nz != cur.z {
                let dz = nz - sp.pos.z;
                sp.pos.z = nz;
                z_changed = true;
                if sp.is_tower() && sp.woofer_z.is_finite() && sp.woofer_z > 0.0 {
                    sp.woofer_z = (sp.woofer_z + dz).clamp(0.05, sp.pos.z.max(0.05));
                }
            }
            if let Some(d) = new_depth.filter(|d| *d != cur_depth) {
                sp.cabinet_m = d;
                // Keep a subwoofer resting at its current elevation when only its cube size changes.
                if sp.role.is_sub() && nz == cur.z {
                    let ceil = room.ceiling_height_at(sp.pos.x, sp.pos.y);
                    sp.lift_to(prev_support_z, ceil);
                    z_changed = true;
                }
            }
        }
        if new_depth.is_some() || z_changed {
            for k in std::iter::once(idx - 1).chain(partner) {
                c.layout.clamp_speaker(k);
            }
        }
    }
    c.layout != before
}

pub(super) fn apply_center_for_item(c: &mut Controller, idx: usize, axis: i32) -> bool {
    let room = c.layout.room;
    let mirror = c.mirror_lock;
    let (mx, my, mw, ml) = super::main_frame(room);
    let (centre_x, centre_y) = (mx + 0.5 * mw, my + 0.5 * ml);
    if let Some(k) = object_index(&c.layout, idx) {
        let o = c.layout.objects[k];
        let (cx, cy) = o.centre();
        let (nx, ny) = if axis == 0 { (centre_x, cy) } else { (cx, centre_y) };
        let next = RoomObject { x: nx - 0.5 * o.w, y: ny - 0.5 * o.d, ..o }.clamped(room);
        c.layout.objects[k] = next;
        return next != o;
    }
    let (cur_x, cur_y) = if idx == 0 {
        (c.layout.seat.x, c.layout.seat.y)
    } else {
        match c.layout.speakers.get(idx - 1) {
            Some(sp) => (sp.pos.x, sp.pos.y),
            None => return false,
        }
    };
    let (nx, ny) = if axis == 0 { (centre_x, cur_y) } else { (cur_x, centre_y) };
    let before = c.layout.clone();
    let maxis = c.layout.mirror_axis();
    let collapses_mirror = if axis == 0 { maxis.1.abs() >= maxis.0.abs() } else { maxis.0.abs() > maxis.1.abs() };
    let locks = c.distance_locks();
    apply_item_move_with_locks(&mut c.layout, idx, nx, ny, mirror && !collapses_mirror, locks);
    c.layout != before
}

pub(super) fn toggle_disable_selected(c: &mut Controller) -> bool {
    let obj_indices: Vec<usize> = c.selection.items().iter().filter_map(|&i| object_index(&c.layout, i)).collect();
    let sub_indices: Vec<usize> = c
        .selection
        .items()
        .iter()
        .filter_map(|&i| {
            i.checked_sub(1).filter(|&s| s < c.layout.speakers.len() && c.layout.speakers[s].role.is_sub())
        })
        .collect();
    if obj_indices.is_empty() && sub_indices.is_empty() {
        return false;
    }
    let next_disabled = obj_indices.iter().any(|&k| !c.layout.objects[k].disabled)
        || sub_indices.iter().any(|&s| !c.layout.speakers[s].disabled);
    for k in obj_indices {
        c.layout.objects[k].disabled = next_disabled;
    }
    for s in sub_indices {
        c.layout.speakers[s].disabled = next_disabled;
    }
    true
}

pub(super) fn apply_rotate_for_item(c: &mut Controller, idx: usize) -> bool {
    if let Some(sp_idx) = idx.checked_sub(1).filter(|&i| i < c.layout.speakers.len()) {
        if c.layout.speakers[sp_idx].role.is_sub() {
            let next = c.layout.sub_facing_wall(sp_idx).cw();
            c.layout.speakers[sp_idx].sub_facing = Some(next);
            c.layout.clamp_speaker(sp_idx);
            return true;
        }
        return false;
    }
    let Some(k) = object_index(&c.layout, idx) else { return false };
    let o = c.layout.objects[k];
    if o.kind == ObjectKind::Door {
        let Some(next) = sph_core::openings::turned_in_corner(c.layout.room, &o) else { return false };
        c.layout.objects[k] = next;
        return true;
    }
    let (cx, cy) = o.centre();
    let next = RoomObject { x: cx - 0.5 * o.d, y: cy - 0.5 * o.w, w: o.d, d: o.w, facing: (o.facing + 1) & 3, ..o }
        .clamped(c.layout.room);
    c.layout.objects[k] = next;
    next != o
}

pub(super) fn apply_pin_for_item(c: &mut Controller, idx: usize) -> bool {
    match idx {
        0 => c.layout.seat_pinned = !c.layout.seat_pinned,
        i => {
            if let Some(k) = object_index(&c.layout, i) {
                // Auto-place never moves other objects, so there is nothing to pin.
                let o = &mut c.layout.objects[k];
                o.pinned = o.kind.is_wall_panel() && !o.pinned;
                return o.kind.is_wall_panel();
            }
            let Some(sp) = c.layout.speakers.get(i - 1) else { return false };
            let pin = !sp.pinned;
            let partner = c.layout.mirror_of(i - 1);
            for k in std::iter::once(i - 1).chain(partner) {
                c.layout.speakers[k].pinned = pin;
            }
        }
    }
    true
}

pub(super) fn apply_kind_for_item(c: &mut Controller, idx: usize, tower: bool) -> bool {
    if idx == 0 {
        return false;
    }
    let kind = if tower { SpeakerKind::Tower } else { SpeakerKind::StandMount };
    if !c.layout.speakers.get(idx - 1).is_some_and(|sp| !sp.role.is_sub() && sp.kind != kind) {
        return false;
    }
    let partner = if c.mirror_lock { c.layout.mirror_of(idx - 1) } else { None };
    for k in std::iter::once(idx - 1).chain(partner) {
        c.layout.speakers[k].kind = kind;
        let (lo, hi) = c.layout.speakers[k].tilt_range();
        if let Some(deg) = c.layout.speakers[k].tilt_deg {
            c.layout.speakers[k].tilt_deg = Some(deg.clamp(lo, hi));
        }
        c.layout.clamp_speaker(k);
    }
    true
}

pub(super) fn apply_woofer_for_item(c: &mut Controller, idx: usize, text: &str) -> bool {
    if idx == 0 {
        return false;
    }
    let Some(sp) = c.layout.speakers.get(idx - 1).filter(|sp| sp.is_tower()) else { return false };
    let cur = sp.bass_z();
    let top = (c.layout.room.ceiling_height_at(sp.pos.x, sp.pos.y) - WALL_MARGIN_M).max(WALL_MARGIN_M);
    let Some(z) = parse_len(text, cur, 0.05, top) else { return false };
    if z == cur {
        return false;
    }
    let partner = if c.mirror_lock { c.layout.mirror_of(idx - 1) } else { None };
    for k in std::iter::once(idx - 1).chain(partner) {
        let sp = &mut c.layout.speakers[k];
        if sp.is_tower() {
            sp.woofer_z = z.clamp(0.05, sp.pos.z.max(0.05));
        }
    }
    true
}

pub(super) fn apply_height_for_item(c: &mut Controller, idx: usize, text: &str) -> bool {
    let Some(k) = object_index(&c.layout, idx) else { return false };
    let room = c.layout.room;
    let o = c.layout.objects[k];
    let Some(h) = parse_item_height(room, &o, text) else { return false };
    // A panel hung at a set height keeps its bottom edge, unless the taller panel would then
    // reach the ceiling. One hung at the usual height stays centred there.
    let Some(next) = with_height(room, &o, h) else { return false };
    c.layout.objects[k] = next;
    true
}

/// A wall panel's bottom edge and top edge above the floor as it hangs now, m.
pub(super) fn panel_z(room: RoomDims, o: &RoomObject) -> (f64, f64) {
    sph_core::mounting::mounting(room, o).panel_z()
}

/// The air gap behind a wall panel typed in the Properties panel: from none up to the largest
/// the room leaves space for ([`sph_core::mounting::air_gap_limit`]). Only a panel on a wall
/// has one to set, or a ceiling panel, where it is the space between the ceiling and the panel.
/// A number without a unit is centimetres (inches in imperial), as the field shows them: 5 is
/// 5 cm, 0.5 is half a centimetre ([`sph_core::units::parse_small`]).
pub(super) fn apply_air_gap_for_item(c: &mut Controller, idx: usize, text: &str) -> bool {
    let Some(k) = object_index(&c.layout, idx) else { return false };
    let o = c.layout.objects[k];
    let room = c.layout.room;
    if !o.is_ceiling_panel() && sph_core::mounting::backing_wall(room, &o).is_none() {
        return false;
    }
    let Some(typed) = units::parse_small(text, shown_air_gap(room, &o)) else { return false };
    // Nothing to do when it is what the field already shows.
    let Some(next) = with_air_gap(room, &o, typed) else { return false };
    c.layout.objects[k] = next;
    true
}

/// The height of a wall panel's or vertical soffit trap's bottom edge above the floor typed in
/// the Properties panel, kept between the floor and where its top is 2 cm under the ceiling.
pub(super) fn apply_panel_bottom_for_item(c: &mut Controller, idx: usize, text: &str) -> bool {
    let Some(k) = object_index(&c.layout, idx) else { return false };
    let o = c.layout.objects[k];
    if !o.has_bottom_height() {
        return false;
    }
    let room = c.layout.room;
    let cur = panel_z(room, &o).0;
    let reach = room.max_height();
    let Some(typed) = parse_len(text, cur, -reach, reach).or_else(|| parse_len(text, cur, -100.0, 100.0)) else {
        return false;
    };
    let bottom = typed.clamp(0.0, sph_core::treatment::panel_bottom_limit(room, &o));
    if (bottom - cur).abs() < 1e-9 {
        return false;
    }
    c.layout.objects[k].bottom = Some(bottom);
    true
}

/// Hang a wall panel or vertical soffit trap so that its centre is at the listening seat's ear
/// height, as near as the floor and the ceiling allow.
pub(super) fn apply_panel_centre_on_ear(c: &mut Controller, idx: usize) -> bool {
    let Some(k) = object_index(&c.layout, idx) else { return false };
    let o = c.layout.objects[k];
    if !o.has_bottom_height() {
        return false;
    }
    let room = c.layout.room;
    let (lo, hi) = panel_z(room, &o);
    let bottom = (c.layout.seat.z - 0.5 * (hi - lo)).clamp(0.0, sph_core::treatment::panel_bottom_limit(room, &o));
    // Already there: a panel hung at the usual height stays that way.
    if (bottom - lo).abs() < 1e-9 {
        return false;
    }
    c.layout.objects[k].bottom = Some(bottom);
    true
}

/// The new height of `o` typed as `text` in its height field, or `None` if it does not parse or
/// is what the field shows ([`super::shown_height`]). A window's height is the top of its glass,
/// which stays 2 cm under the ceiling, and so does the top of a wall panel. A ceiling panel has
/// no height to set.
pub(super) fn parse_item_height(room: RoomDims, o: &RoomObject, text: &str) -> Option<f64> {
    let (lo, hi) = height_limits(room, o)?;
    let cur = super::shown_height(room, o);
    let ceiling = room.min_ceiling_over_rect(o.x, o.y, o.x + o.w, o.y + o.d);
    let max_h = if matches!(o.kind, ObjectKind::Window | ObjectKind::Door | ObjectKind::Tv) {
        ceiling - sph_core::openings::GLASS_CEILING_GAP_M
    } else {
        ceiling
    };
    let h = parse_len(text, cur, lo, hi.min(max_h))?;
    ((h - cur).abs() >= 1e-9).then_some(h)
}

/// A window's sill height or a TV's bottom height typed in the Properties panel.
pub(super) fn apply_sill_for_item(c: &mut Controller, idx: usize, text: &str) -> bool {
    let Some(k) = object_index(&c.layout, idx) else { return false };
    let o = c.layout.objects[k];
    if o.kind == ObjectKind::Window {
        let (cur, top) = sph_core::openings::window_z(c.layout.room, &o);
        let Some(sill) = parse_len(text, cur, 0.0, top - sph_core::openings::MIN_GLASS_M) else { return false };
        if (sill - cur).abs() < 1e-9 {
            return false;
        }
        c.layout.objects[k].window.sill = sill;
        return true;
    }
    if o.kind == ObjectKind::Tv {
        let (cur, top) = o.tv_z(c.layout.room);
        let max_lo = (top - sph_core::planner::MIN_TV_HEIGHT_M).max(0.0);
        let Some(bottom) = parse_len(text, cur, 0.0, max_lo) else { return false };
        if (bottom - cur).abs() < 1e-9 {
            return false;
        }
        c.layout.objects[k].mount_z = Some(bottom);
        return true;
    }
    false
}

/// Double-click action on a room item:
/// - Door: toggle open / closed.
/// - Window with drapes: toggle drapes closed / open.
/// - Window without drapes or any other item: focus and open Properties inspector.
pub(super) fn apply_double_click_toggle(c: &mut Controller, idx: usize) -> Option<bool> {
    let k = object_index(&c.layout, idx)?;
    let o = &mut c.layout.objects[k];
    match o.kind {
        ObjectKind::Door => {
            o.open = !o.open;
            Some(true)
        }
        ObjectKind::Window if o.window.drapes != sph_core::planner::Drapes::None => {
            o.window.drapes_closed = !o.window.drapes_closed;
            Some(true)
        }
        _ => None,
    }
}
