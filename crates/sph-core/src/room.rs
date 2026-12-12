//! Room geometry and a low-frequency room model: predict where to move a speaker next.
//!
//! Below ~200 Hz a room is a resonator with a countable set of modes. For a rectangular room
//! with rigid-ish walls each mode is a product of cosines, and the pressure at a receiver from a
//! source is the modal sum (Kuttruff, *Room Acoustics*, ch. 3)
//!
//! ```text
//!   G(r, r₀, ω) = 4π c²/V · Σₙ ψₙ(r) ψₙ(r₀) / (Λₙ (ωₙ² − ω² + 2jδω)),   ψₙ = Π cos(nᵢ π xᵢ / Lᵢ)
//! ```
//!
//! When the ceiling slopes along one horizontal axis (mono-pitch / slanted, or symmetric gable /
//! cathedral), the 3D Helmholtz equation stays separable along the flat horizontal axis, and the
//! 2D cross-section along the sloped axis is solved once (and cached) by [`crate::modal2d`].
//!
//! The damping is not the same for every mode ([`mode_damping_factor`]): a mode loses energy where
//! its pressure meets an absorbing surface, and an axial mode runs parallel to four of the six
//! surfaces (grazing incidence), so with the absorption on the boundaries it decays about 1.5×
//! slower than an oblique mode, which decays as Sabine's diffuse field does: δ = 6.91 / RT60
//! (Morse & Ingard 1968, §9.5; Kuttruff, *Room Acoustics*, §3.5). Real rooms are not perfect
//! enclosures, so the model is *calibrated* against what was measured: RT60 is fitted, and each
//! speaker gets a smooth (½-octave) correction for its own low-frequency response and the model's
//! broad errors. What the model is trusted for is the fine structure — where the peaks and nulls
//! go when a speaker moves — which is what decides placement.
//!
//! Coordinates: x from the left wall, y from the front wall (behind the speakers), z from the
//! floor, all in metres, "left" as seen from the seat facing the speakers.

use crate::modal2d::CrossSection2D;
use crate::modal_fem::{FloorModes2D, Modal3D};
use crate::response::log_grid;
use crate::score::{bass_roughness, EqPlan};
use crate::sum::{MemberCfg, Xover};
use crate::SPEED_OF_SOUND;
use rustfft::num_complex::Complex64;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::f64::consts::PI;
use std::sync::Arc;

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize, Default)]
pub struct Point3 {
    pub x: f64,
    pub y: f64,
    pub z: f64,
}

impl Point3 {
    pub const fn new(x: f64, y: f64, z: f64) -> Self {
        Self { x, y, z }
    }

    pub fn dist(&self, o: &Point3) -> f64 {
        ((self.x - o.x).powi(2) + (self.y - o.y).powi(2) + (self.z - o.z).powi(2)).sqrt()
    }
}

/// Which wall a single-slope (mono-pitch) ceiling rises toward, or which side of the room
/// holds a U-shaped recess or a wall segment faces.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum SlopeWall {
    /// Highest at the back wall (`y = length`), lowest at the front wall (`y = 0`).
    #[default]
    Back,
    /// Highest at the front wall (`y = 0`), lowest at the back wall (`y = length`).
    Front,
    /// Highest at the right wall (`x = width`), lowest at the left wall (`x = 0`).
    Right,
    /// Highest at the left wall (`x = 0`), lowest at the right wall (`x = width`).
    Left,
}

impl SlopeWall {
    pub const ALL: [SlopeWall; 4] = [SlopeWall::Front, SlopeWall::Back, SlopeWall::Left, SlopeWall::Right];

    pub const fn opposite(self) -> Self {
        match self {
            SlopeWall::Front => SlopeWall::Back,
            SlopeWall::Back => SlopeWall::Front,
            SlopeWall::Left => SlopeWall::Right,
            SlopeWall::Right => SlopeWall::Left,
        }
    }

    pub const fn name(self) -> &'static str {
        match self {
            SlopeWall::Front => "Front",
            SlopeWall::Back => "Back",
            SlopeWall::Left => "Left",
            SlopeWall::Right => "Right",
        }
    }

    /// Index into `[Front, Back, Left, Right]` for UI selectors.
    pub const fn index(self) -> usize {
        match self {
            SlopeWall::Front => 0,
            SlopeWall::Back => 1,
            SlopeWall::Left => 2,
            SlopeWall::Right => 3,
        }
    }

    pub const fn from_index(i: usize) -> Self {
        match i {
            0 => SlopeWall::Front,
            1 => SlopeWall::Back,
            2 => SlopeWall::Left,
            _ => SlopeWall::Right,
        }
    }
}

/// Which corner is removed from the bounding box in an L-shaped room.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum CutoutCorner {
    /// Cutout at `(0, 0)` (front-left corner).
    FrontLeft,
    /// Cutout at `(width, 0)` (front-right corner).
    FrontRight,
    /// Cutout at `(0, length)` (back-left corner).
    BackLeft,
    /// Cutout at `(width, length)` (back-right corner).
    #[default]
    BackRight,
}

impl CutoutCorner {
    pub const ALL: [CutoutCorner; 4] =
        [CutoutCorner::FrontLeft, CutoutCorner::FrontRight, CutoutCorner::BackLeft, CutoutCorner::BackRight];

    pub const fn name(self) -> &'static str {
        match self {
            CutoutCorner::FrontLeft => "Front-left",
            CutoutCorner::FrontRight => "Front-right",
            CutoutCorner::BackLeft => "Back-left",
            CutoutCorner::BackRight => "Back-right",
        }
    }

    /// Index into `[FrontLeft, FrontRight, BackLeft, BackRight]` for UI selectors.
    pub const fn index(self) -> usize {
        match self {
            CutoutCorner::FrontLeft => 0,
            CutoutCorner::FrontRight => 1,
            CutoutCorner::BackLeft => 2,
            CutoutCorner::BackRight => 3,
        }
    }

    pub const fn from_index(i: usize) -> Self {
        match i {
            0 => CutoutCorner::FrontLeft,
            1 => CutoutCorner::FrontRight,
            2 => CutoutCorner::BackLeft,
            _ => CutoutCorner::BackRight,
        }
    }

    pub const fn opposite(self) -> Self {
        match self {
            CutoutCorner::FrontLeft => CutoutCorner::BackRight,
            CutoutCorner::FrontRight => CutoutCorner::BackLeft,
            CutoutCorner::BackLeft => CutoutCorner::FrontRight,
            CutoutCorner::BackRight => CutoutCorner::FrontLeft,
        }
    }
}

/// Floor-plan shape inside the `[0, width] × [0, length]` bounding box.
#[derive(Clone, Copy, Debug, PartialEq, Default, Serialize, Deserialize)]
#[serde(tag = "kind")]
pub enum Footprint {
    /// Standard rectangular floor plan.
    #[default]
    Rectangle,
    /// L-shaped room: `[0, width] × [0, length]` minus a rectangular corner cutout of
    /// size `cut_width × cut_length` at `corner`.
    LShape {
        corner: CutoutCorner,
        /// Missing width along `x`, m.
        cut_width: f64,
        /// Missing length along `y`, m.
        cut_length: f64,
    },
    /// U-shaped room: `[0, width] × [0, length]` minus a rectangular recess on `side`
    /// of width `notch_width` (parallel to `side`) and depth `notch_depth` (into the room),
    /// shifted by `notch_offset` along the wall (0 = centred).
    UShape {
        side: SlopeWall,
        notch_width: f64,
        notch_depth: f64,
        #[serde(default)]
        notch_offset: f64,
    },
}

/// One bounded vertical wall segment of the room footprint.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WallSegment {
    pub x0: f64,
    pub y0: f64,
    pub x1: f64,
    pub y1: f64,
    /// Inward-pointing unit normal in the floor plane: `(±1, 0)` or `(0, ±1)`.
    pub normal: [f64; 2],
    /// Cardinal orientation matching `normal` (`Left` for `+x`, `Right` for `-x`,
    /// `Front` for `+y`, `Back` for `-y`).
    pub side: SlopeWall,
    /// True when this wall bounds an inner cutout/notch rather than the outer bounding box.
    pub is_inner: bool,
}

impl WallSegment {
    /// Length of this wall segment, m.
    #[inline]
    pub fn len(&self) -> f64 {
        (self.x1 - self.x0).hypot(self.y1 - self.y0)
    }

    /// True if the wall runs parallel to `y` (constant `x = x0`).
    #[inline]
    pub fn is_constant_x(&self) -> bool {
        self.normal[0].abs() > 0.5
    }

    /// Fixed coordinate of this wall (`x0` for a left/right wall, `y0` for a front/back wall), m.
    #[inline]
    pub fn coord(&self) -> f64 {
        if self.is_constant_x() {
            self.x0
        } else {
            self.y0
        }
    }

    /// Sorted coordinate span `(lo, hi)` along the wall's running axis, m.
    #[inline]
    pub fn span(&self) -> (f64, f64) {
        if self.is_constant_x() {
            (self.y0.min(self.y1), self.y0.max(self.y1))
        } else {
            (self.x0.min(self.x1), self.x0.max(self.x1))
        }
    }

    /// Signed distance from `(x, y)` to the infinite line of this wall (`>= 0` on the inward side).
    #[inline]
    pub fn signed_dist(&self, x: f64, y: f64) -> f64 {
        self.normal[0] * (x - self.x0) + self.normal[1] * (y - self.y0)
    }

    /// Minimum Euclidean distance from `(x, y)` to this finite wall segment, m.
    #[inline]
    pub fn dist_xy(&self, x: f64, y: f64) -> f64 {
        let dx = self.x1 - self.x0;
        let dy = self.y1 - self.y0;
        let l2 = dx * dx + dy * dy;
        if l2 < 1e-18 {
            return (x - self.x0).hypot(y - self.y0);
        }
        let t = (((x - self.x0) * dx + (y - self.y0) * dy) / l2).clamp(0.0, 1.0);
        (x - (self.x0 + t * dx)).hypot(y - (self.y0 + t * dy))
    }

    /// Whether `(x, y)` lies on this finite wall segment within `tol`, m.
    #[inline]
    pub fn contains_xy(&self, x: f64, y: f64, tol: f64) -> bool {
        self.dist_xy(x, y) <= tol
    }

    /// Mirror `(x, y)` across this wall's infinite line.
    #[inline]
    pub fn reflect_xy(&self, x: f64, y: f64) -> (f64, f64) {
        let d = 2.0 * self.signed_dist(x, y);
        (x - d * self.normal[0], y - d * self.normal[1])
    }

    /// Convert to a 3D inward-facing [`RoomPlane`].
    #[inline]
    pub fn to_plane(&self) -> RoomPlane {
        let offset = -(self.normal[0] * self.x0 + self.normal[1] * self.y0);
        let kind = match self.side {
            SlopeWall::Left => RoomPlaneKind::Left,
            SlopeWall::Right => RoomPlaneKind::Right,
            SlopeWall::Front => RoomPlaneKind::Front,
            SlopeWall::Back => RoomPlaneKind::Back,
        };
        RoomPlane { normal: [self.normal[0], self.normal[1], 0.0], offset, kind }
    }
}

/// Which horizontal axis a symmetric gable (cathedral / pitched attic) ridge runs along.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum RidgeAxis {
    /// Ridge runs front-to-back along `y` (at `x = width / 2`); slopes drop to the left and right walls.
    #[default]
    FrontToBack,
    /// Ridge runs left-to-right along `x` (at `y = length / 2`); slopes drop to the front and back walls.
    LeftToRight,
}

impl RidgeAxis {
    pub const fn perpendicular(self) -> Self {
        match self {
            RidgeAxis::FrontToBack => RidgeAxis::LeftToRight,
            RidgeAxis::LeftToRight => RidgeAxis::FrontToBack,
        }
    }

    pub const fn index(self) -> usize {
        match self {
            RidgeAxis::FrontToBack => 0,
            RidgeAxis::LeftToRight => 1,
        }
    }

    pub const fn from_index(i: usize) -> Self {
        match i {
            0 => RidgeAxis::FrontToBack,
            _ => RidgeAxis::LeftToRight,
        }
    }
}

/// Ceiling profile of the room above [`RoomDims::height`].
#[derive(Clone, Copy, Debug, PartialEq, Default, Serialize, Deserialize)]
#[serde(tag = "kind")]
pub enum Ceiling {
    /// Flat horizontal ceiling at `RoomDims::height`.
    #[default]
    Flat,
    /// Single-slope (mono-pitch / shed) ceiling from `RoomDims::height` at the low wall up to
    /// `high_height` at `high_wall`.
    Slanted { high_wall: SlopeWall, high_height: f64 },
    /// Symmetric gable (cathedral / pitched attic) ceiling from `RoomDims::height` at both eave
    /// walls up to `peak_height` along the centred ridge.
    Gable { ridge: RidgeAxis, peak_height: f64 },
    /// Four-sided gable (hipped attic) ceiling: slopes rise inward from all four outer walls
    /// (Front, Back, Left and Right) starting at `RoomDims::height` (knee wall / eave), reaching
    /// a flat horizontal ceiling at `flat_height` after `slope_run` metres inward from each wall.
    DoubleGable { flat_height: f64, slope_run: f64 },
}

/// Which room boundary a [`RoomPlane`] belongs to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RoomPlaneKind {
    Left,
    Right,
    Front,
    Back,
    Floor,
    /// Ceiling facet (`0` for flat/slanted, `0..=1` for gable slopes, `0..=4` for double gable).
    Ceiling(usize),
}

/// One inward-facing plane of the room enclosure: `dot(normal, p) + offset >= 0` on the inward side.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RoomPlane {
    pub normal: [f64; 3],
    pub offset: f64,
    pub kind: RoomPlaneKind,
}

impl RoomPlane {
    /// Signed distance from `p` into the room (`>= 0` inside, `0` on the plane).
    #[inline]
    pub fn signed_dist(&self, p: [f64; 3]) -> f64 {
        self.normal[0] * p[0] + self.normal[1] * p[1] + self.normal[2] * p[2] + self.offset
    }

    /// Mirror reflection of point `p` across this plane.
    #[inline]
    pub fn reflect_point(&self, p: [f64; 3]) -> [f64; 3] {
        let d = 2.0 * self.signed_dist(p);
        [p[0] - d * self.normal[0], p[1] - d * self.normal[1], p[2] - d * self.normal[2]]
    }

    /// Mirror reflection of a direction vector `v` across this plane.
    #[inline]
    pub fn reflect_dir(&self, v: [f64; 3]) -> [f64; 3] {
        let d = 2.0 * (self.normal[0] * v[0] + self.normal[1] * v[1] + self.normal[2] * v[2]);
        [v[0] - d * self.normal[0], v[1] - d * self.normal[1], v[2] - d * self.normal[2]]
    }
}

/// Minimum wing width / depth kept when validating or normalizing an L- or U-shaped room, m.
pub const MIN_WING_M: f64 = 0.8;
/// Minimum cutout width / depth for an L- or U-shaped room, m.
pub const MIN_CUTOUT_M: f64 = 0.4;

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct RoomDims {
    /// Bounding-box width along x (left wall → right wall), m.
    pub width: f64,
    /// Bounding-box length along y (front wall → back wall), m.
    pub length: f64,
    /// Ceiling height when flat, or low-wall (eave / knee-wall) height when sloped / gable / attic, m.
    pub height: f64,
    /// Ceiling profile (defaults to flat when absent in saved files).
    #[serde(default)]
    pub ceiling: Ceiling,
    /// Floor-plan shape (defaults to rectangle when absent in saved files).
    #[serde(default)]
    pub footprint: Footprint,
}

impl RoomDims {
    /// A rectangular room with a flat ceiling.
    pub const fn new(width: f64, length: f64, height: f64) -> Self {
        Self { width, length, height, ceiling: Ceiling::Flat, footprint: Footprint::Rectangle }
    }

    /// A room with a single-slope ceiling from `low_height` up to `high_height` at `high_wall`.
    pub const fn slanted(width: f64, length: f64, low_height: f64, high_height: f64, high_wall: SlopeWall) -> Self {
        Self {
            width,
            length,
            height: low_height,
            ceiling: Ceiling::Slanted { high_wall, high_height },
            footprint: Footprint::Rectangle,
        }
    }

    /// A room with a symmetric gable (cathedral) ceiling from `eave_height` up to `peak_height`.
    pub const fn gable(width: f64, length: f64, eave_height: f64, peak_height: f64, ridge: RidgeAxis) -> Self {
        Self {
            width,
            length,
            height: eave_height,
            ceiling: Ceiling::Gable { ridge, peak_height },
            footprint: Footprint::Rectangle,
        }
    }

