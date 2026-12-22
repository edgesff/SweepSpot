//! Room planner objects (furniture, rugs, doors, openings, acoustic treatment), mount modes, and
//! room-clamping invariants.

use super::planner_names::is_zero_u32;
pub use super::planner_objects_props::{Drapes, Panel, SeatStyle, WindowSpec, PANEL_WIDTH_M};
use crate::room::RoomDims;
use serde::{Deserialize, Serialize};

/// Furniture, rugs, doors, wall openings, and acoustic treatment components in the room.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ObjectKind {
    Bed,
    Desk,
    /// A sideboard, TV stand, wardrobe…
    Cabinet,
    /// A door and the floor its swing needs.
    Door,
    /// A rug: things can stand on it; it softens floor reflections that land on it.
    Rug,
    /// A sofa or armchair: the seat may be on it, speakers keep off it.
    Sofa,
    /// Corner / boundary soffit bass trap (~42 × 42 cm vertical, or ceiling–wall horizontal).
    Soffit,
    /// Standard 5 cm (2") porous acoustic wall panel (60 × 5 × 120 cm).
    Panel5,
    /// Standard 10 cm (4") broadband porous acoustic panel (60 × 10 × 120 cm).
    Panel10,
    /// Deep 15 cm (6") broadband / upper-bass porous acoustic panel (60 × 15 × 120 cm).
    Panel15,
    /// A window in a wall: glass, maybe with drapes ([`WindowSpec`], [`crate::openings`]).
    Window,
    /// A low media unit / TV console under or near the screen; speakers can sit on top.
    TvConsole,
    /// A flat-screen TV: thin, elevated hard reflective screen (glass/acrylic) at ear/tweeter height.
    Tv,
    /// Open doorway / pass-through wall opening to another room (no physical door leaf or swing).
    Opening,
    /// A dining table: wooden top on four legs, open underneath; speakers can sit on top.
    DiningTable,
    /// An upholstered or dining chair: seat may sit on it, speakers keep off it.
    Chair,
    /// An open bookshelf / bookcase loaded with books: scatters mids/treble more than a smooth cabinet.
    Bookshelf,
    /// An interior / partition wall (full floor-to-ceiling height by default, or lower for a half-wall).
    Wall,
}

impl ObjectKind {
    pub const ALL: [ObjectKind; 18] = [
        ObjectKind::Bed,
        ObjectKind::Desk,
        ObjectKind::Cabinet,
        ObjectKind::Door,
        ObjectKind::Rug,
        ObjectKind::Sofa,
        ObjectKind::Soffit,
        ObjectKind::Panel5,
        ObjectKind::Panel10,
        ObjectKind::Panel15,
        ObjectKind::Window,
        ObjectKind::TvConsole,
        ObjectKind::Tv,
        ObjectKind::Opening,
        ObjectKind::DiningTable,
        ObjectKind::Chair,
        ObjectKind::Bookshelf,
        ObjectKind::Wall,
    ];

