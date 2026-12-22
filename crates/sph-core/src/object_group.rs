//! Several room objects at once: what a group of them is called, which settings all of them
//! have ([`GroupFields`]), setting one of those on every object, and how far they can move
//! together.

use crate::mounting::{air_gap_limit, backing_wall, mounting, Mounting};
use crate::planner::{Layout, ObjectKind, RoomObject, Wall, CEILING_PANEL_THICKNESS_RANGE_M, OBJECT_HEIGHT_RANGE_M};
use crate::room::RoomDims;

/// What the objects of a group are, taken together.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GroupName {
    /// Every one is a 5/10/15 cm panel under the ceiling.
    CeilingPanels,
    /// Every one is a 5/10/15 cm panel on a wall or standing in the room.
    WallPanels,
    /// Every one is of this kind (never a 5/10/15 cm panel).
    Kind(ObjectKind),
    /// Every one is acoustic treatment, of more than one sort.
    TreatmentPieces,
    /// Anything else.
    Items,
}

impl GroupName {
    /// What the objects are called together: "ceiling panels", "sofas", "items".
    pub const fn plural(self) -> &'static str {
        match self {
            GroupName::CeilingPanels => "ceiling panels",
            GroupName::WallPanels => "wall panels",
            GroupName::TreatmentPieces => "treatment pieces",
            GroupName::Items => "items",
            GroupName::Kind(kind) => match kind {
                ObjectKind::Bed => "beds",
                ObjectKind::Desk => "desks",
                ObjectKind::Cabinet => "cabinets",
                ObjectKind::Door => "doors",
                ObjectKind::Opening => "wall openings",
                ObjectKind::Rug => "rugs",
                ObjectKind::Sofa => "sofas",
                ObjectKind::Soffit => "soffit traps",
                ObjectKind::TvConsole => "TV consoles",
                ObjectKind::Tv => "TVs",
                ObjectKind::DiningTable => "dining tables",
                ObjectKind::Chair => "chairs",
                ObjectKind::Bookshelf => "bookshelves",
                ObjectKind::Wall => "walls",
                ObjectKind::Window => "windows",
                ObjectKind::Panel5 | ObjectKind::Panel10 | ObjectKind::Panel15 => "panels",
            },
        }
    }

    /// The title of a group of `count` objects: "4 wall panels".
    pub fn title(self, count: usize) -> String {
        format!("{count} {}", self.plural())
    }

    /// The name for `objects`; [`GroupName::Items`] when there are none.
    pub fn of(objects: &[RoomObject]) -> Self {
        let Some(first) = objects.first() else { return GroupName::Items };
        if objects.iter().all(RoomObject::is_ceiling_panel) {
            GroupName::CeilingPanels
        } else if objects.iter().all(RoomObject::is_wall_panel) {
            GroupName::WallPanels
        } else if objects.iter().all(|o| o.kind.is_treatment()) {
            // Soffits alone are a kind; wall panels with ceiling panels, or panels with soffits,
            // are not.
            if objects.iter().all(|o| o.kind == ObjectKind::Soffit) {
                GroupName::Kind(ObjectKind::Soffit)
            } else {
                GroupName::TreatmentPieces
            }
        } else if objects.iter().all(|o| o.kind == first.kind) {
            GroupName::Kind(first.kind)
        } else {
            GroupName::Items
        }
    }
}

/// The settings every object of a group has, so that one value can go to all of them.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct GroupFields {
    /// Air gap: all are ceiling panels, or all are wall panels mounted on a wall.
    pub air_gap: bool,
    /// Panel type: all are treatment (wall panels, ceiling panels, soffits; any mix).
    pub panel_type: bool,
    /// Thickness as a length: all are ceiling panels.
    pub thickness: bool,
    /// The choice of 5, 10 or 15 cm: all are wall panels.
    pub thickness_choice: bool,
    /// Width, and depth or length ([`GroupFields::size_is_length`]): all are of one kind and
    /// mounted the same way, and wall panels all have their thin side across the room or all
    /// have it along the room.
    pub size: bool,
    /// The second size is a ceiling panel's length rather than a depth.
    pub size_is_length: bool,
    /// Height: all are of one kind that has a height to set, and none is under the ceiling.
    pub height: bool,
    /// Arrange as grid: all are ceiling panels.
    pub grid: bool,
}

