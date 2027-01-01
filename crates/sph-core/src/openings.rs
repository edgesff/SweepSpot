//! Doors and windows as part of the wall.
//!
//! ## Doors
//!
//! The leaf when closed, an opening into the next room when open.
//!
//! A [`ObjectKind::Door`] is drawn as the floor its swing needs. Its doorway is the edge of that
//! area on the nearest wall it is flush with along its whole width ([`door_wall`]); a door in a
//! corner is in the front or back wall unless [`RoomObject::side_wall`] says the side wall. A door
//! that is not flush with one stretch of wall along its whole width is not a doorway. The doorway
//! is a thin patch on the wall, [`DOOR_HEIGHT_M`] high, handled like a wall-mounted treatment
//! panel:
//!
//! - **3D acoustics:** an obstacle box of [`DOOR`] (closed) or [`OPEN_DOORWAY`] (open), so rays
//!   that reach an open doorway leave the room, and no first reflection comes off it. An open
//!   single door also stands in the room: its leaf, at 90° to the wall at the hinged end of the
//!   doorway ([`door_hinge`]), is a thin panel of [`DOOR`] ([`door_leaf_box`]). The two leaves
//!   of an open double door fold flat against the wall, so they add nothing.
//! - **Bass:** extra modal damping by the same first-order perturbation as treatment
//!   ([`crate::treatment::apply_modal_damping`]), from the doorway's absorption *above* the wall
//!   it replaces. An open door is taken as a perfect absorber (α = 1, the open-window definition
//!   of the sabin) at every frequency. That is an upper bound in the bass: a doorway reflects
//!   part of a long wavelength, and the room next door couples to this one, changing its modes,
//!   which this model does not do. The planner says so in a tip.
//!
//! ## Windows
//!
//! A [`ObjectKind::Window`] is drawn as a thin strip along a wall (along the front or back wall
//! when it is wider than deep, along a side wall otherwise) and counts when it is flush with that
//! wall along its whole width, on one stretch of wall, as a doorway must be. Its glass is a patch
//! on the wall from the sill ([`WindowSpec::sill`]) to the top of the glass
//! ([`RoomObject::height`]), handled like a doorway, of the material for its glazing and drapes
//! ([`window_material`], [`crate::acoustics::WINDOWS`]).

use crate::acoustics::{Bands, Material, BANDS_HZ, DOOR, NB, OPEN_DOORWAY, WALLS, WINDOWS};
pub use crate::openings_angled::{
    angled_door_fold_beyond, angled_door_hinge_high, angled_door_in_corner, angled_door_local_hinge,
    angled_opening_fallback, angled_opening_mount, angled_standing_mount, angled_window_patch_hit, door_leaf_obb,
    doorway_obb, in_open_doorway_on, is_mounted_opening, is_standing_door, opening_obb, same_wall_segment,
    wall_material_at, wall_opening_obb, window_glass, window_obb, OpeningMount, WindowGlass,
};
use crate::planner::{ObjectKind, RoomObject, Wall, WindowSpec};
use crate::room::{RoomDims, SlopeWall, WallSegment};
use crate::treatment::WALL_FLUSH_M;

/// Height of a doorway, m (a typical interior door is about 2.0–2.1 m).
pub const DOOR_HEIGHT_M: f64 = 2.0;
/// Thickness of the patch that stands for the doorway in the 3D scene, m.
pub(crate) const PATCH_DEPTH_M: f64 = 0.02;

/// How far under the ceiling the top of a window's glass stops, m.
pub const GLASS_CEILING_GAP_M: f64 = 0.02;

/// Least height of a window's glass, from its sill to its top, m.
pub const MIN_GLASS_M: f64 = 0.1;

/// How far the ends of a doorway or window may reach past the ends of its wall segment, m.
pub(crate) const ALONG_WALL_TOL_M: f64 = 0.01;

/// For each side `[left, right, front, back]` of the clamped door or window `c`, the span
/// `(lo, hi)` along the wall of the wall segment that edge lies on: flush with it, and with both
/// ends of the edge on that one segment (to within [`ALONG_WALL_TOL_M`]). `None` where the edge is on no wall, or
/// runs past the end of its wall (past an inner corner of an L or U room, or into a bay's
/// opening, for example). A bay's angled panes take no door or window.
fn wall_spans(room: RoomDims, c: &RoomObject) -> [Option<(f64, f64)>; 4] {
    let (x1, y1) = (c.x + c.w, c.y + c.d);
    let mut spans = [None; 4];
    for seg in room.wall_segments().into_iter().filter(|s| s.is_axis()) {
        let (i, edge, lo, hi) = match seg.side {
            SlopeWall::Left => (0, c.x, c.y, y1),
            SlopeWall::Right => (1, x1, c.y, y1),
            SlopeWall::Front => (2, c.y, c.x, x1),
            SlopeWall::Back => (3, y1, c.x, x1),
        };
        let (s_lo, s_hi) = seg.span();
        let along = lo >= s_lo - ALONG_WALL_TOL_M && hi <= s_hi + ALONG_WALL_TOL_M;
        if (edge - seg.coord()).abs() <= WALL_FLUSH_M && along {
            spans[i] = Some((s_lo, s_hi));
        }
    }
    spans
}

/// The side wall and the front or back wall the clamped `o` is flush with along its whole edge,
/// on one stretch of wall ([`wall_spans`]), if any: of each pair, the one for its half of the room
/// first (left in the left half, front in the front half), then the other (an inner wall of an L
/// or U room can face either way from either half).
fn near_walls(room: RoomDims, o: &RoomObject) -> (Option<Wall>, Option<Wall>) {
    if o.is_rotated() {
        return (None, None);
    }
    let c = o.clamped(room);
    let (cx, cy) = c.centre();
    let spans = wall_spans(room, &c);
    // Of a pair of facing walls, the first `o` is flush with.
    let pick =
        |first: (usize, Wall), then: (usize, Wall)| spans[first.0].map(|_| first.1).or(spans[then.0].map(|_| then.1));
    let (left, right, front, back) = ((0, Wall::Left), (1, Wall::Right), (2, Wall::Front), (3, Wall::Back));
    let side = if cx > 0.5 * room.width { pick(right, left) } else { pick(left, right) };
    let end = if cy > 0.5 * room.length { pick(back, front) } else { pick(front, back) };
    (side, end)
}

/// 3D box `(lo, hi)` of the patch the clamped `c` makes in `wall`, from `z0` up to `z1`.
fn wall_patch(c: &RoomObject, wall: Wall, z0: f64, z1: f64) -> ([f64; 3], [f64; 3]) {
    let (x1, y1) = (c.x + c.w, c.y + c.d);
    let (lo, hi) = match wall {
        Wall::Left => ([c.x, c.y], [c.x + PATCH_DEPTH_M, y1]),
        Wall::Right => ([x1 - PATCH_DEPTH_M, c.y], [x1, y1]),
        Wall::Front => ([c.x, c.y], [x1, c.y + PATCH_DEPTH_M]),
        Wall::Back => ([c.x, y1 - PATCH_DEPTH_M], [x1, y1]),
    };
    ([lo[0], lo[1], z0], [hi[0], hi[1], z1])
}

/// The wall a door stands against, whether or not it is disabled: of the walls its swing area is
/// flush with along its whole width ([`near_walls`]), the side wall or the front or back wall. In
/// a corner, where it is flush with a side wall and the front or back wall,
/// [`RoomObject::side_wall`] picks.
pub fn standing_wall(room: RoomDims, o: &RoomObject) -> Option<Wall> {
    if o.kind != ObjectKind::Door {
        return None;
    }
    let (side, end) = near_walls(room, o);
    if o.side_wall {
        side.or(end)
    } else {
        end.or(side)
    }
}

/// The wall a door's doorway is in: the wall it stands against ([`standing_wall`]), or `None`
/// for a disabled door or one that is not against a wall.
pub fn door_wall(room: RoomDims, o: &RoomObject) -> Option<Wall> {
    if o.disabled {
        return None;
    }
    standing_wall(room, o)
}