    /// Display name in the current [length units](crate::units): "5 cm panel" or "2″ panel".
    pub fn name(self) -> &'static str {
        self.name_in(crate::units::imperial())
    }

    /// Display name in metric (`false`) or imperial (`true`) units. Panels are named by their
    /// nominal thickness, which is sold as 5/10/15 cm or 2/4/6 inches.
    pub const fn name_in(self, imperial: bool) -> &'static str {
        match (self, imperial) {
            (ObjectKind::Bed, _) => "Bed",
            (ObjectKind::Desk, _) => "Desk",
            (ObjectKind::Cabinet, _) => "Cabinet",
            (ObjectKind::Door, _) => "Door",
            (ObjectKind::Opening, _) => "Wall opening",
            (ObjectKind::Window, _) => "Window",
            (ObjectKind::TvConsole, _) => "TV console",
            (ObjectKind::Tv, _) => "TV",
            (ObjectKind::DiningTable, _) => "Dining table",
            (ObjectKind::Chair, _) => "Chair",
            (ObjectKind::Bookshelf, _) => "Bookshelf",
            (ObjectKind::Wall, _) => "Wall",
            (ObjectKind::Rug, _) => "Rug",
            (ObjectKind::Sofa, _) => "Sofa",
            (ObjectKind::Soffit, _) => "Soffit trap",
            (ObjectKind::Panel5, false) => "5 cm panel",
            (ObjectKind::Panel10, false) => "10 cm panel",
            (ObjectKind::Panel15, false) => "15 cm panel",
            (ObjectKind::Panel5, true) => "2″ panel",
            (ObjectKind::Panel10, true) => "4″ panel",
            (ObjectKind::Panel15, true) => "6″ panel",
        }
    }

    /// Compact label drawn on the floor plan icon, in the current length units.
    pub fn short_label(self) -> &'static str {
        self.short_label_in(crate::units::imperial())
    }

    /// Compact floor plan label in metric (`false`) or imperial (`true`) units.
    pub const fn short_label_in(self, imperial: bool) -> &'static str {
        match (self, imperial) {
            (ObjectKind::Soffit, _) => "Soffit",
            (ObjectKind::Opening, _) => "Opening",
            (ObjectKind::DiningTable, _) => "Table",
            (ObjectKind::Panel5, false) => "5 cm",
            (ObjectKind::Panel10, false) => "10 cm",
            (ObjectKind::Panel15, false) => "15 cm",
            (ObjectKind::Panel5, true) => "2″",
            (ObjectKind::Panel10, true) => "4″",
            (ObjectKind::Panel15, true) => "6″",
            _ => self.name_in(imperial),
        }
    }

    /// Whether this object is an acoustic treatment component (bass trap or absorber panel).
    pub const fn is_treatment(self) -> bool {
        matches!(self, ObjectKind::Soffit | ObjectKind::Panel5 | ObjectKind::Panel10 | ObjectKind::Panel15)
    }

    /// Whether this object is a wall-hung porous absorber panel (5/10/15 cm).
    pub const fn is_wall_panel(self) -> bool {
        matches!(self, ObjectKind::Panel5 | ObjectKind::Panel10 | ObjectKind::Panel15)
    }

    /// Whether it is part of a wall when flush with one: a door, a wall opening, or a window.
    pub const fn is_opening(self) -> bool {
        matches!(self, ObjectKind::Door | ObjectKind::Window | ObjectKind::Opening)
    }

    /// Nominal thickness of a 5/10/15 cm panel, m; `None` for every other kind.
    pub const fn nominal_thickness_m(self) -> Option<f64> {
        match self {
            ObjectKind::Panel5 => Some(0.05),
            ObjectKind::Panel10 => Some(0.10),
            ObjectKind::Panel15 => Some(0.15),
            _ => None,
        }
    }

    /// Closest wall-panel acoustic preset for a physical panel thickness in metres.
    pub fn wall_panel_for_thickness(thick_m: f64) -> Self {
        if thick_m < 0.075 {
            ObjectKind::Panel5
        } else if thick_m < 0.125 {
            ObjectKind::Panel10
        } else {
            ObjectKind::Panel15
        }
    }

    /// Typical size (along the room's width, along its length), m.
    pub const fn default_size(self) -> (f64, f64) {
        match self {
            ObjectKind::Bed => (1.6, 2.0),
            ObjectKind::Desk => (1.2, 0.6),
            ObjectKind::Cabinet => (1.0, 0.45),
            ObjectKind::Door => (0.9, 0.9),
            ObjectKind::Opening => (1.2, 0.10),
            ObjectKind::Rug => (2.0, 1.4),
            ObjectKind::Sofa => (2.0, 0.9),
            ObjectKind::Soffit => (0.42, 0.42),
            ObjectKind::Panel5 => (0.60, 0.05),
            ObjectKind::Panel10 => (0.60, 0.10),
            ObjectKind::Panel15 => (0.60, 0.15),
            ObjectKind::Window => (1.2, 0.10),
            ObjectKind::TvConsole => (1.60, 0.45),
            ObjectKind::Tv => (1.45, 0.08),
            ObjectKind::DiningTable => (1.80, 0.90),
            ObjectKind::Chair => (0.55, 0.55),
            ObjectKind::Bookshelf => (0.90, 0.32),
            ObjectKind::Wall => (1.50, 0.12),
        }
    }

    /// Typical height (its top above the floor), m. For a window, the top of the glass; for a TV,
    /// the top of the screen; for a door or wall opening, the top of the opening.
    pub const fn default_height(self) -> f64 {
        match self {
            ObjectKind::Bed => 0.55,
            ObjectKind::Desk => 0.75,
            ObjectKind::Cabinet => 0.9,
            ObjectKind::Door | ObjectKind::Opening => crate::openings::DOOR_HEIGHT_M,
            ObjectKind::Rug => 0.01,
            ObjectKind::Sofa => 0.85,
            ObjectKind::Soffit => 2.40,
            ObjectKind::Panel5 | ObjectKind::Panel10 | ObjectKind::Panel15 => 1.20,
            ObjectKind::Window => 2.10,
            ObjectKind::TvConsole => 0.50,
            ObjectKind::Tv => 1.47,
            ObjectKind::DiningTable => 0.75,
            ObjectKind::Chair => 0.90,
            ObjectKind::Bookshelf => 1.80,
            ObjectKind::Wall => 2.60,
        }
    }

    /// Whether its height can be set (everything except a flat rug).
    pub const fn has_height(self) -> bool {
        !matches!(self, ObjectKind::Rug)
    }

    /// Whether speakers must stay off it (everything except a rug, window, or wall opening).
    pub const fn blocks(self) -> bool {
        !matches!(self, ObjectKind::Rug | ObjectKind::Window | ObjectKind::Opening)
    }

    /// Whether the seat must stay off it (rugs, sofas, chairs, windows, and openings don't block).
    pub const fn blocks_seat(self) -> bool {
        !matches!(
            self,
            ObjectKind::Rug | ObjectKind::Sofa | ObjectKind::Chair | ObjectKind::Window | ObjectKind::Opening
        )
    }

    /// Whether a speaker may rest on top of this object when its assembly bottom sits at or above
    /// the object's top surface.
    pub const fn supports_speaker(self) -> bool {
        matches!(
            self,
            ObjectKind::Desk
                | ObjectKind::Cabinet
                | ObjectKind::TvConsole
                | ObjectKind::DiningTable
                | ObjectKind::Bookshelf
        )
    }
}