impl GroupFields {
    /// The settings all of `objects` have in `room`; none for fewer than two objects.
    pub fn of(room: RoomDims, objects: &[RoomObject]) -> Self {
        let Some(first) = objects.first().filter(|_| objects.len() >= 2) else { return Self::default() };
        let all_ceiling = objects.iter().all(RoomObject::is_ceiling_panel);
        let all_wall = objects.iter().all(RoomObject::is_wall_panel);
        let same = objects.iter().all(|o| {
            o.kind == first.kind
                && o.is_ceiling_panel() == first.is_ceiling_panel()
                && o.is_ceiling_soffit() == first.is_ceiling_soffit()
        });
        // A wall panel's width is its thickness on a side wall and its length on the front or the
        // back wall: one width for both would make one of them a different panel.
        let same_way = !all_wall || objects.iter().all(|o| (o.w <= o.d) == (first.w <= first.d));
        Self {
            air_gap: all_ceiling || (all_wall && objects.iter().all(|o| backing_wall(room, o).is_some())),
            panel_type: objects.iter().all(|o| o.kind.is_treatment()),
            thickness: all_ceiling,
            thickness_choice: all_wall,
            size: same && same_way,
            size_is_length: same && all_ceiling,
            height: same && has_height_field(first),
            grid: all_ceiling,
        }
    }
}

/// A group of two or more objects of a layout ([`Layout::object_group`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ObjectGroup {
    pub name: GroupName,
    pub count: usize,
    pub fields: GroupFields,
    /// Every one of them is disabled.
    pub all_disabled: bool,
}

impl ObjectGroup {
    /// The group's title: "4 wall panels", "3 items".
    pub fn title(&self) -> String {
        self.name.title(self.count)
    }
}

/// Whether the object has a height to set: its kind has one and it is not under the ceiling.
pub fn has_height_field(o: &RoomObject) -> bool {
    o.kind.has_height() && !o.is_ceiling_panel()
}

/// The air gap of a wall panel or ceiling panel in effect in `room`, m (a tight room or a low
/// ceiling can make it smaller than the one set).
pub fn shown_air_gap(room: RoomDims, o: &RoomObject) -> f64 {
    mounting(room, o).gap
}

/// The height of `o` as a field shows it, m: for a window the top of its glass, for a wall
/// panel its own height as it hangs (a low ceiling can shorten both), else its height.
pub fn shown_height(room: RoomDims, o: &RoomObject) -> f64 {
    shown_height_mounted(room, o, None)
}

/// [`shown_height`] for an object whose mounting `m` ([`mounting`]) may already be worked out
/// (`None`: it is worked out here if it is needed).
pub fn shown_height_mounted(room: RoomDims, o: &RoomObject, m: Option<&Mounting>) -> f64 {
    if o.kind == ObjectKind::Window {
        crate::openings::window_z(room, o).1
    } else if o.kind == ObjectKind::Door {
        crate::openings::door_top(room, &o.clamped(room))
    } else if o.kind == ObjectKind::Opening {
        crate::openings::opening_top(room, &o.clamped(room))
    } else if o.kind == ObjectKind::Tv {
        o.tv_z(room).1
    } else if o.kind == ObjectKind::Wall {
        o.wall_height(room)
    } else if o.has_bottom_height() {
        let (lo, hi) = m.map_or_else(|| mounting(room, o).panel_z(), Mounting::panel_z);
        hi - lo
    } else if o.is_ceiling_soffit() {
        let (lo, hi) = m.map_or_else(|| mounting(room, o).panel_z(), Mounting::panel_z);
        hi - lo
    } else {
        o.height()
    }
}

/// The object `o` with the air gap `gap_m`, m, brought into what its wall or the ceiling above
/// it leaves space for in `room` ([`air_gap_limit`]); `None` when that is the gap in effect
/// now, which its field already shows ([`shown_air_gap`]). The rule for one object, used by its
/// own card and by a group ([`Layout::set_group_air_gap`]).
pub fn with_air_gap(room: RoomDims, o: &RoomObject, gap_m: f64) -> Option<RoomObject> {
    if !gap_m.is_finite() {
        return None;
    }
    let gap = gap_m.clamp(0.0, air_gap_limit(room, o));
    if (gap - shown_air_gap(room, o)).abs() < 1e-9 {
        return None;
    }
    Some(RoomObject { air_gap: (gap > 0.0).then_some(gap), ..*o })
}

