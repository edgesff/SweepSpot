//! Supporting types for room planner objects: window glazing/drapes, legacy wall panels,
//! seat style, and panel/soffit display-label and thickness helpers.

use super::{ObjectKind, RoomObject, Wall, CEILING_PANEL_THICKNESS_RANGE_M};
use crate::room::RoomDims;
use serde::{Deserialize, Serialize};

/// A ceiling panel's thickness this close to the nominal thickness of its kind is that
/// thickness, m.
const THICKNESS_SAME_M: f64 = 0.001;

/// What hangs over a window.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Drapes {
    #[default]
    None,
    /// Thin curtains (about 340 g/m², 10 oz/sq yd).
    Light,
    /// Heavy, lined drapes (about 610 g/m², 18 oz/sq yd).
    Heavy,
}

impl Drapes {
    /// From its position in the order above (as the UI numbers them: `drapes as i32`).
    pub const fn from_index(i: i32) -> Self {
        match i {
            1 => Drapes::Light,
            2 => Drapes::Heavy,
            _ => Drapes::None,
        }
    }
}

/// A window's glazing and drapes ([`crate::openings::window_material`]).
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct WindowSpec {
    /// Double glazing (two panes with an air gap) instead of a single pane.
    pub double: bool,
    pub drapes: Drapes,
    /// The drapes are drawn across the glass (otherwise gathered at the sides).
    pub drapes_closed: bool,
    /// Height of the bottom of the glass above the floor, m (0 for a glass door).
    pub sill: f64,
}

impl WindowSpec {
    /// Single glazing, no drapes, a 0.9 m sill.
    pub const DEFAULT: Self = Self { double: false, drapes: Drapes::None, drapes_closed: false, sill: 0.9 };
}

impl Default for WindowSpec {
    fn default() -> Self {
        Self::DEFAULT
    }
}

impl RoomObject {
    /// The thickness set on a ceiling panel, m, kept in its range: `None` when none is set, when
    /// it is the nominal thickness of its kind, and for every other object.
    pub fn thickness_override(&self) -> Option<f64> {
        if !self.is_ceiling_panel() {
            return None;
        }
        let (lo, hi) = CEILING_PANEL_THICKNESS_RANGE_M;
        let t = self.thickness.filter(|t| t.is_finite())?.clamp(lo, hi);
        let nominal = self.kind.nominal_thickness_m()?;
        ((t - nominal).abs() > THICKNESS_SAME_M).then_some(t)
    }

    /// This ceiling panel `thickness_m` thick (kept in [`CEILING_PANEL_THICKNESS_RANGE_M`]): its
    /// kind becomes the nearest of 5/10/15 cm, and a thickness within 1 mm of that kind's is not
    /// stored. `None`, or a value that is not a number, gives the thickness of its kind. Any
    /// other object comes back without a thickness.
    pub fn with_thickness(self, thickness_m: Option<f64>) -> Self {
        let mut out = Self { thickness: None, ..self };
        if !self.is_ceiling_panel() {
            return out;
        }
        let (lo, hi) = CEILING_PANEL_THICKNESS_RANGE_M;
        let Some(t) = thickness_m.filter(|t| t.is_finite()).map(|t| t.clamp(lo, hi)) else { return out };
        out.kind = ObjectKind::wall_panel_for_thickness(t);
        let nominal = out.kind.nominal_thickness_m().unwrap_or(t);
        out.thickness = ((t - nominal).abs() > THICKNESS_SAME_M).then_some(t);
        out
    }

    /// [`RoomObject::with_thickness`] for a thickness typed in a field. In imperial the whole
    /// inches a built-in panel is sold as (2, 4 and 6 in, to the 1/1000 inch a field shows) give
    /// that panel: 5, 10 and 15 cm.
    pub fn with_typed_thickness_in(self, thickness_m: f64, imperial: bool) -> Self {
        let sold_as = |inches: f64| (thickness_m / 0.0254 - inches).abs() < 0.0005;
        let t = match () {
            () if !imperial => thickness_m,
            () if sold_as(2.0) => 0.05,
            () if sold_as(4.0) => 0.10,
            () if sold_as(6.0) => 0.15,
            () => thickness_m,
        };
        self.with_thickness(Some(t))
    }

    /// A ceiling panel's thickness as an edit field shows it ([`crate::units::small_in`]). In
    /// imperial a panel with the thickness of its kind shows the whole inches it is sold as
    /// ("2″", "4″", "6″"), as its name does.
    pub fn thickness_text_in(&self, imperial: bool) -> String {
        if imperial && self.is_ceiling_panel() && self.thickness_override().is_none() {
            return self.short_label_in(true);
        }
        crate::units::small_in(self.panel_thickness_m(), imperial)
    }

    /// [`RoomObject::thickness_text_in`] in the units of the setting.
    pub fn thickness_text(&self) -> String {
        self.thickness_text_in(crate::units::imperial())
    }

    /// Physical thickness of a wall panel (its thinner footprint side), m. A ceiling panel is as
    /// thick as its kind says, unless a thickness is set on it ([`RoomObject::thickness`]).
    pub fn panel_thickness_m(&self) -> f64 {
        match self.kind.nominal_thickness_m() {
            Some(t) if self.is_ceiling_panel() => self.thickness_override().unwrap_or(t),
            _ => self.w.min(self.d),
        }
    }