    /// A room with a four-sided gable (attic) ceiling rising from `eave_height` at all four walls
    /// to a flat centre roof at `flat_height` after `slope_run` metres horizontally from each wall.
    pub const fn double_gable(width: f64, length: f64, eave_height: f64, flat_height: f64, slope_run: f64) -> Self {
        Self {
            width,
            length,
            height: eave_height,
            ceiling: Ceiling::DoubleGable { flat_height, slope_run },
            footprint: Footprint::Rectangle,
        }
    }

    /// Return a copy with a different [`Footprint`].
    pub const fn with_footprint(mut self, footprint: Footprint) -> Self {
        self.footprint = footprint;
        self
    }

    /// Return a copy with a different [`Ceiling`].
    pub const fn with_ceiling(mut self, ceiling: Ceiling) -> Self {
        self.ceiling = ceiling;
        self
    }

    /// True if the floor footprint is a simple rectangle.
    #[inline]
    pub fn is_rectangular(&self) -> bool {
        matches!(self.footprint, Footprint::Rectangle)
    }

    /// True if the ceiling is flat (either `Ceiling::Flat` or zero slope difference).
    pub fn is_flat(&self) -> bool {
        match self.ceiling {
            Ceiling::Flat => true,
            Ceiling::Slanted { high_height, .. } => (high_height - self.height).abs() < 1e-4,
            Ceiling::Gable { peak_height, .. } => (peak_height - self.height).abs() < 1e-4,
            Ceiling::DoubleGable { flat_height, slope_run } => {
                (flat_height - self.height).abs() < 1e-4 || slope_run <= 1e-4
            }
        }
    }

    /// Lowest ceiling height anywhere in the room, m.
    pub fn min_height(&self) -> f64 {
        match self.ceiling {
            Ceiling::Flat => self.height,
            Ceiling::Slanted { high_height, .. } => self.height.min(high_height),
            Ceiling::Gable { peak_height, .. } => self.height.min(peak_height),
            Ceiling::DoubleGable { flat_height, .. } => self.height.min(flat_height),
        }
    }

    /// Highest ceiling height anywhere in the room, m.
    pub fn max_height(&self) -> f64 {
        match self.ceiling {
            Ceiling::Flat => self.height,
            Ceiling::Slanted { high_height, .. } => self.height.max(high_height),
            Ceiling::Gable { peak_height, .. } => self.height.max(peak_height),
            Ceiling::DoubleGable { flat_height, .. } => self.height.max(flat_height),
        }
    }

    /// Volume-averaged ceiling height, m.
    pub fn mean_height(&self) -> f64 {
        let area = self.floor_area().max(1e-6);
        self.volume() / area
    }

    /// Return a copy with heights ordered (`low <= high`) and cutout/slope dimensions clamped
    /// into legal ranges for `(width, length)`.
    pub fn normalized(&self) -> Self {
        let mut r = *self;
        let w = r.width.max(1e-3);
        let l = r.length.max(1e-3);
        match r.ceiling {
            Ceiling::Flat => {}
            Ceiling::Slanted { high_wall, high_height } if high_height < r.height => {
                r.ceiling = Ceiling::Slanted { high_wall: high_wall.opposite(), high_height: r.height };
                r.height = high_height;
            }
            Ceiling::Gable { ridge, peak_height } if peak_height < r.height => {
                r.ceiling = Ceiling::Gable { ridge, peak_height: r.height };
                r.height = peak_height;
            }
            Ceiling::DoubleGable { mut flat_height, mut slope_run } => {
                if flat_height < r.height {
                    std::mem::swap(&mut r.height, &mut flat_height);
                }
                let max_run = (0.5 * w.min(l)).max(0.1);
                let min_run = 0.10_f64.min(max_run);
                if !slope_run.is_finite() || slope_run <= 0.0 {
                    slope_run = (0.25 * w.min(l)).clamp(min_run, max_run);
                } else {
                    slope_run = slope_run.clamp(min_run, max_run);
                }
                r.ceiling = Ceiling::DoubleGable { flat_height, slope_run };
            }
            _ => {}
        }
        r.footprint = match r.footprint {
            Footprint::Rectangle => Footprint::Rectangle,
            Footprint::LShape { corner, cut_width, cut_length } => {
                let max_cw = (w - MIN_WING_M).max(0.1);
                let max_cl = (l - MIN_WING_M).max(0.1);
                let cw =
                    if cut_width.is_finite() { cut_width.clamp(MIN_CUTOUT_M.min(max_cw), max_cw) } else { 0.4 * w };
                let cl =
                    if cut_length.is_finite() { cut_length.clamp(MIN_CUTOUT_M.min(max_cl), max_cl) } else { 0.4 * l };
                Footprint::LShape { corner, cut_width: cw, cut_length: cl }
            }
            Footprint::UShape { side, notch_width, notch_depth, notch_offset } => {
                let (along, perp) = match side {
                    SlopeWall::Front | SlopeWall::Back => (w, l),
                    SlopeWall::Left | SlopeWall::Right => (l, w),
                };
                let max_nw = (along - 2.0 * MIN_WING_M).max(0.1);
                let max_nd = (perp - MIN_WING_M).max(0.1);
                let nw = if notch_width.is_finite() {
                    notch_width.clamp(MIN_CUTOUT_M.min(max_nw), max_nw)
                } else {
                    (0.36 * along).clamp(MIN_CUTOUT_M.min(max_nw), max_nw)
                };
                let nd = if notch_depth.is_finite() {
                    notch_depth.clamp(MIN_CUTOUT_M.min(max_nd), max_nd)
                } else {
                    (0.36 * perp).clamp(MIN_CUTOUT_M.min(max_nd), max_nd)
                };
                let max_off = (0.5 * (along - nw) - MIN_WING_M).max(0.0);
                let off = if notch_offset.is_finite() { notch_offset.clamp(-max_off, max_off) } else { 0.0 };
                Footprint::UShape { side, notch_width: nw, notch_depth: nd, notch_offset: off }
            }
        };
        r
    }

    /// Axis-aligned missing cutout rectangle `[x0, y0, x1, y1]` for L- and U-shaped rooms, or
    /// `None` for a rectangular room.
    pub fn cutout_rect(&self) -> Option<[f64; 4]> {
        let r = self.normalized();
        let (w, l) = (r.width, r.length);
        match r.footprint {
            Footprint::Rectangle => None,
            Footprint::LShape { corner, cut_width: cw, cut_length: cl } => Some(match corner {
                CutoutCorner::FrontLeft => [0.0, 0.0, cw, cl],
                CutoutCorner::FrontRight => [w - cw, 0.0, w, cl],
                CutoutCorner::BackLeft => [0.0, l - cl, cw, l],
                CutoutCorner::BackRight => [w - cw, l - cl, w, l],
            }),
            Footprint::UShape { side, notch_width: nw, notch_depth: nd, notch_offset: off } => Some(match side {
                SlopeWall::Front => {
                    let cx = 0.5 * w + off;
                    [cx - 0.5 * nw, 0.0, cx + 0.5 * nw, nd]
                }
                SlopeWall::Back => {
                    let cx = 0.5 * w + off;
                    [cx - 0.5 * nw, l - nd, cx + 0.5 * nw, l]
                }
                SlopeWall::Left => {
                    let cy = 0.5 * l + off;
                    [0.0, cy - 0.5 * nw, nd, cy + 0.5 * nw]
                }
                SlopeWall::Right => {
                    let cy = 0.5 * l + off;
                    [w - nd, cy - 0.5 * nw, w, cy + 0.5 * nw]
                }
            }),
        }
    }

    /// Projected floor area of the room, m².
    pub fn floor_area(&self) -> f64 {
        let full = self.width * self.length;
        match self.cutout_rect() {
            None => full,
            Some([x0, y0, x1, y1]) => (full - (x1 - x0).max(0.0) * (y1 - y0).max(0.0)).max(0.0),
        }
    }

    /// Disjoint decomposition of the floor plan into 1 (Rect), 2 (L), or 3 (U) axis-aligned
    /// rectangles `[x0, y0, x1, y1]`.
    pub fn floor_rects(&self) -> Vec<[f64; 4]> {
        let r = self.normalized();
        let (w, l) = (r.width, r.length);
        let Some([cx0, cy0, cx1, cy1]) = r.cutout_rect() else {
            return vec![[0.0, 0.0, w, l]];
        };
        match r.footprint {
            Footprint::Rectangle => vec![[0.0, 0.0, w, l]],
            Footprint::LShape { corner, .. } => match corner {
                CutoutCorner::FrontLeft => vec![[cx1, 0.0, w, cy1], [0.0, cy1, w, l]],
                CutoutCorner::FrontRight => vec![[0.0, 0.0, cx0, cy1], [0.0, cy1, w, l]],
                CutoutCorner::BackLeft => vec![[0.0, 0.0, w, cy0], [cx1, cy0, w, l]],
                CutoutCorner::BackRight => vec![[0.0, 0.0, w, cy0], [0.0, cy0, cx0, l]],
            },
            Footprint::UShape { side, .. } => match side {
                SlopeWall::Front => vec![[0.0, 0.0, cx0, cy1], [cx1, 0.0, w, cy1], [0.0, cy1, w, l]],
                SlopeWall::Back => vec![[0.0, 0.0, w, cy0], [0.0, cy0, cx0, l], [cx1, cy0, w, l]],
                SlopeWall::Left => vec![[0.0, 0.0, cx1, cy0], [0.0, cy1, cx1, l], [cx1, 0.0, w, l]],
                SlopeWall::Right => vec![[0.0, 0.0, cx0, l], [cx0, 0.0, w, cy0], [cx0, cy1, w, l]],
            },
        }
    }

    /// Maximal overlapping axis-aligned bars whose union equals the floor plan (1 for Rect,
    /// 2 for L, 3 for U). Any axis-aligned rectangle lying inside the room lies completely inside
    /// at least one maximal bar.
    pub fn maximal_rects(&self) -> Vec<[f64; 4]> {
        let r = self.normalized();
        let (w, l) = (r.width, r.length);
        let Some([cx0, cy0, cx1, cy1]) = r.cutout_rect() else {
            return vec![[0.0, 0.0, w, l]];
        };
        match r.footprint {
            Footprint::Rectangle => vec![[0.0, 0.0, w, l]],
            Footprint::LShape { corner, .. } => match corner {
                CutoutCorner::FrontLeft => vec![[cx1, 0.0, w, l], [0.0, cy1, w, l]],
                CutoutCorner::FrontRight => vec![[0.0, 0.0, cx0, l], [0.0, cy1, w, l]],
                CutoutCorner::BackLeft => vec![[0.0, 0.0, w, cy0], [cx1, 0.0, w, l]],
                CutoutCorner::BackRight => vec![[0.0, 0.0, w, cy0], [0.0, 0.0, cx0, l]],
            },
            Footprint::UShape { side, .. } => match side {
                SlopeWall::Front => vec![[0.0, cy1, w, l], [0.0, 0.0, cx0, l], [cx1, 0.0, w, l]],
                SlopeWall::Back => vec![[0.0, 0.0, w, cy0], [0.0, 0.0, cx0, l], [cx1, 0.0, w, l]],
                SlopeWall::Left => vec![[cx1, 0.0, w, l], [0.0, 0.0, w, cy0], [0.0, cy1, w, l]],
                SlopeWall::Right => vec![[0.0, 0.0, cx0, l], [0.0, 0.0, w, cy0], [0.0, cy1, w, l]],
            },
        }
    }

    /// Largest single maximal rectangle in the floor plan (useful for default layout placement).
    pub fn main_rect(&self) -> [f64; 4] {
        self.maximal_rects()
            .into_iter()
            .max_by(|a, b| {
                let aa = (a[2] - a[0]) * (a[3] - a[1]);
                let bb = (b[2] - b[0]) * (b[3] - b[1]);
                aa.total_cmp(&bb)
            })
            .unwrap_or([0.0, 0.0, self.width, self.length])
    }

    /// Simple polygon vertices of the floor plan in clockwise screen order (`+x` right, `+y` down),
    /// so every directed edge `(p0 → p1)` has inward normal `(-(y1 - y0), (x1 - x0)) / len`.
    pub fn floor_polygon(&self) -> Vec<[f64; 2]> {
        let r = self.normalized();
        let (w, l) = (r.width, r.length);
        let Some([cx0, cy0, cx1, cy1]) = r.cutout_rect() else {
            return vec![[0.0, 0.0], [w, 0.0], [w, l], [0.0, l]];
        };
        match r.footprint {
            Footprint::Rectangle => vec![[0.0, 0.0], [w, 0.0], [w, l], [0.0, l]],
            Footprint::LShape { corner, .. } => match corner {
                CutoutCorner::FrontLeft => vec![[cx1, 0.0], [w, 0.0], [w, l], [0.0, l], [0.0, cy1], [cx1, cy1]],
                CutoutCorner::FrontRight => vec![[0.0, 0.0], [cx0, 0.0], [cx0, cy1], [w, cy1], [w, l], [0.0, l]],
                CutoutCorner::BackLeft => vec![[0.0, 0.0], [w, 0.0], [w, l], [cx1, l], [cx1, cy0], [0.0, cy0]],
                CutoutCorner::BackRight => vec![[0.0, 0.0], [w, 0.0], [w, cy0], [cx0, cy0], [cx0, l], [0.0, l]],
            },
            Footprint::UShape { side, .. } => match side {
                SlopeWall::Front => {
                    vec![[0.0, 0.0], [cx0, 0.0], [cx0, cy1], [cx1, cy1], [cx1, 0.0], [w, 0.0], [w, l], [0.0, l]]
                }
                SlopeWall::Back => {
                    vec![[0.0, 0.0], [w, 0.0], [w, l], [cx1, l], [cx1, cy0], [cx0, cy0], [cx0, l], [0.0, l]]
                }
                SlopeWall::Left => {
                    vec![[0.0, 0.0], [w, 0.0], [w, l], [0.0, l], [0.0, cy1], [cx1, cy1], [cx1, cy0], [0.0, cy0]]
                }
                SlopeWall::Right => {
                    vec![[0.0, 0.0], [w, 0.0], [w, cy0], [cx0, cy0], [cx0, cy1], [w, cy1], [w, l], [0.0, l]]
                }
            },
        }
    }

    /// All bounded vertical wall segments (4 for Rectangle, 6 for L-shape, 8 for U-shape).
    pub fn wall_segments(&self) -> Vec<WallSegment> {
        let poly = self.floor_polygon();
        let (w, l) = (self.width, self.length);
        let n = poly.len();
        let mut out = Vec::with_capacity(n);
        for i in 0..n {
            let [x0, y0] = poly[i];
            let [x1, y1] = poly[(i + 1) % n];
            let dx = x1 - x0;
            let dy = y1 - y0;
            let len = dx.hypot(dy);
            if len < 1e-9 {
                continue;
            }
            let (nx, ny) = (-dy / len, dx / len);
            let (side, is_inner) = if nx > 0.5 {
                (SlopeWall::Left, x0 > 1e-6)
            } else if nx < -0.5 {
                (SlopeWall::Right, (w - x0).abs() > 1e-6)
            } else if ny > 0.5 {
                (SlopeWall::Front, y0 > 1e-6)
            } else {
                (SlopeWall::Back, (l - y0).abs() > 1e-6)
            };
            out.push(WallSegment { x0, y0, x1, y1, normal: [nx, ny], side, is_inner });
        }
        out
    }

    /// Whether `(x, y)` lies inside or on the boundary of the floor footprint.
    #[inline]
    pub fn contains_xy(&self, x: f64, y: f64) -> bool {
        let eps = 1e-9;
        if x < -eps || x > self.width + eps || y < -eps || y > self.length + eps {
            return false;
        }
        if let Some([cx0, cy0, cx1, cy1]) = self.cutout_rect() {
            if x > cx0 + eps && x < cx1 - eps && y > cy0 + eps && y < cy1 - eps {
                return false;
            }
        }
        true
    }

    /// Exact signed distance from `(x, y)` to the nearest wall in the floor plane, m
    /// (positive inside the room, negative outside or inside a cutout).
    pub fn signed_wall_distance_xy(&self, x: f64, y: f64) -> f64 {
        let mut min_d = f64::INFINITY;
        for seg in self.wall_segments() {
            min_d = min_d.min(seg.dist_xy(x, y));
        }
        if self.contains_xy(x, y) {
            min_d
        } else {
            -min_d
        }
    }