/// The object `o` made `h` high, m, kept in its limits ([`height_limits`]); `None` when it has
/// no height to set or that is the height its field already shows ([`shown_height`]). A wall
/// panel hung at a set height keeps its bottom edge unless its top would then reach the
/// ceiling. The rule for one object, used by its own card and by a group
/// ([`Layout::set_group_height`]).
pub fn with_height(room: RoomDims, o: &RoomObject, h: f64) -> Option<RoomObject> {
    if !h.is_finite() {
        return None;
    }
    let (lo, hi) = height_limits(room, o)?;
    let next_h = h.clamp(lo, hi);
    if (next_h - shown_height(room, o)).abs() < 1e-9 {
        return None;
    }
    let stored = if o.kind == ObjectKind::Wall && (next_h - hi).abs() < 1e-4 { 0.0 } else { next_h };
    Some(RoomObject { h: stored, ..*o }.with_bottom_under_ceiling(room))
}

/// Lowest and highest height `o` can be given in `room`, m: the top of a window's glass and of a
/// wall panel stay 2 cm under the ceiling. `None` for an object with no height to set.
pub fn height_limits(room: RoomDims, o: &RoomObject) -> Option<(f64, f64)> {
    if !has_height_field(o) {
        return None;
    }
    let (base_lo, hi) = OBJECT_HEIGHT_RANGE_M;
    let c = o.clamped(room);
    let (x0, y0, x1, y1) = if c.is_wall_panel() {
        let (lo3, hi3) = mounting(room, &c).solid;
        (lo3[0], lo3[1], hi3[0], hi3[1])
    } else {
        (c.x, c.y, c.x + c.w, c.y + c.d)
    };
    let ceiling = room.min_ceiling_over_rect(x0, y0, x1, y1);
    let lo = if matches!(c.kind, ObjectKind::Window | ObjectKind::Tv) {
        base_lo.max(crate::planner::MIN_TV_HEIGHT_M)
    } else {
        base_lo
    };
    if c.kind == ObjectKind::Wall {
        return Some((base_lo, ceiling.max(base_lo)));
    }
    let max_h = if matches!(c.kind, ObjectKind::Window | ObjectKind::Door | ObjectKind::Tv) {
        ceiling - crate::openings::GLASS_CEILING_GAP_M
    } else if c.has_bottom_height() {
        crate::treatment::ceiling_limit(ceiling)
    } else {
        ceiling
    };
    Some((lo, hi.min(max_h).max(lo)))
}

/// Smallest and largest a side of `o` can be along the room's width and along its length, m:
/// `(min, max width, max depth)`.
pub fn size_limits(room: RoomDims, o: &RoomObject) -> (f64, f64, f64) {
    let min = if o.is_wall_panel() || o.kind == ObjectKind::Tv {
        0.02
    } else if o.kind == ObjectKind::Wall {
        0.05
    } else {
        0.1
    };
    (min, room.width, room.length)
}

/// The part of the move `(dx, dy)`, m, that all of `objects` can make together inside `room`:
/// it stops where the first of them reaches a wall, so they keep their places among themselves.
/// An axis along which they do not all fit gets no move.
pub fn shared_offset<'a>(
    room: RoomDims,
    objects: impl IntoIterator<Item = &'a RoomObject>,
    dx: f64,
    dy: f64,
) -> (f64, f64) {
    shared_offset_held(room, objects.into_iter().map(|o| (o, (false, false))), dx, dy)
}