    /// Matching preset index (`0` = 5 cm/2″, `1` = 10 cm/4″, `2` = 15 cm/6″) when a wall panel's
    /// actual thickness matches one of the standard presets, or `None` for custom thicknesses.
    pub fn panel_thickness_preset(&self) -> Option<i32> {
        if !self.kind.is_wall_panel() {
            return None;
        }
        let thick = self.panel_thickness_m();
        const TOL_M: f64 = 0.006;
        if (thick - 0.05).abs() <= TOL_M {
            Some(0)
        } else if (thick - 0.10).abs() <= TOL_M {
            Some(1)
        } else if (thick - 0.15).abs() <= TOL_M {
            Some(2)
        } else {
            None
        }
    }

    /// Compact floor-plan label reflecting a wall panel's actual resized thickness.
    pub fn short_label(&self) -> String {
        self.short_label_in(crate::units::imperial())
    }

    /// Compact floor-plan label in metric (`false`) or imperial (`true`) units.
    pub fn short_label_in(&self, imperial: bool) -> String {
        if self.is_ceiling_soffit() {
            return "Ceil soffit".to_string();
        }
        if !self.kind.is_wall_panel() {
            return self.kind.short_label_in(imperial).to_string();
        }
        // A ceiling panel with a thickness of its own: to the millimetre or 1/1000 inch.
        if let Some(t) = self.thickness_override() {
            return crate::units::small_in(t, imperial);
        }
        let thick = self.panel_thickness_m();
        if imperial {
            let inches = (thick / 0.0254).round().max(1.0) as i64;
            if inches < 24 {
                format!("{inches}″")
            } else {
                let (ft, rem) = (inches / 12, inches % 12);
                if rem == 0 {
                    format!("{ft}′")
                } else {
                    format!("{ft}′ {rem}″")
                }
            }
        } else {
            let cm = (thick * 100.0).round().max(1.0) as i64;
            format!("{cm} cm")
        }
    }

    /// Display name reflecting a wall panel's actual resized thickness (e.g. "40 cm panel") or
    /// ceiling–wall soffit trap mount.
    pub fn display_name(&self) -> String {
        self.display_name_in(crate::units::imperial())
    }

    /// Display name in metric (`false`) or imperial (`true`) units.
    pub fn display_name_in(&self, imperial: bool) -> String {
        if self.is_ceiling_soffit() {
            return "Ceiling soffit trap".to_string();
        }
        if !self.kind.is_wall_panel() {
            return self.kind.name_in(imperial).to_string();
        }
        if self.is_ceiling_panel() {
            return format!("{} ceiling panel", self.short_label_in(imperial));
        }
        format!("{} panel", self.short_label_in(imperial))
    }
}

/// An absorbing panel on a wall, where first reflections land.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Panel {
    pub wall: Wall,
    /// Its centre along the wall, m (from the front wall on a side wall, from the left wall on
    /// the front and back walls).
    pub at: f64,
    /// Its width along the wall, m.
    pub width: f64,
    /// Optional fixed coordinate of the wall line (`x` for Left/Right, `y` for Front/Back), m.
    /// `None` means the outer bounding wall (`0`, `width`, or `length`).
    #[serde(default)]
    pub coord: Option<f64>,
}

/// Width of a panel added at a reflection point, m (covers it with room to spare for small
/// speaker moves).
pub const PANEL_WIDTH_M: f64 = 0.6;

impl Panel {
    /// Fixed wall-line coordinate (`x` for Left/Right, `y` for Front/Back) in `room`.
    pub fn wall_coord(&self, room: RoomDims) -> f64 {
        self.coord.unwrap_or(match self.wall {
            Wall::Left | Wall::Front => 0.0,
            Wall::Right => room.width,
            Wall::Back => room.length,
        })
    }

    /// Whether it covers the point `(x, y)` of `wall` (on an outer wall).
    pub fn covers(&self, wall: Wall, x: f64, y: f64) -> bool {
        let along = match wall {
            Wall::Left | Wall::Right => y,
            Wall::Front | Wall::Back => x,
        };
        self.wall == wall && (along - self.at).abs() <= 0.5 * self.width.max(0.0) + 1e-9
    }

    /// Whether it covers the point `(x, y)` on `wall` at wall line `coord` (handles inner L/U walls).
    pub fn covers_on_coord(&self, wall: Wall, coord: Option<f64>, room: RoomDims, x: f64, y: f64) -> bool {
        if !self.covers(wall, x, y) {
            return false;
        }
        match coord {
            Some(c) => (self.wall_coord(room) - c).abs() <= 0.08,
            None => true,
        }
    }

    /// The panel's two ends in room coordinates (on its wall).
    pub fn ends(&self, room: RoomDims) -> ((f64, f64), (f64, f64)) {
        let (a, b) = (self.at - 0.5 * self.width, self.at + 0.5 * self.width);
        let c = self.wall_coord(room);
        match self.wall {
            Wall::Left | Wall::Right => ((c, a), (c, b)),
            Wall::Front | Wall::Back => ((a, c), (b, c)),
        }
    }
}

/// How the listening location is drawn on the floor plan and how it interacts with desks.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum SeatStyle {
    /// Chair (1 seat) or sofa (3 / 5 seats): Auto-place keeps it clear of desks and other
    /// blocking furniture.
    #[default]
    Seat,
    /// Compact top-down head marker(s) centred on the listener's ears: may sit at or over a desk
    /// when ear height is above the desk top.
    Head,
}

impl SeatStyle {
    pub const fn index(self) -> i32 {
        match self {
            SeatStyle::Seat => 0,
            SeatStyle::Head => 1,
        }
    }

    pub const fn from_index(i: i32) -> Self {
        match i {
            1 => SeatStyle::Head,
            _ => SeatStyle::Seat,
        }
    }

    pub const fn is_head(self) -> bool {
        matches!(self, SeatStyle::Head)
    }
}