    /// First vertical wall segment hit by the 2D ray `(ox, oy) + t · (dx, dy)` (`t > 1e-9`),
    /// returning `(t, segment)`.
    pub fn ray_hit_wall_2d(&self, ox: f64, oy: f64, dx: f64, dy: f64) -> Option<(f64, WallSegment)> {
        let mut best_t = f64::INFINITY;
        let mut best_seg = None;
        for seg in self.wall_segments() {
            let denom = seg.normal[0] * dx + seg.normal[1] * dy;
            if denom >= -1e-12 {
                continue;
            }
            let t = -seg.signed_dist(ox, oy) / denom;
            if t < -1e-9 || t >= best_t {
                continue;
            }
            let hx = ox + t.max(0.0) * dx;
            let hy = oy + t.max(0.0) * dy;
            let (lo, hi) = seg.span();
            let along = if seg.is_constant_x() { hy } else { hx };
            if along >= lo - 1e-6 && along <= hi + 1e-6 {
                best_t = t.max(0.0);
                best_seg = Some(seg);
            }
        }
        best_seg.map(|s| (best_t, s))
    }

    /// True if the open 2D segment `(ax, ay) → (bx, by)` crosses outside the floor footprint
    /// (e.g. cuts across a re-entrant corner of an L- or U-shaped room).
    pub fn segment_blocked_2d(&self, ax: f64, ay: f64, bx: f64, by: f64) -> bool {
        let Some([cx0, cy0, cx1, cy1]) = self.cutout_rect() else {
            return false;
        };
        // Liang–Barsky clip of the open segment against the open cutout box.
        let (dx, dy) = (bx - ax, by - ay);
        let (mut t0, mut t1) = (0.0_f64, 1.0_f64);
        for (p, q) in [(-dx, ax - cx0), (dx, cx1 - ax), (-dy, ay - cy0), (dy, cy1 - ay)] {
            if p.abs() < 1e-12 {
                if q <= 1e-9 {
                    return false;
                }
            } else {
                let r = q / p;
                if p < 0.0 {
                    t0 = t0.max(r);
                } else {
                    t1 = t1.min(r);
                }
            }
        }
        t1 - t0 > 1e-5
    }

    /// Re-entrant (270°) inner corner vertices of an L- or U-shaped footprint (1 for L, 2 for U).
    pub fn inner_corners(&self) -> Vec<[f64; 2]> {
        let Some([cx0, cy0, cx1, cy1]) = self.cutout_rect() else {
            return Vec::new();
        };
        let (w, l) = (self.width, self.length);
        let eps = 1e-6;
        let mut out = Vec::new();
        for [x, y] in [[cx0, cy0], [cx1, cy0], [cx1, cy1], [cx0, cy1]] {
            if x > eps && x < w - eps && y > eps && y < l - eps {
                out.push([x, y]);
            }
        }
        out
    }

    /// Exact flat centre deck rectangle `[x0, y0, x1, y1]` for a [`Ceiling::DoubleGable`] room,
    /// or `None` for other ceiling types (or when slopes meet at a ridge/apex).
    pub fn flat_deck_rect(&self) -> Option<[f64; 4]> {
        let r = self.normalized();
        let Ceiling::DoubleGable { slope_run, .. } = r.ceiling else {
            return None;
        };
        let x0 = slope_run;
        let x1 = r.width - slope_run;
        let y0 = slope_run;
        let y1 = r.length - slope_run;
        if x1 > x0 + 1e-4 && y1 > y0 + 1e-4 {
            Some([x0, y0, x1, y1])
        } else {
            None
        }
    }

    /// Exact ceiling height above the floor at `(x, y)`, m.
    pub fn ceiling_height_at(&self, x: f64, y: f64) -> f64 {
        let w = self.width.max(1e-6);
        let l = self.length.max(1e-6);
        match self.ceiling {
            Ceiling::Flat => self.height,
            Ceiling::Slanted { high_wall, high_height } => {
                let t = match high_wall {
                    SlopeWall::Back => (y / l).clamp(0.0, 1.0),
                    SlopeWall::Front => (1.0 - y / l).clamp(0.0, 1.0),
                    SlopeWall::Right => (x / w).clamp(0.0, 1.0),
                    SlopeWall::Left => (1.0 - x / w).clamp(0.0, 1.0),
                };
                self.height + (high_height - self.height) * t
            }
            Ceiling::Gable { ridge, peak_height } => {
                let u = match ridge {
                    RidgeAxis::FrontToBack => (x / w).clamp(0.0, 1.0),
                    RidgeAxis::LeftToRight => (y / l).clamp(0.0, 1.0),
                };
                let t = 1.0 - (2.0 * u - 1.0).abs();
                self.height + (peak_height - self.height) * t
            }
            Ceiling::DoubleGable { flat_height, slope_run } => {
                let r = slope_run.max(1e-6);
                let dx = x.clamp(0.0, w).min((w - x).clamp(0.0, w));
                let dy = y.clamp(0.0, l).min((l - y).clamp(0.0, l));
                let t = (dx.min(dy) / r).clamp(0.0, 1.0);
                self.height + (flat_height - self.height) * t
            }
        }
    }

    /// Exact weak gradient `(∂h/∂x, ∂h/∂y)` of the ceiling height at `(x, y)`.
    pub(crate) fn ceiling_gradient_at(&self, x: f64, y: f64) -> (f64, f64) {
        let r = self.normalized();
        let w = r.width.max(1e-6);
        let l = r.length.max(1e-6);
        match r.ceiling {
            Ceiling::Flat => (0.0, 0.0),
            Ceiling::Slanted { high_wall, high_height } => {
                let dh = high_height - r.height;
                match high_wall {
                    SlopeWall::Back => (0.0, dh / l),
                    SlopeWall::Front => (0.0, -dh / l),
                    SlopeWall::Right => (dh / w, 0.0),
                    SlopeWall::Left => (-dh / w, 0.0),
                }
            }
            Ceiling::Gable { ridge, peak_height } => {
                let dh = peak_height - r.height;
                match ridge {
                    RidgeAxis::FrontToBack => {
                        let s = dh / (0.5 * w);
                        if x <= 0.5 * w {
                            (s, 0.0)
                        } else {
                            (-s, 0.0)
                        }
                    }
                    RidgeAxis::LeftToRight => {
                        let s = dh / (0.5 * l);
                        if y <= 0.5 * l {
                            (0.0, s)
                        } else {
                            (0.0, -s)
                        }
                    }
                }
            }
            Ceiling::DoubleGable { flat_height, slope_run } => {
                let run = slope_run.max(1e-6);
                let s = (flat_height - r.height) / run;
                let dx = x.min(w - x);
                let dy = y.min(l - y);
                let d = dx.min(dy);
                if d >= run {
                    (0.0, 0.0)
                } else if dx <= dy {
                    (if x <= 0.5 * w { s } else { -s }, 0.0)
                } else {
                    (0.0, if y <= 0.5 * l { s } else { -s })
                }
            }
        }
    }

    /// Lowest ceiling height anywhere over the axis-aligned rectangle `[x0, x1] × [y0, y1]`, m.
    ///
    /// Because all supported ceilings are concave piecewise-linear functions of `(x, y)`, the
    /// minimum over a rectangle is always attained at one of its four corners.
    pub fn min_ceiling_over_rect(&self, x0: f64, y0: f64, x1: f64, y1: f64) -> f64 {
        self.ceiling_height_at(x0, y0)
            .min(self.ceiling_height_at(x1, y0))
            .min(self.ceiling_height_at(x0, y1))
            .min(self.ceiling_height_at(x1, y1))
    }

    /// Perpendicular distance from `p` to the nearest ceiling plane, m (`0` if on or above it).
    pub fn ceiling_clearance(&self, p: Point3) -> f64 {
        let q = [p.x, p.y, p.z];
        self.ceiling_planes().into_iter().map(|pl| pl.signed_dist(q)).fold(f64::INFINITY, f64::min).max(0.0)
    }

    /// Whether a point at `(x, y, z)` fits under the ceiling with at least `margin` vertical clearance.
    pub fn fits_under_ceiling(&self, x: f64, y: f64, z: f64, margin: f64) -> bool {
        z <= self.ceiling_height_at(x, y) - margin
    }

    /// Inward-facing ceiling plane(s) (1 for flat/slanted, 2 for gable, 5 for double gable).
    pub fn ceiling_planes(&self) -> Vec<RoomPlane> {
        let r = self.normalized();
        let w = r.width.max(1e-6);
        let l = r.length.max(1e-6);
        match r.ceiling {
            Ceiling::Flat => {
                vec![RoomPlane { normal: [0.0, 0.0, -1.0], offset: r.height, kind: RoomPlaneKind::Ceiling(0) }]
            }
            Ceiling::Slanted { high_wall, high_height } => {
                let dh = high_height - r.height;
                let (nx, ny, off) = match high_wall {
                    SlopeWall::Back => {
                        let s = dh / l;
                        let inv = 1.0 / (1.0 + s * s).sqrt();
                        (0.0, s * inv, r.height * inv)
                    }
                    SlopeWall::Front => {
                        let s = dh / l;
                        let inv = 1.0 / (1.0 + s * s).sqrt();
                        (0.0, -s * inv, high_height * inv)
                    }
                    SlopeWall::Right => {
                        let s = dh / w;
                        let inv = 1.0 / (1.0 + s * s).sqrt();
                        (s * inv, 0.0, r.height * inv)
                    }
                    SlopeWall::Left => {
                        let s = dh / w;
                        let inv = 1.0 / (1.0 + s * s).sqrt();
                        (-s * inv, 0.0, high_height * inv)
                    }
                };
                let nz = -(1.0 - nx * nx - ny * ny).max(0.0).sqrt();
                vec![RoomPlane { normal: [nx, ny, nz], offset: off, kind: RoomPlaneKind::Ceiling(0) }]
            }
            Ceiling::Gable { ridge, peak_height } => {
                let dh = peak_height - r.height;
                match ridge {
                    RidgeAxis::FrontToBack => {
                        let s = dh / (0.5 * w);
                        let inv = 1.0 / (1.0 + s * s).sqrt();
                        vec![
                            RoomPlane {
                                normal: [s * inv, 0.0, -inv],
                                offset: r.height * inv,
                                kind: RoomPlaneKind::Ceiling(0),
                            },
                            RoomPlane {
                                normal: [-s * inv, 0.0, -inv],
                                offset: (r.height + s * w) * inv,
                                kind: RoomPlaneKind::Ceiling(1),
                            },
                        ]
                    }
                    RidgeAxis::LeftToRight => {
                        let s = dh / (0.5 * l);
                        let inv = 1.0 / (1.0 + s * s).sqrt();
                        vec![
                            RoomPlane {
                                normal: [0.0, s * inv, -inv],
                                offset: r.height * inv,
                                kind: RoomPlaneKind::Ceiling(0),
                            },
                            RoomPlane {
                                normal: [0.0, -s * inv, -inv],
                                offset: (r.height + s * l) * inv,
                                kind: RoomPlaneKind::Ceiling(1),
                            },
                        ]
                    }
                }
            }
            Ceiling::DoubleGable { flat_height, slope_run } => {
                let run = slope_run.max(1e-6);
                let s = (flat_height - r.height) / run;
                let inv = 1.0 / (1.0 + s * s).sqrt();
                let mut planes = vec![
                    RoomPlane { normal: [s * inv, 0.0, -inv], offset: r.height * inv, kind: RoomPlaneKind::Ceiling(1) },
                    RoomPlane {
                        normal: [-s * inv, 0.0, -inv],
                        offset: (r.height + s * w) * inv,
                        kind: RoomPlaneKind::Ceiling(2),
                    },
                    RoomPlane { normal: [0.0, s * inv, -inv], offset: r.height * inv, kind: RoomPlaneKind::Ceiling(3) },
                    RoomPlane {
                        normal: [0.0, -s * inv, -inv],
                        offset: (r.height + s * l) * inv,
                        kind: RoomPlaneKind::Ceiling(4),
                    },
                ];
                if r.flat_deck_rect().is_some() {
                    planes.insert(
                        0,
                        RoomPlane { normal: [0.0, 0.0, -1.0], offset: flat_height, kind: RoomPlaneKind::Ceiling(0) },
                    );
                }
                planes
            }
        }
    }

    /// All inward-facing boundary planes of the room (walls + floor + ceiling planes).
    pub fn all_planes(&self) -> Vec<RoomPlane> {
        let mut out: Vec<RoomPlane> = self.wall_segments().into_iter().map(|s| s.to_plane()).collect();
        out.push(RoomPlane { normal: [0.0, 0.0, 1.0], offset: 0.0, kind: RoomPlaneKind::Floor });
        out.extend(self.ceiling_planes());
        out
    }

    /// Integrate `(volume, ceiling_surface_area)` over an axis-aligned rectangle `[x0, y0, x1, y1]`
    /// to high accuracy, respecting all ceiling crease lines.
    fn integrate_ceiling_over_rect(&self, rect: [f64; 4]) -> (f64, f64) {
        let r = self.normalized();
        let [x0, y0, x1, y1] = rect;
        if x1 <= x0 + 1e-12 || y1 <= y0 + 1e-12 {
            return (0.0, 0.0);
        }
        let area = (x1 - x0) * (y1 - y0);
        match r.ceiling {
            Ceiling::Flat => (area * r.height, area),
            Ceiling::Slanted { .. } => {
                let h_mid = r.ceiling_height_at(0.5 * (x0 + x1), 0.5 * (y0 + y1));
                let (hx, hy) = r.ceiling_gradient_at(0.5 * (x0 + x1), 0.5 * (y0 + y1));
                (area * h_mid, area * (1.0 + hx * hx + hy * hy).sqrt())
            }
            Ceiling::Gable { ridge, .. } => {
                // Split along the centre ridge if it crosses this rectangle.
                let mut vol = 0.0;
                let mut surf = 0.0;
                let pieces: Vec<[f64; 4]> = match ridge {
                    RidgeAxis::FrontToBack => {
                        let xm = 0.5 * r.width;
                        if x0 < xm && xm < x1 {
                            vec![[x0, y0, xm, y1], [xm, y0, x1, y1]]
                        } else {
                            vec![rect]
                        }
                    }
                    RidgeAxis::LeftToRight => {
                        let ym = 0.5 * r.length;
                        if y0 < ym && ym < y1 {
                            vec![[x0, y0, x1, ym], [x0, ym, x1, y1]]
                        } else {
                            vec![rect]
                        }
                    }
                };
                for [ax, ay, bx, by] in pieces {
                    let a = (bx - ax) * (by - ay);
                    let mx = 0.5 * (ax + bx);
                    let my = 0.5 * (ay + by);
                    let h_mid = r.ceiling_height_at(mx, my);
                    let (hx, hy) = r.ceiling_gradient_at(mx, my);
                    vol += a * h_mid;
                    surf += a * (1.0 + hx * hx + hy * hy).sqrt();
                }
                (vol, surf)
            }
            Ceiling::DoubleGable { flat_height, slope_run } => {
                // Exact closed form when rect is the full box; composite split + Gauss for sub-rects.
                if x0.abs() < 1e-9 && y0.abs() < 1e-9 && (x1 - r.width).abs() < 1e-9 && (y1 - r.length).abs() < 1e-9 {
                    let (w, l) = (r.width, r.length);
                    let reff = slope_run.min(0.5 * w.min(l));
                    let dh = flat_height - r.height;
                    let s = if slope_run > 1e-6 { dh / slope_run } else { 0.0 };
                    let h_top = r.height + s * reff;
                    let vol =
                        w * l * r.height + (h_top - r.height) * (w * l - reff * (w + l) + (4.0 / 3.0) * reff * reff);
                    let flat_a = (w - 2.0 * reff).max(0.0) * (l - 2.0 * reff).max(0.0);
                    let sloped_proj = (w * l - flat_a).max(0.0);
                    let surf = flat_a + sloped_proj * (1.0 + s * s).sqrt();
                    return (vol, surf);
                }
                // General sub-rectangle (for L/U cutouts): split along axis-aligned seams
                // (`slope_run`, mid-lines, `dim - slope_run`) so each sub-cell sits inside a
                // single quadrant and on one side of `slope_run`, then integrate exactly in closed
                // form (handling the 45° hip crease `min(u, v)` analytically via its antiderivative).
                let reff = slope_run.min(0.5 * r.width.min(r.length));
                let dh = flat_height - r.height;
                let s = if slope_run > 1e-6 { dh / slope_run } else { 0.0 };
                let sec = (1.0 + s * s).sqrt();
                let mut xs = vec![x0, x1];
                let mut ys = vec![y0, y1];
                for cx in [reff, 0.5 * r.width, r.width - reff] {
                    if cx > x0 + 1e-9 && cx < x1 - 1e-9 {
                        xs.push(cx);
                    }
                }
                for cy in [reff, 0.5 * r.length, r.length - reff] {
                    if cy > y0 + 1e-9 && cy < y1 - 1e-9 {
                        ys.push(cy);
                    }
                }
                xs.sort_by(f64::total_cmp);
                ys.sort_by(f64::total_cmp);
                // Exact antiderivative F(u, v) = ∫₀ᵘ ∫₀ᵛ min(a, b) db da = m²(3M − m)/6.
                let f_min = |u: f64, v: f64| -> f64 {
                    let m = u.min(v);
                    let big = u.max(v);
                    m * m * (3.0 * big - m) / 6.0
                };
                let mut vol = 0.0;
                let mut surf = 0.0;
                for wx in xs.windows(2) {
                    let dx = wx[1] - wx[0];
                    if dx < 1e-12 {
                        continue;
                    }
                    let mid_x = 0.5 * (wx[0] + wx[1]);
                    let (u0, u1) =
                        if mid_x <= 0.5 * r.width { (wx[0], wx[1]) } else { (r.width - wx[1], r.width - wx[0]) };
                    for wy in ys.windows(2) {
                        let dy = wy[1] - wy[0];
                        if dy < 1e-12 {
                            continue;
                        }
                        let mid_y = 0.5 * (wy[0] + wy[1]);
                        let (v0, v1) =
                            if mid_y <= 0.5 * r.length { (wy[0], wy[1]) } else { (r.length - wy[1], r.length - wy[0]) };
                        let cell_a = dx * dy;
                        let in_u = u1 <= reff + 1e-9;
                        let in_v = v1 <= reff + 1e-9;
                        if !in_u && !in_v {
                            // Central flat deck: h = r.height + s * reff.
                            vol += cell_a * (r.height + s * reff);
                            surf += cell_a;
                        } else if in_u && !in_v {
                            // Pure x-slope strip: h = r.height + s * u.
                            vol += cell_a * (r.height + s * 0.5 * (u0 + u1));
                            surf += cell_a * sec;
                        } else if !in_u && in_v {
                            // Pure y-slope strip: h = r.height + s * v.
                            vol += cell_a * (r.height + s * 0.5 * (v0 + v1));
                            surf += cell_a * sec;
                        } else {
                            // Corner hip region: h = r.height + s * min(u, v).
                            let int_min = f_min(u1, v1) - f_min(u0, v1) - f_min(u1, v0) + f_min(u0, v0);
                            vol += cell_a * r.height + s * int_min;
                            surf += cell_a * sec;
                        }
                    }
                }
                (vol, surf)
            }
        }
    }