/// Whether a door is in a corner: flush with two perpendicular walls, so
/// [`RoomObject::side_wall`] picks which of the two its doorway is in.
pub fn door_in_corner(room: RoomDims, o: &RoomObject) -> bool {
    if o.kind != ObjectKind::Door {
        return false;
    }
    if o.is_rotated() {
        return angled_door_in_corner(room, o);
    }
    let spans = wall_spans(room, &o.clamped(room));
    (spans[0].is_some() || spans[1].is_some()) && (spans[2].is_some() || spans[3].is_some())
}

/// A door in a corner, moved to the other wall of the corner: [`RoomObject::side_wall`] switched,
/// and its width and depth swapped with the corner kept where it is, so the doorway keeps its
/// width. `None` for a door that is not in a corner. If the swapped door would not stand in the
/// same corner (it would run past the end of the other wall), its size and place are kept and
/// only `side_wall` is switched.
pub fn turned_in_corner(room: RoomDims, o: &RoomObject) -> Option<RoomObject> {
    if !door_in_corner(room, o) {
        return None;
    }
    let c = o.clamped(room);
    if c.is_rotated() {
        return Some(RoomObject { side_wall: !c.side_wall, ..c });
    }
    let spans = wall_spans(room, &c);
    let (right, back) = (spans[0].is_none(), spans[2].is_none());
    let switched = RoomObject { side_wall: !c.side_wall, ..c };
    let swapped = RoomObject {
        x: if right { c.x + c.w - c.d } else { c.x },
        y: if back { c.y + c.d - c.w } else { c.y },
        w: c.d,
        d: c.w,
        ..switched
    }
    .clamped(room);
    let same_corner = door_in_corner(room, &swapped) && standing_wall(room, &swapped) == standing_wall(room, &switched);
    Some(if same_corner { swapped } else { switched })
}

/// For a door against a wall ([`standing_wall`]), how much of that wall runs on past each end of
/// its doorway, m: `(low, high)`, at the left and right ends on the front or back wall, at the
/// front and back ends on a side wall. The plan folds an open double door's leaves into this.
pub fn wall_beyond_doorway(room: RoomDims, o: &RoomObject) -> Option<(f64, f64)> {
    let wall = standing_wall(room, o)?;
    let c = o.clamped(room);
    let i = wall as usize;
    let (s_lo, s_hi) = wall_spans(room, &c)[i]?;
    let (lo, hi) = if i <= 1 { (c.y, c.y + c.d) } else { (c.x, c.x + c.w) };
    Some(((lo - s_lo).max(0.0), (s_hi - hi).max(0.0)))
}

/// Whether the plan draws a door's leaf along a side wall: on the wall it stands against when it
/// has one (also when disabled), otherwise as [`RoomObject::side_wall`] says.
pub fn leaf_on_side_wall(room: RoomDims, o: &RoomObject) -> bool {
    match standing_wall(room, o) {
        Some(w) => matches!(w, Wall::Left | Wall::Right),
        None => o.side_wall,
    }
}

/// Where a door is hinged, as `(right, back)`: the corner of its swing area at the hinge, at the
/// right (`x` high) or left side, and the back (`y` high) or front side. One side is the wall the
/// doorway is in; along that wall the hinge is at the end nearer a corner of the room, or the
/// other end when [`RoomObject::hinge_flip`] is set (single doors only: a double door is hinged
/// at both ends).
pub fn door_hinge(room: RoomDims, o: &RoomObject) -> (bool, bool) {
    let (cx, cy) = o.clamped(room).centre();
    let (mut right, mut back) = (cx > 0.5 * room.width, cy > 0.5 * room.length);
    // Across the doorway the hinge is on its wall, which for an inner wall of an L or U room can
    // be on the far side from the nearer outer wall. A disabled door is drawn the same way.
    match standing_wall(room, o) {
        Some(Wall::Left) => right = false,
        Some(Wall::Right) => right = true,
        Some(Wall::Front) => back = false,
        Some(Wall::Back) => back = true,
        None => {}
    }
    if o.hinge_flip && !o.double_door {
        if leaf_on_side_wall(room, o) {
            back = !back;
        } else {
            right = !right;
        }
    }
    (right, back)
}

/// Thickness of a door leaf, m.
pub const LEAF_THICKNESS_M: f64 = 0.04;

/// Top of a doorway over the clamped door `c`: its configured height (default [`DOOR_HEIGHT_M`]),
/// or just under a lower ceiling.
pub fn door_top(room: RoomDims, c: &RoomObject) -> f64 {
    c.height().min(c.min_ceiling_in(room) - 0.02).max(0.1)
}

/// 3D box `(lo, hi)` of the leaf of an open single door on a wall: at 90° to the wall, at the
/// hinged end of the doorway, reaching across the door's swing area. `None` for a closed door,
/// a double door (its leaves fold flat against the wall), or a door not on a wall.
pub fn door_leaf_box(room: RoomDims, o: &RoomObject) -> Option<([f64; 3], [f64; 3])> {
    if !o.open || o.double_door {
        return None;
    }
    let wall = door_wall(room, o)?;
    let c = o.clamped(room);
    let (right, back) = door_hinge(room, o);
    let top = door_top(room, &c);
    let (x1, y1, t) = (c.x + c.w, c.y + c.d, LEAF_THICKNESS_M);
    let (lo, hi) = match wall {
        Wall::Front | Wall::Back => {
            let x0 = if right { x1 - t } else { c.x };
            ([x0, c.y], [x0 + t, y1])
        }
        Wall::Left | Wall::Right => {
            let y0 = if back { y1 - t } else { c.y };
            ([c.x, y0], [x1, y0 + t])
        }
    };
    Some(([lo[0], lo[1], 0.0], [hi[0], hi[1], top]))
}

/// 3D box `(lo, hi)` of a door's doorway patch on its wall, or `None` if it is not on a wall.
pub fn doorway_box(room: RoomDims, o: &RoomObject) -> Option<([f64; 3], [f64; 3])> {
    let wall = door_wall(room, o)?;
    let c = o.clamped(room);
    Some(wall_patch(&c, wall, 0.0, door_top(room, &c)))
}

/// Top of a wall opening (`ObjectKind::Opening`) over the clamped opening `c`: its configured
/// height (default [`DOOR_HEIGHT_M`]), allowed up to the ceiling over it.
pub fn opening_top(room: RoomDims, c: &RoomObject) -> f64 {
    c.height().min(c.min_ceiling_in(room)).max(0.1)
}

/// The wall a doorless wall opening is in, if active and flush with one ([`near_walls`]): the
/// front or back wall when it is wider than deep, a side wall otherwise.
pub fn wall_opening_wall(room: RoomDims, o: &RoomObject) -> Option<Wall> {
    if o.kind != ObjectKind::Opening || o.disabled {
        return None;
    }
    let (side, end) = near_walls(room, o);
    let c = o.clamped(room);
    if c.w >= c.d {
        end
    } else {
        side
    }
}

/// 3D box `(lo, hi)` of a doorless wall opening on its wall, or `None` if off a wall or disabled.
pub fn wall_opening_box(room: RoomDims, o: &RoomObject) -> Option<([f64; 3], [f64; 3])> {
    let wall = wall_opening_wall(room, o)?;
    let c = o.clamped(room);
    Some(wall_patch(&c, wall, 0.0, opening_top(room, &c)))
}