/// [`shared_offset`] for objects of which some are held on an axis (`(across the room, along
/// the room)`): a held object does not move on that axis, so it does not stop the others on it.
///
/// In a room with a cutout or a bay the move is first kept inside the room's width and length
/// and then, if an object would cross an inner wall, shortened along its line until every
/// object stays where it is put ([`RoomDims::clamp_rect`]); from there each axis goes on by
/// itself as far as it can, so a group can slide along a wall. The shortened move is found by
/// halving, to well under a millimetre.
pub fn shared_offset_held<'a>(
    room: RoomDims,
    objects: impl IntoIterator<Item = (&'a RoomObject, (bool, bool))>,
    dx: f64,
    dy: f64,
) -> (f64, f64) {
    if !dx.is_finite() || !dy.is_finite() {
        return (0.0, 0.0);
    }
    let objects: Vec<(&RoomObject, (bool, bool))> = objects.into_iter().collect();
    let mut reach = [f64::NEG_INFINITY, f64::NEG_INFINITY, f64::INFINITY, f64::INFINITY];
    for &(o, (held_x, held_y)) in &objects {
        if !held_x {
            reach[0] = reach[0].max(-o.x);
            reach[2] = reach[2].min(room.width - o.x - o.w);
        }
        if !held_y {
            reach[1] = reach[1].max(-o.y);
            reach[3] = reach[3].min(room.length - o.y - o.d);
        }
    }
    let within = |v: f64, lo: f64, hi: f64| if lo <= hi { v.clamp(lo, hi) } else { 0.0 };
    let (dx, dy) = (within(dx, reach[0], reach[2]), within(dy, reach[1], reach[3]));
    if room.is_rectangular() {
        return (dx, dy);
    }
    let stays = |o: &RoomObject, (held_x, held_y): (bool, bool), mx: f64, my: f64| {
        let (x, y) = (if held_x { o.x } else { o.x + mx }, if held_y { o.y } else { o.y + my });
        let (cx, cy, cw, cd) = room.clamp_rect(x, y, o.w, o.d);
        (cx - x).abs() < 1e-9 && (cy - y).abs() < 1e-9 && (cw - o.w).abs() < 1e-9 && (cd - o.d).abs() < 1e-9
    };
    // An object that is not inside the room where it is now stops nothing.
    let inside: Vec<_> = objects.into_iter().filter(|&(o, held)| stays(o, held, 0.0, 0.0)).collect();
    let fits = |mx: f64, my: f64| inside.iter().all(|&(o, held)| stays(o, held, mx, my));
    if fits(dx, dy) {
        return (dx, dy);
    }
    // The largest part `t` of a move from `at(0)` (which fits) to `at(1)` that still fits.
    let furthest = |at: &dyn Fn(f64) -> (f64, f64)| {
        let (mut lo, mut hi) = (0.0, 1.0);
        for _ in 0..40 {
            let mid = 0.5 * (lo + hi);
            let (mx, my) = at(mid);
            if fits(mx, my) {
                lo = mid;
            } else {
                hi = mid;
            }
        }
        lo
    };
    let t = furthest(&|t| (t * dx, t * dy));
    let (sx, sy) = (t * dx, t * dy);
    let mx = if fits(dx, sy) { dx } else { sx + furthest(&|u| (sx + u * (dx - sx), sy)) * (dx - sx) };
    let my = if fits(mx, dy) { dy } else { sy + furthest(&|u| (mx, sy + u * (dy - sy))) * (dy - sy) };
    (mx, my)
}

/// The object `o` made `w` wide and `d` deep, m (`None`: as it is), each kept in its limits
/// ([`size_limits`]) and inside `room`. Its left and front edges stay where they are unless it
/// would then leave the room; a wall panel on the right or the back wall keeps the edge on its
/// wall instead, so it stays mounted. A wall panel's kind goes by its thinner side; a ceiling
/// panel keeps its kind.
pub fn resized(room: RoomDims, o: &RoomObject, w: Option<f64>, d: Option<f64>) -> RoomObject {
    let (min, max_w, max_d) = size_limits(room, o);
    let nw = w.map_or(o.w, |w| w.clamp(min, max_w.max(min)));
    let nd = d.map_or(o.d, |d| d.clamp(min, max_d.max(min)));
    let wall = if o.is_wall_panel() { backing_wall(room, o) } else { None };
    // With a size unchanged the panel stays exactly where it is on that axis.
    let x = if wall == Some(Wall::Right) && nw != o.w { o.x + o.w - nw } else { o.x };
    let y = if wall == Some(Wall::Back) && nd != o.d { o.y + o.d - nd } else { o.y };
    let next = RoomObject { kind: o.kind_for_footprint(nw, nd), x, y, w: nw, d: nd, ..*o }.clamped(room);
    // A panel hung at a set height whose new size puts it under a lower ceiling hangs lower.
    if (next.w, next.d) != (o.w, o.d) {
        next.with_bottom_under_ceiling(room)
    } else {
        next
    }
}

impl Layout {
    /// The objects at `indices`, in that order; `None` when an index is out of range or
    /// repeated.
    pub(crate) fn objects_at(&self, indices: &[usize]) -> Option<Vec<RoomObject>> {
        let mut seen = vec![false; self.objects.len()];
        let mut out = Vec::with_capacity(indices.len());
        for &k in indices {
            match seen.get_mut(k) {
                Some(s) if !*s => *s = true,
                _ => return None,
            }
            out.push(self.objects[k]);
        }
        Some(out)
    }