    /// Area of the ceiling (sloped surface area, not projected floor area), m².
    pub fn ceiling_area(&self) -> f64 {
        let r = self.normalized();
        let (_, full_surf) = r.integrate_ceiling_over_rect([0.0, 0.0, r.width, r.length]);
        match r.cutout_rect() {
            None => full_surf,
            Some(cut) => (full_surf - r.integrate_ceiling_over_rect(cut).1).max(0.0),
        }
    }

    /// Exact area of one vertical wall segment under the room's ceiling, m².
    pub fn wall_segment_area(&self, seg: WallSegment) -> f64 {
        let r = self.normalized();
        let len = seg.len();
        if len < 1e-9 {
            return 0.0;
        }
        // Collect parameter breakpoints t ∈ [0, 1] where ceiling creases intersect this segment.
        let mut ts = vec![0.0_f64, 1.0_f64];
        let mut push_t = |t: f64| {
            if t > 1e-6 && t < 1.0 - 1e-6 {
                ts.push(t);
            }
        };
        let (dx, dy) = (seg.x1 - seg.x0, seg.y1 - seg.y0);
        match r.ceiling {
            Ceiling::Flat | Ceiling::Slanted { .. } => {}
            Ceiling::Gable { ridge, .. } => match ridge {
                RidgeAxis::FrontToBack if dx.abs() > 1e-9 => push_t((0.5 * r.width - seg.x0) / dx),
                RidgeAxis::LeftToRight if dy.abs() > 1e-9 => push_t((0.5 * r.length - seg.y0) / dy),
                _ => {}
            },
            Ceiling::DoubleGable { slope_run, .. } => {
                if dx.abs() > 1e-9 {
                    for cx in [
                        slope_run,
                        0.5 * r.width,
                        r.width - slope_run,
                        seg.y0,
                        r.length - seg.y0,
                        r.width - seg.y0,
                        r.width - (r.length - seg.y0),
                    ] {
                        push_t((cx - seg.x0) / dx);
                    }
                }
                if dy.abs() > 1e-9 {
                    for cy in [
                        slope_run,
                        0.5 * r.length,
                        r.length - slope_run,
                        seg.x0,
                        r.width - seg.x0,
                        r.length - seg.x0,
                        r.length - (r.width - seg.x0),
                    ] {
                        push_t((cy - seg.y0) / dy);
                    }
                }
            }
        }
        ts.sort_by(f64::total_cmp);
        let mut area = 0.0;
        for w in ts.windows(2) {
            let dt = w[1] - w[0];
            if dt < 1e-9 {
                continue;
            }
            let h0 = r.ceiling_height_at(seg.x0 + w[0] * dx, seg.y0 + w[0] * dy);
            let h1 = r.ceiling_height_at(seg.x0 + w[1] * dx, seg.y0 + w[1] * dy);
            area += 0.5 * (h0 + h1) * dt * len;
        }
        area
    }

    /// Total area of all vertical walls, m².
    pub fn wall_area_total(&self) -> f64 {
        self.wall_segments().into_iter().map(|s| self.wall_segment_area(s)).sum()
    }

    pub fn volume(&self) -> f64 {
        let r = self.normalized();
        let (full_vol, _) = r.integrate_ceiling_over_rect([0.0, 0.0, r.width, r.length]);
        match r.cutout_rect() {
            None => full_vol,
            Some(cut) => (full_vol - r.integrate_ceiling_over_rect(cut).0).max(0.0),
        }
    }

    pub fn surface(&self) -> f64 {
        self.floor_area() + self.ceiling_area() + self.wall_area_total()
    }

    /// `p` moved inside the room, at least `margin` from every wall (including L/U inner walls),
    /// the floor and the ceiling.
    pub fn clamp(&self, p: Point3, margin: f64) -> Point3 {
        let c = |v: f64, lo: f64, hi: f64| {
            if lo <= hi {
                v.clamp(lo, hi)
            } else {
                0.5 * (lo + hi)
            }
        };
        let (x, y) = if self.is_rectangular() {
            (
                c(p.x, margin.min(self.width * 0.5), (self.width - margin).max(self.width * 0.5)),
                c(p.y, margin.min(self.length * 0.5), (self.length - margin).max(self.length * 0.5)),
            )
        } else if self.signed_wall_distance_xy(p.x, p.y) >= margin - 1e-9 {
            (p.x, p.y)
        } else {
            // Project onto the eroded maximal bars and pick the nearest valid interior point.
            let mut best = (p.x.clamp(0.0, self.width), p.y.clamp(0.0, self.length));
            let mut best_d2 = f64::INFINITY;
            for [x0, y0, x1, y1] in self.maximal_rects() {
                let mx = margin.min(0.5 * (x1 - x0));
                let my = margin.min(0.5 * (y1 - y0));
                let cx = c(p.x, x0 + mx, x1 - mx);
                let cy = c(p.y, y0 + my, y1 - my);
                let d2 = (cx - p.x).powi(2) + (cy - p.y).powi(2);
                if d2 < best_d2 {
                    best_d2 = d2;
                    best = (cx, cy);
                }
            }
            best
        };
        let h = self.ceiling_height_at(x, y);
        let mz = margin.min(h * 0.5);
        let z = c(p.z, mz, (h - mz).max(mz));
        Point3 { x, y, z }
    }

    /// Clamp an axis-aligned rectangle `(x, y, w, d)` completely inside the floor plan (shrinking
    /// only if it does not fit inside any maximal wing), keeping the smallest move from `(x, y)`.
    pub fn clamp_rect(&self, x: f64, y: f64, w: f64, d: f64) -> (f64, f64, f64, f64) {
        let w_in = if w.is_finite() { w.max(0.1) } else { 0.5 };
        let d_in = if d.is_finite() { d.max(0.1) } else { 0.5 };
        let x_in = if x.is_finite() { x } else { 0.0 };
        let y_in = if y.is_finite() { y } else { 0.0 };
        if self.is_rectangular() {
            let cw = w_in.min(self.width);
            let cd = d_in.min(self.length);
            return (x_in.clamp(0.0, self.width - cw), y_in.clamp(0.0, self.length - cd), cw, cd);
        }
        let mut best: Option<(f64, f64, f64, f64, f64, f64)> = None; // (shrink_loss, dist2, cx, cy, cw, cd)
        for [rx0, ry0, rx1, ry1] in self.maximal_rects() {
            let rw = (rx1 - rx0).max(0.1);
            let rd = (ry1 - ry0).max(0.1);
            let cw = w_in.min(rw);
            let cd = d_in.min(rd);
            let cx = x_in.clamp(rx0, rx1 - cw);
            let cy = y_in.clamp(ry0, ry1 - cd);
            let shrink = (w_in - cw) + (d_in - cd);
            let d2 = (cx - x_in).powi(2) + (cy - y_in).powi(2);
            let better =
                best.is_none_or(|(bs, bd2, ..)| shrink < bs - 1e-6 || ((shrink - bs).abs() <= 1e-6 && d2 < bd2));
            if better {
                best = Some((shrink, d2, cx, cy, cw, cd));
            }
        }
        match best {
            Some((_, _, cx, cy, cw, cd)) => (cx, cy, cw, cd),
            None => (0.0, 0.0, w_in.min(self.width), d_in.min(self.length)),
        }
    }

    pub fn is_valid(&self) -> bool {
        let xy_ok = [self.width, self.length].iter().all(|v| v.is_finite() && *v >= 1.5 && *v <= 40.0);
        if !xy_ok || !self.height.is_finite() {
            return false;
        }
        let ceil_ok = match self.ceiling {
            Ceiling::Flat => (1.5..=40.0).contains(&self.height),
            Ceiling::Slanted { high_height, .. } => {
                high_height.is_finite()
                    && self.height.min(high_height) >= 0.5
                    && self.height.max(high_height) >= 1.5
                    && self.height.max(high_height) <= 40.0
            }
            Ceiling::Gable { peak_height, .. } => {
                peak_height.is_finite()
                    && self.height.min(peak_height) >= 0.5
                    && self.height.max(peak_height) >= 1.5
                    && self.height.max(peak_height) <= 40.0
            }
            Ceiling::DoubleGable { flat_height, slope_run } => {
                flat_height.is_finite()
                    && slope_run.is_finite()
                    && slope_run > 0.0
                    && slope_run <= 0.5 * self.width.min(self.length) + 1e-6
                    && self.height.min(flat_height) >= 0.5
                    && self.height.max(flat_height) >= 1.5
                    && self.height.max(flat_height) <= 40.0
            }
        };
        if !ceil_ok {
            return false;
        }
        match self.footprint {
            Footprint::Rectangle => true,
            Footprint::LShape { cut_width, cut_length, .. } => {
                cut_width.is_finite()
                    && cut_length.is_finite()
                    && cut_width >= MIN_CUTOUT_M - 1e-6
                    && cut_length >= MIN_CUTOUT_M - 1e-6
                    && self.width - cut_width >= MIN_WING_M - 1e-6
                    && self.length - cut_length >= MIN_WING_M - 1e-6
            }
            Footprint::UShape { side, notch_width, notch_depth, notch_offset } => {
                let (along, perp) = match side {
                    SlopeWall::Front | SlopeWall::Back => (self.width, self.length),
                    SlopeWall::Left | SlopeWall::Right => (self.length, self.width),
                };
                notch_width.is_finite()
                    && notch_depth.is_finite()
                    && notch_offset.is_finite()
                    && notch_width >= MIN_CUTOUT_M - 1e-6
                    && notch_depth >= MIN_CUTOUT_M - 1e-6
                    && perp - notch_depth >= MIN_WING_M - 1e-6
                    && 0.5 * (along - notch_width) - notch_offset.abs() >= MIN_WING_M - 1e-6
            }
        }
    }

    /// Horizontal distance over which the ceiling rises from low to high (full wall-to-wall span
    /// for a slanted ceiling, half-span to the centre ridge for a symmetric gable, or the
    /// horizontal slope run from each wall for a double gable), m.
    pub fn slope_run(&self) -> f64 {
        match self.ceiling {
            Ceiling::Flat => 0.0,
            Ceiling::Slanted { high_wall, .. } => match high_wall {
                SlopeWall::Front | SlopeWall::Back => self.length,
                SlopeWall::Left | SlopeWall::Right => self.width,
            },
            Ceiling::Gable { ridge, .. } => match ridge {
                RidgeAxis::FrontToBack => 0.5 * self.width,
                RidgeAxis::LeftToRight => 0.5 * self.length,
            },
            Ceiling::DoubleGable { slope_run, .. } => slope_run.clamp(0.0, 0.5 * self.width.min(self.length)),
        }
    }

    /// Full horizontal wall-to-wall span along the ceiling's sloped axis, m (`0` when flat).
    pub fn slope_span(&self) -> f64 {
        match self.ceiling {
            Ceiling::Flat => 0.0,
            Ceiling::Slanted { high_wall, .. } => match high_wall {
                SlopeWall::Front | SlopeWall::Back => self.length,
                SlopeWall::Left | SlopeWall::Right => self.width,
            },
            Ceiling::Gable { ridge, .. } => match ridge {
                RidgeAxis::FrontToBack => self.width,
                RidgeAxis::LeftToRight => self.length,
            },
            Ceiling::DoubleGable { .. } => self.width.min(self.length),
        }
    }

    /// Ceiling pitch angle from horizontal, degrees (`0.0` when flat).
    pub fn slope_angle_deg(&self) -> f64 {
        let run = self.slope_run();
        if run <= 1e-6 || self.is_flat() {
            return 0.0;
        }
        (self.max_height() - self.min_height()).atan2(run).to_degrees()
    }

    /// Copy with the ceiling recalculated from `angle_deg` (degrees from horizontal, `0..=75°`).
    /// For slanted/gable, recomputes the high/peak height keeping the low wall fixed.
    /// For double gable (attic), recomputes `slope_run` keeping eave and flat-top heights fixed
    /// (lowering `flat_height` only if the slope is too shallow to reach it before mid-room).
    pub fn with_slope_angle_deg(&self, angle_deg: f64, max_height: f64) -> Option<Self> {
        if !angle_deg.is_finite() || !(0.0..=75.0).contains(&angle_deg) {
            return None;
        }
        let r = self.normalized();
        let lo = r.min_height();
        let tan = angle_deg.to_radians().tan();
        let next = match r.ceiling {
            Ceiling::Flat => return None,
            Ceiling::Slanted { high_wall, .. } => {
                let run = r.slope_run();
                if run <= 1e-6 {
                    return None;
                }
                let hi = (lo + run * tan).clamp(lo.max(1.5), max_height.max(1.5));
                Self::slanted(r.width, r.length, lo, hi, high_wall).with_footprint(r.footprint)
            }
            Ceiling::Gable { ridge, .. } => {
                let run = r.slope_run();
                if run <= 1e-6 {
                    return None;
                }
                let hi = (lo + run * tan).clamp(lo.max(1.5), max_height.max(1.5));
                Self::gable(r.width, r.length, lo, hi, ridge).with_footprint(r.footprint)
            }
            Ceiling::DoubleGable { flat_height, slope_run } => {
                let max_run = (0.5 * r.width.min(r.length)).max(0.1);
                let dh = (flat_height - lo).max(0.0);
                let (hi, new_run) = if tan <= 1e-4 {
                    (lo.max(1.5), max_run)
                } else if dh <= 1e-4 {
                    let hi = (lo + slope_run * tan).clamp(lo.max(1.5), max_height.max(1.5));
                    (hi, slope_run)
                } else {
                    let wanted_run = dh / tan;
                    if wanted_run <= max_run {
                        (flat_height, wanted_run.clamp(0.10_f64.min(max_run), max_run))
                    } else {
                        // Angle too shallow to reach flat_height before mid-room: clamp run to max_run
                        // and lower flat_height to match the requested pitch angle.
                        let hi = (lo + max_run * tan).clamp(lo.max(1.5), max_height.max(1.5));
                        (hi, max_run)
                    }
                };
                Self::double_gable(r.width, r.length, lo, hi, new_run).with_footprint(r.footprint)
            }
        }
        .normalized();
        next.is_valid().then_some(next)
    }

    /// Copy with a new horizontal `slope_run` for a [`Ceiling::DoubleGable`] room.
    pub fn with_double_gable_run(&self, slope_run: f64) -> Option<Self> {
        if !slope_run.is_finite() || slope_run <= 0.0 {
            return None;
        }
        let r = self.normalized();
        let Ceiling::DoubleGable { flat_height, .. } = r.ceiling else {
            return None;
        };
        let next = Self::double_gable(r.width, r.length, r.height, flat_height, slope_run)
            .with_footprint(r.footprint)
            .normalized();
        next.is_valid().then_some(next)
    }