/// Where a 5/10/15 cm panel or soffit trap is mounted ([`RoomObject::mount`]).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Mount {
    /// On a wall, in a vertical wall–wall corner, or standing in the room.
    #[default]
    Wall,
    /// Under the ceiling, lying flat (5/10/15 cm panels only).
    Ceiling,
    /// Horizontal soffit bass trap running along a ceiling–wall corner (soffit traps only).
    CeilingCorner,
}

impl Mount {
    pub const fn is_wall(&self) -> bool {
        matches!(self, Mount::Wall)
    }
}

/// A rectangular object on the floor, edges parallel to the walls.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct RoomObject {
    pub kind: ObjectKind,
    /// Left edge (distance from the left wall), m.
    pub x: f64,
    /// Front edge (distance from the front wall), m.
    pub y: f64,
    /// Size along the room's width, m.
    pub w: f64,
    /// Size along the room's length, m.
    pub d: f64,
    /// Height of its top above the floor, m; for a wall panel or soffit trap, its own height
    /// (for a ceiling–wall soffit trap, how far it drops down from the ceiling). `0` = default.
    #[serde(default)]
    pub h: f64,
    /// Height of a wall panel's or vertical soffit trap's bottom edge above the floor, m; `None`
    /// = default (centred near ear level for wall panels, floor `0` for soffit traps).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bottom: Option<f64>,
    /// Air space between a wall panel and the wall (or above a ceiling panel), m; `None` = flush.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub air_gap: Option<f64>,
    /// Mount location for panels (`Wall`/`Ceiling`) and soffit traps (`Wall`/`CeilingCorner`).
    #[serde(default, skip_serializing_if = "Mount::is_wall")]
    pub mount: Mount,
    /// Thickness override of a ceiling panel, m ([`CEILING_PANEL_THICKNESS_RANGE_M`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thickness: Option<f64>,
    /// Optional custom panel type ID ([`crate::panel_type::PanelType::id`]).
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "crate::panel_type::saved_reference")]
    pub panel_type: Option<u32>,
    /// Temporarily disabled (greyed out; ignored by Auto-place, maps, reflections, and 3D).
    #[serde(default)]
    pub disabled: bool,
    /// Auto-place leaves an acoustic panel where it is.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub pinned: bool,
    /// A door stands open ([`crate::openings`]).
    #[serde(default)]
    pub open: bool,
    /// A door in a corner is in the side wall rather than the front or back wall.
    #[serde(default)]
    pub side_wall: bool,
    /// A pair of doors meeting in the middle of the doorway.
    #[serde(default)]
    pub double_door: bool,
    /// A single door is hinged at the far end of its doorway.
    #[serde(default)]
    pub hinge_flip: bool,
    /// A window's glazing and drapes.
    #[serde(default)]
    pub window: WindowSpec,
    /// Orientation in 90° clockwise steps (`0` = +Y, `1` = −X, `2` = −Y, `3` = +X).
    #[serde(default, skip_serializing_if = "is_zero_u8")]
    pub facing: u8,
    /// Bottom elevation above the floor for elevated objects such as [`ObjectKind::Tv`], m.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mount_z: Option<f64>,
    /// Compact key into [`super::Layout::names`] for a user-assigned custom name (`0` = unnamed).
    #[serde(default, skip_serializing_if = "is_zero_u32")]
    pub name_id: u32,
}