/// Whether `(x, y, z)` on `wall` lies in an open doorway or active wall opening in `objects`:
/// there is no wall there to reflect from.
pub fn in_open_doorway(room: RoomDims, objects: &[RoomObject], wall: Wall, x: f64, y: f64, z: f64) -> bool {
    // The doorway patch starts at the opening's edge, which may be up to `WALL_FLUSH_M` off the wall.
    const EPS: f64 = WALL_FLUSH_M + 0.005;
    objects
        .iter()
        .filter_map(|o| match o.kind {
            ObjectKind::Door if o.open && door_wall(room, o) == Some(wall) => doorway_box(room, o),
            ObjectKind::Opening if wall_opening_wall(room, o) == Some(wall) => wall_opening_box(room, o),
            _ => None,
        })
        .any(|(lo, hi)| {
            [x, y, z].iter().zip(lo.iter().zip(hi.iter())).all(|(&p, (&a, &b))| p >= a - EPS && p <= b + EPS)
        })
}

/// The material of a door's doorway: the leaf, or an opening.
pub fn door_material(o: &RoomObject) -> &'static Material {
    if o.open {
        &OPEN_DOORWAY
    } else {
        &DOOR
    }
}

/// Absorption coefficient of `alpha` (octave bands) at `f_hz`, linear in log-frequency between
/// band centres and held flat outside 125 Hz – 4 kHz.
pub fn band_alpha(alpha: &Bands, f_hz: f64) -> f64 {
    if !f_hz.is_finite() || f_hz <= BANDS_HZ[0] {
        return alpha[0];
    }
    for i in 0..NB - 1 {
        if f_hz <= BANDS_HZ[i + 1] {
            let w = (f_hz / BANDS_HZ[i]).log2();
            return alpha[i] * (1.0 - w) + alpha[i + 1] * w;
        }
    }
    alpha[NB - 1]
}

/// The material of a window with `spec`'s glazing and drapes.
pub fn window_material(spec: &WindowSpec) -> &'static Material {
    // Bare, then light open and closed, then heavy open and closed (the order of `WINDOWS`).
    let drapes = (2 * spec.drapes as usize).saturating_sub(usize::from(!spec.drapes_closed));
    &WINDOWS[usize::from(spec.double)][drapes]
}

/// The wall a window is in, if it is flush with one ([`near_walls`]): the front or back wall when
/// it is wider than deep, a side wall otherwise.
pub fn window_wall(room: RoomDims, o: &RoomObject) -> Option<Wall> {
    if o.kind != ObjectKind::Window || o.disabled {
        return None;
    }
    let (side, end) = near_walls(room, o);
    let c = o.clamped(room);
    if c.w >= c.d {
        end
    } else {
        side
    }
}

/// Bottom and top of a window's glass in `room`, m.
pub fn window_z(room: RoomDims, o: &RoomObject) -> (f64, f64) {
    let c = o.clamped(room);
    let ceil = c.min_ceiling_in(room) - GLASS_CEILING_GAP_M;
    let top = c.height().min(ceil).max(0.2);
    let sill = if o.window.sill.is_finite() { o.window.sill } else { WindowSpec::DEFAULT.sill };
    (sill.clamp(0.0, top - MIN_GLASS_M), top)
}

/// 3D box `(lo, hi)` of a window's glass on its wall, or `None` if it is not on a wall.
pub fn window_box(room: RoomDims, o: &RoomObject) -> Option<([f64; 3], [f64; 3])> {
    let wall = window_wall(room, o)?;
    let (z0, z1) = window_z(room, o);
    Some(wall_patch(&o.clamped(room), wall, z0, z1))
}

/// The patch a door or window makes in its wall, or `None` for anything else or one that is not
/// on a wall.
pub fn opening_box(room: RoomDims, o: &RoomObject) -> Option<([f64; 3], [f64; 3])> {
    match o.kind {
        ObjectKind::Door => doorway_box(room, o),
        ObjectKind::Opening => wall_opening_box(room, o),
        ObjectKind::Window => window_box(room, o),
        _ => None,
    }
}

/// Low-frequency absorption a door or window adds to the room at `f_hz`: its own minus that of
/// the wall it replaces (the wall's share is already in the room's damping).
pub fn opening_lf_alpha(o: &RoomObject, f_hz: f64) -> f64 {
    opening_material(o).map_or(0.0, |m| (band_alpha(&m.alpha, f_hz) - band_alpha(&WALLS.alpha, f_hz)).max(0.0))
}

/// The material of a door's doorway or a window's glass, or `None` for anything else.
pub fn opening_material(o: &RoomObject) -> Option<&'static Material> {
    match o.kind {
        ObjectKind::Door => Some(door_material(o)),
        ObjectKind::Opening => Some(&OPEN_DOORWAY),
        ObjectKind::Window => Some(window_material(&o.window)),
        _ => None,
    }
}

/// Effective 3D material of a door, opening, or window of aperture area `open_area_m2`, applying
/// Sabine/Kuttruff [`crate::coupled_space::CoupledSpace`] return-energy scaling to open apertures.
pub fn opening_material_for_area(o: &RoomObject, open_area_m2: f64) -> Option<Material> {
    let mut mat = *opening_material(o)?;
    let is_open_aperture = o.kind == ObjectKind::Opening || (o.kind == ObjectKind::Door && o.open);
    if is_open_aperture && !o.coupled.is_free_space() {
        for (alpha, &freq) in mat.alpha.iter_mut().zip(&BANDS_HZ) {
            let loss = o.coupled.transmission_loss_factor(open_area_m2, freq);
            *alpha = (*alpha * loss).clamp(0.0, 1.0);
        }
        mat.scattering = crate::acoustics::flat(0.50);
    }
    Some(mat)
}

/// Bottom and top of a bay's glass at `(x, y)`, m: from its sill to [`crate::room::Bay::head_gap`]
/// below the ceiling there; `None` without a bay or when that leaves no glass.
pub fn bay_glass_z(room: RoomDims, x: f64, y: f64) -> Option<(f64, f64)> {
    let b = room.bay_for_point(x, y)?;
    let top = room.ceiling_height_at(x, y) - b.head_gap;
    let sill = b.glass.sill.max(0.0);
    (top > sill + 0.05).then_some((sill, top))
}

/// The glass of a bay pane `seg` at the point `p` on it, if `p` is on the glass.
pub fn bay_glass_at(room: RoomDims, seg: WallSegment, p: [f64; 3]) -> Option<&'static Material> {
    if !seg.bay {
        return None;
    }
    let b = room.bay_for_point(p[0], p[1])?;
    let (z0, z1) = bay_glass_z(room, p[0], p[1])?;
    (p[2] >= z0 - 1e-6 && p[2] <= z1 + 1e-6).then(|| window_material(&b.glass))
}

/// Low-frequency absorption of a specific [`crate::room::Bay`]'s glass at `f_hz` above wall alpha.
pub fn bay_lf_alpha(b: &crate::room::Bay, f_hz: f64) -> f64 {
    (band_alpha(&window_material(&b.glass).alpha, f_hz) - band_alpha(&WALLS.alpha, f_hz)).max(0.0)
}

/// What a door or window on a wall adds to the room's absorption over the wall it replaces, per
/// band, as m² of open window (negative where it reflects more than the wall); `None` for
/// anything else or one that is not on a wall.
pub fn opening_absorption(room: RoomDims, o: &RoomObject) -> Option<Bands> {
    let (lo, hi, _) = opening_obb(room, o)?;
    let area = (hi[0] - lo[0]).max(hi[1] - lo[1]) * (hi[2] - lo[2]);
    let mat = opening_material_for_area(o, area)?;
    Some(std::array::from_fn(|b| area * (mat.alpha[b] - WALLS.alpha[b])))
}