    /// Describe the 2D cross-section along the sloped axis, if rectangular and separable:
    /// `(slope_axis: 0=x | 1=y, span, h0, h1, is_gable)`.
    pub(crate) fn sloped_section(&self) -> Option<(usize, f64, f64, f64, bool)> {
        if !self.is_rectangular() || self.is_flat() {
            return None;
        }
        match self.ceiling {
            Ceiling::Flat | Ceiling::DoubleGable { .. } => None,
            Ceiling::Slanted { high_wall, high_height } => match high_wall {
                SlopeWall::Back => Some((1, self.length, self.height, high_height, false)),
                SlopeWall::Front => Some((1, self.length, high_height, self.height, false)),
                SlopeWall::Right => Some((0, self.width, self.height, high_height, false)),
                SlopeWall::Left => Some((0, self.width, high_height, self.height, false)),
            },
            Ceiling::Gable { ridge, peak_height } => {
                let (eave, peak) = (self.height.min(peak_height), self.height.max(peak_height));
                match ridge {
                    RidgeAxis::FrontToBack => Some((0, self.width, eave, peak, true)),
                    RidgeAxis::LeftToRight => Some((1, self.length, eave, peak, true)),
                }
            }
        }
    }
}

/// Where everything is.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Geometry {
    pub room: RoomDims,
    /// The main seat (mic point 0).
    pub listener: Point3,
    /// Speaker positions by output channel.
    pub speakers: BTreeMap<usize, Point3>,
}

impl Geometry {
    pub fn distance(&self, channel: usize) -> Option<f64> {
        self.speakers.get(&channel).map(|p| p.dist(&self.listener))
    }

    /// Angle the two speakers span at the seat (horizontal plane), degrees (`0..=180`).
    pub fn stereo_angle_deg(&self, left: usize, right: usize) -> Option<f64> {
        let (l, r) = (self.speakers.get(&left)?, self.speakers.get(&right)?);
        let (lx, ly) = (l.x - self.listener.x, l.y - self.listener.y);
        let (rx, ry) = (r.x - self.listener.x, r.y - self.listener.y);
        let dl = lx.hypot(ly);
        let dr = rx.hypot(ry);
        if dl < 1e-9 || dr < 1e-9 {
            return Some(0.0);
        }
        let cos = ((lx * rx + ly * ry) / (dl * dr)).clamp(-1.0, 1.0);
        Some(cos.acos().to_degrees())
    }

    /// Absolute position of a mic point offset (dx to the right, dy toward the back).
    pub fn offset(&self, dx: f64, dy: f64) -> Point3 {
        self.room.clamp(Point3 { x: self.listener.x + dx, y: self.listener.y + dy, z: self.listener.z }, 0.1)
    }
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct Mode {
    /// For flat rooms: `[nx, ny, nz]`.
    /// For sloped rooms along `y`: `[nx, m2d, 0]`.
    /// For sloped rooms along `x`: `[m2d, ny, 0]`.
    pub(crate) n: [u32; 3],
    pub(crate) omega: f64,
    pub(crate) lambda: f64,
    /// Damping constant δₙ, 1/s (the mode's amplitude decays as e^(−δₙ t)).
    pub(crate) delta: f64,
    /// Relative damping factor vs an oblique/diffuse mode (cached so RT60 sweeps can rescale `delta`
    /// without re-solving the geometry).
    pub(crate) damp_factor: f64,
}

#[derive(Clone, Debug)]
pub(crate) enum ModalBasis {
    /// Rectangular box: separable cosines along x, y and z.
    Box,
    /// Rectangular sloped/gable room: 1D cosine along the flat axis, 2D eigenmodes along `(slope_axis, z)`.
    Sloped {
        /// `0` if ceiling varies with `x`, `1` if ceiling varies with `y`.
        slope_axis: usize,
        cs: Arc<CrossSection2D>,
    },
    /// Non-rectangular (L/U) room with a flat ceiling: 2D FEM floor modes × 1D vertical cosines.
    Floor2D { floor: Arc<FloorModes2D> },
    /// General non-separable 3D room (DoubleGable attic, or L/U with slanted/gable/attic ceiling).
    Full3D { modal3d: Arc<Modal3D> },
}

/// Share of a room's low-frequency absorption that sits on its boundaries (walls, floor and
/// ceiling flexing, windows, bass traps) rather than in what stands in the volume (upholstery).
/// Below ~150 Hz panel and membrane absorption of the construction dominates in homes; the rest
/// damps every mode alike. A modelling assumption, not a measured constant.
pub const BOUNDARY_ABSORPTION_SHARE: f64 = 0.7;

/// Damping of mode `n` relative to an oblique mode (which decays like the diffuse field, at the
/// room's RT60): 1 for oblique modes, ≈ 0.8–0.95 for tangential and ≈ 0.7–0.85 for axial ones in a living room.
///
/// For absorption spread evenly over the boundaries, first-order perturbation of the rigid-wall
/// modes gives δₙ = (c/2) Σᵢ εᵢ (βᵢ₀ + βᵢ₁) / Lᵢ with εᵢ = 2 if nᵢ > 0 and 1 if nᵢ = 0 (Morse &
/// Ingard, *Theoretical Acoustics*, §9.5): an axial mode only grazes four of the six surfaces.
/// Relative to an oblique mode that is κ = Σ εᵢ/Lᵢ / (2 Σ 1/Lᵢ); the share of the absorption not on
/// the boundaries ([`BOUNDARY_ABSORPTION_SHARE`]) damps every mode alike.
pub fn mode_damping_factor(room: RoomDims, n: [u32; 3]) -> f64 {
    let l = [room.width, room.length, room.mean_height()];
    let inv: f64 = l.iter().map(|li| 1.0 / li.max(1e-3)).sum();
    let eps: f64 = (0..3).map(|i| if n[i] > 0 { 2.0 } else { 1.0 } / l[i].max(1e-3)).sum();
    let kappa = eps / (2.0 * inv);
    1.0 - BOUNDARY_ABSORPTION_SHARE * (1.0 - kappa)
}

/// Modal model of a room (rectangular box, mono-pitch slanted ceiling, or symmetric gable ceiling).
#[derive(Clone, Debug)]
pub struct ModalModel {
    pub room: RoomDims,
    pub c: f64,
    /// Reverberation time of the diffuse field (and of the oblique modes), s.
    pub rt60_s: f64,
    pub(crate) basis: ModalBasis,
    pub(crate) modes: Vec<Mode>,
}

impl ModalModel {
    /// All modes up to `f_max`, damped for a diffuse-field reverberation time `rt60_s`.
    pub fn new(room: RoomDims, f_max: f64, rt60_s: f64, c: f64) -> Self {
        let room = room.normalized();
        let delta0 = 6.91 / rt60_s.max(0.05);
        // Diffuse-field boundary-to-volume reference ratio 2S/V (Morse & Ingard §9.5).
        let diffuse_r = (2.0 * room.surface() / room.volume().max(1e-6)).max(1e-6);

        // 1. Rectangular + Slanted or Single Gable: separable 1D cosine × 2D Legendre.
        if let Some((slope_axis, span, h0, h1, is_gable)) = room.sloped_section() {
            let cs = CrossSection2D::solve_cached(span, h0, h1, is_gable, f_max, c);
            let par_len = if slope_axis == 0 { room.length } else { room.width }.max(1e-3);
            let n_par_max = (2.0 * f_max * par_len / c).floor() as u32;
            let k_max = 2.0 * PI * f_max / c;
            let k_max_sq = k_max * k_max;

            let mut modes = Vec::new();
            for n_par in 0..=n_par_max {
                let k_par = n_par as f64 * PI / par_len;
                let k_par_sq = k_par * k_par;
                let lam_par = if n_par == 0 { 1.0 } else { 0.5 };
                let eps_par = if n_par == 0 { 1.0 } else { 2.0 };
                let r_par = 2.0 * eps_par / par_len;
                for (m2d, m) in cs.modes.iter().enumerate() {
                    let k2 = k_par_sq + m.k2;
                    if k2 > k_max_sq * (1.0 + 1e-6) {
                        continue;
                    }
                    let omega = c * k2.sqrt();
                    let kappa = ((r_par + m.gamma) / diffuse_r).clamp(0.4, 1.5);
                    let damp_factor = 1.0 - BOUNDARY_ABSORPTION_SHARE * (1.0 - kappa);
                    let delta = delta0 * damp_factor;
                    let n = if slope_axis == 0 { [m2d as u32, n_par, 0] } else { [n_par, m2d as u32, 0] };
                    modes.push(Mode { n, omega, lambda: lam_par, delta, damp_factor });
                }
            }
            return Self { room, c, rt60_s, basis: ModalBasis::Sloped { slope_axis, cs }, modes };
        }

        // 2. Non-rectangular (L/U) + Flat ceiling: exact 2D FEM × 1D vertical cosines.
        if !room.is_rectangular() && room.is_flat() {
            let floor = FloorModes2D::solve_cached(room, f_max, c);
            let h = room.height.max(1e-3);
            let nz_max = (2.0 * f_max * h / c).floor() as u32;
            let k_max = 2.0 * PI * f_max / c;
            let k_max_sq = k_max * k_max;
            let mut modes = Vec::new();
            for nz in 0..=nz_max {
                let kz = nz as f64 * PI / h;
                let kz_sq = kz * kz;
                let lam_z = if nz == 0 { 1.0 } else { 0.5 };
                let eps_z = if nz == 0 { 1.0 } else { 2.0 };
                let r_z = 2.0 * eps_z / h;
                for (m2d, m) in floor.modes.iter().enumerate() {
                    let k2 = kz_sq + m.k2;
                    if k2 > k_max_sq * (1.0 + 1e-6) {
                        continue;
                    }
                    let omega = c * k2.sqrt();
                    let kappa = ((r_z + m.gamma) / diffuse_r).clamp(0.4, 1.5);
                    let damp_factor = 1.0 - BOUNDARY_ABSORPTION_SHARE * (1.0 - kappa);
                    let delta = delta0 * damp_factor;
                    modes.push(Mode { n: [m2d as u32, 0, nz], omega, lambda: lam_z, delta, damp_factor });
                }
            }
            return Self { room, c, rt60_s, basis: ModalBasis::Floor2D { floor }, modes };
        }

        // 3. General 3D non-separable room: DoubleGable attic, or L/U with non-flat ceiling.
        if !room.is_flat() || !room.is_rectangular() {
            let modal3d = Modal3D::solve_cached(room, f_max, c);
            let mut modes = Vec::with_capacity(modal3d.modes.len());
            for (mi, m) in modal3d.modes.iter().enumerate() {
                let omega = c * m.k2.sqrt();
                let kappa = (m.gamma / diffuse_r).clamp(0.4, 1.5);
                let damp_factor = 1.0 - BOUNDARY_ABSORPTION_SHARE * (1.0 - kappa);
                let delta = delta0 * damp_factor;
                modes.push(Mode { n: [mi as u32, 0, 0], omega, lambda: 1.0, delta, damp_factor });
            }
            return Self { room, c, rt60_s, basis: ModalBasis::Full3D { modal3d }, modes };
        }

        // 4. Rectangular + Flat ceiling: exact analytical 3D cosines.
        let h = room.mean_height();
        let l = [room.width, room.length, h];
        let nmax: Vec<u32> = l.iter().map(|li| (2.0 * f_max * li / c).floor() as u32).collect();
        let mut modes = Vec::new();
        for nx in 0..=nmax[0] {
            for ny in 0..=nmax[1] {
                for nz in 0..=nmax[2] {
                    let n = [nx, ny, nz];
                    let f = c / 2.0
                        * ((nx as f64 / l[0]).powi(2) + (ny as f64 / l[1]).powi(2) + (nz as f64 / l[2]).powi(2)).sqrt();
                    if f > f_max {
                        continue;
                    }
                    let lambda = n.iter().map(|&k| if k == 0 { 1.0 } else { 0.5 }).product();
                    let damp_factor = mode_damping_factor(room, n);
                    let delta = delta0 * damp_factor;
                    modes.push(Mode { n, omega: 2.0 * PI * f, lambda, delta, damp_factor });
                }
            }
        }
        Self { room, c, rt60_s, basis: ModalBasis::Box, modes }
    }

    /// True if mode shapes factor as `f_x(x, z) * f_y(y, z) * f_z(z)` (fast separable heatmap path).
    #[inline]
    pub(crate) fn is_separable_xy(&self) -> bool {
        matches!(self.basis, ModalBasis::Box | ModalBasis::Sloped { .. })
    }

    /// Return a clone with a different diffuse-field `rt60_s` without re-solving the modes.
    pub fn with_rt60(&self, rt60_s: f64) -> Self {
        let delta0 = 6.91 / rt60_s.max(0.05);
        let mut out = self.clone();
        out.rt60_s = rt60_s;
        for m in &mut out.modes {
            m.delta = delta0 * m.damp_factor;
        }
        out
    }

    pub fn mode_count(&self) -> usize {
        self.modes.len()
    }

    /// Number of x-axis basis entries (`n[0]`) for separable heatmap evaluation.
    pub(crate) fn ix_count(&self) -> usize {
        match &self.basis {
            ModalBasis::Sloped { slope_axis: 0, cs } => cs.modes.len().max(1),
            ModalBasis::Floor2D { floor } => floor.modes.len().max(1),
            ModalBasis::Full3D { modal3d } => modal3d.modes.len().max(1),
            _ => self.modes.iter().map(|m| m.n[0] as usize).max().unwrap_or(0) + 1,
        }
    }

    /// Number of y-axis basis entries (`n[1]`) for separable heatmap evaluation.
    pub(crate) fn iy_count(&self) -> usize {
        match &self.basis {
            ModalBasis::Sloped { slope_axis: 1, cs } => cs.modes.len().max(1),
            ModalBasis::Floor2D { .. } | ModalBasis::Full3D { .. } => 1,
            _ => self.modes.iter().map(|m| m.n[1] as usize).max().unwrap_or(0) + 1,
        }
    }

    /// Number of z-axis basis entries (`n[2]`; `1` for sloped/3D rooms since `z` is in the basis).
    pub(crate) fn iz_count(&self) -> usize {
        match &self.basis {
            ModalBasis::Box | ModalBasis::Floor2D { .. } => {
                self.modes.iter().map(|m| m.n[2] as usize).max().unwrap_or(0) + 1
            }
            ModalBasis::Sloped { .. } | ModalBasis::Full3D { .. } => 1,
        }
    }

    /// Evaluate the x-index basis factors at `(x, z)` into `out[..self.ix_count()]` (separable modes only).
    pub(crate) fn eval_x_into(&self, x: f64, z: f64, out: &mut [f64]) {
        match &self.basis {
            ModalBasis::Sloped { slope_axis: 0, cs } => cs.eval_into(x, z, &mut out[..cs.modes.len()]),
            ModalBasis::Box | ModalBasis::Sloped { .. } => {
                let step = PI * x / self.room.width;
                for (k, dst) in out[..self.ix_count()].iter_mut().enumerate() {
                    *dst = (k as f64 * step).cos();
                }
            }
            ModalBasis::Floor2D { .. } | ModalBasis::Full3D { .. } => {}
        }
    }

    /// Evaluate the y-index basis factors at `(y, z)` into `out[..self.iy_count()]` (separable modes only).
    pub(crate) fn eval_y_into(&self, y: f64, z: f64, out: &mut [f64]) {
        match &self.basis {
            ModalBasis::Sloped { slope_axis: 1, cs } => cs.eval_into(y, z, &mut out[..cs.modes.len()]),
            ModalBasis::Box | ModalBasis::Sloped { .. } => {
                let step = PI * y / self.room.length;
                for (k, dst) in out[..self.iy_count()].iter_mut().enumerate() {
                    *dst = (k as f64 * step).cos();
                }
            }
            ModalBasis::Floor2D { .. } | ModalBasis::Full3D { .. } => {}
        }
    }

    /// Evaluate the z-index basis factors at `z` into `out[..self.iz_count()]`.
    pub(crate) fn eval_z_into(&self, z: f64, out: &mut [f64]) {
        match &self.basis {
            ModalBasis::Box | ModalBasis::Floor2D { .. } => {
                let step = PI * z / self.room.height.max(1e-3);
                for (k, dst) in out[..self.iz_count()].iter_mut().enumerate() {
                    *dst = (k as f64 * step).cos();
                }
            }
            ModalBasis::Sloped { .. } | ModalBasis::Full3D { .. } => {
                if !out.is_empty() {
                    out[0] = 1.0;
                }
            }
        }
    }