fn is_zero_u8(v: &u8) -> bool {
    *v == 0
}

/// The largest air gap a wall panel can have behind it, m ([`RoomObject::air_gap`]).
pub const AIR_GAP_MAX_M: f64 = 0.30;
/// Thinnest and thickest a ceiling panel can be, m ([`RoomObject::thickness`]).
pub const CEILING_PANEL_THICKNESS_RANGE_M: (f64, f64) = (0.02, 0.30);
/// Face of a new ceiling panel, m: short side, long side.
pub const CEILING_PANEL_SIZE_M: (f64, f64) = (0.60, 1.20);
/// Default vertical drop (height) and footprint size `(length, depth)` of a ceiling–wall soffit trap, m.
pub const CEILING_SOFFIT_DROP_M: f64 = 0.42;
pub const CEILING_SOFFIT_SIZE_M: (f64, f64) = (1.80, 0.42);
/// Lowest and highest height an object can be given, m.
pub const OBJECT_HEIGHT_RANGE_M: (f64, f64) = (0.1, 2.6);
/// Default bottom edge height of a [`ObjectKind::Tv`] above the floor, m.
pub const TV_BOTTOM_M: f64 = 0.65;
/// Minimum vertical screen height of a [`ObjectKind::Tv`], m.
pub const MIN_TV_HEIGHT_M: f64 = 0.20;

impl RoomObject {
    /// A `kind` of its typical size with its centre at `(cx, cy)`.
    pub fn new(kind: ObjectKind, cx: f64, cy: f64) -> Self {
        let (w, d) = kind.default_size();
        Self::sized(kind, cx - 0.5 * w, cy - 0.5 * d, w, d)
    }

    /// A `kind` with its left-front corner at `(x, y)` and size `w` × `d`.
    pub const fn sized(kind: ObjectKind, x: f64, y: f64, w: f64, d: f64) -> Self {
        Self {
            kind,
            x,
            y,
            w,
            d,
            h: 0.0,
            bottom: None,
            air_gap: None,
            mount: Mount::Wall,
            thickness: None,
            panel_type: None,
            disabled: false,
            pinned: false,
            open: false,
            side_wall: false,
            double_door: false,
            hinge_flip: false,
            window: WindowSpec::DEFAULT,
            facing: 0,
            mount_z: None,
            name_id: 0,
        }
    }

    /// A 5/10/15 cm panel under the ceiling with the centre of its face above `(cx, cy)`.
    pub fn ceiling_panel(kind: ObjectKind, cx: f64, cy: f64, along_length: bool) -> Self {
        let (short, long) = CEILING_PANEL_SIZE_M;
        let (w, d) = if along_length { (short, long) } else { (long, short) };
        Self { mount: Mount::Ceiling, ..Self::sized(kind, cx - 0.5 * w, cy - 0.5 * d, w, d) }
    }

    /// A horizontal soffit bass trap mounted along a ceiling–wall corner, centred at `(cx, cy)`.
    pub fn ceiling_soffit(cx: f64, cy: f64, w: f64, d: f64) -> Self {
        Self {
            mount: Mount::CeilingCorner,
            h: CEILING_SOFFIT_DROP_M,
            ..Self::sized(ObjectKind::Soffit, cx - 0.5 * w, cy - 0.5 * d, w, d)
        }
    }