/// Whether any active, wall-mounted door in `objects` stands open or any wall opening is active.
pub fn any_open_door(room: RoomDims, objects: &[RoomObject]) -> bool {
    objects.iter().any(|o| {
        ((o.kind == ObjectKind::Door && o.open) || o.kind == ObjectKind::Opening) && is_mounted_opening(room, o)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::planner::Drapes;

    fn door_at(room: RoomDims, x: f64, y: f64, open: bool) -> RoomObject {
        let mut o = RoomObject::new(ObjectKind::Door, x, y);
        o.open = open;
        o.clamped(room)
    }

    #[test]
    fn doorway_is_on_the_wall_the_plan_draws_it_on() {
        let room = RoomDims::new(4.5, 6.0, 2.6);
        let back = door_at(room, 0.45, 6.0 - 0.45, false);
        assert_eq!(door_wall(room, &back), Some(Wall::Back));
        let (lo, hi) = doorway_box(room, &back).unwrap();
        assert!((hi[1] - 6.0).abs() < 1e-9 && hi[1] - lo[1] < 0.05);
        assert!((hi[2] - DOOR_HEIGHT_M).abs() < 1e-9);
        let front = door_at(room, 2.0, 0.45, false);
        assert_eq!(door_wall(room, &front), Some(Wall::Front));
        // In the middle of the room it is not a doorway.
        let middle = door_at(room, 2.0, 3.0, true);
        assert_eq!(door_wall(room, &middle), None);
        assert!(!any_open_door(room, &[middle]));
    }

    #[test]
    fn side_wall_doors_and_corners() {
        let room = RoomDims::new(4.5, 6.0, 2.6);
        // Halfway along the left and right walls.
        let left = door_at(room, 0.45, 3.0, false);
        assert_eq!(door_wall(room, &left), Some(Wall::Left));
        assert!(leaf_on_side_wall(room, &left));
        let (lo, hi) = doorway_box(room, &left).unwrap();
        assert!(lo[0].abs() < 1e-9 && hi[0] - lo[0] < 0.05 && hi[1] - lo[1] > 0.8);
        let right = door_at(room, 4.5 - 0.45, 3.0, false);
        assert_eq!(door_wall(room, &right), Some(Wall::Right));
        assert!((doorway_box(room, &right).unwrap().1[0] - 4.5).abs() < 1e-9);
        // In a corner: the front or back wall unless told the side wall.
        let mut corner = door_at(room, 4.5 - 0.45, 0.45, false);
        assert_eq!(door_wall(room, &corner), Some(Wall::Front));
        corner.side_wall = true;
        assert_eq!(door_wall(room, &corner), Some(Wall::Right));
        // Told the side wall but only flush with the back wall: the back wall.
        let mut back = door_at(room, 2.0, 6.0 - 0.45, false);
        back.side_wall = true;
        assert_eq!(door_wall(room, &back), Some(Wall::Back));
        assert!(!leaf_on_side_wall(room, &back));
        // On no wall, the drawing follows the setting.
        let mut middle = door_at(room, 2.0, 3.0, false);
        assert!(!leaf_on_side_wall(room, &middle));
        middle.side_wall = true;
        assert!(leaf_on_side_wall(room, &middle));
    }

    #[test]
    fn open_side_door_removes_the_first_reflection_there() {
        use crate::planner::{analyze, Layout, LayoutPreset};
        let room = RoomDims::new(4.5, 6.0, 2.6);
        let mut lay = Layout::preset(room, LayoutPreset::Stereo);
        let shut = analyze(&lay);
        let r = *shut.reflections.iter().find(|r| r.wall == Wall::Left).expect("a left-wall reflection");
        // A double door: open, it has no leaf standing in the room to block the path instead.
        let mut door = door_at(room, 0.45, r.y, false);
        door.side_wall = true;
        door.double_door = true;
        lay.objects = vec![door];
        let count = |lay: &Layout| analyze(lay).reflections.iter().filter(|r| r.wall == Wall::Left).count();
        let n_closed = count(&lay);
        lay.objects[0].open = true;
        assert!(in_open_doorway(room, &lay.objects, Wall::Left, 0.0, r.y, 1.0));
        assert!(!in_open_doorway(room, &lay.objects, Wall::Right, 4.5, r.y, 1.0));
        assert!(count(&lay) < n_closed, "{n_closed}");
        // The same anywhere in the distance from the wall that still counts as against it.
        for off in [0.02, 0.034] {
            lay.objects[0].x = off;
            assert_eq!(door_wall(room, &lay.objects[0]), Some(Wall::Left));
            assert!(in_open_doorway(room, &lay.objects, Wall::Left, 0.0, r.y, 1.0), "{off}");
            assert!(count(&lay) < n_closed, "{off}");
        }
    }

    #[test]
    fn the_3d_model_has_no_first_reflection_off_an_open_doorway() {
        use crate::acoustics::{simulate, SimOptions, Surface};
        use crate::planner::{analyze, Layout, LayoutPreset};
        use std::sync::atomic::AtomicBool;

        let room = RoomDims::new(4.5, 6.0, 2.6);
        let mut lay = Layout::preset(room, LayoutPreset::Stereo);
        let r = *analyze(&lay).reflections.iter().find(|r| r.wall == Wall::Left).expect("a left-wall reflection");
        let mut door = door_at(room, 0.45, r.y, false);
        door.double_door = true;
        lay.objects = vec![door];
        let off_the_door = |lay: &Layout| {
            let a = simulate(lay, &SimOptions { rays: 1500, seed: 1 }, &AtomicBool::new(false)).unwrap();
            let found: Vec<&str> = a
                .speakers
                .iter()
                .flat_map(|s| &s.reflections)
                .filter(|r| matches!(r.surface, Surface::Object { index: 0, .. }))
                .map(|r| r.material)
                .collect();
            found
        };
        // Closed, the leaf in the doorway reflects; open, nothing does.
        assert!(off_the_door(&lay).contains(&DOOR.name));
        lay.objects[0].open = true;
        assert!(off_the_door(&lay).is_empty(), "{:?}", off_the_door(&lay));
    }

    #[test]
    fn open_door_absorbs_more_than_closed() {
        let room = RoomDims::new(4.5, 6.0, 2.6);
        let closed = door_at(room, 0.45, 5.55, false);
        let open = door_at(room, 0.45, 5.55, true);
        for f in [40.0, 125.0, 1000.0] {
            assert!(opening_lf_alpha(&open, f) > opening_lf_alpha(&closed, f));
        }
        assert!((opening_lf_alpha(&open, 60.0) - (1.0 - WALLS.alpha[0])).abs() < 1e-9);
        assert!(any_open_door(room, &[open]));
    }

    #[test]
    fn open_door_shortens_bass_decay_and_reverberation() {
        use crate::acoustics::{simulate, SimOptions};
        use crate::planner::{Layout, LayoutPreset};
        use crate::room::ModalModel;
        use std::sync::atomic::AtomicBool;

        let room = RoomDims::new(4.5, 6.0, 2.6);
        let mut lay = Layout::preset(room, LayoutPreset::Stereo);
        let bass_rt = |objects: &[RoomObject]| {
            let mut m = ModalModel::new(room, 320.0, 0.4, 343.2);
            crate::treatment::apply_modal_damping(&mut m, objects);
            crate::treatment::effective_lf_rt60(&m)
        };
        let closed = [door_at(room, 0.45, 5.55, false)];
        let open = [door_at(room, 0.45, 5.55, true)];
        let (rt_bare, rt_closed, rt_open) = (bass_rt(&[]), bass_rt(&closed), bass_rt(&open));
        assert!(rt_closed <= rt_bare + 1e-9 && rt_open < rt_closed, "{rt_bare} {rt_closed} {rt_open}");

        let opts = SimOptions { rays: 1500, seed: 1 };
        let cancel = AtomicBool::new(false);
        lay.objects = closed.to_vec();
        let shut = simulate(&lay, &opts, &cancel).unwrap();
        lay.objects = open.to_vec();
        let ajar = simulate(&lay, &opts, &cancel).unwrap();
        // 1 kHz band: the open doorway absorbs what reaches it.
        assert!(ajar.rt60[3] < shut.rt60[3], "{:?} vs {:?}", ajar.rt60, shut.rt60);
    }

    #[test]
    fn doors_on_the_inner_walls_of_an_l_room() {
        use crate::room::{CutoutCorner, Footprint};
        // The cutout reaches past the middle both ways, so each inner wall is in the half of the
        // room the opposite outer wall is in.
        let room = RoomDims::new(6.0, 8.0, 2.6).with_footprint(Footprint::LShape {
            corner: CutoutCorner::FrontLeft,
            cut_width: 3.5,
            cut_length: 5.0,
        });
        // On the inner wall facing the back (y = 5): a doorway in a front wall, hinged on it.
        let mut d = door_at(room, 1.2, 5.45, true);
        assert_eq!(door_wall(room, &d), Some(Wall::Front));
        assert_eq!(door_hinge(room, &d), (false, false));
        let (lo, hi) = doorway_box(room, &d).unwrap();
        assert!((lo[1] - 5.0).abs() < 1e-9 && hi[1] - lo[1] < 0.05);
        let (lo, hi) = door_leaf_box(room, &d).unwrap();
        assert!((lo[0] - 0.75).abs() < 1e-9 && (lo[1] - 5.0).abs() < 1e-9 && (hi[1] - 5.9).abs() < 1e-9);
        assert!(any_open_door(room, &[d]));
        d.hinge_flip = true;
        assert_eq!(door_hinge(room, &d), (true, false));
        // On the inner wall facing right (x = 3.5): a doorway in a left wall, hinged on it.
        let side = door_at(room, 3.95, 2.0, false);
        assert_eq!(door_wall(room, &side), Some(Wall::Left));
        assert_eq!(door_hinge(room, &side), (false, false));
        assert!((doorway_box(room, &side).unwrap().0[0] - 3.5).abs() < 1e-9);
    }

    #[test]
    fn a_doorway_must_lie_on_one_stretch_of_wall() {
        use crate::room::{CutoutCorner, Footprint};
        // The inner front wall (y = 5) runs from x = 0 to 3.5.
        let room = RoomDims::new(6.0, 8.0, 2.6).with_footprint(Footprint::LShape {
            corner: CutoutCorner::FrontLeft,
            cut_width: 3.5,
            cut_length: 5.0,
        });
        // Past the inner corner (x 3.0 to 3.9): part of the doorway would open onto the floor.
        let past = door_at(room, 3.45, 5.45, true);
        assert_eq!(door_wall(room, &past), None);
        assert_eq!(standing_wall(room, &past), None);
        assert!(doorway_box(room, &past).is_none() && door_leaf_box(room, &past).is_none());
        assert!(!any_open_door(room, &[past]));
        assert!(wall_beyond_doorway(room, &past).is_none());
        // Up to the corner (x 2.6 to 3.5), or 5 mm past it: in the wall. 2 cm past: not.
        let up_to = door_at(room, 3.05, 5.45, false);
        assert_eq!(door_wall(room, &up_to), Some(Wall::Front));
        let (low, high) = wall_beyond_doorway(room, &up_to).unwrap();
        assert!((low - 2.6).abs() < 1e-9 && high.abs() < 1e-9);
        assert_eq!(door_wall(room, &door_at(room, 3.055, 5.45, false)), Some(Wall::Front));
        assert_eq!(door_wall(room, &door_at(room, 3.07, 5.45, false)), None);
        // In the corner of the inner front wall and the left wall (3 m long there), a 3.4 m
        // doorway does not fit the left wall: moved to it, the door keeps its size and place.
        let long = RoomObject::sized(ObjectKind::Door, 0.0, 5.0, 3.4, 0.9);
        assert_eq!(door_wall(room, &long), Some(Wall::Front));
        let turned = turned_in_corner(room, &long).unwrap();
        assert_eq!(turned, RoomObject { side_wall: true, ..long });
        assert_eq!(door_wall(room, &turned), Some(Wall::Left));
        // On the inner side wall (x = 3.5, y 0 to 5), past its end at y = 5: not in the wall.
        assert_eq!(door_wall(room, &door_at(room, 3.95, 4.5, false)), Some(Wall::Left));
        assert_eq!(door_wall(room, &door_at(room, 3.95, 4.9, false)), None);
    }

    #[test]
    fn a_bays_opening_splits_the_wall_it_is_in() {
        use crate::room::{Bay, SlopeWall};
        // The main back wall (y = 7.4) runs from x = 0 to 1.8 and from 4.2 to 6, either side of
        // the bay's opening.
        let room = RoomDims::new(6.0, 8.0, 2.6).with_bay(Some(Bay::new(SlopeWall::Back))).normalized();
        assert!((room.main_box()[3] - 7.4).abs() < 1e-9);
        // x 1.2 to 2.1 runs 0.3 m into the opening: not in the wall.
        let past = door_at(room, 1.65, 6.95, false);
        assert_eq!(door_wall(room, &past), None);
        assert!(wall_beyond_doorway(room, &past).is_none());
        // x 0.9 to 1.8, up to the opening: in the wall, with no wall beyond its right end.
        let beside = door_at(room, 1.35, 6.95, false);
        assert_eq!(door_wall(room, &beside), Some(Wall::Back));
        let (low, high) = wall_beyond_doorway(room, &beside).unwrap();
        assert!((low - 0.9).abs() < 1e-9 && high.abs() < 1e-9);
    }

    #[test]
    fn corners_rotation_and_disabled_doors() {
        let room = RoomDims::new(4.5, 6.0, 2.6);
        assert!(door_in_corner(room, &door_at(room, 0.45, 0.45, false)));
        assert!(door_in_corner(room, &door_at(room, 4.05, 5.55, false)));
        assert!(!door_in_corner(room, &door_at(room, 2.25, 0.45, false)));
        assert!(!door_in_corner(room, &door_at(room, 0.45, 3.0, false)));
        assert!(!door_in_corner(room, &door_at(room, 2.25, 3.0, false)));
        // The wall beyond each end of a corner door's doorway: none at the corner.
        let corner = door_at(room, 0.45, 0.45, false);
        let (low, high) = wall_beyond_doorway(room, &corner).unwrap();
        assert!(low.abs() < 1e-9 && (high - 3.6).abs() < 1e-9);
        let mut side = corner;
        side.side_wall = true;
        let (low, high) = wall_beyond_doorway(room, &side).unwrap();
        assert!(low.abs() < 1e-9 && (high - 5.1).abs() < 1e-9);
        // Moved to the other wall of the corner, a door that is not square keeps its doorway
        // width and its corner.
        let mut wide = RoomObject::sized(ObjectKind::Door, 0.0, 0.0, 1.6, 0.9);
        wide.double_door = true;
        let (lo, hi) = doorway_box(room, &wide).unwrap();
        assert_eq!(door_wall(room, &wide), Some(Wall::Front));
        assert!(lo[0].abs() < 1e-9 && (hi[0] - 1.6).abs() < 1e-9);
        let turned = turned_in_corner(room, &wide).unwrap();
        assert_eq!(door_wall(room, &turned), Some(Wall::Left));
        assert_eq!((turned.x, turned.y, turned.w, turned.d), (0.0, 0.0, 0.9, 1.6));
        let (lo, hi) = doorway_box(room, &turned).unwrap();
        assert!(lo[1].abs() < 1e-9 && (hi[1] - 1.6).abs() < 1e-9);
        assert_eq!(turned_in_corner(room, &turned), Some(wide));
        let far = RoomObject::sized(ObjectKind::Door, 4.5 - 1.6, 6.0 - 0.9, 1.6, 0.9);
        assert_eq!(door_wall(room, &far), Some(Wall::Back));
        let turned = turned_in_corner(room, &far).unwrap();
        assert_eq!(door_wall(room, &turned), Some(Wall::Right));
        assert!((turned.x - 3.6).abs() < 1e-9 && (turned.y - 4.4).abs() < 1e-9);
        assert_eq!((turned.w, turned.d), (0.9, 1.6));
        // A square door only changes wall; away from a corner there is nothing to move.
        assert_eq!(turned_in_corner(room, &corner), Some(side));
        assert_eq!(turned_in_corner(room, &door_at(room, 2.25, 0.45, false)), None);
        assert_eq!(turned_in_corner(room, &door_at(room, 2.25, 3.0, false)), None);
        // Disabled: no doorway, but it still stands against its wall, hinged as before.
        let mut left = door_at(room, 0.45, 4.0, false);
        let hinge = door_hinge(room, &left);
        left.disabled = true;
        assert_eq!(door_wall(room, &left), None);
        assert!(doorway_box(room, &left).is_none());
        assert_eq!(standing_wall(room, &left), Some(Wall::Left));
        assert!(leaf_on_side_wall(room, &left));
        assert_eq!(door_hinge(room, &left), hinge);
    }

    #[test]
    fn hinge_side_and_the_open_leaf() {
        let room = RoomDims::new(4.5, 6.0, 2.6);
        // Front wall, left half: hinged at its left end (the end nearer the corner).
        let mut d = door_at(room, 1.0, 0.45, true);
        assert_eq!(door_hinge(room, &d), (false, false));
        let (lo, hi) = door_leaf_box(room, &d).unwrap();
        assert!((lo[0] - 0.55).abs() < 1e-9 && (hi[0] - lo[0] - LEAF_THICKNESS_M).abs() < 1e-9);
        assert!(lo[1].abs() < 1e-9 && (hi[1] - 0.9).abs() < 1e-9 && (hi[2] - DOOR_HEIGHT_M).abs() < 1e-9);
        // Flipped: hinged at the right end, the leaf with it.
        d.hinge_flip = true;
        assert_eq!(door_hinge(room, &d), (true, false));
        assert!((door_leaf_box(room, &d).unwrap().1[0] - 1.45).abs() < 1e-9);
        // Left wall, back half: the leaf lies across the room at the hinge's end of the doorway.
        let mut side = door_at(room, 0.45, 4.0, true);
        assert_eq!(door_hinge(room, &side), (false, true));
        let (lo, hi) = door_leaf_box(room, &side).unwrap();
        assert!((hi[1] - 4.45).abs() < 1e-9 && lo[0].abs() < 1e-9 && (hi[0] - 0.9).abs() < 1e-9);
        side.hinge_flip = true;
        assert_eq!(door_hinge(room, &side), (false, false));
        // No leaf when closed, for a double door, or off the walls.
        assert!(door_leaf_box(room, &door_at(room, 1.0, 0.45, false)).is_none());
        let mut double = door_at(room, 1.0, 0.45, true);
        double.double_door = true;
        assert!(door_leaf_box(room, &double).is_none());
        assert!(doorway_box(room, &double).is_some() && door_material(&double).alpha[0] == 1.0);
        assert!(door_leaf_box(room, &door_at(room, 2.0, 3.0, true)).is_none());
        // The 3D model and the planner's blocked-path check see the leaf, and only the leaf.
        assert_eq!(crate::acoustics::obstacle_box(room, &d), door_leaf_box(room, &d));
        assert!(crate::acoustics::obstacle_box(room, &double).is_none());
    }

    fn window_at(room: RoomDims, x: f64, y: f64, spec: WindowSpec) -> RoomObject {
        let mut o = RoomObject::new(ObjectKind::Window, x, y);
        o.window = spec;
        o.clamped(room)
    }

    #[test]
    fn window_sits_in_the_wall_it_runs_along() {
        let room = RoomDims::new(4.5, 6.0, 2.6);
        let back = window_at(room, 2.25, 6.0 - 0.05, WindowSpec::DEFAULT);
        assert_eq!(window_wall(room, &back), Some(Wall::Back));
        let (lo, hi) = window_box(room, &back).unwrap();
        assert!((lo[2] - 0.9).abs() < 1e-9 && (hi[2] - 2.1).abs() < 1e-9 && (hi[1] - 6.0).abs() < 1e-9);
        // Turned to run front to back, against the left wall.
        let mut left = back;
        (left.w, left.d, left.x, left.y) = (back.d, back.w, 0.0, 2.0);
        assert_eq!(window_wall(room, &left), Some(Wall::Left));
        // Away from the walls it is not part of one.
        let middle = window_at(room, 2.25, 3.0, WindowSpec::DEFAULT);
        assert_eq!(window_wall(room, &middle), None);
        // A glass door: the sill can be the floor.
        let door = window_at(room, 2.25, 0.05, WindowSpec { sill: 0.0, ..WindowSpec::DEFAULT });
        assert_eq!(window_box(room, &door).unwrap().0[2], 0.0);
    }

    #[test]
    fn windows_on_the_inner_walls_of_an_l_room() {
        use crate::room::{CutoutCorner, Footprint};
        // Each inner wall is in the half of the room the opposite outer wall is in.
        let room = RoomDims::new(6.0, 8.0, 2.6).with_footprint(Footprint::LShape {
            corner: CutoutCorner::FrontLeft,
            cut_width: 3.5,
            cut_length: 5.0,
        });
        let across = window_at(room, 1.75, 5.05, WindowSpec::DEFAULT);
        assert_eq!(window_wall(room, &across), Some(Wall::Front));
        assert!((window_box(room, &across).unwrap().0[1] - 5.0).abs() < 1e-9);
        let mut along = across;
        (along.w, along.d, along.x, along.y) = (across.d, across.w, 3.5, 1.4);
        assert_eq!(window_wall(room, &along), Some(Wall::Left));
        assert!((window_box(room, &along).unwrap().0[0] - 3.5).abs() < 1e-9);
        // Like a doorway, a window must lie on one stretch of wall: x 3.0 to 4.2 runs past the
        // inner corner at x = 3.5, so part of it would be over open floor.
        let past = window_at(room, 3.6, 5.05, WindowSpec::DEFAULT);
        assert_eq!(window_wall(room, &past), None);
        assert!(window_box(room, &past).is_none());
    }

    #[test]
    fn new_windows_in_an_l_room_go_side_by_side_in_walls_facing_the_back() {
        use crate::planner::{Layout, LayoutPreset};
        use crate::room::{CutoutCorner, Footprint};
        // The back wall is 2.5 m long; the rest of the back is an inner wall at y = 5.
        let room = RoomDims::new(6.0, 8.0, 2.6).with_footprint(Footprint::LShape {
            corner: CutoutCorner::BackRight,
            cut_width: 3.5,
            cut_length: 3.0,
        });
        let mut lay = Layout::preset(room, LayoutPreset::Stereo);
        let first = lay.new_object(ObjectKind::Window);
        lay.objects.push(first);
        let second = lay.new_object(ObjectKind::Window);
        assert_eq!(window_wall(room, &first), Some(Wall::Back));
        assert_eq!(window_wall(room, &second), Some(Wall::Back));
        assert!((first.y + first.d - 8.0).abs() < 1e-9 && first.x + first.w <= 2.5 + 1e-9);
        assert!((second.y + second.d - 5.0).abs() < 1e-9 && second.x >= 2.5 - 1e-9);
    }

    #[test]
    fn new_windows_stay_out_of_a_bay_in_the_back_wall() {
        use crate::planner::{Layout, LayoutPreset};
        use crate::room::{Bay, SlopeWall};
        let room = RoomDims::new(6.0, 8.0, 2.6).with_bay(Some(Bay::new(SlopeWall::Back))).normalized();
        let main_back = room.main_box()[3];
        let mut lay = Layout::preset(room, LayoutPreset::Stereo);
        for _ in 0..2 {
            let o = lay.new_object(ObjectKind::Window);
            assert_eq!(window_wall(room, &o), Some(Wall::Back));
            assert!((o.y + o.d - main_back).abs() < 1e-9, "{o:?}");
            lay.objects.push(o);
        }
        assert!((lay.objects[0].x - lay.objects[1].x).abs() > 1.0);

        // Three new windows in a row: each in a wall of the main room (not in a pane of the bay,
        // nor across its opening), and no two in the same place.
        let three = |room: RoomDims, last: Option<RoomObject>| {
            let [mx0, my0, mx1, my1] = room.main_box();
            let mut lay = Layout::preset(room, LayoutPreset::Stereo);
            lay.objects.extend(last);
            let n = lay.objects.len();
            for _ in 0..3 {
                let o = lay.new_object(ObjectKind::Window);
                assert!(window_wall(room, &o).is_some(), "{room:?} {o:?}");
                assert!(
                    o.x >= mx0 - 1e-9 && o.y >= my0 - 1e-9 && o.x + o.w <= mx1 + 1e-9 && o.y + o.d <= my1 + 1e-9,
                    "{room:?} {o:?}"
                );
                assert!(lay.objects.iter().all(|e| (e.x - o.x).abs() > 0.5 || (e.y - o.y).abs() > 0.5), "{o:?}");
                lay.objects.push(o);
            }
            lay.objects.split_off(n)
        };
        let bayed = |width: f64, bay: Bay| RoomDims::new(width, 6.0 + bay.depth, 2.6).with_bay(Some(bay)).normalized();
        let back = Bay::new(SlopeWall::Back);
        // 4.5 m wide: the back wall beside the bay is 1.05 m each side, shorter than the 1.2 m
        // window, so the windows go in the left wall.
        for o in three(bayed(4.5, back), None) {
            assert_eq!(window_wall(bayed(4.5, back), &o), Some(Wall::Left), "{o:?}");
            assert!((o.d - 1.2).abs() < 1e-9 && o.x.abs() < 1e-9);
        }
        // Wide bays with shallow side panes, which face the back of the room.
        three(bayed(4.5, Bay { opening: 3.0, front: 0.6, ..back }), None);
        three(bayed(5.0, Bay { opening: 3.4, front: 1.0, ..back }), None);
        three(bayed(4.4, Bay { opening: 4.0, front: 0.6, ..back }), None);
        // A bay on each wall, also in a room where the back wall has room for the windows.
        for wall in SlopeWall::ALL {
            for main in [3.0, 6.0] {
                let [dw, dl] = crate::room::bay_xy(wall, 0.0, 0.6);
                let room = RoomDims::new(main + dw, main + dl, 2.6).with_bay(Some(Bay::new(wall))).normalized();
                three(room, None);
            }
        }
        // The last window was made 7 m wide, longer than any wall: the new one is narrowed to
        // the longest wall, the 6 m left wall.
        let room = bayed(4.5, back);
        let wide = RoomObject::sized(ObjectKind::Window, 0.0, 0.0, 7.0, 0.1);
        let o =
            Layout { objects: vec![wide], ..Layout::preset(room, LayoutPreset::Stereo) }.new_object(ObjectKind::Window);
        assert_eq!(window_wall(room, &o), Some(Wall::Left));
        assert!((o.d - 6.0).abs() < 1e-9 && o.y.abs() < 1e-9 && o.x.abs() < 1e-9, "{o:?}");
    }

    #[test]
    fn window_materials_follow_glazing_and_drapes() {
        let spec = |double, drapes, drapes_closed| WindowSpec { double, drapes, drapes_closed, sill: 0.9 };
        let single = window_material(&spec(false, Drapes::None, false));
        let double = window_material(&spec(true, Drapes::None, false));
        assert_eq!(single.alpha, crate::acoustics::GLASS_SINGLE);
        assert_eq!(double.alpha, crate::acoustics::GLASS_DOUBLE);
        let heavy_open = window_material(&spec(false, Drapes::Heavy, false));
        let heavy_shut = window_material(&spec(false, Drapes::Heavy, true));
        let light_shut = window_material(&spec(false, Drapes::Light, true));
        for b in 0..6 {
            assert!(single.alpha[b] <= heavy_open.alpha[b] && heavy_open.alpha[b] <= heavy_shut.alpha[b]);
            assert!(light_shut.alpha[b] <= heavy_shut.alpha[b] && heavy_shut.alpha[b] < 1.0);
        }
        // 1 kHz: 1 − (1 − 0.12)(1 − 0.72).
        assert!((heavy_shut.alpha[3] - (1.0 - 0.88 * 0.28)).abs() < 1e-12);
    }

    #[test]
    fn windows_damp_bass_by_glazing_and_drapes_shorten_the_echo() {
        use crate::acoustics::{simulate, SimOptions};
        use crate::planner::{Layout, LayoutPreset};
        use crate::room::ModalModel;
        use std::sync::atomic::AtomicBool;

        let room = RoomDims::new(4.5, 6.0, 2.6);
        let bass_rt = |objects: &[RoomObject]| {
            let mut m = ModalModel::new(room, 320.0, 0.4, 343.2);
            crate::treatment::apply_modal_damping(&mut m, objects);
            crate::treatment::effective_lf_rt60(&m)
        };
        let big = |spec| {
            let mut o = window_at(room, 2.25, 5.95, spec);
            o.w = 3.0;
            o.x = 0.75;
            o
        };
        let single = big(WindowSpec::DEFAULT);
        let double = big(WindowSpec { double: true, ..WindowSpec::DEFAULT });
        assert!(bass_rt(&[single]) < bass_rt(&[double]) - 1e-6);

        let mut lay = Layout::preset(room, LayoutPreset::Stereo);
        let opts = SimOptions { rays: 1500, seed: 1 };
        let cancel = AtomicBool::new(false);
        lay.objects = vec![single];
        let bare = simulate(&lay, &opts, &cancel).unwrap();
        lay.objects = vec![big(WindowSpec { drapes: Drapes::Heavy, drapes_closed: true, ..WindowSpec::DEFAULT })];
        let draped = simulate(&lay, &opts, &cancel).unwrap();
        assert!(draped.rt60[3] < bare.rt60[3], "{:?} vs {:?}", draped.rt60, bare.rt60);
    }

    #[test]
    fn window_absorption_over_the_wall_follows_glazing_and_drapes() {
        let room = RoomDims::new(4.5, 6.0, 2.6);
        let mids = |spec: WindowSpec| {
            let mut o = window_at(room, 2.25, 5.95, spec);
            o.w = 1.5;
            o.x = 1.5;
            let a = opening_absorption(room, &o).unwrap();
            0.5 * (a[2] + a[3])
        };
        let s = WindowSpec::DEFAULT;
        let bare = mids(s);
        let double = mids(WindowSpec { double: true, ..s });
        let light = mids(WindowSpec { drapes: Drapes::Light, drapes_closed: true, ..s });
        let heavy = mids(WindowSpec { drapes: Drapes::Heavy, drapes_closed: true, ..s });
        // Double glazing reflects the mids a little better than the wall; drapes absorb.
        assert!(double < 0.0 && 0.0 < bare && bare < light && light < heavy, "{double} {bare} {light} {heavy}");
        // 1.5 m × 1.2 m of glass: (α_mids − α_wall) × area.
        assert!((bare - 1.8 * (0.15 - 0.045)).abs() < 1e-9);
        // Not on a wall: nothing.
        assert!(opening_absorption(room, &window_at(room, 2.25, 3.0, s)).is_none());
    }

    #[test]
    fn a_new_window_copies_the_last_ones_size_glazing_and_drapes() {
        use crate::planner::{Layout, LayoutPreset};
        let room = RoomDims::new(4.5, 6.0, 2.6);
        let mut lay = Layout::preset(room, LayoutPreset::Stereo);
        let first = lay.new_object(ObjectKind::Window);
        assert!((first.w - 1.2).abs() < 1e-9 && first.window.sill == WindowSpec::DEFAULT.sill);
        // Resized, turned onto a side wall, with drapes.
        let mut side = first;
        (side.w, side.d, side.x, side.y, side.h) = (0.1, 1.5, 0.0, 2.0, 2.2);
        side.window = WindowSpec { sill: 0.4, drapes: Drapes::Heavy, ..WindowSpec::DEFAULT };
        lay.objects.push(side);
        let next = lay.new_object(ObjectKind::Window);
        assert!((next.w - 1.5).abs() < 1e-9 && (next.d - 0.1).abs() < 1e-9);
        assert!((next.h - 2.2).abs() < 1e-9 && (next.window.sill - 0.4).abs() < 1e-9);
        assert_eq!(next.window, side.window);
        assert_eq!(window_wall(room, &next), Some(Wall::Back));
    }

    #[test]
    fn a_new_window_and_a_new_door_keep_off_each_other_in_a_narrow_room() {
        use crate::planner::{Layout, LayoutPreset};
        // Whether the two floor rectangles overlap.
        let overlap = |a: &RoomObject, b: &RoomObject| {
            a.x < b.x + b.w - 1e-9 && b.x < a.x + a.w - 1e-9 && a.y < b.y + b.d - 1e-9 && b.y < a.y + a.d - 1e-9
        };
        // 2.6 m wide: a window in the middle of the back wall would reach into a corner doorway.
        let room = RoomDims::new(2.6, 5.0, 2.6);
        let mut lay = Layout::preset(room, LayoutPreset::Stereo);
        let door = lay.new_object(ObjectKind::Door);
        assert_eq!(door_wall(room, &door), Some(Wall::Back));
        lay.objects.push(door);
        let win = lay.new_object(ObjectKind::Window);
        assert_eq!(window_wall(room, &win), Some(Wall::Back));
        assert!(!overlap(&door, &win), "{door:?} {win:?}");
        // The window first: it takes the middle of the back wall and the door goes elsewhere.
        lay.objects.clear();
        let win = lay.new_object(ObjectKind::Window);
        assert!((win.x + 0.5 * win.w - 1.3).abs() < 1e-9);
        lay.objects.push(win);
        let door = lay.new_object(ObjectKind::Door);
        assert!(door_wall(room, &door).is_some());
        assert!(!overlap(&door, &win), "{door:?} {win:?}");
        // A door whose floor area is deeper than it is wide still keeps the window off its doorway.
        lay.objects = vec![RoomObject::sized(ObjectKind::Door, 0.0, 5.0 - 1.6, 0.9, 1.6)];
        assert_eq!(door_wall(room, &lay.objects[0]), Some(Wall::Back));
        let win = lay.new_object(ObjectKind::Window);
        assert!(!overlap(&lay.objects[0], &win), "{win:?}");
        // In a room wide enough for both, the window stays in the middle of the back wall.
        let room = RoomDims::new(3.4, 5.0, 2.6);
        let mut lay = Layout::preset(room, LayoutPreset::Stereo);
        let door = lay.new_object(ObjectKind::Door);
        lay.objects.push(door);
        let win = lay.new_object(ObjectKind::Window);
        assert!((win.x + 0.5 * win.w - 1.7).abs() < 1e-9 && !overlap(&door, &win));
    }

    #[test]
    fn bay_glass_damps_bass_and_its_drapes_shorten_the_echo() {
        use crate::acoustics::{simulate, SimOptions};
        use crate::planner::{Layout, LayoutPreset};
        use crate::room::{Bay, ModalModel, SlopeWall};
        use std::sync::atomic::AtomicBool;

        let with =
            |glass: WindowSpec| RoomDims::new(4.5, 6.6, 2.5).with_bay(Some(Bay { glass, ..Bay::new(SlopeWall::Back) }));
        let single = with(Bay::new(SlopeWall::Back).glass);
        let double = with(WindowSpec { double: true, ..single.bay.unwrap().glass });
        // Glass from the floor to 30 cm under the ceiling, on the bay's panes only.
        assert_eq!(bay_glass_z(single, 2.25, 6.6), Some((0.0, 2.2)));
        let pane = single.wall_segments().into_iter().find(|s| s.bay).unwrap();
        let (mx, my) = (0.5 * (pane.x0 + pane.x1), 0.5 * (pane.y0 + pane.y1));
        assert!(bay_glass_at(single, pane, [mx, my, 1.0]).is_some());
        assert!(bay_glass_at(single, pane, [mx, my, 2.4]).is_none());
        let bass_rt = |room: RoomDims| {
            let mut m = ModalModel::new(room, 200.0, 0.4, 343.2);
            crate::treatment::apply_modal_damping(&mut m, &[]);
            crate::treatment::effective_lf_rt60(&m)
        };
        let bare = bass_rt(single.with_bay(None));
        assert!(bass_rt(single) < bass_rt(double) - 1e-6, "{} {}", bass_rt(single), bass_rt(double));
        assert!(bass_rt(double) <= bare + 1e-9);

        let opts = SimOptions { rays: 1500, seed: 1 };
        let cancel = AtomicBool::new(false);
        let echo = |room: RoomDims| simulate(&Layout::preset(room, LayoutPreset::Stereo), &opts, &cancel).unwrap();
        let draped = with(WindowSpec { drapes: Drapes::Heavy, drapes_closed: true, ..single.bay.unwrap().glass });
        let (a, b) = (echo(single), echo(draped));
        assert!(b.rt60[3] < a.rt60[3], "{:?} vs {:?}", b.rt60, a.rt60);
    }

    #[test]
    fn a_front_bay_moves_the_contents_with_the_main_room() {
        use crate::planner::{Layout, LayoutPreset, Panel};
        use crate::room::{Bay, SlopeWall};
        let room = RoomDims::new(4.5, 6.0, 2.6);
        let mut lay = Layout::preset(room, LayoutPreset::Stereo);
        lay.objects.push(door_at(room, 0.45, 2.0, false));
        // On the front wall clear of the bay's opening (1.05 m to 3.45 m along it).
        lay.panels.push(Panel { wall: Wall::Front, at: 0.5, width: 0.6, coord: None });
        lay.panels.push(Panel { wall: Wall::Left, at: 3.0, width: 0.6, coord: None });
        let before = lay.clone();
        // A 0.8 m deep bay in the front wall: the room grows to 6.8 m and its main part moves
        // 0.8 m back.
        let bayed = RoomDims::new(4.5, 6.8, 2.6).with_bay(Some(Bay { depth: 0.8, ..Bay::new(SlopeWall::Front) }));
        let [x0, y0, ..] = bayed.main_box();
        assert!((x0, y0) == (0.0, 0.8));
        lay.shift_contents(room, x0, y0);
        lay.room = bayed;
        lay.clamp_into_room();
        assert!((lay.seat.y - before.seat.y - 0.8).abs() < 1e-9 && (lay.seat.x - before.seat.x).abs() < 1e-9);
        for (a, b) in lay.speakers.iter().zip(&before.speakers) {
            assert!((a.pos.y - b.pos.y - 0.8).abs() < 1e-9 && (a.pos.x - b.pos.x).abs() < 1e-9);
        }
        assert!((lay.objects[0].y - before.objects[0].y - 0.8).abs() < 1e-9);
        // The door is still on the left wall and the panels still on their walls.
        assert_eq!(door_wall(lay.room, &lay.objects[0]), Some(Wall::Left));
        assert!((lay.panels[0].wall_coord(lay.room) - 0.8).abs() < 1e-9 && (lay.panels[0].at - 0.5).abs() < 1e-9);
        assert!((lay.panels[1].at - 3.8).abs() < 1e-9 && lay.panels[1].wall_coord(lay.room).abs() < 1e-9);
    }

    #[test]
    fn band_alpha_interpolates_and_holds() {
        let a = [0.1, 0.2, 0.3, 0.4, 0.5, 0.6];
        assert_eq!(band_alpha(&a, 50.0), 0.1);
        assert_eq!(band_alpha(&a, 8000.0), 0.6);
        assert!((band_alpha(&a, 250.0) - 0.2).abs() < 1e-12);
        let mid = band_alpha(&a, (125.0f64 * 250.0).sqrt());
        assert!((mid - 0.15).abs() < 1e-9);
    }
}