    /// Evaluate all mode shapes at `p` directly into `out` (`out.len() == self.modes.len()`).
    pub(crate) fn shapes_into(&self, p: &Point3, out: &mut [f64]) {
        debug_assert_eq!(out.len(), self.modes.len());
        match &self.basis {
            ModalBasis::Box | ModalBasis::Sloped { .. } => {
                let mut tx = vec![0.0; self.ix_count()];
                let mut ty = vec![0.0; self.iy_count()];
                let mut tz = vec![0.0; self.iz_count()];
                self.eval_x_into(p.x, p.z, &mut tx);
                self.eval_y_into(p.y, p.z, &mut ty);
                self.eval_z_into(p.z, &mut tz);
                for (dst, m) in out.iter_mut().zip(&self.modes) {
                    *dst = tx[m.n[0] as usize] * ty[m.n[1] as usize] * tz[m.n[2] as usize];
                }
            }
            ModalBasis::Floor2D { floor } => {
                let mut f2d = vec![0.0; floor.modes.len()];
                floor.eval_into(p.x, p.y, &mut f2d);
                let mut tz = vec![0.0; self.iz_count()];
                self.eval_z_into(p.z, &mut tz);
                for (dst, m) in out.iter_mut().zip(&self.modes) {
                    *dst = f2d[m.n[0] as usize] * tz[m.n[2] as usize];
                }
            }
            ModalBasis::Full3D { modal3d } => {
                modal3d.eval_into(p.x, p.y, p.z, out);
            }
        }
    }

    /// For `Floor2D`, evaluate the 2D floor basis `φ_a(x, y)` into `out[..floor_mode_count]`.
    pub(crate) fn eval_floor2d_into(&self, x: f64, y: f64, out: &mut [f64]) -> bool {
        if let ModalBasis::Floor2D { floor } = &self.basis {
            floor.eval_into(x, y, &mut out[..floor.modes.len()]);
            true
        } else {
            false
        }
    }

    /// Number of 2D floor modes (for `Floor2D`), or `0` for other bases.
    pub(crate) fn floor2d_count(&self) -> usize {
        if let ModalBasis::Floor2D { floor } = &self.basis {
            floor.modes.len()
        } else {
            0
        }
    }

    /// Lowest non-zero mode frequencies (Hz) and their index triples, sorted.
    pub fn lowest_modes(&self, n: usize) -> Vec<(f64, [u32; 3])> {
        self.lowest_mode_indices(n).into_iter().map(|i| (self.modes[i].omega / (2.0 * PI), self.modes[i].n)).collect()
    }

    /// Indices into `self.modes` of the `n` lowest non-zero modes, sorted ascending by frequency.
    pub(crate) fn lowest_mode_indices(&self, n: usize) -> Vec<usize> {
        let mut v: Vec<(f64, usize)> =
            self.modes.iter().enumerate().filter(|(_, m)| m.omega > 1e-3).map(|(i, m)| (m.omega, i)).collect();
        v.sort_by(|a, b| a.0.total_cmp(&b.0));
        v.truncate(n);
        v.into_iter().map(|(_, i)| i).collect()
    }

    /// Time mode `n` takes to decay by 60 dB once excited, s (6.91 / δₙ).
    pub fn mode_t60(&self, n: [u32; 3]) -> f64 {
        if let Some(m) = self.modes.iter().find(|m| m.n == n) {
            return 6.91 / m.delta.max(1e-6);
        }
        6.91 / (6.91 / self.rt60_s.max(0.05) * mode_damping_factor(self.room, n))
    }

    /// Time `self.modes[idx]` takes to decay by 60 dB once excited, s.
    pub(crate) fn mode_t60_at(&self, idx: usize) -> f64 {
        6.91 / self.modes[idx].delta.max(1e-6)
    }

    /// Normalised modal pressure magnitude at `p` in `0..=1` for `self.modes[idx]`.
    pub(crate) fn mode_strength_at(&self, idx: usize, p: &Point3) -> f64 {
        let m = self.modes[idx];
        match &self.basis {
            ModalBasis::Box => {
                let h = self.room.mean_height();
                ((m.n[0] as f64 * PI * p.x / self.room.width).cos()
                    * (m.n[1] as f64 * PI * p.y / self.room.length).cos()
                    * (m.n[2] as f64 * PI * p.z / h).cos())
                .abs()
            }
            ModalBasis::Sloped { slope_axis, cs } => {
                let (m2d, n_par, par_pos, par_len, u) = if *slope_axis == 0 {
                    (m.n[0] as usize, m.n[1], p.y, self.room.length, p.x)
                } else {
                    (m.n[1] as usize, m.n[0], p.x, self.room.width, p.y)
                };
                let vals = cs.eval(u, p.z);
                let phi = vals.get(m2d).copied().unwrap_or(0.0);
                let pk = cs.modes.get(m2d).map_or(1.0, |md| md.max_abs).max(1e-6);
                let par = (n_par as f64 * PI * par_pos / par_len).cos();
                ((phi / pk) * par).abs().clamp(0.0, 1.0)
            }
            ModalBasis::Floor2D { floor } => {
                let m2d = m.n[0] as usize;
                let nz = m.n[2];
                let phi = floor.eval_one(m2d, p.x, p.y);
                let pk = floor.modes.get(m2d).map_or(1.0, |md| md.max_abs).max(1e-6);
                let cz = (nz as f64 * PI * p.z / self.room.height.max(1e-3)).cos();
                ((phi / pk) * cz).abs().clamp(0.0, 1.0)
            }
            ModalBasis::Full3D { modal3d } => {
                let mi = m.n[0] as usize;
                let val = modal3d.eval_one(mi, p.x, p.y, p.z);
                let pk = modal3d.modes.get(mi).map_or(1.0, |md| md.max_abs).max(1e-6);
                (val / pk).abs().clamp(0.0, 1.0)
            }
        }
    }

    /// Human-readable label for `self.modes[idx]`.
    pub(crate) fn mode_label(&self, idx: usize) -> String {
        let m = self.modes[idx];
        let ord = |k: u32| match k {
            1 => "1st".to_string(),
            2 => "2nd".to_string(),
            3 => "3rd".to_string(),
            _ => format!("{k}th"),
        };
        match &self.basis {
            ModalBasis::Box => {
                let n = m.n;
                match (n[0] > 0, n[1] > 0, n[2] > 0) {
                    (true, false, false) => format!("Width {}", ord(n[0])),
                    (false, true, false) => format!("Length {}", ord(n[1])),
                    (false, false, true) => format!("Height {}", ord(n[2])),
                    (true, true, true) => format!("Oblique ({},{},{})", n[0], n[1], n[2]),
                    _ => format!("Tangential ({},{},{})", n[0], n[1], n[2]),
                }
            }
            ModalBasis::Sloped { slope_axis, cs } => {
                let (m2d, n_par, par_name, slope_name, pair_tag) = if *slope_axis == 0 {
                    (m.n[0] as usize, m.n[1], "Length", "Width", "W–H")
                } else {
                    (m.n[1] as usize, m.n[0], "Width", "Length", "L–H")
                };
                if m2d == 0 {
                    return format!("{par_name} {}", ord(n_par));
                }
                let u_frac = cs.modes.get(m2d).map_or(0.5, |md| md.u_energy_frac);
                if n_par == 0 {
                    if u_frac > 0.80 {
                        let k = cs.modes[1..=m2d].iter().filter(|md| md.u_energy_frac > 0.80).count() as u32;
                        format!("{slope_name} {} (sloped)", ord(k.max(1)))
                    } else if u_frac < 0.20 {
                        let k = cs.modes[1..=m2d].iter().filter(|md| md.u_energy_frac < 0.20).count() as u32;
                        format!("Height {} (sloped)", ord(k.max(1)))
                    } else {
                        format!("Sloped ({pair_tag})")
                    }
                } else if u_frac > 0.85 {
                    format!("Tangential ({par_name}/{slope_name})")
                } else {
                    "Oblique (sloped)".to_string()
                }
            }
            ModalBasis::Floor2D { floor } => {
                let m2d = m.n[0] as usize;
                let nz = m.n[2];
                if m2d == 0 {
                    return format!("Height {}", ord(nz));
                }
                let shape_tag = match self.room.footprint {
                    Footprint::LShape { .. } => "L-room",
                    Footprint::UShape { .. } => "U-room",
                    Footprint::Rectangle => "Room",
                };
                let xf = floor.modes.get(m2d).map_or(0.5, |md| md.x_energy_frac);
                if nz == 0 {
                    if xf > 0.80 {
                        format!("Width mode ({shape_tag})")
                    } else if xf < 0.20 {
                        format!("Length mode ({shape_tag})")
                    } else {
                        format!("Coupled {} ({shape_tag})", ord(m2d as u32))
                    }
                } else {
                    format!("3D mode ({shape_tag}, H{})", nz)
                }
            }
            ModalBasis::Full3D { modal3d } => {
                let mi = m.n[0] as usize;
                let [fx, fy, fz] = modal3d.modes.get(mi).map_or([0.33, 0.33, 0.34], |md| md.energy_frac);
                let tag = if matches!(self.room.ceiling, Ceiling::DoubleGable { .. }) { "attic" } else { "3D" };
                if fx > 0.78 {
                    let k = modal3d.modes[1..=mi].iter().filter(|md| md.energy_frac[0] > 0.78).count() as u32;
                    format!("Width {} ({tag})", ord(k.max(1)))
                } else if fy > 0.78 {
                    let k = modal3d.modes[1..=mi].iter().filter(|md| md.energy_frac[1] > 0.78).count() as u32;
                    format!("Length {} ({tag})", ord(k.max(1)))
                } else if fz > 0.75 {
                    let k = modal3d.modes[1..=mi].iter().filter(|md| md.energy_frac[2] > 0.75).count() as u32;
                    format!("Height {} ({tag})", ord(k.max(1)))
                } else if fz < 0.15 {
                    format!("Tangential ({tag})")
                } else {
                    format!("Oblique ({tag})")
                }
            }
        }
    }

    /// Mode shapes at `p` (one value per mode).
    pub fn shapes(&self, p: &Point3) -> Vec<f64> {
        let mut out = vec![0.0; self.modes.len()];
        self.shapes_into(p, &mut out);
        out
    }

    /// Transfer function at `freqs`, normalised so a free-field source would give 1/r.
    pub fn transfer(&self, src: &[f64], rcv: &[f64], freqs: &[f64]) -> Vec<Complex64> {
        let v = self.room.volume();
        let scale = 4.0 * PI * self.c * self.c / v;
        let weights: Vec<f64> =
            self.modes.iter().zip(src.iter().zip(rcv)).map(|(m, (s, r))| s * r / m.lambda).collect();
        freqs
            .iter()
            .map(|&f| {
                let w = 2.0 * PI * f;
                let mut acc = Complex64::new(0.0, 0.0);
                for (m, &g) in self.modes.iter().zip(&weights) {
                    if g == 0.0 {
                        continue;
                    }
                    acc += g / Complex64::new(m.omega * m.omega - w * w, 2.0 * m.delta * w);
                }
                acc * scale
            })
            .collect()
    }
}

/// Fine grid the model is evaluated on before smoothing (1/48 octave).
fn fine_grid() -> Vec<f64> {
    let n = (48.0 * (330.0f64 / 18.0).log2()).ceil() as usize + 1;
    log_grid(18.0, 330.0, n)
}

/// Smooth a power curve on the log-spaced `fine` grid to 1/`frac` octave on `grid`, dB.
fn smooth_log(fine: &[f64], power: &[f64], grid: &[f64], frac: f64) -> Vec<f64> {
    let k = 2f64.powf(1.0 / (2.0 * frac));
    grid.iter()
        .map(|&f| {
            let (mut s, mut n) = (0.0, 0usize);
            for (ff, p) in fine.iter().zip(power) {
                if *ff >= f / k && *ff <= f * k {
                    s += p;
                    n += 1;
                }
            }
            10.0 * (s / n.max(1) as f64).max(1e-30).log10()
        })
        .collect()
}

/// Local linear regression in log frequency over a window `octaves` wide (for the smooth source
/// corrections). Unlike a moving average it follows slopes without bias, also at the band edges
/// — a speaker's 24 dB/octave roll-off must not leak into the room's fine structure.
fn smooth_db(grid: &[f64], y: &[f64], octaves: f64) -> Vec<f64> {
    grid.iter()
        .map(|&f| {
            let pts: Vec<(f64, f64)> = grid
                .iter()
                .zip(y)
                .map(|(g, v)| ((g / f).log2(), *v))
                .filter(|(x, _)| x.abs() <= octaves / 2.0)
                .collect();
            let n = pts.len().max(1) as f64;
            let mx = pts.iter().map(|p| p.0).sum::<f64>() / n;
            let my = pts.iter().map(|p| p.1).sum::<f64>() / n;
            let sxx: f64 = pts.iter().map(|p| (p.0 - mx).powi(2)).sum();
            let sxy: f64 = pts.iter().map(|p| (p.0 - mx) * (p.1 - my)).sum();
            let b = if sxx > 1e-12 { sxy / sxx } else { 0.0 };
            my - b * mx
        })
        .collect()
}

/// Band of the fit and of the predictions, Hz.
pub const FIT_BAND: (f64, f64) = (25.0, 250.0);

/// The model calibrated to one measurement.
#[derive(Clone, Debug)]
pub struct RoomFit {
    pub geometry: Geometry,
    pub model: ModalModel,
    /// Grid the corrections live on ([`crate::insights::bass_grid`] within [`FIT_BAND`]).
    pub grid: Vec<f64>,
    /// Smooth correction per channel, dB.
    pub corrections: BTreeMap<usize, Vec<f64>>,
    /// RMS of measured − calibrated prediction across channels, dB (how far to trust it).
    pub residual_db: f64,
}

/// Fit RT60 and per-speaker corrections. `measured` holds each channel's 1/6-octave bass curve
/// on `bass_grid` at the main seat.
pub fn fit(geometry: &Geometry, bass_grid: &[f64], measured: &BTreeMap<usize, Vec<f64>>, c: f64) -> Option<RoomFit> {
    if !geometry.room.is_valid() {
        return None;
    }
    let sel: Vec<usize> =
        (0..bass_grid.len()).filter(|&i| bass_grid[i] >= FIT_BAND.0 && bass_grid[i] <= FIT_BAND.1).collect();
    let grid: Vec<f64> = sel.iter().map(|&i| bass_grid[i]).collect();
    let chans: Vec<usize> = measured.keys().copied().filter(|ch| geometry.speakers.contains_key(ch)).collect();
    if chans.is_empty() || grid.len() < 8 {
        return None;
    }
    let fine = fine_grid();
    let is_non_separable_3d = !geometry.room.is_flat()
        && (!geometry.room.is_rectangular() || matches!(geometry.room.ceiling, Ceiling::DoubleGable { .. }));
    let fit_fmax = if is_non_separable_3d { 340.0 } else { 450.0 };
    let base_model = ModalModel::new(geometry.room, fit_fmax, 0.4, c);
    let rcv = base_model.shapes(&geometry.listener);
    let srcs: Vec<(usize, Vec<f64>)> =
        chans.iter().map(|&ch| (ch, base_model.shapes(&geometry.speakers[&ch]))).collect();

    let mut best: Option<(f64, RoomFit)> = None;
    for rt in [0.2, 0.25, 0.3, 0.35, 0.4, 0.5, 0.6, 0.7, 0.85, 1.0, 1.2] {
        let model = base_model.with_rt60(rt);
        let mut corrections = BTreeMap::new();
        let mut err = 0.0;
        let mut count = 0usize;
        for (ch, src) in &srcs {
            let h = model.transfer(src, &rcv, &fine);
            let pred = smooth_log(&fine, &h.iter().map(|v| v.norm_sqr()).collect::<Vec<_>>(), &grid, 6.0);
            let meas: Vec<f64> = sel.iter().map(|&i| measured[ch][i]).collect();
            let diff: Vec<f64> = meas.iter().zip(&pred).map(|(m, p)| m - p).collect();
            let corr = smooth_db(&grid, &diff, 0.5);
            for (d, k) in diff.iter().zip(&corr) {
                err += (d - k).powi(2);
                count += 1;
            }
            corrections.insert(*ch, corr);
        }
        let rms = (err / count.max(1) as f64).sqrt();
        if best.as_ref().is_none_or(|(e, _)| rms < *e) {
            best = Some((
                rms,
                RoomFit { geometry: geometry.clone(), model, grid: grid.clone(), corrections, residual_db: rms },
            ));
        }
    }
    best.map(|(_, f)| f)
}

/// A member of a predicted sum: which channel (for its correction), where it is, how it plays.
#[derive(Clone, Copy, Debug)]
pub struct PredictMember {
    pub channel: usize,
    pub pos: Point3,
    pub cfg: MemberCfg,
}

impl RoomFit {
    fn correction_lin(&self, ch: usize, f: f64) -> f64 {
        let Some(c) = self.corrections.get(&ch) else { return 1.0 };
        // Linear interpolation in log f, held at the ends.
        let g = &self.grid;
        let db = if f <= g[0] {
            c[0]
        } else if f >= g[g.len() - 1] {
            c[c.len() - 1]
        } else {
            let i = g.partition_point(|x| *x < f).max(1);
            let t = (f / g[i - 1]).ln() / (g[i] / g[i - 1]).ln();
            c[i - 1] + t * (c[i] - c[i - 1])
        };
        crate::db_to_lin(db)
    }