    /// Whether this is a 5/10/15 cm panel under the ceiling ([`Mount::Ceiling`]).
    pub const fn is_ceiling_panel(&self) -> bool {
        self.kind.is_wall_panel() && matches!(self.mount, Mount::Ceiling)
    }

    /// Whether this is a 5/10/15 cm panel on a wall or standing in the room.
    pub const fn is_wall_panel(&self) -> bool {
        self.kind.is_wall_panel() && !self.is_ceiling_panel()
    }

    /// Whether this is a soffit trap mounted along a ceiling–wall corner ([`Mount::CeilingCorner`]).
    pub const fn is_ceiling_soffit(&self) -> bool {
        matches!(self.kind, ObjectKind::Soffit) && matches!(self.mount, Mount::CeilingCorner)
    }

    /// Whether this is a vertical soffit bass trap (floor-standing or elevated in a corner).
    pub const fn is_vertical_soffit(&self) -> bool {
        matches!(self.kind, ObjectKind::Soffit) && !matches!(self.mount, Mount::CeilingCorner)
    }

    /// Whether this object hangs overhead and takes up no floor space.
    pub const fn is_overhead(&self) -> bool {
        self.is_ceiling_panel() || self.is_ceiling_soffit()
    }

    /// Whether `bottom` (mounting height from floor) applies to this object.
    pub const fn has_bottom_height(&self) -> bool {
        self.is_wall_panel() || self.is_vertical_soffit()
    }

    /// The kind this object has once its footprint is `w` × `d`.
    pub fn kind_for_footprint(&self, w: f64, d: f64) -> ObjectKind {
        if self.is_wall_panel() {
            ObjectKind::wall_panel_for_thickness(w.min(d))
        } else {
            self.kind
        }
    }

    /// Orientation in 90° clockwise steps (`0..=3`).
    pub const fn facing_steps(&self) -> u8 {
        self.facing & 3
    }

    /// Nearest cardinal `facing` step (`0` = +Y, `1` = −X, `2` = −Y, `3` = +X) for a floor-plane vector.
    pub fn facing_for_dir(dx: f64, dy: f64) -> u8 {
        if dx.abs() > dy.abs() {
            if dx < 0.0 {
                1
            } else {
                3
            }
        } else if dy < 0.0 {
            2
        } else {
            0
        }
    }

    /// Build a [`ObjectKind::Tv`] aligned along the rear edge of an existing TV console `tc`.
    pub fn tv_above_console(tc: &Self) -> Self {
        let facing = tc.facing_steps();
        let (bw, bd) = ObjectKind::Tv.default_size();
        let (w, d) = if facing % 2 == 1 { (bd, bw) } else { (bw, bd) };
        let (tcx, tcy) = tc.centre();
        let (x, y) = match facing {
            1 => (tc.x + tc.w - w, tcy - 0.5 * d),
            2 => (tcx - 0.5 * w, tc.y + tc.d - d),
            3 => (tc.x, tcy - 0.5 * d),
            _ => (tcx - 0.5 * w, tc.y),
        };
        Self { facing, ..Self::sized(ObjectKind::Tv, x, y, w, d) }
    }

    /// Vertical `[bottom, top]` bounds of a [`ObjectKind::Tv`] in `room`, m.
    pub fn tv_z(&self, room: RoomDims) -> (f64, f64) {
        let c = self.clamped(room);
        let ceil = (room.min_ceiling_over_rect(c.x, c.y, c.x + c.w, c.y + c.d) - 0.02).max(MIN_TV_HEIGHT_M + 0.05);
        let top = c.height().min(ceil).max(MIN_TV_HEIGHT_M);
        let raw_lo = self.mount_z.filter(|v| v.is_finite()).unwrap_or(TV_BOTTOM_M);
        let lo = raw_lo.clamp(0.0, (top - MIN_TV_HEIGHT_M).max(0.0));
        (lo, top)
    }

    pub const fn is_active(&self) -> bool {
        !self.disabled
    }

    /// Whether this object currently blocks speakers (active, blocking kind, not overhead).
    pub const fn blocks_speakers(&self) -> bool {
        !self.disabled && self.kind.blocks() && !self.is_overhead()
    }