    /// The group the objects at `indices` of [`Layout::objects`] make; `None` for fewer than two
    /// of them and when an index is out of range or repeated.
    pub fn object_group(&self, indices: &[usize]) -> Option<ObjectGroup> {
        let objects = self.objects_at(indices).filter(|o| o.len() >= 2)?;
        Some(ObjectGroup {
            name: GroupName::of(&objects),
            count: objects.len(),
            fields: GroupFields::of(self.room, &objects),
            all_disabled: objects.iter().all(|o| o.disabled),
        })
    }

    /// Give every object of the group at `indices` the air gap `gap_m`, each up to the largest
    /// its wall or the ceiling above it leaves space for. Returns whether anything changed;
    /// nothing changes when the group has no air gap to set ([`GroupFields::air_gap`]) or
    /// `gap_m` is not a number.
    pub fn set_group_air_gap(&mut self, indices: &[usize], gap_m: f64) -> bool {
        if !gap_m.is_finite() || !self.object_group(indices).is_some_and(|g| g.fields.air_gap) {
            return false;
        }
        let room = self.room;
        let mut any = false;
        for &k in indices {
            if let Some(next) = with_air_gap(room, &self.objects[k], gap_m) {
                self.objects[k] = next;
                any = true;
            }
        }
        any
    }

    /// Give every object of the group at `indices` the panel type `id` (`None`: the built-in
    /// values of its kind). Returns whether anything changed; nothing changes when one of them
    /// is not treatment ([`GroupFields::panel_type`]) or the layout has no such type.
    pub fn set_group_panel_type(&mut self, indices: &[usize], id: Option<u32>) -> bool {
        let known = id.is_none_or(|id| self.panel_type(id).is_some());
        if !known || !self.object_group(indices).is_some_and(|g| g.fields.panel_type) {
            return false;
        }
        let mut any = false;
        for &k in indices {
            any |= self.objects[k].panel_type != id;
            self.set_object_panel_type(k, id);
        }
        any
    }

    /// Make every ceiling panel of the group at `indices` `thickness_m` thick, kept in
    /// [`CEILING_PANEL_THICKNESS_RANGE_M`]; `imperial` says how the value was typed
    /// ([`RoomObject::with_typed_thickness_in`]). Returns whether anything changed; nothing
    /// changes when one of them is not a ceiling panel or `thickness_m` is not a number.
    pub fn set_group_thickness(&mut self, indices: &[usize], thickness_m: f64, imperial: bool) -> bool {
        if !thickness_m.is_finite() || !self.object_group(indices).is_some_and(|g| g.fields.thickness) {
            return false;
        }
        let (lo, hi) = CEILING_PANEL_THICKNESS_RANGE_M;
        let room = self.room;
        let mut any = false;
        for &k in indices {
            let o = self.objects[k];
            let next = o.with_typed_thickness_in(thickness_m.clamp(lo, hi), imperial).clamped(room);
            self.objects[k] = next;
            any |= next != o;
        }
        any
    }

    /// Give every object of the group at `indices` the width `w` and the depth `d`, m (`None`:
    /// keep its own), each as [`resized`] makes it. Returns whether anything changed; nothing
    /// changes when the group has no size to set ([`GroupFields::size`]) or a size is not a
    /// number.
    pub fn set_group_size(&mut self, indices: &[usize], w: Option<f64>, d: Option<f64>) -> bool {
        let numbers = w.is_none_or(f64::is_finite) && d.is_none_or(f64::is_finite);
        if !numbers || !self.object_group(indices).is_some_and(|g| g.fields.size) {
            return false;
        }
        let room = self.room;
        let mut any = false;
        for &k in indices {
            let o = self.objects[k];
            let next = resized(room, &o, w, d);
            self.objects[k] = next;
            any |= next != o;
        }
        any
    }

    /// Give every object of the group at `indices` the height `h`, m, each kept in its limits
    /// ([`height_limits`]). A wall panel hung at a set height keeps its bottom edge unless its
    /// top would then reach the ceiling. Returns whether anything changed; nothing changes when
    /// the group has no height to set ([`GroupFields::height`]) or `h` is not a number.
    pub fn set_group_height(&mut self, indices: &[usize], h: f64) -> bool {
        if !h.is_finite() || !self.object_group(indices).is_some_and(|g| g.fields.height) {
            return false;
        }
        let room = self.room;
        let mut any = false;
        for &k in indices {
            if let Some(next) = with_height(room, &self.objects[k], h) {
                self.objects[k] = next;
                any = true;
            }
        }
        any
    }
}

#[cfg(test)]
#[path = "object_group_tests.rs"]
mod tests;