    /// Predicted 1/6-octave curve (dB, on `self.grid`) of the coherent sum of `members`,
    /// power-averaged over `points`.
    pub fn predict(&self, members: &[PredictMember], points: &[Point3]) -> Vec<f64> {
        let fine = fine_grid();
        let srcs: Vec<(Vec<f64>, &PredictMember)> = members.iter().map(|m| (self.model.shapes(&m.pos), m)).collect();
        let mut power = vec![0.0; fine.len()];
        for p in points {
            let rcv = self.model.shapes(p);
            let mut sum = vec![Complex64::new(0.0, 0.0); fine.len()];
            for (src, m) in &srcs {
                let h = self.model.transfer(src, &rcv, &fine);
                for ((acc, v), f) in sum.iter_mut().zip(h).zip(&fine) {
                    *acc += v * self.correction_lin(m.channel, *f) * cfg_factor(&m.cfg, *f);
                }
            }
            for (pw, v) in power.iter_mut().zip(&sum) {
                *pw += v.norm_sqr() / points.len() as f64;
            }
        }
        smooth_log(&fine, &power, &self.grid, 6.0)
    }

    /// Predicted bass roughness (dB) of a sum, over `band`.
    pub fn roughness(&self, members: &[PredictMember], points: &[Point3], plan: EqPlan, band: (f64, f64)) -> f64 {
        let y = self.predict(members, points);
        let (g, v): (Vec<f64>, Vec<f64>) =
            self.grid.iter().zip(&y).filter(|(f, _)| **f >= band.0 && **f <= band.1).map(|(f, v)| (*f, *v)).unzip();
        bass_roughness(&g, &v, plan)
    }
}

fn cfg_factor(cfg: &MemberCfg, f: f64) -> Complex64 {
    let g = crate::db_to_lin(cfg.gain_db) * if cfg.invert { -1.0 } else { 1.0 };
    let x = match cfg.xover {
        Xover::None => Complex64::new(1.0, 0.0),
        x => x.response(f),
    };
    x * Complex64::from_polar(g, -2.0 * PI * f * cfg.delay_ms * 1e-3)
}

/// A predicted map of bass roughness for moving one speaker (and, optionally, its mirror
/// partner symmetrically about the seat) around the room.
#[derive(Clone, Debug)]
pub struct BassMap {
    pub nx: usize,
    pub ny: usize,
    /// Cell centres, m.
    pub xs: Vec<f64>,
    pub ys: Vec<f64>,
    /// Predicted roughness per cell (row-major, y rows), dB; NaN where not allowed.
    pub rough_db: Vec<f64>,
    pub channel: usize,
    pub mirror: Option<usize>,
    pub current: Point3,
    pub current_db: f64,
    /// Best cell near the current position (within `NEAR_M`).
    pub suggestion: Option<Suggestion>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Suggestion {
    pub to: Point3,
    pub predicted_db: f64,
    /// Movement toward the right wall (+) / left wall (−), m.
    pub dx_m: f64,
    /// Movement toward the back (+) / front wall (−), m.
    pub dy_m: f64,
}

/// Radius of a "next move" suggestion, m.
pub const NEAR_M: f64 = 0.6;

/// Request for [`bass_map`].
#[derive(Clone, Debug)]
pub struct MapRequest<'a> {
    /// All members of the bass sum with their current positions and settings.
    pub members: &'a [PredictMember],
    /// Index into `members` of the speaker to move.
    pub moving: usize,
    /// Index into `members` of its mirror partner, moved symmetrically about the seat.
    pub mirror: Option<usize>,
    /// Mic points (listening area).
    pub points: &'a [Point3],
    pub plan: EqPlan,
    pub band: (f64, f64),
    /// Cells per metre.
    pub resolution: f64,
    /// Main speakers stay in front of the seat (y ≤ seat − 0.8 m).
    pub front_only: bool,
}

/// Predict the bass roughness for every cell of the room.
pub fn bass_map(fit: &RoomFit, req: &MapRequest) -> BassMap {
    let room = fit.geometry.room;
    let seat = fit.geometry.listener;
    let nx = ((room.width * req.resolution).round() as usize).clamp(8, 80);
    let ny = ((room.length * req.resolution).round() as usize).clamp(8, 80);
    let xs: Vec<f64> = (0..nx).map(|i| (i as f64 + 0.5) * room.width / nx as f64).collect();
    let ys: Vec<f64> = (0..ny).map(|j| (j as f64 + 0.5) * room.length / ny as f64).collect();
    let current = req.members[req.moving].pos;
    let mirror_pos = |p: Point3| Point3 { x: 2.0 * seat.x - p.x, ..p };
    let eval = |p: Point3| -> f64 {
        let mut m = req.members.to_vec();
        m[req.moving].pos = p;
        if let Some(k) = req.mirror {
            m[k].pos = room.clamp(mirror_pos(p), 0.1);
        }
        fit.roughness(&m, req.points, req.plan, req.band)
    };
    let current_db = fit.roughness(req.members, req.points, req.plan, req.band);
    let mut rough_db = Vec::with_capacity(nx * ny);
    for &y in &ys {
        for &x in &xs {
            let p = Point3 { x, y, z: current.z };
            let mirror_fits = req.mirror.is_none_or(|_| {
                let mp = mirror_pos(p);
                room.signed_wall_distance_xy(mp.x, mp.y) > 0.1 && room.fits_under_ceiling(mp.x, mp.y, mp.z, 0.05)
            });
            let allowed = p.dist(&Point3 { z: current.z, ..seat }) > 0.7
                && (!req.front_only || y <= seat.y - 0.8)
                && req.mirror.is_none_or(|_| (x - seat.x).abs() > 0.3)
                && room.signed_wall_distance_xy(x, y) > 0.1
                && room.fits_under_ceiling(x, y, current.z, 0.05)
                && mirror_fits;
            rough_db.push(if allowed { eval(p) } else { f64::NAN });
        }
    }
    let mut suggestion: Option<Suggestion> = None;
    for (j, &y) in ys.iter().enumerate() {
        for (i, &x) in xs.iter().enumerate() {
            let v = rough_db[j * nx + i];
            let d = ((x - current.x).powi(2) + (y - current.y).powi(2)).sqrt();
            if v.is_finite() && d <= NEAR_M && suggestion.is_none_or(|s| v < s.predicted_db) {
                suggestion = Some(Suggestion {
                    to: Point3 { x, y, z: current.z },
                    predicted_db: v,
                    dx_m: x - current.x,
                    dy_m: y - current.y,
                });
            }
        }
    }
    let suggestion = suggestion.filter(|s| s.predicted_db < current_db - 0.4);
    BassMap {
        nx,
        ny,
        xs,
        ys,
        rough_db,
        channel: req.members[req.moving].channel,
        mirror: req.mirror.map(|k| req.members[k].channel),
        current,
        current_db,
        suggestion,
    }
}

/// "30 cm toward the front wall and 10 cm toward the left wall".
pub fn describe_move(dx_m: f64, dy_m: f64) -> String {
    let mut parts = Vec::new();
    let cm = |v: f64| (v.abs() * 100.0 / 5.0).round() * 5.0;
    if cm(dy_m) >= 5.0 {
        parts.push(format!(
            "{:.0} cm {}",
            cm(dy_m),
            if dy_m < 0.0 { "toward the front wall" } else { "away from the front wall" }
        ));
    }
    if cm(dx_m) >= 5.0 {
        parts.push(format!(
            "{:.0} cm {}",
            cm(dx_m),
            if dx_m < 0.0 { "toward the left wall" } else { "toward the right wall" }
        ));
    }
    if parts.is_empty() {
        "stay where it is".to_string()
    } else {
        parts.join(" and ")
    }
}

/// Speed of sound in air at `celsius`, m/s (331.3·√(1 + T/273.15)).
pub fn speed_of_sound(celsius: f64) -> f64 {
    if !celsius.is_finite() {
        return SPEED_OF_SOUND;
    }
    331.3 * (1.0 + celsius.clamp(-20.0, 50.0) / 273.15).sqrt()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn room() -> RoomDims {
        RoomDims::new(4.0, 5.0, 2.5)
    }

    #[test]
    fn modes_of_a_box() {
        let m = ModalModel::new(room(), 120.0, 0.4, 343.0);
        let low = m.lowest_modes(3);
        // Axial length, width, (length 2nd) modes: c/2L.
        assert!((low[0].0 - 343.0 / 10.0).abs() < 1e-9 && low[0].1 == [0, 1, 0]);
        assert!((low[1].0 - 343.0 / 8.0).abs() < 1e-9 && low[1].1 == [1, 0, 0]);
    }

    #[test]
    fn axial_modes_ring_longer_than_oblique_ones() {
        // A cube with all its absorption on the walls: κ = 4/6 (axial), 5/6 (tangential), 1.
        let cube = RoomDims::new(4.0, 4.0, 4.0);
        let k = |n| 1.0 - (1.0 - mode_damping_factor(cube, n)) / BOUNDARY_ABSORPTION_SHARE;
        assert!((k([1, 0, 0]) - 4.0 / 6.0).abs() < 1e-12);
        assert!((k([1, 1, 0]) - 5.0 / 6.0).abs() < 1e-12);
        assert!((k([1, 2, 1]) - 1.0).abs() < 1e-12);
        let m = ModalModel::new(room(), 120.0, 0.4, 343.0);
        assert!((m.mode_t60([1, 1, 1]) - 0.4).abs() < 1e-9);
        let axial = m.mode_t60([0, 1, 0]);
        assert!(axial > 0.5 && axial < 0.6, "{axial}");
        assert!(m.mode_t60([1, 1, 0]) > 0.4 && m.mode_t60([1, 1, 0]) < axial);
        // The model uses those decays: the length mode's peak is sharper than with uniform damping.
        let f0 = 343.0 / 10.0;
        let freqs: Vec<f64> = (0..400).map(|i| f0 * (0.85 + 0.3 * i as f64 / 399.0)).collect();
        let (s, r) = (Point3::new(0.3, 0.3, 0.3), Point3::new(3.7, 4.7, 2.2));
        let h = m.transfer(&m.shapes(&s), &m.shapes(&r), &freqs);
        let peak = h.iter().map(|v| v.norm()).fold(0.0, f64::max);
        let uniform = {
            let mut u = m.clone();
            u.modes.iter_mut().for_each(|md| md.delta = 6.91 / 0.4);
            u.transfer(&u.shapes(&s), &u.shapes(&r), &freqs).iter().map(|v| v.norm()).fold(0.0, f64::max)
        };
        assert!(peak > uniform * 1.15, "{peak} vs {uniform}");
    }

    #[test]
    fn symmetric_pair_cancels_odd_width_modes() {
        // Two speakers mirrored about the room's centre line, mic on the centre line: the first
        // width mode (1,0,0) is antisymmetric, so their sum has no peak there; one alone does.
        let r = room();
        let m = ModalModel::new(r, 300.0, 0.6, 343.0);
        let seat = Point3::new(2.0, 3.5, 1.1);
        let l = Point3::new(1.0, 1.0, 1.0);
        let rr = Point3::new(3.0, 1.0, 1.0);
        let f = [343.0 / 8.0];
        let rcv = m.shapes(&seat);
        let one = m.transfer(&m.shapes(&l), &rcv, &f)[0];
        let two = m.transfer(&m.shapes(&rr), &rcv, &f)[0];
        // On the centre line the (1,0,0) shape is 0 at the mic already; move the mic off-centre.
        let seat2 = Point3::new(1.3, 3.5, 1.1);
        let rcv2 = m.shapes(&seat2);
        let a = m.transfer(&m.shapes(&l), &rcv2, &f)[0];
        let b = m.transfer(&m.shapes(&rr), &rcv2, &f)[0];
        // The antisymmetric mode's contributions are equal and opposite.
        let mode_only = |p: &Point3, q: &Point3| (PI * p.x / r.width).cos() * (PI * q.x / r.width).cos();
        assert!((mode_only(&l, &seat2) + mode_only(&rr, &seat2)).abs() < 1e-12);
        assert!((a + b).norm() < a.norm().max(b.norm()), "{a} {b}");
        assert!(one.norm().is_finite() && two.norm().is_finite());
    }

    #[test]
    fn far_field_level_is_near_one_over_r_above_the_modes() {
        // Well damped, at ~200 Hz the modal sum's power averaged over a band should be within a
        // few dB of the direct sound plus the diffuse field, not wildly off: a scale check.
        let r = RoomDims::new(5.0, 6.0, 2.6);
        let m = ModalModel::new(r, 700.0, 0.4, 343.0);
        let src = Point3::new(1.5, 1.0, 1.0);
        let rcv = Point3::new(2.5, 3.5, 1.1);
        let freqs = log_grid(150.0, 250.0, 200);
        let h = m.transfer(&m.shapes(&src), &m.shapes(&rcv), &freqs);
        let p = h.iter().map(|v| v.norm_sqr()).sum::<f64>() / h.len() as f64;
        let direct = 1.0 / src.dist(&rcv).powi(2);
        // Reverberant field (omni, Sabine): 16π / (S·α / (1 − α)) on this normalisation.
        let alpha = 0.161 * r.volume() / (r.surface() * 0.4);
        let rev = 16.0 * PI * (1.0 - alpha) / (r.surface() * alpha);
        // One source/receiver pair varies by a few dB around the statistical mean (and the
        // truncated sum runs ~3 dB low on average), so this only guards the scale.
        let ratio_db = 10.0 * (p / (direct + rev)).log10();
        assert!(ratio_db.abs() < 7.0, "{ratio_db}");
    }

    #[test]
    fn slanted_room_geometry_reciprocity_and_fit() {
        let r = RoomDims::slanted(4.2, 5.5, 1.8, 3.4, SlopeWall::Back);
        assert!(r.is_valid() && !r.is_flat());
        assert!((r.volume() - 4.2 * 5.5 * 2.6).abs() < 1e-9);
        assert!((r.ceiling_height_at(2.0, 0.0) - 1.8).abs() < 1e-9);
        assert!((r.ceiling_height_at(2.0, 5.5) - 3.4).abs() < 1e-9);
        assert!((r.ceiling_height_at(2.0, 2.75) - 2.6).abs() < 1e-9);

        // Reciprocity: G(s, r) == G(r, s).
        let truth = ModalModel::new(r, 320.0, 0.5, 343.0);
        let s = Point3::new(1.1, 1.0, 1.0);
        let l = Point3::new(2.1, 3.4, 1.1);
        let freqs = log_grid(25.0, 220.0, 60);
        let h_sr = truth.transfer(&truth.shapes(&s), &truth.shapes(&l), &freqs);
        let h_rs = truth.transfer(&truth.shapes(&l), &truth.shapes(&s), &freqs);
        for (a, b) in h_sr.iter().zip(&h_rs) {
            assert!((a - b).norm() < 1e-12);
        }

        // Far-field scale check for slanted room.
        let p = h_sr.iter().skip(40).map(|v| v.norm_sqr()).sum::<f64>() / 20.0;
        let direct = 1.0 / s.dist(&l).powi(2);
        let alpha = 0.161 * r.volume() / (r.surface() * 0.5);
        let rev = 16.0 * PI * (1.0 - alpha) / (r.surface() * alpha);
        let ratio_db = 10.0 * (p / (direct + rev)).log10();
        assert!(ratio_db.abs() < 8.0, "slanted level scale off: {ratio_db:.1} dB");

        // Fit recovers RT60 and fits the slanted room far better than a flat box of the same volume.
        let mut speakers = BTreeMap::new();
        speakers.insert(0, Point3::new(1.1, 1.0, 1.0));
        speakers.insert(1, Point3::new(3.1, 1.0, 1.0));
        let geom = Geometry { room: r, listener: l, speakers };
        let bg = crate::insights::bass_grid();
        let fine = fine_grid();
        let truth_hi = ModalModel::new(r, 450.0, 0.5, 343.0);
        let rcv = truth_hi.shapes(&geom.listener);
        let measured: BTreeMap<usize, Vec<f64>> = geom
            .speakers
            .iter()
            .map(|(ch, pos)| {
                let h = truth_hi.transfer(&truth_hi.shapes(pos), &rcv, &fine);
                let pw: Vec<f64> = h.iter().map(|v| v.norm_sqr()).collect();
                (*ch, smooth_log(&fine, &pw, &bg, 6.0))
            })
            .collect();
        let fit_slanted = fit(&geom, &bg, &measured, 343.0).unwrap();
        assert!((fit_slanted.model.rt60_s - 0.5).abs() < 0.11, "{}", fit_slanted.model.rt60_s);
        assert!(fit_slanted.residual_db < 0.8, "{}", fit_slanted.residual_db);

        let flat_geom = Geometry { room: RoomDims::new(4.2, 5.5, 2.6), ..geom };
        let fit_flat = fit(&flat_geom, &bg, &measured, 343.0).unwrap();
        assert!(
            fit_slanted.residual_db < fit_flat.residual_db,
            "slanted {:.2} vs flat {:.2}",
            fit_slanted.residual_db,
            fit_flat.residual_db
        );
    }

    #[test]
    fn gable_room_geometry_and_old_json_compat() {
        // Existing JSON without `ceiling` deserialises as Flat.
        let old: RoomDims = serde_json::from_str(r#"{"width":4.5,"length":6.0,"height":2.6}"#).unwrap();
        assert_eq!(old, RoomDims::new(4.5, 6.0, 2.6));

        let g = RoomDims::gable(4.4, 5.6, 1.5, 3.3, RidgeAxis::FrontToBack);
        assert!((g.ceiling_height_at(0.0, 2.0) - 1.5).abs() < 1e-9);
        assert!((g.ceiling_height_at(2.2, 2.0) - 3.3).abs() < 1e-9);
        assert!((g.ceiling_height_at(4.4, 2.0) - 1.5).abs() < 1e-9);
        assert!((g.volume() - 4.4 * 5.6 * 2.4).abs() < 1e-9);
        // Clamping respects low eave.
        let clamped = g.clamp(Point3::new(0.2, 2.0, 2.5), 0.1);
        assert!(clamped.z <= g.ceiling_height_at(clamped.x, clamped.y) - 0.09);

        let json = serde_json::to_string(&g).unwrap();
        let back: RoomDims = serde_json::from_str(&json).unwrap();
        assert_eq!(back, g);
    }

    #[test]
    fn fit_recovers_its_own_model_and_maps() {
        let r = RoomDims::new(4.2, 5.5, 2.5);
        let mut speakers = BTreeMap::new();
        speakers.insert(0, Point3::new(1.1, 1.0, 1.0));
        speakers.insert(1, Point3::new(3.1, 1.0, 1.0));
        let geom = Geometry { room: r, listener: Point3::new(2.1, 3.4, 1.1), speakers };
        let truth = ModalModel::new(r, 450.0, 0.5, 343.0);
        let bg = crate::insights::bass_grid();
        let fine = fine_grid();
        let rcv = truth.shapes(&geom.listener);
        let measured: BTreeMap<usize, Vec<f64>> = geom
            .speakers
            .iter()
            .map(|(ch, p)| {
                let h = truth.transfer(&truth.shapes(p), &rcv, &fine);
                // A sealed speaker roll-off as the "source" part the fit must absorb.
                let pw: Vec<f64> =
                    h.iter().zip(&fine).map(|(v, f)| v.norm_sqr() / (1.0 + (45.0 / f).powi(4))).collect();
                (*ch, smooth_log(&fine, &pw, &bg, 6.0))
            })
            .collect();
        let fit = fit(&geom, &bg, &measured, 343.0).unwrap();
        assert!((fit.model.rt60_s - 0.5).abs() < 0.11, "{}", fit.model.rt60_s);
        assert!(fit.residual_db < 1.0, "{}", fit.residual_db);
        let members: Vec<PredictMember> = geom
            .speakers
            .iter()
            .map(|(ch, p)| PredictMember { channel: *ch, pos: *p, cfg: MemberCfg::default() })
            .collect();
        let points = [geom.listener];
        let req = MapRequest {
            members: &members,
            moving: 0,
            mirror: Some(1),
            points: &points,
            plan: EqPlan::None,
            band: (35.0, 200.0),
            resolution: 4.0,
            front_only: true,
        };
        let map = bass_map(&fit, &req);
        assert_eq!(map.rough_db.len(), map.nx * map.ny);
        assert!(map.rough_db.iter().any(|v| v.is_finite()));
        assert!(map.rough_db.iter().any(|v| v.is_nan()));
        if let Some(s) = map.suggestion {
            assert!(s.predicted_db < map.current_db);
            assert!((s.dx_m.powi(2) + s.dy_m.powi(2)).sqrt() <= NEAR_M + 1e-9);
        }
        assert_eq!(geom.stereo_angle_deg(0, 1).map(|a| a.round()), Some(45.0));
        assert_eq!(describe_move(-0.3, 0.1), "10 cm away from the front wall and 30 cm toward the left wall");
        assert!((speed_of_sound(20.0) - 343.2).abs() < 0.2);
    }

    #[test]
    fn slope_angle_and_inverse_round_trip() {
        let flat = RoomDims::new(4.5, 6.0, 2.6);
        assert_eq!(flat.slope_run(), 0.0);
        assert_eq!(flat.slope_angle_deg(), 0.0);
        assert!(flat.with_slope_angle_deg(20.0, 10.0).is_none());

        // 45° slanted ceiling over 4.0 m width: 1.5 m → 5.5 m.
        let sl = RoomDims::slanted(4.0, 6.0, 1.5, 5.5, SlopeWall::Right);
        assert!((sl.slope_run() - 4.0).abs() < 1e-12);
        assert!((sl.slope_span() - 4.0).abs() < 1e-12);
        assert!((sl.slope_angle_deg() - 45.0).abs() < 1e-9);
        let sl30 = sl.with_slope_angle_deg(30.0, 10.0).unwrap();
        assert!((sl30.min_height() - 1.5).abs() < 1e-9);
        assert!((sl30.slope_angle_deg() - 30.0).abs() < 1e-9);

        // Symmetric gable: ridge FrontToBack in 4.0 m wide room → half-run 2.0 m.
        let gb = RoomDims::gable(4.0, 6.0, 1.8, 3.8, RidgeAxis::FrontToBack);
        assert!((gb.slope_run() - 2.0).abs() < 1e-12);
        assert!((gb.slope_span() - 4.0).abs() < 1e-12);
        assert!((gb.slope_angle_deg() - 45.0).abs() < 1e-9);
        let gb25 = gb.with_slope_angle_deg(25.0, 10.0).unwrap();
        assert!((gb25.min_height() - 1.8).abs() < 1e-9);
        assert!((gb25.slope_angle_deg() - 25.0).abs() < 1e-9);

        // Out-of-range angles rejected; steep angles clamped to max_height.
        assert!(gb.with_slope_angle_deg(-5.0, 10.0).is_none());
        assert!(gb.with_slope_angle_deg(80.0, 10.0).is_none());
        let steep = sl.with_slope_angle_deg(70.0, 10.0).unwrap();
        assert!((steep.max_height() - 10.0).abs() < 1e-9);
    }

    #[test]
    fn l_u_and_double_gable_geometry_reciprocity_and_fit() {
        // 1. Geometry & JSON round-trip / backward compatibility.
        let old: RoomDims = serde_json::from_str(r#"{"width":4.5,"length":6.0,"height":2.6}"#).unwrap();
        assert_eq!(old.footprint, Footprint::Rectangle);
        assert!(old.is_rectangular());

        let l_room = RoomDims::new(5.0, 6.0, 2.6).with_footprint(Footprint::LShape {
            corner: CutoutCorner::BackRight,
            cut_width: 2.0,
            cut_length: 2.5,
        });
        assert!((l_room.floor_area() - (30.0 - 5.0)).abs() < 1e-9);
        assert!((l_room.volume() - 25.0 * 2.6).abs() < 1e-9);
        assert!(l_room.contains_xy(1.5, 4.5));
        assert!(!l_room.contains_xy(4.0, 4.5));
        assert!(l_room.segment_blocked_2d(2.2, 5.5, 4.5, 2.8));
        assert!(!l_room.segment_blocked_2d(1.5, 5.0, 1.5, 1.0));
        assert_eq!(l_room.inner_corners(), vec![[3.0, 3.5]]);
        let clamped = l_room.clamp(Point3::new(4.5, 5.0, 1.0), 0.1);
        assert!(l_room.contains_xy(clamped.x, clamped.y));

        let u_room = RoomDims::new(6.0, 5.0, 2.6).with_footprint(Footprint::UShape {
            side: SlopeWall::Back,
            notch_width: 2.0,
            notch_depth: 2.0,
            notch_offset: 0.0,
        });
        assert!((u_room.floor_area() - (30.0 - 4.0)).abs() < 1e-9);
        assert!(!u_room.contains_xy(3.0, 4.0));
        assert!(u_room.contains_xy(1.0, 4.0));
        assert!(u_room.contains_xy(5.0, 4.0));
        assert_eq!(u_room.inner_corners().len(), 2);

        // 4-sided DoubleGable (Attic): eave 1.4 m, flat top 2.8 m, slope_run 1.4 m -> 45° pitch!
        let attic = RoomDims::double_gable(5.0, 6.0, 1.4, 2.8, 1.4);
        assert!((attic.slope_angle_deg() - 45.0).abs() < 1e-9);
        assert!((attic.ceiling_height_at(0.0, 3.0) - 1.4).abs() < 1e-9);
        assert!((attic.ceiling_height_at(2.5, 0.0) - 1.4).abs() < 1e-9);
        assert!((attic.ceiling_height_at(2.5, 3.0) - 2.8).abs() < 1e-9);
        assert!((attic.ceiling_height_at(0.7, 3.0) - 2.1).abs() < 1e-9);
        assert!((attic.ceiling_height_at(2.5, 0.7) - 2.1).abs() < 1e-9);
        let attic30 = attic.with_slope_angle_deg(30.0, 10.0).unwrap();
        assert!((attic30.slope_angle_deg() - 30.0).abs() < 1e-6);
        let attic_r = attic.with_double_gable_run(1.0).unwrap();
        assert!((attic_r.slope_run() - 1.0).abs() < 1e-9);

        let combo = attic.with_footprint(l_room.footprint);
        let json = serde_json::to_string(&combo).unwrap();
        let back: RoomDims = serde_json::from_str(&json).unwrap();
        assert_eq!(back, combo);

        // 2. Exact acoustic reciprocity G(s, r, f) == G(r, s, f) for all new modal branches.
        let freqs = [35.0, 58.0, 92.0, 145.0];
        for (label, r, p1, p2) in [
            ("L-shape flat", l_room, Point3::new(1.1, 1.2, 1.0), Point3::new(1.4, 4.6, 1.1)),
            ("U-shape flat", u_room, Point3::new(1.0, 4.1, 1.0), Point3::new(4.9, 3.9, 1.1)),
            ("DoubleGable rect", attic, Point3::new(1.3, 1.4, 1.0), Point3::new(3.2, 4.1, 1.2)),
            ("L-shape + DoubleGable", combo, Point3::new(1.2, 1.3, 1.0), Point3::new(1.6, 4.4, 1.1)),
        ] {
            let model = ModalModel::new(r, 220.0, 0.45, 343.0);
            let s1 = model.shapes(&p1);
            let s2 = model.shapes(&p2);
            let h12 = model.transfer(&s1, &s2, &freqs);
            let h21 = model.transfer(&s2, &s1, &freqs);
            for (a, b) in h12.iter().zip(&h21) {
                assert!((*a - *b).norm() < 1e-10, "{label}: reciprocity mismatch {a:?} vs {b:?}");
                assert!(a.re.is_finite() && a.im.is_finite());
            }
        }

        // 3. Measure-tab fit() and bass_map() work accurately on L-shape and DoubleGable rooms.
        for r in [l_room, attic] {
            let mut speakers = BTreeMap::new();
            speakers.insert(0, Point3::new(1.1, 1.0, 1.0));
            speakers.insert(1, Point3::new(2.6, 1.0, 1.0));
            let geom = Geometry { room: r, listener: Point3::new(1.8, 2.8, 1.1), speakers };
            let truth = ModalModel::new(r, 260.0, 0.45, 343.0);
            let bg = crate::insights::bass_grid();
            let fine = fine_grid();
            let rcv = truth.shapes(&geom.listener);
            let measured: BTreeMap<usize, Vec<f64>> = geom
                .speakers
                .iter()
                .map(|(ch, p)| {
                    let h = truth.transfer(&truth.shapes(p), &rcv, &fine);
                    let pw: Vec<f64> =
                        h.iter().zip(&fine).map(|(v, f)| v.norm_sqr() / (1.0 + (45.0 / f).powi(4))).collect();
                    (*ch, smooth_log(&fine, &pw, &bg, 6.0))
                })
                .collect();
            let fitted = fit(&geom, &bg, &measured, 343.0).unwrap();
            assert!(fitted.residual_db < 1.2, "{r:?} residual {}", fitted.residual_db);
            let members: Vec<PredictMember> = geom
                .speakers
                .iter()
                .map(|(ch, p)| PredictMember { channel: *ch, pos: *p, cfg: MemberCfg::default() })
                .collect();
            let points = [geom.listener];
            let map = bass_map(
                &fitted,
                &MapRequest {
                    members: &members,
                    moving: 0,
                    mirror: None,
                    points: &points,
                    plan: EqPlan::None,
                    band: (35.0, 180.0),
                    resolution: 3.0,
                    front_only: false,
                },
            );
            assert!(map.rough_db.iter().any(|v| v.is_finite()));
            if !r.is_rectangular() {
                // Bottom-right corner of L-shape is inside the cutout -> NaN.
                assert!(map.rough_db[map.rough_db.len() - 1].is_nan());
            }
        }
    }

    #[test]
    fn stereo_angle_deg_handles_all_facings_without_branch_cut() {
        let room = RoomDims::new(6.0, 6.0, 2.6);
        let seat = Point3::new(3.0, 3.0, 1.1);
        let d = 2.0;
        let half = 30.0_f64.to_radians();
        for (label, fx, fy) in [
            ("front", 0.0, -1.0),
            ("back", 0.0, 1.0),
            ("left", -1.0, 0.0),
            ("right", 1.0, 0.0),
            ("diag_back_right", std::f64::consts::FRAC_1_SQRT_2, std::f64::consts::FRAC_1_SQRT_2),
        ] {
            let (lx, ly) = (fy, -fx); // perpendicular left vector
            let l = Point3::new(
                seat.x + d * (fx * half.cos() + lx * half.sin()),
                seat.y + d * (fy * half.cos() + ly * half.sin()),
                1.0,
            );
            let r = Point3::new(
                seat.x + d * (fx * half.cos() - lx * half.sin()),
                seat.y + d * (fy * half.cos() - ly * half.sin()),
                1.0,
            );
            let mut speakers = BTreeMap::new();
            speakers.insert(0, l);
            speakers.insert(1, r);
            let geom = Geometry { room, listener: seat, speakers };
            let ang = geom.stereo_angle_deg(0, 1).unwrap();
            assert!((ang - 60.0).abs() < 1e-6, "{label}: expected 60°, got {ang}°");
        }
    }

    #[test]
    fn double_gable_subrect_volume_and_area_are_exact_across_45_deg_hip_crease() {
        let attic = RoomDims::double_gable(5.0, 6.0, 1.2, 3.0, 1.8);
        let (full_v, full_s) = attic.integrate_ceiling_over_rect([0.0, 0.0, attic.width, attic.length]);
        // Partitioning [0, W] × [0, L] across sub-rectangles that cut right through the 45° hip
        // diagonals must sum to the analytic full-room volume and ceiling area to machine precision.
        let xs = [0.0, 1.1, 2.5, 3.9, 5.0];
        let ys = [0.0, 1.3, 3.0, 4.4, 6.0];
        let (mut sum_v, mut sum_s) = (0.0, 0.0);
        for wx in xs.windows(2) {
            for wy in ys.windows(2) {
                let (v, s) = attic.integrate_ceiling_over_rect([wx[0], wy[0], wx[1], wy[1]]);
                sum_v += v;
                sum_s += s;
            }
        }
        assert!((sum_v - full_v).abs() < 1e-11, "sum_v={sum_v} vs full_v={full_v}");
        assert!((sum_s - full_s).abs() < 1e-11, "sum_s={sum_s} vs full_s={full_s}");
    }
}