    /// Whether this object blocks a speaker whose assembly bottom rests at `support_z`.
    pub fn blocks_speaker_at(&self, support_z: f64) -> bool {
        if !self.blocks_speakers() {
            return false;
        }
        if self.kind.supports_speaker() && support_z >= self.height() - super::SUPPORT_SURFACE_TOL_M {
            return false;
        }
        true
    }

    /// Whether this object currently blocks the listening seat (not overhead).
    pub const fn blocks_seat(&self) -> bool {
        !self.disabled && self.kind.blocks_seat() && !self.is_overhead()
    }

    /// Whether this object blocks the listening location at ear height `seat_z` under `seat_style`.
    pub fn blocks_seat_for(&self, seat_z: f64, seat_style: SeatStyle) -> bool {
        if !self.blocks_seat() {
            return false;
        }
        if seat_style.is_head()
            && matches!(self.kind, ObjectKind::Desk | ObjectKind::DiningTable)
            && seat_z > self.height()
        {
            return false;
        }
        true
    }

    /// Height of an interior [`ObjectKind::Wall`] above the floor in `room`, m: full ceiling
    /// height when `h == 0` (the default), otherwise clamped to `[OBJECT_HEIGHT_RANGE_M.0, ceiling]`.
    pub fn wall_height(&self, room: RoomDims) -> f64 {
        let c = self.clamped(room);
        let ceil = room.min_ceiling_over_rect(c.x, c.y, c.x + c.w, c.y + c.d).max(OBJECT_HEIGHT_RANGE_M.0);
        if c.h.is_finite() && c.h > 0.0 {
            c.h.clamp(OBJECT_HEIGHT_RANGE_M.0, ceil)
        } else {
            ceil
        }
    }

    /// Height of its top above the floor, m; for a wall panel or soffit trap, its own height
    /// (for a ceiling–wall soffit trap, its vertical drop down from the ceiling).
    pub fn height(&self) -> f64 {
        if self.kind.has_height() && self.h.is_finite() && self.h > 0.0 {
            self.h.clamp(OBJECT_HEIGHT_RANGE_M.0, OBJECT_HEIGHT_RANGE_M.1)
        } else if self.is_ceiling_soffit() {
            CEILING_SOFFIT_DROP_M
        } else {
            self.kind.default_height()
        }
    }

    pub fn centre(&self) -> (f64, f64) {
        (self.x + 0.5 * self.w, self.y + 0.5 * self.d)
    }

    /// Signed distance from `(px, py)` to the object, m: positive outside, negative inside.
    pub fn gap(&self, px: f64, py: f64) -> f64 {
        let (cx, cy) = self.centre();
        let dx = (px - cx).abs() - 0.5 * self.w;
        let dy = (py - cy).abs() - 0.5 * self.d;
        if dx > 0.0 || dy > 0.0 {
            dx.max(0.0).hypot(dy.max(0.0))
        } else {
            dx.max(dy)
        }
    }

    /// The same object kept inside `room` (shrunk only if it does not fit inside any wing).
    pub fn clamped(&self, room: RoomDims) -> Self {
        let (x, y, w, d) = room.clamp_rect(self.x, self.y, self.w, self.d);
        let max_h = room.min_ceiling_over_rect(x, y, x + w, y + d);
        let h = if self.h.is_finite() { self.h.clamp(0.0, max_h) } else { 0.0 };
        let mut out = Self { x, y, w, d, h, ..*self };
        // Wall panels may use `Wall`/`Ceiling`; soffits may use `Wall`/`CeilingCorner`; others `Wall`.
        out.mount = match out.kind {
            k if k.is_wall_panel() => {
                if matches!(out.mount, Mount::CeilingCorner) {
                    Mount::Wall
                } else {
                    out.mount
                }
            }
            ObjectKind::Soffit => {
                if matches!(out.mount, Mount::Ceiling) {
                    Mount::Wall
                } else {
                    out.mount
                }
            }
            _ => Mount::Wall,
        };
        if out.is_ceiling_panel() {
            out.h = 0.0;
            out.bottom = None;
        }
        if out.is_ceiling_soffit() {
            out.bottom = None;
        }
        out.bottom = out.bottom.filter(|b| b.is_finite());
        if out.has_bottom_height() {
            out.bottom = out.bottom.map(|b| b.max(0.0));
        }
        out.air_gap = self.air_gap.filter(|g| g.is_finite()).map(|g| g.min(AIR_GAP_MAX_M)).filter(|&g| g > 0.0);
        if out.thickness.is_some() {
            out = out.with_thickness(out.thickness);
        }
        out.facing &= 3;
        out.mount_z =
            if out.kind == ObjectKind::Tv { out.mount_z.filter(|z| z.is_finite()).map(|z| z.max(0.0)) } else { None };
        out
    }

    /// Bring a wall panel's or vertical soffit trap's `bottom` under the ceiling over it in `room`.
    pub fn with_bottom_under_ceiling(&self, room: RoomDims) -> Self {
        match self.bottom.filter(|b| b.is_finite() && self.has_bottom_height()) {
            Some(b) => Self { bottom: Some(b.clamp(0.0, crate::treatment::panel_bottom_limit(room, self))), ..*self },
            None => *self,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Mount, ObjectKind, RoomObject};

    #[test]
    fn panel_names_follow_length_units() {
        assert_eq!(ObjectKind::Panel5.name_in(false), "5 cm panel");
        assert_eq!(ObjectKind::Panel10.name_in(true), "4″ panel");
        assert_eq!(ObjectKind::Panel15.short_label_in(false), "15 cm");
        assert_eq!(ObjectKind::Panel5.short_label_in(true), "2″");
        for kind in [
            ObjectKind::Bed,
            ObjectKind::Door,
            ObjectKind::Opening,
            ObjectKind::Soffit,
            ObjectKind::DiningTable,
            ObjectKind::Chair,
            ObjectKind::Bookshelf,
            ObjectKind::Wall,
        ] {
            assert_eq!(kind.name_in(false), kind.name_in(true));
            assert_eq!(kind.short_label_in(false), kind.short_label_in(true));
        }
    }

    #[test]
    fn resized_wall_panel_display_name_tracks_actual_thickness() {
        let mut p = RoomObject::new(ObjectKind::Panel15, 1.0, 1.0);
        assert_eq!(p.display_name_in(false), "15 cm panel");
        assert_eq!(p.display_name_in(true), "6″ panel");
        assert_eq!(p.panel_thickness_preset(), Some(2));
        p.w = 1.80;
        assert_eq!(p.display_name_in(false), "15 cm panel");
        p.d = 0.45;
        assert_eq!(p.display_name_in(false), "45 cm panel");
        assert_eq!(p.short_label_in(false), "45 cm");
        assert_eq!(p.display_name_in(true), "18″ panel");
        assert_eq!(p.panel_thickness_preset(), None);
        p.d = 1.20;
        assert_eq!(p.display_name_in(false), "120 cm panel");
        assert_eq!(p.display_name_in(true), "3′ 11″ panel");
        assert_eq!(ObjectKind::wall_panel_for_thickness(0.05), ObjectKind::Panel5);
        assert_eq!(ObjectKind::wall_panel_for_thickness(0.10), ObjectKind::Panel10);
        assert_eq!(ObjectKind::wall_panel_for_thickness(0.45), ObjectKind::Panel15);
    }

    #[test]
    fn mount_validation_keeps_ceiling_and_ceiling_corner_distinct() {
        let room = crate::room::RoomDims::new(4.0, 5.0, 2.6);
        let cs = RoomObject::ceiling_soffit(2.0, 0.21, 1.6, 0.42).clamped(room);
        assert!(cs.is_ceiling_soffit() && cs.is_overhead() && !cs.blocks_speakers() && !cs.blocks_seat());
        assert_eq!(cs.mount, Mount::CeilingCorner);
        let bad_panel = RoomObject { mount: Mount::CeilingCorner, ..RoomObject::new(ObjectKind::Panel10, 1.0, 1.0) };
        assert_eq!(bad_panel.clamped(room).mount, Mount::Wall);
        let bad_soffit = RoomObject { mount: Mount::Ceiling, ..RoomObject::new(ObjectKind::Soffit, 0.21, 0.21) };
        assert_eq!(bad_soffit.clamped(room).mount, Mount::Wall);
    }
}
