//! Room planner: predict, before measuring anything, how well a speaker layout will sound and
//! where the best spots in the room are.
//!
//! Everything here is simulation on the modal room model of [`crate::room`] (rectangular room,
//! rigid-ish walls, uniform low-frequency damping): the interactive top view of the app calls
//! [`analyze`] on every drag and [`heatmap`] in the background, so both exploit the separability
//! of the rectangular-room cosine modes for speed.
//!
//! Coordinates as in [`crate::room`]: x from the left wall, y from the front wall (the wall
//! behind the main speakers), z from the floor, metres; "left" as seen from the seat facing the
//! front wall.

use crate::channels::Role;
use crate::lin_to_db;
use crate::room::{Ceiling, CutoutCorner, Footprint, ModalModel, Point3, RoomDims, SlopeWall};
use crate::score::{angle_quality, bass_roughness, ramp, roughness_quality, weighted, EqPlan};
use crate::sum::Xover;
use crate::units::{len, short};
use rustfft::num_complex::Complex64;
use serde::{Deserialize, Serialize};
use std::f64::consts::{FRAC_1_SQRT_2, FRAC_PI_4, PI, SQRT_2};
use std::ops::Range;
use std::sync::atomic::{AtomicBool, Ordering};

const SPEED_OF_SOUND: f64 = crate::SPEED_OF_SOUND;
const MODAL_MAX_HZ: f64 = 320.0;
const CURVE_LO_HZ: f64 = 20.0;
const CURVE_HI_HZ: f64 = 250.0;
const SCORE_LO_HZ: f64 = 30.0;
const SCORE_HI_HZ: f64 = 200.0;
const NORM_LO_HZ: f64 = 40.0;
const NORM_HI_HZ: f64 = 160.0;
const BOOKSHELF_HP_HZ: f64 = 45.0;
const SUB_HP_HZ: f64 = 22.0;

/// Output frequency grid length (20–250 Hz at ~1/24 octave).
const OUT_POINTS: usize = 89;
/// Padding on each side of the fine grid for symmetric 1/6-octave smoothing (5 bins = 4/24.15 oct).
const SMOOTH_PAD: usize = 2;
const FINE_POINTS: usize = OUT_POINTS + 2 * SMOOTH_PAD;

/// One speaker in the plan.
///
/// `pos` is the reference point every distance is measured to:
/// - a main speaker (L, R, C, surrounds): the middle of its **front baffle**, where the drivers
///   are (`z` = tweeter height). The cabinet sits behind it, [`PlannedSpeaker::depth`] deep.
/// - a subwoofer: the **centre of its cabinet** (`z` = driver height); it is
///   [`PlannedSpeaker::depth`] wide and deep.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct PlannedSpeaker {
    pub role: Role,
    pub pos: Point3,
    /// Auto-place leaves it where it is.
    #[serde(default)]
    pub pinned: bool,
    /// Cabinet depth (subwoofers: width and depth), m; 0 = the type's typical size
    /// ([`PlannedSpeaker::depth`]).
    #[serde(default)]
    pub cabinet_m: f64,
    /// Main speakers: bookshelf on a stand, or a floor-standing tower.
    #[serde(default)]
    pub kind: SpeakerKind,
    /// Towers: height of the woofer(s), m (the middle of them when there are several); 0 = typical
    /// ([`TOWER_WOOFER_Z_M`]). The bass is radiated from there, not from the tweeter.
    #[serde(default)]
    pub woofer_z: f64,
}

/// What kind of box a main speaker is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum SpeakerKind {
    /// Bookshelf / stand-mount (or any speaker whose woofer sits just under the tweeter).
    #[default]
    StandMount,
    /// Floor-standing tower: tweeter at ear height, woofers low down near the floor.
    Tower,
}

/// Typical bookshelf / stand-mount cabinet depth, m.
pub const MAIN_DEPTH_M: f64 = 0.25;
/// Typical tower cabinet depth, m.
pub const TOWER_DEPTH_M: f64 = 0.32;
/// Typical height of a tower's woofers (middle of a pair), m.
pub const TOWER_WOOFER_Z_M: f64 = 0.4;
/// Typical subwoofer cabinet size (width and depth), m.
pub const SUB_SIZE_M: f64 = 0.40;

impl PlannedSpeaker {
    pub const fn new(role: Role, pos: Point3) -> Self {
        Self { role, pos, pinned: false, cabinet_m: 0.0, kind: SpeakerKind::StandMount, woofer_z: 0.0 }
    }

    /// A floor-standing tower (main speakers only; subwoofers stay subwoofers).
    pub fn is_tower(&self) -> bool {
        self.kind == SpeakerKind::Tower && !self.role.is_sub()
    }

    /// Cabinet depth (subwoofer: width and depth), m.
    pub fn depth(&self) -> f64 {
        if self.cabinet_m.is_finite() && self.cabinet_m > 0.0 {
            self.cabinet_m.clamp(0.05, 1.5)
        } else if self.role.is_sub() {
            SUB_SIZE_M
        } else if self.is_tower() {
            TOWER_DEPTH_M
        } else {
            MAIN_DEPTH_M
        }
    }

    /// Height the bass comes from, m: a tower's woofers, otherwise `pos.z`.
    pub fn bass_z(&self) -> f64 {
        if !self.is_tower() {
            self.pos.z
        } else if self.woofer_z.is_finite() && self.woofer_z > 0.0 {
            self.woofer_z.clamp(0.05, 3.0)
        } else {
            TOWER_WOOFER_Z_M.min(self.pos.z)
        }
    }

    /// Where the bass comes from: `pos` at [`PlannedSpeaker::bass_z`].
    pub fn bass_pos(&self) -> Point3 {
        Point3 { z: self.bass_z(), ..self.pos }
    }
}

/// Furniture and other things in the room the plan has to work around.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ObjectKind {
    Bed,
    Desk,
    /// A sideboard, bookcase, TV stand, wardrobe…
    Cabinet,
    /// A door and the floor its swing needs.
    Door,
    /// A rug: things can stand on it; it softens floor reflections that land on it.
    Rug,
    /// A sofa or armchair: the seat may be on it, speakers keep off it.
    Sofa,
}

impl ObjectKind {
    pub const ALL: [ObjectKind; 6] =
        [ObjectKind::Bed, ObjectKind::Desk, ObjectKind::Cabinet, ObjectKind::Door, ObjectKind::Rug, ObjectKind::Sofa];

    pub const fn name(self) -> &'static str {
        match self {
            ObjectKind::Bed => "Bed",
            ObjectKind::Desk => "Desk",
            ObjectKind::Cabinet => "Cabinet",
            ObjectKind::Door => "Door",
            ObjectKind::Rug => "Rug",
            ObjectKind::Sofa => "Sofa",
        }
    }

    /// Typical size (along the room's width, along its length), m.
    pub const fn default_size(self) -> (f64, f64) {
        match self {
            ObjectKind::Bed => (1.6, 2.0),
            ObjectKind::Desk => (1.2, 0.6),
            ObjectKind::Cabinet => (1.0, 0.45),
            ObjectKind::Door => (0.9, 0.9),
            ObjectKind::Rug => (2.0, 1.4),
            ObjectKind::Sofa => (2.0, 0.9),
        }
    }

    /// Typical height (its top above the floor), m; 0 for a door (only its swing is drawn).
    pub const fn default_height(self) -> f64 {
        match self {
            ObjectKind::Bed => 0.55,
            ObjectKind::Desk => 0.75,
            ObjectKind::Cabinet => 0.9,
            ObjectKind::Door => 0.0,
            ObjectKind::Rug => 0.01,
            ObjectKind::Sofa => 0.85,
        }
    }

    /// Whether its height can be set (furniture: not a door's swing or a rug).
    pub const fn has_height(self) -> bool {
        !matches!(self, ObjectKind::Door | ObjectKind::Rug)
    }

    /// Whether speakers must stay off it (everything but a rug).
    pub const fn blocks(self) -> bool {
        !matches!(self, ObjectKind::Rug)
    }

    /// Whether the seat must stay off it (a rug or a sofa is where you sit).
    pub const fn blocks_seat(self) -> bool {
        !matches!(self, ObjectKind::Rug | ObjectKind::Sofa)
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
    /// Height of its top above the floor, m; 0 = the kind's typical height
    /// ([`RoomObject::height`]).
    #[serde(default)]
    pub h: f64,
}

/// Lowest and highest height an object can be given, m.
pub const OBJECT_HEIGHT_RANGE_M: (f64, f64) = (0.1, 2.6);

impl RoomObject {
    /// A `kind` of its typical size with its centre at `(cx, cy)`.
    pub fn new(kind: ObjectKind, cx: f64, cy: f64) -> Self {
        let (w, d) = kind.default_size();
        Self { kind, x: cx - 0.5 * w, y: cy - 0.5 * d, w, d, h: 0.0 }
    }

    /// Height of its top above the floor, m (the kind's typical height unless set).
    pub fn height(&self) -> f64 {
        if self.kind.has_height() && self.h.is_finite() && self.h > 0.0 {
            self.h.clamp(OBJECT_HEIGHT_RANGE_M.0, OBJECT_HEIGHT_RANGE_M.1)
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
        Self { kind: self.kind, x, y, w, d, h }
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

/// Everything the planner knows about a room and what is in it.
///
/// Missing fields default (an older or hand-written file still loads).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Layout {
    pub room: RoomDims,
    /// Listener's ears (main seat): where the measurement microphone goes, not the chair.
    pub seat: Point3,
    /// Auto-place leaves the seat where it is.
    pub seat_pinned: bool,
    pub speakers: Vec<PlannedSpeaker>,
    /// Listening area judged: 0 one seat, 1 a three-seat sofa (the seat and one seat either
    /// side, [`SEAT_PITCH_M`] apart), 2 five seats in a row.
    pub area: u8,
    /// Mains/sub crossover when a sub is present (LR24), Hz.
    pub crossover_hz: f64,
    /// Room EQ the user will apply afterwards (changes how dips vs peaks count).
    pub eq: EqPlan,
    /// RT60 at low frequencies, s (typical furnished living room: 0.4; see [`Liveliness`]).
    pub rt60_s: f64,
    /// Furniture, doors and rugs: Auto-place keeps speakers and the seat off the ones that
    /// [block](ObjectKind::blocks). They don't change the predicted bass.
    pub objects: Vec<RoomObject>,
    /// Absorbing panels on the walls ([`Reflection::treated`]).
    pub panels: Vec<Panel>,
}

/// How much the room's furnishings soak up bass ringing, in words: each sets [`Layout::rt60_s`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Liveliness {
    /// Bare walls and floor, little furniture.
    Bare,
    /// A normally furnished living room (sofa, rug, curtains, shelves).
    Furnished,
    /// Bass traps or heavy treatment.
    Treated,
}

impl Liveliness {
    pub const ALL: [Liveliness; 3] = [Liveliness::Bare, Liveliness::Furnished, Liveliness::Treated];

    /// Low-frequency RT60, s.
    pub const fn rt60_s(self) -> f64 {
        match self {
            Liveliness::Bare => 0.7,
            Liveliness::Furnished => 0.4,
            Liveliness::Treated => 0.25,
        }
    }

    /// The setting nearest to `rt60_s` (on a log scale).
    pub fn nearest(rt60_s: f64) -> Self {
        let t = safe_rt60(rt60_s).ln();
        Self::ALL
            .into_iter()
            .min_by(|a, b| (a.rt60_s().ln() - t).abs().total_cmp(&(b.rt60_s().ln() - t).abs()))
            .unwrap()
    }
}

/// Starting layouts offered by the UI.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LayoutPreset {
    Stereo,
    StereoSub,
    StereoTwoSubs,
    Surround51,
}

/// Room size presets offered by the UI: (name, dims).
pub const ROOM_PRESETS: [(&str, RoomDims); 4] = [
    ("Bedroom", RoomDims::new(3.2, 3.8, 2.5)),
    ("Studio", RoomDims::new(3.6, 4.8, 2.6)),
    ("Living room", RoomDims::new(4.5, 6.0, 2.6)),
    ("Home theater", RoomDims::new(5.0, 7.0, 2.8)),
];

impl Default for Layout {
    /// Stereo + sub in a 4.5 × 6 m living room.
    fn default() -> Self {
        Self::preset(RoomDims::new(4.5, 6.0, 2.6), LayoutPreset::StereoSub)
    }
}

impl Layout {
    /// A sensible starting point: `preset` in `room` (speakers ~1/4 of the width in from the
    /// side walls and ~0.8 m from the front wall, seat on the centre line at 38 % from the back
    /// wall, subs/center/surrounds where a typical guide would put them).
    pub fn preset(room: RoomDims, preset: LayoutPreset) -> Self {
        let room = room.normalized();
        let [rx0, ry0, rx1, ry1] = room.main_rect();
        let w = (rx1 - rx0).max(0.5);
        let l = (ry1 - ry0).max(0.5);
        let h = room.mean_height();

        // 38 % rule measured from the back of the main wing (62 % from the front).
        let seat = Point3::new(rx0 + w * 0.5, ry0 + l * 0.62, 1.1_f64.min((h - 0.1).max(0.1)));
        let y_main = ry0 + 0.8_f64.min(l * 0.25);
        let z_main = 1.0_f64.min((h - 0.1).max(0.1));
        let y_sub = ry0 + 0.35_f64.min(l * 0.15);
        let z_sub = 0.3_f64.min((h - 0.1).max(0.1));

        let left = PlannedSpeaker::new(Role::Left, Point3::new(rx0 + w * 0.25, y_main, z_main));
        let right = PlannedSpeaker::new(Role::Right, Point3::new(rx0 + w * 0.75, y_main, z_main));
        let single_sub =
            PlannedSpeaker::new(Role::Sub, Point3::new((rx0 + w * 0.5 - 0.5).max(rx0 + 0.25), y_sub, z_sub));

        let speakers = match preset {
            LayoutPreset::Stereo => vec![left, right],
            LayoutPreset::StereoSub => vec![left, right, single_sub],
            LayoutPreset::StereoTwoSubs => vec![
                left,
                right,
                PlannedSpeaker::new(Role::Sub, Point3::new(rx0 + w * 0.5, y_sub, z_sub)),
                PlannedSpeaker::new(Role::Sub, Point3::new(rx0 + w * 0.5, ry1 - (y_sub - ry0), z_sub)),
            ],
            LayoutPreset::Surround51 => {
                let y_center = ry0 + 0.6_f64.min(l * 0.2);
                let z_center = 0.9_f64.min((h - 0.1).max(0.1));
                let x_sl = rx0 + 0.35_f64.min(w * 0.15);
                let dx = (seat.x - x_sl).max(0.0);
                // ±100° from straight ahead (0°) = 10° behind the seat line.
                let y_sur = (seat.y + dx * 10.0_f64.to_radians().tan()).min(ry1 - 0.2);
                let z_sur = 1.2_f64.min((h - 0.1).max(0.1));
                vec![
                    left,
                    right,
                    PlannedSpeaker::new(Role::Center, Point3::new(rx0 + w * 0.5, y_center, z_center)),
                    single_sub,
                    PlannedSpeaker::new(Role::SurroundLeft, Point3::new(x_sl, y_sur, z_sur)),
                    PlannedSpeaker::new(Role::SurroundRight, Point3::new(rx1 - (x_sl - rx0), y_sur, z_sur)),
                ]
            }
        };

        let mut layout = Self {
            room,
            seat,
            seat_pinned: false,
            speakers,
            area: 1,
            crossover_hz: 80.0,
            eq: EqPlan::None,
            rt60_s: 0.4,
            objects: Vec::new(),
            panels: Vec::new(),
        };
        layout.clamp_into_room();
        layout
    }

    /// Index of the mirror partner of speaker `i` (Left ↔ Right, etc.), if present.
    pub fn mirror_of(&self, i: usize) -> Option<usize> {
        let sp = self.speakers.get(i)?;
        let target = sp.role.mirror()?;
        let ideal = self.mirror_point(sp.pos);
        self.speakers
            .iter()
            .enumerate()
            .filter(|&(j, s)| j != i && s.role == target)
            .min_by(|(_, a), (_, b)| {
                let da = (a.pos.x - ideal.x).hypot(a.pos.y - ideal.y);
                let db = (b.pos.x - ideal.x).hypot(b.pos.y - ideal.y);
                da.total_cmp(&db)
            })
            .map(|(j, _)| j)
    }

    /// Direction the listener faces (unit vector in the floor plane): toward the middle of Left
    /// and Right (or of the front speakers), so the seat may sit anywhere relative to them,
    /// including in front of them or level with them. See [`listener_facing`].
    pub fn facing(&self) -> (f64, f64) {
        listener_facing(self.seat, &self.speakers)
    }

    /// The mirror axis runs through the seat along [`Layout::facing`] snapped to the nearest
    /// 45°, so a layout facing a wall mirrors exactly as before and one aimed into a corner
    /// mirrors about the corner's diagonal.
    pub fn mirror_axis(&self) -> (f64, f64) {
        snap8(self.facing())
    }

    /// `p` mirrored about the mirror axis (height kept).
    pub fn mirror_point(&self, p: Point3) -> Point3 {
        reflect(self.seat, self.mirror_axis(), p)
    }

    /// Which wall or corner the listener faces (the facing snapped to 45°).
    pub fn anchor(&self) -> Anchor {
        Anchor::from_dir(self.mirror_axis())
    }

    /// Rearrange the seat and the main speakers to face `anchor`: along a wall (speakers in
    /// front of it, seat at 38 % from the opposite wall) or into a corner (one speaker near each
    /// of its two walls, the pair on a line at 45° to both, the seat on the corner's diagonal
    /// at the apex of a 60° triangle). Centre, surrounds and rears go to their usual angles
    /// around the seat; subwoofers and extra full-range speakers stay where they are.
    pub fn arrange(&self, anchor: Anchor) -> Layout {
        let room = self.room.normalized();
        let (w, l) = (room.width, room.length);
        let d = anchor.dir();
        let n = (-d.0, -d.1); // from the anchor into the room
        let lv = left_of(d);

        // Pick the best interior rectangle for L/U-shaped rooms so speakers and seat never land
        // inside a missing cutout (for rectangular rooms this is simply `[0, 0, w, l]`).
        let main = room.main_rect();
        let rect_area = |r: &[f64; 4]| (r[2] - r[0]).max(0.0) * (r[3] - r[1]).max(0.0);
        let main_area = rect_area(&main);
        let rects = room.maximal_rects();
        let [rx0, ry0, rx1, ry1] = match anchor.wall() {
            Some(wall) => rects
                .iter()
                .copied()
                .filter(|r| match wall {
                    Wall::Front => r[1] <= 1e-6,
                    Wall::Back => (r[3] - l).abs() <= 1e-6,
                    Wall::Left => r[0] <= 1e-6,
                    Wall::Right => (r[2] - w).abs() <= 1e-6,
                })
                .filter(|r| rect_area(r) >= 0.75 * main_area)
                .max_by(|a, b| rect_area(a).total_cmp(&rect_area(b)))
                .unwrap_or(main),
            None => {
                let cx = if d.0 < 0.0 { 0.0 } else { w };
                let cy = if d.1 < 0.0 { 0.0 } else { l };
                rects
                    .iter()
                    .copied()
                    .filter(|r| {
                        let tx = if d.0 < 0.0 { r[0] <= 1e-6 } else { (r[2] - cx).abs() <= 1e-6 };
                        let ty = if d.1 < 0.0 { r[1] <= 1e-6 } else { (r[3] - cy).abs() <= 1e-6 };
                        tx && ty
                    })
                    .filter(|r| rect_area(r) >= 0.75 * main_area)
                    .max_by(|a, b| rect_area(a).total_cmp(&rect_area(b)))
                    .unwrap_or(main)
            }
        };
        let rw = (rx1 - rx0).max(0.5);
        let rl = (ry1 - ry0).max(0.5);

        let (ax, ay, s, h, seat_dist) = match anchor.wall() {
            Some(wall) => {
                let (ax, ay, depth, span) = match wall {
                    Wall::Front => (rx0 + rw * 0.5, ry0, rl, rw),
                    Wall::Back => (rx0 + rw * 0.5, ry1, rl, rw),
                    Wall::Left => (rx0, ry0 + rl * 0.5, rw, rl),
                    Wall::Right => (rx1, ry0 + rl * 0.5, rw, rl),
                };
                let s = 0.8_f64.min(depth * 0.25);
                let seat_dist = depth * 0.62;
                let h = ((seat_dist - s) * 30.0_f64.to_radians().tan()).min(span * 0.5 - 0.45).clamp(0.3, 1.5);
                (ax, ay, s, h, seat_dist)
            }
            None => {
                let ax = if d.0 < 0.0 { rx0 } else { rx1 };
                let ay = if d.1 < 0.0 { ry0 } else { ry1 };
                // Each speaker CORNER_GAP_M from its nearer wall: (s - h) / sqrt(2) = gap.
                let gap_diag = CORNER_GAP_M * SQRT_2;
                let short = rw.min(rl);
                // Keep the seat at least 0.5 m from the two far walls.
                let h_fit = ((short - 0.5) * SQRT_2 - gap_diag) / (1.0 + 3.0_f64.sqrt());
                let h = 1.0_f64.min(0.22 * short).min(h_fit).max(0.3);
                let s = h + gap_diag;
                (ax, ay, s, h, s + h * 3.0_f64.sqrt())
            }
        };
        let at = |dist: f64, side: f64, z: f64| {
            room.clamp(Point3::new(ax + n.0 * dist + lv.0 * side, ay + n.1 * dist + lv.1 * side, z), 0.1)
        };

        let mut out = self.clone();
        out.seat = at(seat_dist, 0.0, self.seat.z);
        let seat = out.seat;
        let radius = 2.0 * h;
        for sp in &mut out.speakers {
            let z = sp.pos.z;
            sp.pos = match sp.role {
                Role::Left => at(s, h, z),
                Role::Right => at(s, -h, z),
                Role::Center => at(s, 0.0, z),
                Role::SurroundLeft => around(room, seat, d, -110.0, radius, z),
                Role::SurroundRight => around(room, seat, d, 110.0, radius, z),
                Role::RearLeft => around(room, seat, d, -150.0, radius, z),
                Role::RearRight => around(room, seat, d, 150.0, radius, z),
                Role::Sub | Role::Other => sp.pos,
            };
        }
        out.clamp_into_room();
        out
    }

    /// Default spot for a newly added speaker of `role` (not on top of an existing one).
    pub fn spot_for_new(&self, role: Role) -> Point3 {
        match Frame::of(self.mirror_axis()) {
            Some(Frame::Front) => self.spot_for_new_front(role),
            Some(frame) => {
                let canon = frame.layout_to(self);
                frame.point_from(canon.spot_for_new_front(role), self.room)
            }
            None => self.spot_for_new_around(role),
        }
    }

    /// [`Layout::spot_for_new`] for a layout aimed into a corner: at the role's usual angle
    /// around the seat.
    fn spot_for_new_around(&self, role: Role) -> Point3 {
        let d = self.mirror_axis();
        let radius = find_lr(&self.speakers)
            .map(|(li, ri)| 0.5 * (self.speakers[li].pos.dist(&self.seat) + self.speakers[ri].pos.dist(&self.seat)))
            .unwrap_or(2.0)
            .max(1.0);
        let h = self.room.mean_height();
        let z_main = 1.0_f64.min((h - 0.1).max(0.1));
        let z_sur = 1.2_f64.min((h - 0.1).max(0.1));
        let z_sub = 0.3_f64.min((h - 0.1).max(0.1));
        let mut candidates = Vec::new();
        if let Some(mrole) = role.mirror() {
            for (idx, sp) in self.speakers.iter().enumerate() {
                if sp.role == mrole && self.mirror_of(idx).is_none() {
                    candidates.push(self.mirror_point(sp.pos));
                }
            }
        }
        let angles: &[f64] = match role {
            Role::Left => &[-30.0],
            Role::Right => &[30.0],
            Role::Center => &[0.0],
            Role::SurroundLeft => &[-110.0, -90.0],
            Role::SurroundRight => &[110.0, 90.0],
            Role::RearLeft => &[-150.0, -135.0],
            Role::RearRight => &[150.0, 135.0],
            Role::Other => &[0.0, -45.0, 45.0, -90.0, 90.0],
            Role::Sub => &[0.0, -20.0, 20.0, -45.0, 45.0, 180.0],
        };
        let z = match role {
            Role::Sub => z_sub,
            Role::SurroundLeft | Role::SurroundRight | Role::RearLeft | Role::RearRight => z_sur,
            _ => z_main,
        };
        for &a in angles {
            for k in [1.0, 0.75, 1.25] {
                candidates.push(around(self.room, self.seat, d, a, radius * k, z));
            }
        }
        self.pick_clear_spot(candidates, z_main)
    }

    /// The first candidate at least 0.35 m from the seat and every speaker, else the clearest.
    fn pick_clear_spot(&self, candidates: Vec<Point3>, z_fallback: f64) -> Point3 {
        let min_clearance = |p: Point3| -> f64 {
            let seat_d = (p.x - self.seat.x).hypot(p.y - self.seat.y) - 0.1;
            self.speakers.iter().map(|s| (p.x - s.pos.x).hypot(p.y - s.pos.y)).fold(seat_d, f64::min)
        };
        let mut best_p =
            self.room.clamp(Point3::new(self.room.width * 0.5, 0.8_f64.min(self.room.length * 0.25), z_fallback), 0.1);
        let mut best_clear = f64::NEG_INFINITY;
        for raw in candidates {
            let p = self.room.clamp(raw, 0.1);
            let clear = min_clearance(p);
            if clear >= 0.35 {
                return p;
            }
            if clear > best_clear {
                best_clear = clear;
                best_p = p;
            }
        }
        best_p
    }

    /// [`Layout::spot_for_new`] for a layout facing the front wall.
    fn spot_for_new_front(&self, role: Role) -> Point3 {
        let w = self.room.width;
        let l = self.room.length;
        let h = self.room.mean_height();
        let cx = self.seat.x.clamp(0.1_f64.min(w * 0.5), (w - 0.1).max(w * 0.5));
        let y_main = 0.8_f64.min(l * 0.25);
        let z_main = 1.0_f64.min((h - 0.1).max(0.1));
        let y_sub = 0.35_f64.min(l * 0.15);
        let z_sub = 0.3_f64.min((h - 0.1).max(0.1));
        let z_sur = 1.2_f64.min((h - 0.1).max(0.1));

        let mut candidates = Vec::new();

        // If a solo mirror partner exists, prefer mirroring it about the seat.
        if let Some(mrole) = role.mirror() {
            for (idx, sp) in self.speakers.iter().enumerate() {
                if sp.role == mrole && self.mirror_of(idx).is_none() {
                    candidates.push(Point3::new(2.0 * self.seat.x - sp.pos.x, sp.pos.y, sp.pos.z));
                }
            }
        }

        match role {
            Role::Left => candidates.push(Point3::new(w * 0.25, y_main, z_main)),
            Role::Right => candidates.push(Point3::new(w * 0.75, y_main, z_main)),
            Role::Center => candidates.push(Point3::new(cx, 0.6_f64.min(l * 0.2), 0.9_f64.min((h - 0.1).max(0.1)))),
            Role::SurroundLeft => {
                let x = 0.35_f64.min(w * 0.15);
                let y = (self.seat.y + (self.seat.x - x).max(0.0) * 10.0_f64.to_radians().tan()).min(l - 0.2);
                candidates.push(Point3::new(x, y, z_sur));
            }
            Role::SurroundRight => {
                let x = w - 0.35_f64.min(w * 0.15);
                let y = (self.seat.y + (x - self.seat.x).max(0.0) * 10.0_f64.to_radians().tan()).min(l - 0.2);
                candidates.push(Point3::new(x, y, z_sur));
            }
            Role::RearLeft => {
                candidates.push(Point3::new((cx - w * 0.25).max(0.35), (l - 0.4).max(self.seat.y + 0.4), z_sur));
            }
            Role::RearRight => {
                candidates.push(Point3::new((cx + w * 0.25).min(w - 0.35), (l - 0.4).max(self.seat.y + 0.4), z_sur));
            }
            Role::Other => candidates.push(Point3::new(cx, y_main, z_main)),
            Role::Sub => {
                candidates.push(Point3::new((w * 0.5 - 0.5).max(0.25), y_sub, z_sub));
                candidates.push(Point3::new(w * 0.25, y_sub, z_sub));
                candidates.push(Point3::new(w * 0.75, y_sub, z_sub));
                candidates.push(Point3::new((w * 0.5 + 0.5).min(w - 0.25), y_sub, z_sub));
                candidates.push(Point3::new(w * 0.5, y_sub, z_sub));
                for k in 0..9 {
                    let frac = 0.12 + 0.76 * (k as f64 / 8.0);
                    candidates.push(Point3::new(w * frac, y_sub, z_sub));
                }
                for frac in [0.25, 0.75, 0.5] {
                    candidates.push(Point3::new(w * frac, (l - y_sub).max(y_sub), z_sub));
                }
            }
        }

        if !role.is_sub() {
            let z = if matches!(role, Role::SurroundLeft | Role::SurroundRight | Role::RearLeft | Role::RearRight) {
                z_sur
            } else if role == Role::Center {
                0.9_f64.min((h - 0.1).max(0.1))
            } else {
                z_main
            };
            for &y in &[y_main, (y_main + 0.45).min(l - 0.2)] {
                for k in 0..9 {
                    let frac = 0.15 + 0.70 * (k as f64 / 8.0);
                    candidates.push(Point3::new(w * frac, y, z));
                }
            }
        }

        self.pick_clear_spot(candidates, z_main)
    }

    /// Move everything inside the room (after a resize), at least 5 cm from the walls.
    pub fn clamp_into_room(&mut self) {
        self.room = self.room.normalized();
        self.seat = self.room.clamp(self.seat, 0.05);
        for sp in &mut self.speakers {
            sp.pos = self.room.clamp(sp.pos, 0.05);
        }
        let room = self.room;
        for o in &mut self.objects {
            *o = o.clamped(room);
        }
        let segs = room.wall_segments();
        self.panels.retain_mut(|p| {
            let side = match p.wall {
                Wall::Left => SlopeWall::Left,
                Wall::Right => SlopeWall::Right,
                Wall::Front => SlopeWall::Front,
                Wall::Back => SlopeWall::Back,
            };
            let target_c = p.wall_coord(room);
            let best_seg = segs.iter().filter(|s| s.side == side).min_by(|a, b| {
                let da = (a.coord() - target_c).abs() + {
                    let (lo, hi) = a.span();
                    (p.at - p.at.clamp(lo, hi)).abs()
                };
                let db = (b.coord() - target_c).abs() + {
                    let (lo, hi) = b.span();
                    (p.at - p.at.clamp(lo, hi)).abs()
                };
                da.total_cmp(&db)
            });
            let Some(seg) = best_seg else { return false };
            let (lo, hi) = seg.span();
            let len = (hi - lo).max(0.1);
            p.width = if p.width.is_finite() { p.width.clamp(0.1, len) } else { PANEL_WIDTH_M.min(len) };
            p.at = if p.at.is_finite() { p.at.clamp(lo + 0.5 * p.width, hi - 0.5 * p.width) } else { 0.5 * (lo + hi) };
            if seg.is_inner {
                p.coord = Some(seg.coord());
            } else {
                p.coord = None;
            }
            true
        });
    }

    /// Typical footprint of a new `kind` object in this layout (width, depth), m: a sofa turns
    /// to face the way the seat faces.
    pub fn object_size(&self, kind: ObjectKind) -> (f64, f64) {
        let (w, d) = kind.default_size();
        let f = self.facing();
        if kind == ObjectKind::Sofa && f.0.abs() > f.1.abs() + 0.2 {
            (d, w)
        } else {
            (w, d)
        }
    }

    /// A new `kind` object of its typical size where [`Layout::spot_for_object`] puts it.
    pub fn new_object(&self, kind: ObjectKind) -> RoomObject {
        let (w, d) = self.object_size(kind);
        let (cx, cy) = self.spot_for_object(kind);
        RoomObject { kind, x: cx - 0.5 * w, y: cy - 0.5 * d, w, d, h: 0.0 }.clamped(self.room)
    }

    /// Where a new `kind` object of its typical size fits: against a wall or in a corner, clear of
    /// the seat, the speakers and the other objects if possible (doors go in a corner of the back
    /// wall, rugs under the seat area). Returns its centre.
    pub fn spot_for_object(&self, kind: ObjectKind) -> (f64, f64) {
        let room = self.room;
        let (w, d) = self.object_size(kind);
        let (w, d) = (w.min(room.width), d.min(room.length));
        if kind == ObjectKind::Sofa {
            // Under the seat, its back a little behind the listener's head.
            let f = self.facing();
            let (cx, cy) = (self.seat.x - f.0 * 0.15, self.seat.y - f.1 * 0.15);
            return RoomObject { kind, x: cx - 0.5 * w, y: cy - 0.5 * d, w, d, h: 0.0 }.clamped(room).centre();
        }
        if kind == ObjectKind::Rug {
            // In front of the seat, between it and the speakers.
            let f = self.facing();
            let (cx, cy) = (self.seat.x + f.0 * 0.9, self.seat.y + f.1 * 0.9);
            let c = RoomObject { kind, x: cx - 0.5 * w, y: cy - 0.5 * d, w, d, h: 0.0 }.clamped(room).centre();
            return c;
        }
        let (hw, hd) = (0.5 * w, 0.5 * d);
        let mut spots = vec![
            (hw, room.length - hd),
            (room.width - hw, room.length - hd),
            (0.5 * room.width, room.length - hd),
            (hw, 0.5 * room.length),
            (room.width - hw, 0.5 * room.length),
            (hw, hd),
            (room.width - hw, hd),
        ];
        if kind == ObjectKind::Door {
            spots.truncate(2);
            spots.extend([(hw, hd), (room.width - hw, hd)]);
        } else {
            // Then anywhere along the side and back walls.
            for k in 1..8 {
                let t = k as f64 / 8.0;
                let y = hd + t * (room.length - d);
                let x = hw + t * (room.width - w);
                spots.extend([(hw, y), (room.width - hw, y), (x, room.length - hd)]);
            }
        }
        let (seats, n_seats) = layout_points(room, self);
        let clearance = |cx: f64, cy: f64| -> f64 {
            let o = RoomObject { kind, x: cx - hw, y: cy - hd, w, d, h: 0.0 };
            let mut m = seats[..n_seats].iter().fold(f64::INFINITY, |m, p| m.min(o.gap(p.x, p.y) - 0.4));
            for sp in &self.speakers {
                m = m.min(o.gap(sp.pos.x, sp.pos.y) - 0.3);
            }
            for other in self.objects.iter().filter(|o| o.kind.blocks()) {
                let (ox, oy) = other.centre();
                let sep_x = (cx - ox).abs() - 0.5 * (w + other.w);
                let sep_y = (cy - oy).abs() - 0.5 * (d + other.d);
                m = m.min(sep_x.max(sep_y));
            }
            m
        };
        spots.iter().copied().find(|&(x, y)| clearance(x, y) >= 0.0).unwrap_or_else(|| {
            spots.iter().copied().max_by(|a, b| clearance(a.0, a.1).total_cmp(&clearance(b.0, b.1))).unwrap()
        })
    }
}

// ---------------------------------------------------------------------------
// Listener orientation
// ---------------------------------------------------------------------------

/// A direction in the floor plane (unit vector, x toward the right wall, y toward the back wall).
pub type Dir = (f64, f64);

/// Facing when nothing says otherwise: toward the front wall.
const DEFAULT_FACING: Dir = (0.0, -1.0);
/// The L/R midpoint closer to the seat than this counts as level with it.
const LEVEL_M: f64 = 0.15;
/// Gap between each speaker and its nearer wall in a corner arrangement, metres (close enough
/// to push the wall dip above 300 Hz).
const CORNER_GAP_M: f64 = 0.25;
const R2: f64 = FRAC_1_SQRT_2;
/// The eight 45° directions, counter-clockwise from +x in the maths sense (y grows downward on
/// screen, so on screen it runs clockwise): index k is at k · 45°.
const DIRS8: [Dir; 8] = [(1.0, 0.0), (R2, R2), (0.0, 1.0), (-R2, R2), (-1.0, 0.0), (-R2, -R2), (0.0, -1.0), (R2, -R2)];

fn unit(x: f64, y: f64) -> Option<Dir> {
    let n = x.hypot(y);
    (n.is_finite() && n > 1e-9).then(|| (x / n, y / n))
}

/// The listener's left when facing `d`.
#[inline]
fn left_of(d: Dir) -> Dir {
    (d.1, -d.0)
}

/// Index into [`DIRS8`] of `d` snapped to 45°, favouring the walls: within 30° of a wall's
/// direction it snaps to the wall, so a seat moved off the centre line of a front-wall setup
/// keeps mirroring left/right; only a clearly diagonal facing (within 15° of 45°) counts as
/// aimed into a corner.
#[inline]
fn snap8_index(d: Dir) -> usize {
    let q = d.1.atan2(d.0) / FRAC_PI_4; // in units of 45°
    let wall = 2.0 * (q * 0.5).round();
    let k = if (q - wall).abs() <= 30.0 / 45.0 { wall } else { q.round() };
    (k as i64).rem_euclid(8) as usize
}

/// `d` snapped to a multiple of 45° (exact components: 0, ±1, ±1/√2); see [`snap8_index`].
pub fn snap8(d: Dir) -> Dir {
    DIRS8[snap8_index(d)]
}

/// `p` mirrored about the line through `seat` along the snapped direction `a` (height kept).
fn reflect(seat: Point3, a: Dir, p: Point3) -> Point3 {
    let (x, y) = if a.0 == 0.0 {
        (2.0 * seat.x - p.x, p.y)
    } else if a.1 == 0.0 {
        (p.x, 2.0 * seat.y - p.y)
    } else if a.0 * a.1 > 0.0 {
        (seat.x + (p.y - seat.y), seat.y + (p.x - seat.x))
    } else {
        (seat.x - (p.y - seat.y), seat.y - (p.x - seat.x))
    };
    Point3::new(x, y, p.z)
}

/// Direction a listener at `seat` faces with Left at `l` and Right at `r`: toward their
/// midpoint, so the seat turns to the speakers wherever they are. With the pair level with the
/// seat (midpoint within 15 cm) it faces square to the L→R line with Left on its left.
fn facing_lr(seat: Point3, l: Point3, r: Point3) -> Dir {
    let mx = 0.5 * (l.x + r.x) - seat.x;
    let my = 0.5 * (l.y + r.y) - seat.y;
    if mx.hypot(my) >= LEVEL_M {
        if let Some(d) = unit(mx, my) {
            return d;
        }
    }
    unit(r.y - l.y, -(r.x - l.x)).unwrap_or(DEFAULT_FACING)
}

/// Direction a listener at `seat` faces: toward the middle of Left and Right when both exist,
/// else toward the centre speaker, else toward the middle of the other front speakers, else the
/// front wall.
pub fn listener_facing(seat: Point3, speakers: &[PlannedSpeaker]) -> Dir {
    listener_facing_by(seat, speakers, |i| speakers[i].pos)
}

/// [`listener_facing`] with speaker positions taken from `pos_of` (to try a move).
fn listener_facing_by(seat: Point3, speakers: &[PlannedSpeaker], pos_of: impl Fn(usize) -> Point3) -> Dir {
    if let Some((li, ri)) = find_lr(speakers) {
        return facing_lr(seat, pos_of(li), pos_of(ri));
    }
    if let Some(ci) = speakers.iter().position(|s| s.role == Role::Center) {
        let c = pos_of(ci);
        if let Some(d) = unit(c.x - seat.x, c.y - seat.y).filter(|_| (c.x - seat.x).hypot(c.y - seat.y) >= LEVEL_M) {
            return d;
        }
    }
    let (mut sx, mut sy, mut n) = (0.0, 0.0, 0usize);
    for (i, sp) in speakers.iter().enumerate() {
        if is_front_main(sp.role) {
            let p = pos_of(i);
            sx += p.x;
            sy += p.y;
            n += 1;
        }
    }
    if n > 0 {
        let mx = sx / n as f64 - seat.x;
        let my = sy / n as f64 - seat.y;
        if mx.hypot(my) >= LEVEL_M {
            if let Some(d) = unit(mx, my) {
                return d;
            }
        }
    }
    DEFAULT_FACING
}

fn wall_from_side(side: SlopeWall) -> Wall {
    match side {
        SlopeWall::Left => Wall::Left,
        SlopeWall::Right => Wall::Right,
        SlopeWall::Front => Wall::Front,
        SlopeWall::Back => Wall::Back,
    }
}

/// First wall hit going from `p` along `u`: the wall, ray distance `t`, and perpendicular gap to it.
fn ray_to_wall(room: RoomDims, p: Point3, u: Dir) -> (Wall, f64, f64) {
    if let Some((t, seg)) = room.ray_hit_wall_2d(p.x, p.y, u.0, u.1) {
        return (wall_from_side(seg.side), t, seg.signed_dist(p.x, p.y).max(0.0));
    }
    let mut best = (Wall::Front, f64::INFINITY, p.y.max(0.0));
    let mut consider = |wall: Wall, gap: f64, comp: f64| {
        let t = gap.max(0.0) / comp;
        if t < best.1 {
            best = (wall, t, gap.max(0.0));
        }
    };
    if u.0 < -1e-12 {
        consider(Wall::Left, p.x, -u.0);
    }
    if u.0 > 1e-12 {
        consider(Wall::Right, room.width - p.x, u.0);
    }
    if u.1 < -1e-12 {
        consider(Wall::Front, p.y, -u.1);
    }
    if u.1 > 1e-12 {
        consider(Wall::Back, room.length - p.y, u.1);
    }
    best
}

/// A point `radius` from `seat` at `angle_deg` from the facing `d` (positive = to the
/// listener's right), pulled in to stay 0.25 m off the walls.
fn around(room: RoomDims, seat: Point3, d: Dir, angle_deg: f64, radius: f64, z: f64) -> Point3 {
    let a = angle_deg.to_radians();
    let rv = (-d.1, d.0);
    let u = (d.0 * a.cos() + rv.0 * a.sin(), d.1 * a.cos() + rv.1 * a.sin());
    let (_, reach, _) = ray_to_wall(room, seat, u);
    let r = radius.min(reach - 0.25).max(0.3);
    room.clamp(Point3::new(seat.x + u.0 * r, seat.y + u.1 * r, z), 0.1)
}

/// What a layout can be aimed at: a wall or a corner (clockwise from the front wall as seen on
/// the plan, front wall at the top).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Anchor {
    FrontWall,
    FrontRight,
    RightWall,
    BackRight,
    BackWall,
    BackLeft,
    LeftWall,
    FrontLeft,
}

impl Anchor {
    pub const ALL: [Anchor; 8] = [
        Anchor::FrontWall,
        Anchor::FrontRight,
        Anchor::RightWall,
        Anchor::BackRight,
        Anchor::BackWall,
        Anchor::BackLeft,
        Anchor::LeftWall,
        Anchor::FrontLeft,
    ];

    pub fn index(self) -> usize {
        Self::ALL.iter().position(|&a| a == self).unwrap_or(0)
    }

    /// Direction the listener faces when aimed at this anchor.
    pub fn dir(self) -> Dir {
        match self {
            Anchor::FrontWall => DIRS8[6],
            Anchor::FrontRight => DIRS8[7],
            Anchor::RightWall => DIRS8[0],
            Anchor::BackRight => DIRS8[1],
            Anchor::BackWall => DIRS8[2],
            Anchor::BackLeft => DIRS8[3],
            Anchor::LeftWall => DIRS8[4],
            Anchor::FrontLeft => DIRS8[5],
        }
    }

    /// The anchor whose direction is nearest to `d`.
    pub fn from_dir(d: Dir) -> Anchor {
        Self::ALL
            .into_iter()
            .max_by(|a, b| {
                let da = a.dir().0 * d.0 + a.dir().1 * d.1;
                let db = b.dir().0 * d.0 + b.dir().1 * d.1;
                da.total_cmp(&db)
            })
            .unwrap_or(Anchor::FrontWall)
    }

    /// The wall, or `None` for a corner.
    pub fn wall(self) -> Option<Wall> {
        match self {
            Anchor::FrontWall => Some(Wall::Front),
            Anchor::RightWall => Some(Wall::Right),
            Anchor::BackWall => Some(Wall::Back),
            Anchor::LeftWall => Some(Wall::Left),
            _ => None,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Anchor::FrontWall => "front wall",
            Anchor::FrontRight => "front-right corner",
            Anchor::RightWall => "right wall",
            Anchor::BackRight => "back-right corner",
            Anchor::BackWall => "back wall",
            Anchor::BackLeft => "back-left corner",
            Anchor::LeftWall => "left wall",
            Anchor::FrontLeft => "front-left corner",
        }
    }
}

/// A rotation of the room that turns a layout facing a wall into one facing the front wall, so
/// the optimiser (written for that case) serves all four walls. Left/right stay left/right.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Frame {
    Front,
    Back,
    Left,
    Right,
}

impl Frame {
    /// The frame for a snapped facing, or `None` when it points into a corner.
    fn of(axis: Dir) -> Option<Frame> {
        if axis == DIRS8[6] {
            Some(Frame::Front)
        } else if axis == DIRS8[2] {
            Some(Frame::Back)
        } else if axis == DIRS8[4] {
            Some(Frame::Left)
        } else if axis == DIRS8[0] {
            Some(Frame::Right)
        } else {
            None
        }
    }

    fn room_to(self, room: RoomDims) -> RoomDims {
        let rot_side = |s: SlopeWall| match self {
            Frame::Front => s,
            Frame::Back => s.opposite(),
            Frame::Left => match s {
                SlopeWall::Front => SlopeWall::Right,
                SlopeWall::Back => SlopeWall::Left,
                SlopeWall::Left => SlopeWall::Front,
                SlopeWall::Right => SlopeWall::Back,
            },
            Frame::Right => match s {
                SlopeWall::Front => SlopeWall::Left,
                SlopeWall::Back => SlopeWall::Right,
                SlopeWall::Left => SlopeWall::Back,
                SlopeWall::Right => SlopeWall::Front,
            },
        };
        let ceiling = match (self, room.ceiling) {
            (Frame::Front, c) => c,
            (_, Ceiling::Flat) => Ceiling::Flat,
            (_, Ceiling::DoubleGable { flat_height, slope_run }) => Ceiling::DoubleGable { flat_height, slope_run },
            (_, Ceiling::Slanted { high_wall, high_height }) => {
                Ceiling::Slanted { high_wall: rot_side(high_wall), high_height }
            }
            (Frame::Back, Ceiling::Gable { ridge, peak_height }) => Ceiling::Gable { ridge, peak_height },
            (Frame::Left | Frame::Right, Ceiling::Gable { ridge, peak_height }) => {
                Ceiling::Gable { ridge: ridge.perpendicular(), peak_height }
            }
        };
        let footprint = match (self, room.footprint) {
            (Frame::Front, f) => f,
            (_, Footprint::Rectangle) => Footprint::Rectangle,
            (Frame::Back, Footprint::LShape { corner, cut_width, cut_length }) => {
                Footprint::LShape { corner: corner.opposite(), cut_width, cut_length }
            }
            (Frame::Left, Footprint::LShape { corner, cut_width, cut_length }) => {
                let corner = match corner {
                    CutoutCorner::FrontLeft => CutoutCorner::FrontRight,
                    CutoutCorner::FrontRight => CutoutCorner::BackRight,
                    CutoutCorner::BackRight => CutoutCorner::BackLeft,
                    CutoutCorner::BackLeft => CutoutCorner::FrontLeft,
                };
                Footprint::LShape { corner, cut_width: cut_length, cut_length: cut_width }
            }
            (Frame::Right, Footprint::LShape { corner, cut_width, cut_length }) => {
                let corner = match corner {
                    CutoutCorner::FrontLeft => CutoutCorner::BackLeft,
                    CutoutCorner::BackLeft => CutoutCorner::BackRight,
                    CutoutCorner::BackRight => CutoutCorner::FrontRight,
                    CutoutCorner::FrontRight => CutoutCorner::FrontLeft,
                };
                Footprint::LShape { corner, cut_width: cut_length, cut_length: cut_width }
            }
            (Frame::Back, Footprint::UShape { side, notch_width, notch_depth, notch_offset }) => {
                Footprint::UShape { side: side.opposite(), notch_width, notch_depth, notch_offset: -notch_offset }
            }
            (Frame::Left, Footprint::UShape { side, notch_width, notch_depth, notch_offset }) => {
                let off = match side {
                    SlopeWall::Left | SlopeWall::Right => -notch_offset,
                    SlopeWall::Front | SlopeWall::Back => notch_offset,
                };
                Footprint::UShape { side: rot_side(side), notch_width, notch_depth, notch_offset: off }
            }
            (Frame::Right, Footprint::UShape { side, notch_width, notch_depth, notch_offset }) => {
                let off = match side {
                    SlopeWall::Front | SlopeWall::Back => -notch_offset,
                    SlopeWall::Left | SlopeWall::Right => notch_offset,
                };
                Footprint::UShape { side: rot_side(side), notch_width, notch_depth, notch_offset: off }
            }
        };
        match self {
            Frame::Front | Frame::Back => RoomDims { ceiling, footprint, ..room },
            Frame::Left | Frame::Right => {
                RoomDims { width: room.length, length: room.width, height: room.height, ceiling, footprint }
            }
        }
    }

    /// Room coordinates → this frame (`room` is the real room).
    fn point_to(self, p: Point3, room: RoomDims) -> Point3 {
        let (w, l) = (room.width, room.length);
        match self {
            Frame::Front => p,
            Frame::Back => Point3::new(w - p.x, l - p.y, p.z),
            Frame::Left => Point3::new(l - p.y, p.x, p.z),
            Frame::Right => Point3::new(p.y, w - p.x, p.z),
        }
    }

    /// This frame → room coordinates (`room` is the real room).
    fn point_from(self, p: Point3, room: RoomDims) -> Point3 {
        let (w, l) = (room.width, room.length);
        match self {
            Frame::Front => p,
            Frame::Back => Point3::new(w - p.x, l - p.y, p.z),
            Frame::Left => Point3::new(p.y, l - p.x, p.z),
            Frame::Right => Point3::new(w - p.y, p.x, p.z),
        }
    }

    fn layout_to(self, layout: &Layout) -> Layout {
        let mut out = layout.clone();
        out.room = self.room_to(layout.room);
        out.seat = self.point_to(layout.seat, layout.room);
        for sp in &mut out.speakers {
            sp.pos = self.point_to(sp.pos, layout.room);
        }
        for o in &mut out.objects {
            let a = self.point_to(Point3::new(o.x, o.y, 0.0), layout.room);
            let b = self.point_to(Point3::new(o.x + o.w, o.y + o.d, 0.0), layout.room);
            *o = RoomObject {
                kind: o.kind,
                x: a.x.min(b.x),
                y: a.y.min(b.y),
                w: (a.x - b.x).abs(),
                d: (a.y - b.y).abs(),
                h: o.h,
            };
        }
        // Panels only affect the reflection tips, never the score the optimiser compares.
        out.panels.clear();
        out
    }

    /// Map `canon` (from [`Frame::layout_to`] of `orig`) back; positions it did not change are
    /// copied from `orig` bit for bit.
    fn layout_from(self, canon: &Layout, orig: &Layout) -> Layout {
        let before = self.layout_to(orig);
        let mut out = orig.clone();
        if canon.seat != before.seat {
            out.seat = self.point_from(canon.seat, orig.room);
        }
        for ((dst, c), b) in out.speakers.iter_mut().zip(&canon.speakers).zip(&before.speakers) {
            if c.pos != b.pos {
                dst.pos = self.point_from(c.pos, orig.room);
            }
        }
        out
    }
}

/// Part scores, 0..100 (higher is better). `None` = does not apply to this layout.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct Scores {
    /// Weighted total, 0..100.
    pub overall: f64,
    /// Bass smoothness at the seat / over the listening area (from the predicted roughness).
    pub bass: f64,
    /// Seat-to-seat consistency of the bass over the listening area (area > 0 only).
    pub consistency: Option<f64>,
    /// Stereo image: angle at the seat (ideal 60°), equal distances, symmetric surroundings
    /// (needs a Left and a Right speaker).
    pub image: Option<f64>,
    /// Speaker-boundary interference: how far the first boundary-cancellation dip of the main
    /// speakers lands from the 80–300 Hz region where it hurts most.
    pub boundary: f64,
    /// Predicted bass roughness, dB (what `bass` is derived from).
    pub rough_db: f64,
}

/// Which wall, in the top view.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Wall {
    Left,
    Right,
    Front,
    Back,
}

/// First-reflection point of one speaker on one wall (mirror-image method), as heard at the seat.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Reflection {
    pub speaker: usize,
    pub wall: Wall,
    /// The point on the wall (z ignored), m.
    pub x: f64,
    pub y: f64,
    /// Extra path length vs the direct sound, m.
    pub extra_m: f64,
    /// Arrival after the direct sound, ms.
    pub delay_ms: f64,
    /// Level relative to the direct sound, dB: the loudest of the 1, 2 and 4 kHz octaves, with the
    /// speaker aimed at the seat (its directivity), the longer path and the wall's (or panel's)
    /// absorption. ITU-R BS.1116 asks for ≤ −10 dB within the first 15 ms in critical listening rooms.
    pub level_db: f64,
    /// A [`Panel`] covers the point.
    pub treated: bool,
}

/// ITU-R BS.1116 / EBU Tech 3276: reflections arriving within this time after the direct sound…
pub const EARLY_REFLECTION_MS: f64 = 15.0;
/// …should be at least this far below it (1–8 kHz), dB.
pub const EARLY_REFLECTION_DB: f64 = -10.0;

/// Level of a first reflection relative to the direct sound (see [`Reflection::level_db`]).
fn reflection_level_db(s: Point3, seat: Point3, bounce: Point3, path_m: f64, treated: bool) -> f64 {
    use crate::acoustics::{AIR_M, BANDS_HZ, PANELS, WALLS};
    let axis = (seat.x - s.x, seat.y - s.y, seat.z - s.z);
    let out = (bounce.x - s.x, bounce.y - s.y, bounce.z - s.z);
    let (na, no) = (
        (axis.0 * axis.0 + axis.1 * axis.1 + axis.2 * axis.2).sqrt(),
        (out.0 * out.0 + out.1 * out.1 + out.2 * out.2).sqrt(),
    );
    let theta = if na > 1e-9 && no > 1e-9 {
        ((axis.0 * out.0 + axis.1 * out.1 + axis.2 * out.2) / (na * no)).clamp(-1.0, 1.0).acos()
    } else {
        0.0
    };
    let mat = if treated { &PANELS } else { &WALLS };
    let direct = s.dist(&seat).max(0.05);
    let path = path_m.max(direct);
    let extra = (path - direct).max(0.0);
    [3usize, 4, 5]
        .iter()
        .map(|&b| {
            let f = BANDS_HZ[b];
            let dir = crate::sim::directivity(f, theta) / crate::sim::directivity(f, 0.0);
            let spec_refl = ((1.0 - mat.alpha[b]) * (1.0 - mat.scattering)).max(1e-6);
            let air = (-AIR_M[b] * extra).exp();
            20.0 * (direct / path * dir).log10() + 10.0 * (spec_refl * air).log10()
        })
        .fold(f64::NEG_INFINITY, f64::max)
}

/// Where the sound of one speaker bounces off the floor on its way to the seat (mids and treble:
/// from the tweeter height).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FloorReflection {
    pub speaker: usize,
    pub x: f64,
    pub y: f64,
    /// A rug lies under it.
    pub on_rug: bool,
}

/// Speaker-boundary interference of one main speaker.
///
/// Its bass is loaded by the three nearest surfaces, the side wall, the wall behind or in front
/// of it and the floor: their reflections act back on the woofer and change the power it puts
/// into the room, with dips where reflections from several of them cancel together (Allison).
/// That is judged from the boundary power response ([`boundary_power_db`]), not just the nearest
/// wall's quarter-wave dip c/4d: two or three similar distances make one deep dip, distances
/// that differ spread it into shallow ones.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Boundary {
    pub speaker: usize,
    /// The wall nearest the front baffle, and the distance to it, m.
    pub wall: Wall,
    pub distance_m: f64,
    /// The surfaces loading the woofer: nearer side wall, nearer end wall (front or back) with
    /// their distances, and the distance to the floor (or the ceiling if nearer), m.
    pub side: (Wall, f64),
    pub end: (Wall, f64),
    pub floor_m: f64,
    /// Deepest dip of the boundary power response below its trend (40–300 Hz): Hz, dB (≤ 0).
    pub dip_hz: f64,
    pub dip_db: f64,
    /// RMS ripple of the boundary power response around its trend, dB.
    pub ripple_db: f64,
    /// First cancellation of the bounce off the floor, heard at the seat's ears, Hz (from the
    /// woofers of a tower).
    pub floor_hz: f64,
}

/// One of the room's lowest modes, with how strongly the seat sits in it.
#[derive(Clone, Debug, PartialEq)]
pub struct RoomMode {
    pub hz: f64,
    pub n: [u32; 3],
    /// "Length 1st", "Width 2nd", "Height 1st", "Tangential (1,1,0)"…
    pub label: String,
    /// |mode shape| at the seat, 0 (in a null) .. 1 (at a peak).
    pub at_seat: f64,
    /// How long it rings once excited (60 dB decay), s: axial modes ring longest
    /// ([`crate::room::mode_damping_factor`]).
    pub t60_s: f64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TipKind {
    Info,
    Good,
    Warn,
}

/// A short, actionable hint ("Seat 0.30 m from the back wall. Move it at least 1.00 m out.")
/// and, separately, why: the UI shows `text` and puts `detail` behind an (i) tooltip.
#[derive(Clone, Debug, PartialEq)]
pub struct Tip {
    pub kind: TipKind,
    /// One line: what is wrong (or right) and what to do.
    pub text: String,
    /// The reasoning and the numbers behind it ("" for none).
    pub detail: String,
}

impl Tip {
    pub fn new(kind: TipKind, text: impl Into<String>, detail: impl Into<String>) -> Self {
        Self { kind, text: text.into(), detail: detail.into() }
    }

    /// `text` and `detail` together (for searching and tests).
    pub fn full(&self) -> String {
        if self.detail.is_empty() {
            self.text.clone()
        } else {
            format!("{} {}", self.text, self.detail)
        }
    }
}

/// A main speaker whose direct path to the seat is blocked by a room wall (L/U cutout) or
/// tall furniture.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct OccludedSpeaker {
    /// Index into `Layout::speakers`.
    pub speaker: usize,
    /// `None` when blocked by an inner room wall (L-shape cutout or U-shape notch), or
    /// `Some(k)` for `Layout::objects[k]`.
    pub by_object: Option<usize>,
    /// Approximate midrange/treble diffraction loss (2 kHz Maekawa barrier loss), dB.
    pub loss_db: f64,
}

/// Everything the UI shows about a layout.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct Analysis {
    pub scores: Scores,
    /// Predicted bass response at the seat (power average over the listening area), 1/6-octave
    /// smoothed, on a log grid from 20 to 250 Hz: (Hz, dB), mean level over 40–160 Hz at 0 dB.
    pub curve: Vec<(f64, f64)>,
    /// Angle the Left/Right pair spans at the seat, degrees.
    pub stereo_angle_deg: Option<f64>,
    /// |distance(L, seat) − distance(R, seat)|, m.
    pub distance_diff_m: Option<f64>,
    pub reflections: Vec<Reflection>,
    /// One per non-sub speaker with an unblocked floor path.
    pub floor_reflections: Vec<FloorReflection>,
    /// Main speakers whose direct line of sight to the seat is obstructed by a wall or furniture.
    pub occluded: Vec<OccludedSpeaker>,
    /// One per non-sub speaker.
    pub boundaries: Vec<Boundary>,
    /// The ~8 lowest modes.
    pub modes: Vec<RoomMode>,
    /// Schroeder frequency 2000·√(T/V), Hz: below it the room's modes decide the bass (what this
    /// model predicts); above it the room behaves statistically and the speaker's directivity and
    /// the reflections matter more ([`crate::acoustics`]).
    pub schroeder_hz: f64,
    /// Most important first, at most 6.
    pub tips: Vec<Tip>,
}

/// What a heatmap shows.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum MapKind {
    /// Quality of every spot as the listening seat, with the speakers where they are.
    Seat,
    /// Quality of every spot for speaker `index` (its mirror partner moved symmetrically about
    /// the seat's x when `mirror`), with the seat where it is.
    Speaker { index: usize, mirror: bool },
    /// Sound pressure of all speakers together at `hz`, at ear height: the standing-wave
    /// pattern. Values are dB relative to the room's mean; `phase` is filled.
    Frequency { hz: f64 },
    /// Clarity C50 in the mids (dB) if you sat at each spot, with the speakers where they are
    /// ([`crate::acoustics::clarity_map`]): NaN inside furniture taller than the ears. No best
    /// spot: clarity only grows toward the speakers.
    Clarity,
}

/// A map over the floor: `nx` × `ny` cells, row-major with row 0 at the front wall.
#[derive(Clone, Debug, PartialEq)]
pub struct Heatmap {
    pub kind: MapKind,
    pub nx: usize,
    pub ny: usize,
    /// For Seat / Speaker: quality 0..1 (1 best) at every cell, including spots the seat or
    /// speaker can't really go ([`MapMask`]: they just score as they would sound); NaN only for
    /// a speaker that doesn't exist. For Frequency: level in dB re the mean.
    pub values: Vec<f64>,
    /// Frequency maps only: phase of the pressure per cell, radians (for animating the wave).
    pub phase: Option<Vec<f64>>,
    /// Best cell centre the seat / speaker can really go ([`MapMask`]), m.
    pub best: Option<(f64, f64)>,
    /// Value at the current position of the seat / moved speaker (Seat / Speaker).
    pub current: Option<f64>,
}

/// What [`optimize`] may move.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OptimizeWhat {
    pub seat: bool,
    pub mains: bool,
    pub subs: bool,
}

// ---------------------------------------------------------------------------
// Internal physics, grids, and fast separable modal evaluators
// ---------------------------------------------------------------------------

fn safe_room(room: RoomDims) -> RoomDims {
    let clamp = |v: f64, fallback: f64| if v.is_finite() { v.clamp(0.5, 40.0) } else { fallback };
    let width = clamp(room.width, 4.5);
    let length = clamp(room.length, 6.0);
    let base = match room.ceiling {
        Ceiling::Flat => RoomDims::new(width, length, clamp(room.height, 2.6)),
        Ceiling::Slanted { high_wall, high_height } => {
            RoomDims::slanted(width, length, clamp(room.height, 2.0), clamp(high_height, 3.0), high_wall).normalized()
        }
        Ceiling::Gable { ridge, peak_height } => {
            RoomDims::gable(width, length, clamp(room.height, 2.0), clamp(peak_height, 3.2), ridge).normalized()
        }
        Ceiling::DoubleGable { flat_height, slope_run } => {
            let max_run = (0.5 * width.min(length)).max(0.1);
            let run = if slope_run.is_finite() && slope_run > 0.0 {
                slope_run.clamp(0.1_f64.min(max_run), max_run)
            } else {
                (0.25 * width.min(length)).clamp(0.1_f64.min(max_run), max_run)
            };
            RoomDims::double_gable(width, length, clamp(room.height, 1.5), clamp(flat_height, 2.8), run).normalized()
        }
    };
    base.with_footprint(room.footprint).normalized()
}

fn safe_rt60(rt60: f64) -> f64 {
    if rt60.is_finite() {
        rt60.clamp(0.05, 5.0)
    } else {
        0.4
    }
}

fn safe_xover(hz: f64) -> f64 {
    if hz.is_finite() {
        hz.clamp(20.0, 250.0)
    } else {
        80.0
    }
}

fn is_front_main(role: Role) -> bool {
    !role.is_sub() && !matches!(role, Role::SurroundLeft | Role::SurroundRight | Role::RearLeft | Role::RearRight)
}

fn is_right_side(role: Role) -> bool {
    matches!(role, Role::Right | Role::SurroundRight | Role::RearRight)
}

/// 2nd-order Butterworth high-pass at `fc`, Hz.
#[inline]
fn bw2_hp(f: f64, fc: f64) -> Complex64 {
    let s = Complex64::new(0.0, f / fc);
    (s * s) / (s * s + s * SQRT_2 + 1.0)
}

/// 2nd-order Butterworth high-pass at 45 Hz for bookshelf mains when no sub is present.
fn bookshelf_hp(f: f64) -> Complex64 {
    bw2_hp(f, BOOKSHELF_HP_HZ)
}

/// 2nd-order Butterworth high-pass at 22 Hz for subwoofers (matches `sim.rs`, prevents unphysical
/// airtight `(0,0,0)` compliance boost down to 20 Hz).
fn sub_hp(f: f64) -> Complex64 {
    bw2_hp(f, SUB_HP_HZ)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum BassRole {
    Main,
    Sub,
    None,
}

/// Which speakers contribute to coherent bass summation in the planner, matching
/// [`crate::assess::bass_members`]: the front `Left` + `Right` pair (when both exist), otherwise
/// the single primary main speaker (`Center`, `Other`, `Left`, or `Right`, falling back to any
/// non-sub), plus every subwoofer.
///
/// Center, surround, and rear speakers in a 5.1/7.1 layout are excluded from coherent mono bass
/// summation so they do not create artificial un-delayed comb filtering against the front pair or
/// skew subwoofer time-of-flight alignment.
fn bass_roles(speakers: &[PlannedSpeaker]) -> (Vec<BassRole>, usize, usize) {
    let mut roles = vec![BassRole::None; speakers.len()];
    let mut n_mains = 0usize;
    let mut n_subs = 0usize;
    for (i, sp) in speakers.iter().enumerate() {
        if sp.role.is_sub() {
            roles[i] = BassRole::Sub;
            n_subs += 1;
        }
    }
    if let Some((li, ri)) = find_lr(speakers) {
        roles[li] = BassRole::Main;
        roles[ri] = BassRole::Main;
        n_mains = 2;
    } else if let Some(i) = speakers
        .iter()
        .position(|s| !s.role.is_sub() && matches!(s.role, Role::Center | Role::Other | Role::Left | Role::Right))
        .or_else(|| speakers.iter().position(|s| !s.role.is_sub()))
    {
        roles[i] = BassRole::Main;
        n_mains = 1;
    }
    (roles, n_mains, n_subs)
}

/// Acoustic time-of-flight delay `dt` (seconds) to apply to the subwoofer group so its mean
/// acoustic arrival at `seat` aligns with the primary bass mains' mean arrival across the crossover
/// (like standard AVR distance settings, while keeping multiple subs in phase for modal cancellation).
fn sub_align_dt_by(seat: Point3, speakers: &[PlannedSpeaker], pos_of: impl Fn(usize) -> Point3) -> f64 {
    let (roles, n_mains, n_subs) = bass_roles(speakers);
    if n_mains == 0 || n_subs == 0 {
        return 0.0;
    }
    let (mut m_sum, mut s_sum) = (0.0, 0.0);
    for (i, &role) in roles.iter().enumerate() {
        match role {
            BassRole::Main => m_sum += pos_of(i).dist(&seat),
            BassRole::Sub => s_sum += pos_of(i).dist(&seat),
            BassRole::None => {}
        }
    }
    (m_sum / n_mains as f64 - s_sum / n_subs as f64) / SPEED_OF_SOUND
}

fn sub_align_dt(seat: Point3, speakers: &[PlannedSpeaker]) -> f64 {
    sub_align_dt_by(seat, speakers, |i| speakers[i].bass_pos())
}

/// Complex source filters `(g_main, g_sub)` at a single frequency `f` (with optional group
/// time-of-flight alignment `align_dt` in seconds: positive delays subs, negative delays mains).
/// When both mains and subs exist, each group is scaled by `1 / count` so coherent low-frequency
/// pressure summation is level-matched across the Linkwitz–Riley crossover regardless of speaker
/// count (e.g. 2.1, 2.2, or 5.1).
fn source_factors_at(
    f: f64,
    n_mains: usize,
    n_subs: usize,
    crossover_hz: f64,
    align_dt: f64,
) -> (Complex64, Complex64) {
    let fc = safe_xover(crossover_hz);
    let has_sub = n_subs > 0;
    let main_scale = if has_sub && n_mains > 0 { 1.0 / n_mains as f64 } else { 1.0 };
    let sub_scale = if has_sub && n_mains > 0 { 1.0 / n_subs as f64 } else { 1.0 };
    let (main_delay, sub_delay) = if align_dt >= 0.0 {
        (Complex64::new(1.0, 0.0), Complex64::from_polar(1.0, -2.0 * PI * f * align_dt))
    } else {
        (Complex64::from_polar(1.0, -2.0 * PI * f * (-align_dt)), Complex64::new(1.0, 0.0))
    };
    let g_main = if has_sub { Xover::HighPass(fc).response(f) * main_delay } else { bookshelf_hp(f) } * main_scale;
    let g_sub = Xover::LowPass(fc).response(f) * sub_hp(f) * sub_delay * sub_scale;
    (g_main, g_sub)
}

struct BassGrid {
    fine: [f64; FINE_POINTS],
    out: [f64; OUT_POINTS],
    score_range: Range<usize>,
    norm_range: Range<usize>,
}

impl BassGrid {
    fn new() -> Self {
        let ratio = (CURVE_HI_HZ / CURVE_LO_HZ).powf(1.0 / (OUT_POINTS - 1) as f64);
        let mut fine = [0.0; FINE_POINTS];
        for (k, f) in fine.iter_mut().enumerate() {
            *f = CURVE_LO_HZ * ratio.powi(k as i32 - SMOOTH_PAD as i32);
        }
        let mut out = [0.0; OUT_POINTS];
        out.copy_from_slice(&fine[SMOOTH_PAD..SMOOTH_PAD + OUT_POINTS]);
        out[0] = CURVE_LO_HZ;
        out[OUT_POINTS - 1] = CURVE_HI_HZ;

        let range_for = |lo: f64, hi: f64| -> Range<usize> {
            let start = out.iter().position(|&f| f >= lo).unwrap_or(0);
            let end = out.iter().rposition(|&f| f <= hi).map_or(OUT_POINTS, |i| i + 1);
            start..end.max(start)
        };

        Self {
            fine,
            out,
            score_range: range_for(SCORE_LO_HZ, SCORE_HI_HZ),
            norm_range: range_for(NORM_LO_HZ, NORM_HI_HZ),
        }
    }
}

/// 1/6-octave power smoothing of `fine_power` (uniform ~1/24-octave spacing) onto `OUT_POINTS`.
#[inline]
fn smooth_sixth_oct(fine_power: &[f64; FINE_POINTS]) -> [f64; OUT_POINTS] {
    let mut out = [0.0; OUT_POINTS];
    for i in 0..OUT_POINTS {
        let p = 0.2 * (fine_power[i] + fine_power[i + 1] + fine_power[i + 2] + fine_power[i + 3] + fine_power[i + 4]);
        out[i] = 10.0 * p.max(1e-30).log10();
    }
    out
}

/// Distance between neighbouring seats on a sofa (seat centre to seat centre), m.
pub const SEAT_PITCH_M: f64 = 0.55;

/// Offsets of the listening-area points from the main seat for a listener facing direction
/// `axis`: the seat, then the seats either side of it on the sofa, then the next ones out.
#[inline]
fn area_offsets(axis: Dir) -> [Dir; 5] {
    let lv = left_of(axis);
    let p = SEAT_PITCH_M;
    [
        (0.0, 0.0),
        (p * lv.0, p * lv.1),
        (-p * lv.0, -p * lv.1),
        (2.0 * p * lv.0, 2.0 * p * lv.1),
        (-2.0 * p * lv.0, -2.0 * p * lv.1),
    ]
}

/// Every coordinate an [`area_offsets`] entry can take, in the order [`area_off_index`] uses:
/// the first [`area_offs_needed`]`(3)` cover a three-seat sofa.
const AREA_OFFS: [f64; 9] = [
    0.0,
    -SEAT_PITCH_M,
    SEAT_PITCH_M,
    -SEAT_PITCH_M * R2,
    SEAT_PITCH_M * R2,
    -2.0 * SEAT_PITCH_M,
    2.0 * SEAT_PITCH_M,
    -2.0 * SEAT_PITCH_M * R2,
    2.0 * SEAT_PITCH_M * R2,
];

/// How many [`AREA_OFFS`] entries `n_area` listening points use.
#[inline]
fn area_offs_needed(n_area: usize) -> usize {
    match n_area {
        0 | 1 => 1,
        2 | 3 => 5,
        _ => AREA_OFFS.len(),
    }
}

#[inline]
fn area_off_index(c: f64) -> usize {
    let mut best = 0;
    for (i, &v) in AREA_OFFS.iter().enumerate() {
        if (c - v).abs() < (c - AREA_OFFS[best]).abs() {
            best = i;
        }
    }
    best
}

#[inline]
fn area_count(area: u8) -> usize {
    match area {
        0 => 1,
        1 => 3,
        _ => 5,
    }
}

/// Listening-area receiver points (1, 3 or 5), clamped inside the room. The row of seats turns
/// with the listener (`axis` is the facing snapped to 45°, see [`snap8`]).
fn listening_points(room: RoomDims, seat: Point3, area: u8, axis: Dir) -> ([Point3; 5], usize) {
    let s = room.clamp(seat, 0.05);
    let mut pts = [s; 5];
    let n = area_count(area);
    for (pt, off) in pts.iter_mut().zip(area_offsets(axis)).take(n).skip(1) {
        *pt = room.clamp(Point3::new(s.x + off.0, s.y + off.1, s.z), 0.05);
    }
    (pts, n)
}

/// [`listening_points`] for `layout` as it stands.
fn layout_points(room: RoomDims, layout: &Layout) -> ([Point3; 5], usize) {
    let seat = room.clamp(layout.seat, 0.05);
    listening_points(room, seat, layout.area, snap8(listener_facing(seat, &layout.speakers)))
}

/// Precomputed modal kernel for a room and RT60 on [`BassGrid`].
struct RoomKernel {
    model: ModalModel,
    nx_count: usize,
    ny_count: usize,
    nz_count: usize,
    /// `K[f * n_modes + m] = scale / (lambda_m * (omega_m^2 - w^2 + 2j*delta_m*w))`
    k_re: Vec<f64>,
    k_im: Vec<f64>,
}

impl RoomKernel {
    fn new(room: RoomDims, rt60_s: f64, grid: &BassGrid) -> Self {
        let room = safe_room(room);
        let rt60 = safe_rt60(rt60_s);
        let model = ModalModel::new(room, MODAL_MAX_HZ, rt60, SPEED_OF_SOUND);
        let n_modes = model.modes.len();
        let nx_count = model.ix_count();
        let ny_count = model.iy_count();
        let nz_count = model.iz_count();

        let scale = 4.0 * PI * SPEED_OF_SOUND * SPEED_OF_SOUND / room.volume();
        let mut k_re = vec![0.0; FINE_POINTS * n_modes];
        let mut k_im = vec![0.0; FINE_POINTS * n_modes];
        for (fi, &f) in grid.fine.iter().enumerate() {
            let w = 2.0 * PI * f;
            let w2 = w * w;
            let base = fi * n_modes;
            for (mi, m) in model.modes.iter().enumerate() {
                let im_den = 2.0 * m.delta * w;
                let re_den = m.omega * m.omega - w2;
                let norm2 = re_den * re_den + im_den * im_den;
                let factor = scale / (m.lambda * norm2);
                k_re[base + mi] = factor * re_den;
                k_im[base + mi] = -factor * im_den;
            }
        }
        Self { model, nx_count, ny_count, nz_count, k_re, k_im }
    }

    fn shapes_into(&self, p: Point3, out: &mut [f64], tx: &mut [f64], ty: &mut [f64], tz: &mut [f64]) {
        if !self.model.is_separable_xy() {
            self.model.shapes_into(&p, out);
            return;
        }
        self.model.eval_x_into(p.x, p.z, tx);
        self.model.eval_y_into(p.y, p.z, ty);
        self.model.eval_z_into(p.z, tz);
        for (dst, m) in out.iter_mut().zip(&self.model.modes) {
            *dst = tx[m.n[0] as usize] * ty[m.n[1] as usize] * tz[m.n[2] as usize];
        }
    }

    /// Evaluate complex pressure at `pts[0..n_pts]` for `speakers` (with source filters applied),
    /// returning `(bass_01, rough_db, consistency_01, area_curve_db)`.
    fn eval_bass(
        &self,
        speakers: &[PlannedSpeaker],
        pts: &[Point3],
        crossover_hz: f64,
        eq: EqPlan,
        grid: &BassGrid,
    ) -> (f64, f64, Option<f64>, [f64; OUT_POINTS]) {
        if speakers.is_empty() {
            return (0.0, 0.0, None, [0.0; OUT_POINTS]);
        }
        let n_modes = self.model.modes.len();
        let (b_roles, n_mains, n_subs) = bass_roles(speakers);

        let mut tx = vec![0.0; self.nx_count];
        let mut ty = vec![0.0; self.ny_count];
        let mut tz = vec![0.0; self.nz_count];
        let mut shp = vec![0.0; n_modes];

        let mut w_main = vec![0.0; n_modes];
        let mut w_sub = vec![0.0; n_modes];
        for (sp, &br) in speakers.iter().zip(&b_roles) {
            let dst = match br {
                BassRole::Main => &mut w_main,
                BassRole::Sub => &mut w_sub,
                BassRole::None => continue,
            };
            self.shapes_into(sp.bass_pos(), &mut shp, &mut tx, &mut ty, &mut tz);
            for (d, &s) in dst.iter_mut().zip(&shp) {
                *d += s;
            }
        }

        let align_dt = if pts.is_empty() { 0.0 } else { sub_align_dt(pts[0], speakers) };
        let mut g_main = [Complex64::new(0.0, 0.0); FINE_POINTS];
        let mut g_sub = [Complex64::new(0.0, 0.0); FINE_POINTS];
        for (fi, &f) in grid.fine.iter().enumerate() {
            let (gm, gs) = source_factors_at(f, n_mains, n_subs, crossover_hz, align_dt);
            g_main[fi] = gm;
            g_sub[fi] = gs;
        }

        let mut cm = vec![0.0; n_modes];
        let mut cs = vec![0.0; n_modes];
        let mut area_power = [0.0; FINE_POINTS];
        let mut point_curves = [[0.0; OUT_POINTS]; 5];
        let inv_pts = 1.0 / pts.len() as f64;

        for (pi, &pt) in pts.iter().enumerate() {
            self.shapes_into(pt, &mut shp, &mut tx, &mut ty, &mut tz);
            if n_mains > 0 {
                for ((d, &r), &w) in cm.iter_mut().zip(&shp).zip(&w_main) {
                    *d = r * w;
                }
            }
            if n_subs > 0 {
                for ((d, &r), &w) in cs.iter_mut().zip(&shp).zip(&w_sub) {
                    *d = r * w;
                }
            }

            let mut pt_power = [0.0; FINE_POINTS];
            for fi in 0..FINE_POINTS {
                let kr = &self.k_re[fi * n_modes..(fi + 1) * n_modes];
                let ki = &self.k_im[fi * n_modes..(fi + 1) * n_modes];
                let mut p_re = 0.0;
                let mut p_im = 0.0;
                if n_mains > 0 {
                    let (mut hm_re, mut hm_im) = (0.0, 0.0);
                    for m in 0..n_modes {
                        let c = cm[m];
                        hm_re += c * kr[m];
                        hm_im += c * ki[m];
                    }
                    let gm = g_main[fi];
                    p_re += hm_re * gm.re - hm_im * gm.im;
                    p_im += hm_re * gm.im + hm_im * gm.re;
                }
                if n_subs > 0 {
                    let (mut hs_re, mut hs_im) = (0.0, 0.0);
                    for m in 0..n_modes {
                        let c = cs[m];
                        hs_re += c * kr[m];
                        hs_im += c * ki[m];
                    }
                    let gs = g_sub[fi];
                    p_re += hs_re * gs.re - hs_im * gs.im;
                    p_im += hs_re * gs.im + hs_im * gs.re;
                }
                let pw = p_re * p_re + p_im * p_im;
                pt_power[fi] = pw;
                area_power[fi] += pw * inv_pts;
            }
            if pts.len() > 1 {
                point_curves[pi] = smooth_sixth_oct(&pt_power);
            }
        }

        score_from_powers(&area_power, &point_curves[..pts.len()], eq, grid)
    }
}

/// Turn area fine power and optional per-point 1/6-oct curves into `(bass_01, rough_db,
/// consistency_01, area_curve_db)`.
#[inline]
fn score_from_powers(
    area_power: &[f64; FINE_POINTS],
    point_curves: &[[f64; OUT_POINTS]],
    eq: EqPlan,
    grid: &BassGrid,
) -> (f64, f64, Option<f64>, [f64; OUT_POINTS]) {
    let area_db = smooth_sixth_oct(area_power);
    let sr = grid.score_range.clone();
    let rough_db = bass_roughness(&grid.out[sr.clone()], &area_db[sr.clone()], eq);
    let bass_01 = roughness_quality(rough_db);

    let consistency_01 = if point_curves.len() >= 2 {
        let p = point_curves.len() as f64;
        let inv_p = 1.0 / p;
        let inv_pm1 = 1.0 / (p - 1.0);
        let mut var_sum = 0.0;
        let n_f = (sr.end - sr.start).max(1) as f64;
        for i in sr {
            let mut mean = 0.0;
            for c in point_curves {
                mean += c[i];
            }
            mean *= inv_p;
            let mut sq = 0.0;
            for c in point_curves {
                let d = c[i] - mean;
                sq += d * d;
            }
            var_sum += sq * inv_pm1;
        }
        let spread_db = (var_sum / n_f).sqrt();
        Some(ramp(spread_db, 1.5, 6.0))
    } else {
        None
    };

    (bass_01, rough_db, consistency_01, area_db)
}

/// Nearest wall to a speaker's front baffle (where its woofer is) and the distance to it, m.
fn nearest_wall(room: RoomDims, pos: Point3) -> (Wall, f64) {
    if room.is_rectangular() {
        let candidates = [
            (Wall::Left, pos.x.max(0.0)),
            (Wall::Right, (room.width - pos.x).max(0.0)),
            (Wall::Front, pos.y.max(0.0)),
            (Wall::Back, (room.length - pos.y).max(0.0)),
        ];
        return candidates.into_iter().min_by(|a, b| a.1.total_cmp(&b.1)).unwrap_or((Wall::Front, pos.y.max(0.0)));
    }
    room.wall_segments()
        .into_iter()
        .map(|s| (wall_from_side(s.side), s.dist_xy(pos.x, pos.y)))
        .min_by(|a, b| a.1.total_cmp(&b.1))
        .unwrap_or((Wall::Front, pos.y.max(0.0)))
}

/// The three surfaces that load a woofer at `pos` (height `bass_z`) the most: the nearer side
/// wall, the nearer end wall (front or back) and the floor, or the ceiling if that is nearer; with
/// the distances to them, m.
fn loading_surfaces(room: RoomDims, pos: Point3, bass_z: f64) -> ((Wall, f64), (Wall, f64), f64) {
    let (side, end) = if room.is_rectangular() {
        let side = if pos.x <= room.width - pos.x { (Wall::Left, pos.x) } else { (Wall::Right, room.width - pos.x) };
        let end = if pos.y <= room.length - pos.y { (Wall::Front, pos.y) } else { (Wall::Back, room.length - pos.y) };
        (side, end)
    } else {
        let (wl, dl, _) = ray_to_wall(room, pos, (-1.0, 0.0));
        let (wr, dr, _) = ray_to_wall(room, pos, (1.0, 0.0));
        let side = if dl <= dr { (wl, dl) } else { (wr, dr) };
        let (wf, df, _) = ray_to_wall(room, pos, (0.0, -1.0));
        let (wb, db, _) = ray_to_wall(room, pos, (0.0, 1.0));
        let end = if df <= db { (wf, df) } else { (wb, db) };
        (side, end)
    };
    // Only include the ceiling in Waterhouse's 3-perpendicular-plane model when it is horizontal
    // directly above the speaker (a sloped facet is not orthogonal to the vertical walls).
    let (gx, gy) = room.ceiling_gradient_at(pos.x, pos.y);
    let floor =
        if gx * gx + gy * gy < 1e-4 { bass_z.min(room.ceiling_clearance(Point3 { z: bass_z, ..pos })) } else { bass_z };
    ((side.0, side.1.max(0.0)), (end.0, end.1.max(0.0)), floor.max(0.0))
}

/// Band of the boundary power response, Hz: from where a living room's modes still dominate to
/// where a box speaker stops radiating evenly in all directions.
const BOUNDARY_LO_HZ: f64 = 40.0;
const BOUNDARY_HI_HZ: f64 = 300.0;
/// Points of the boundary power response (1/12 octave).
const BOUNDARY_POINTS: usize = 36;

/// Lower frequency of main-speaker boundary-interference evaluation, Hz: full-range starts at
/// 40 Hz; when crossed over to a subwoofer, mains barely play below `0.75 * crossover_hz`.
fn boundary_lo_hz_for(speakers: &[PlannedSpeaker], crossover_hz: f64) -> f64 {
    if speakers.iter().any(|s| s.role.is_sub()) {
        (0.75 * safe_xover(crossover_hz)).clamp(BOUNDARY_LO_HZ, 180.0)
    } else {
        BOUNDARY_LO_HZ
    }
}

/// Wavenumbers 2πf/c of the boundary power response's frequencies.
fn boundary_k() -> &'static [f64; BOUNDARY_POINTS] {
    static K: std::sync::OnceLock<[f64; BOUNDARY_POINTS]> = std::sync::OnceLock::new();
    K.get_or_init(|| {
        std::array::from_fn(|i| {
            let f = BOUNDARY_LO_HZ * (BOUNDARY_HI_HZ / BOUNDARY_LO_HZ).powf(i as f64 / (BOUNDARY_POINTS - 1) as f64);
            2.0 * PI * f / SPEED_OF_SOUND
        })
    })
}

/// Sound power a small (monopole) source radiates at distances `x`, `y`, `z` from three mutually
/// perpendicular rigid surfaces, relative to free space, dB per [`boundary_k`] frequency.
///
/// The reflections act back on the source: with its seven image sources at distances dᵢ the
/// radiated power is W/W₀ = 1 + Σᵢ sin(k dᵢ)/(k dᵢ) (Waterhouse, JASA 1958; Allison, JAES 1974).
/// At low frequencies it rises to +9 dB (eight in-phase sources); where reflections from several
/// surfaces arrive in antiphase together it dips. Equal distances to the three surfaces put
/// their dips on top of each other: the "Allison effect", a dip of 10 dB or more.
fn boundary_power_db(x: f64, y: f64, z: f64) -> [f64; BOUNDARY_POINTS] {
    let (x, y, z) = (x.max(0.01), y.max(0.01), z.max(0.01));
    let d = [
        2.0 * x,
        2.0 * y,
        2.0 * z,
        2.0 * x.hypot(y),
        2.0 * x.hypot(z),
        2.0 * y.hypot(z),
        2.0 * (x * x + y * y + z * z).sqrt(),
    ];
    let k = boundary_k();
    std::array::from_fn(|i| {
        let p = 1.0 + d.iter().map(|&di| (k[i] * di).sin() / (k[i] * di)).sum::<f64>();
        10.0 * p.max(1e-6).log10()
    })
}

/// What the room's surfaces do to the bass one speaker puts into the room.
#[derive(Clone, Copy, Debug, PartialEq)]
struct BoundaryPower {
    /// Deepest dip below the trend (straight line on log frequency), `lo_hz`–300 Hz: Hz and dB (≤ 0).
    dip_hz: f64,
    dip_db: f64,
    /// RMS deviation from the trend, dB.
    ripple_db: f64,
    /// 0..1 (1 best).
    quality: f64,
}

fn boundary_power_from(x: f64, y: f64, z: f64, lo_hz: f64) -> BoundaryPower {
    let db = boundary_power_db(x, y, z);
    let k = boundary_k();
    let k_lo = 2.0 * PI * lo_hz.clamp(BOUNDARY_LO_HZ, BOUNDARY_HI_HZ * 0.8) / SPEED_OF_SOUND;
    let start = k.iter().position(|&ki| ki >= k_lo - 1e-9).unwrap_or(0).min(BOUNDARY_POINTS - 3);
    let slice = &db[start..];
    // Straight-line trend on a log-frequency axis (the points are evenly spaced in log f): the
    // boundary gain rising toward low frequencies is a tilt EQ or the speaker's design takes out,
    // the dips are what placement can fix.
    let n = slice.len() as f64;
    let mx = (n - 1.0) / 2.0;
    let my = slice.iter().sum::<f64>() / n;
    let sxx: f64 = (0..slice.len()).map(|i| (i as f64 - mx).powi(2)).sum();
    let sxy: f64 = slice.iter().enumerate().map(|(i, v)| (i as f64 - mx) * (v - my)).sum();
    let b = if sxx > 0.0 { sxy / sxx } else { 0.0 };
    let (mut ss, mut dip_db, mut dip_i) = (0.0, f64::INFINITY, start);
    for (i, v) in slice.iter().enumerate() {
        let r = v - (my + b * (i as f64 - mx));
        ss += r * r;
        if r < dip_db {
            dip_db = r;
            dip_i = start + i;
        }
    }
    let ripple_db = (ss / n).sqrt();
    let dip_db = dip_db.min(0.0);
    let dip_hz = k[dip_i] * SPEED_OF_SOUND / (2.0 * PI);
    // Calibrated on the textbook cases: flush with a wall ≈ 1, a typical stand-mount 0.7–0.85,
    // equal distances to the floor and two walls (≈ −11 dB) 0.
    let quality = 0.5 * ramp(ripple_db, 1.2, 4.0) + 0.5 * ramp(-dip_db, 2.0, 8.0);
    BoundaryPower { dip_hz, dip_db, ripple_db, quality }
}

#[allow(dead_code)]
fn boundary_power(x: f64, y: f64, z: f64) -> BoundaryPower {
    boundary_power_from(x, y, z, BOUNDARY_LO_HZ)
}

/// [`boundary_power_from`] of a woofer at `pos`, height `bass_z`, in `room`.
fn speaker_boundary_power(room: RoomDims, pos: Point3, bass_z: f64, lo_hz: f64) -> BoundaryPower {
    let (side, end, floor) = loading_surfaces(room, pos, bass_z);
    boundary_power_from(side.1, end.1, floor, lo_hz)
}

/// A distance (m) and the boundary quality there.
type DistQ = (f64, f64);

/// Distances from the end wall (keeping the side-wall gap and the height) that would give a
/// speaker the best boundary power response: (best up to 0.6 m, best 0.65–2 m), m, each with its
/// quality; the near one leaves room for a cabinet `cabinet_m` deep. `None` where the room has no
/// space for it.
fn better_end_distances_from(
    side: f64,
    floor: f64,
    cabinet_m: f64,
    room_depth: f64,
    lo_hz: f64,
) -> (Option<DistQ>, Option<DistQ>) {
    let best = |lo: f64, hi: f64| -> Option<DistQ> {
        let hi = hi.min(room_depth * 0.5);
        let mut out: Option<(f64, f64)> = None;
        let mut d = lo;
        while d <= hi + 1e-9 {
            let q = boundary_power_from(side, d, floor, lo_hz).quality;
            if out.is_none_or(|(_, bq)| q > bq + 1e-9) {
                out = Some((d, q));
            }
            d += 0.05;
        }
        out
    };
    let near_lo = ((cabinet_m + 0.05) / 0.05).ceil() * 0.05;
    (best(near_lo.max(0.1), 0.6), best(0.65, 2.0))
}

#[allow(dead_code)]
fn better_end_distances(side: f64, floor: f64, cabinet_m: f64, room_depth: f64) -> (Option<DistQ>, Option<DistQ>) {
    better_end_distances_from(side, floor, cabinet_m, room_depth, BOUNDARY_LO_HZ)
}

/// First cancellation of the floor bounce at `ear` for a source at `src`, Hz: c / 2Δ with Δ the
/// extra path length of the bounce.
fn floor_bounce_hz(src: Point3, ear: Point3) -> f64 {
    let h = (src.x - ear.x).hypot(src.y - ear.y);
    let extra = h.hypot(src.z.max(0.0) + ear.z.max(0.0)) - h.hypot(src.z - ear.z);
    SPEED_OF_SOUND / (2.0 * extra.max(1e-3))
}

/// Share of the floor bounce at the ears in a speaker's boundary quality (the boundary power
/// response has the rest).
const FLOOR_WEIGHT: f64 = 0.25;

/// 0..1 boundary quality of one main speaker at `pos` (bass from height `bass_z`) heard at `ear`.
#[inline]
fn speaker_boundary_q(room: RoomDims, pos: Point3, bass_z: f64, ear: Point3, lo_hz: f64) -> f64 {
    let power = speaker_boundary_power(room, pos, bass_z, lo_hz).quality;
    boundary_q_with(power, Point3 { z: bass_z, ..pos }, ear)
}

/// [`speaker_boundary_q`] from a known boundary power quality and the woofer's position.
#[inline]
fn boundary_q_with(power_quality: f64, bass_pos: Point3, ear: Point3) -> f64 {
    let floor = boundary_quality(floor_bounce_hz(bass_pos, ear));
    (1.0 - FLOOR_WEIGHT) * power_quality + FLOOR_WEIGHT * floor
}

/// 0..1 quality of the floor-bounce cancellation at the ears: worst in 80–250 Hz, good if < 60 Hz
/// or > 350 Hz.
#[inline]
fn boundary_quality(dip_hz: f64) -> f64 {
    if !dip_hz.is_finite() {
        return 0.0;
    }
    if dip_hz <= 60.0 || dip_hz >= 350.0 {
        1.0
    } else if dip_hz < 80.0 {
        ramp(dip_hz, 60.0, 80.0)
    } else if dip_hz <= 250.0 {
        0.0
    } else {
        ramp(dip_hz, 350.0, 250.0)
    }
}

/// Precomputed 3D axis-aligned furniture box for fast line-of-sight checks.
#[derive(Clone, Copy, Debug)]
struct DirectObstacle {
    lo: [f64; 3],
    hi: [f64; 3],
    object: usize,
}

/// Collect sound-blocking furniture boxes for `layout` (matches `acoustics::Scene`).
fn direct_obstacles(room: RoomDims, objects: &[RoomObject]) -> Vec<DirectObstacle> {
    objects
        .iter()
        .enumerate()
        .filter_map(|(k, o)| {
            let (lo, hi) = crate::acoustics::obstacle_box(room, o)?;
            Some(DirectObstacle { lo, hi, object: k })
        })
        .collect()
}

/// Evaluate direct-sound occlusion from `src` to `seat`: returns `(visibility_01, occlusion)`.
///
/// - Wall / cutout occlusion (L/U inner walls): `visibility = 0.0`, `by_object = None`.
/// - 3D furniture occlusion: Maekawa diffraction loss at 2 kHz mapped via `ramp(loss_db, 0, 15)`.
/// - Clear path: `(1.0, None)`.
fn eval_direct_path(
    room: RoomDims,
    src: Point3,
    seat: Point3,
    obstacles: &[DirectObstacle],
) -> (f64, Option<(Option<usize>, f64)>) {
    let s = [src.x, src.y, src.z];
    let r = [seat.x, seat.y, seat.z];
    if let Some(delta) = crate::acoustics::wall_detour_m(room, s, r) {
        let loss_db = crate::acoustics::barrier_loss_db(delta, 2000.0);
        return (0.0, Some((None, loss_db)));
    }
    if obstacles.is_empty() {
        return (1.0, None);
    }
    let mut total_delta = 0.0;
    let mut worst_obj: Option<(usize, f64)> = None;
    for ob in obstacles {
        let mut hi = ob.hi;
        for p in [s, r] {
            if p[0] > ob.lo[0] && p[0] < hi[0] && p[1] > ob.lo[1] && p[1] < hi[1] && p[2] > ob.lo[2] && p[2] < hi[2] {
                hi[2] = (p[2] - 0.05).max(ob.lo[2] + 0.01);
            }
        }
        if let Some(delta) = crate::acoustics::box_detour_m(s, r, ob.lo, hi) {
            total_delta += delta;
            if worst_obj.is_none_or(|(_, best)| delta > best) {
                worst_obj = Some((ob.object, delta));
            }
        }
    }
    match worst_obj {
        Some((obj, _)) => {
            let total_loss = crate::acoustics::barrier_loss_db(total_delta, 2000.0);
            (ramp(total_loss, 0.0, 15.0), Some((Some(obj), total_loss)))
        }
        None => (1.0, None),
    }
}

/// Overall line-of-sight quality multiplier (0..1) across all non-sub speakers.
///
/// Any occluded front speaker strongly penalizes the placement score so unobstructed seats and
/// speaker spots always win on heatmaps and Auto-place, while keeping a gentle gradient inside
/// occluded regions.
fn direct_los_factor(
    room: RoomDims,
    seat: Point3,
    speakers: &[PlannedSpeaker],
    pos_of: impl Fn(usize) -> Point3,
    obstacles: &[DirectObstacle],
) -> f64 {
    let mut front_min = 1.0_f64;
    let mut vis_sum = 0.0_f64;
    let mut count = 0usize;
    for (idx, sp) in speakers.iter().enumerate() {
        if sp.role.is_sub() {
            continue;
        }
        let v = eval_direct_path(room, pos_of(idx), seat, obstacles).0;
        if is_front_main(sp.role) {
            front_min = front_min.min(v);
        }
        vis_sum += v;
        count += 1;
    }
    if count == 0 {
        return 1.0;
    }
    let mean_vis = vis_sum / count as f64;
    (0.20 + 0.80 * front_min) * (0.50 + 0.50 * mean_vis)
}

/// Stereo image evaluation from Left and Right positions relative to `seat`, `room` and
/// `obstacles`: returns `(image_01, angle_deg, dist_diff_m)`.
#[inline]
fn image_from_lr(
    room: RoomDims,
    seat: Point3,
    left: Point3,
    right: Point3,
    obstacles: &[DirectObstacle],
) -> (f64, f64, f64) {
    let vlx = left.x - seat.x;
    let vly = left.y - seat.y;
    let vrx = right.x - seat.x;
    let vry = right.y - seat.y;
    let nl = vlx.hypot(vly);
    let nr = vrx.hypot(vry);
    let angle_deg = if nl > 1e-9 && nr > 1e-9 {
        ((vlx * vrx + vly * vry) / (nl * nr)).clamp(-1.0, 1.0).acos().to_degrees()
    } else {
        0.0
    };
    let dist_diff_m = (left.dist(&seat) - right.dist(&seat)).abs();
    let ((_, left_gap), (_, right_gap)) = side_gaps(room, seat, left, right);
    let wall_diff_m = (left_gap - right_gap).abs();

    let q_angle = angle_quality(angle_deg);
    let q_dist = ramp(dist_diff_m, 0.01, 0.15);
    let q_wall = ramp(wall_diff_m, 0.02, 0.30);
    // Off the centre line (one speaker clearly nearer than the other) there is no stereo image
    // left to speak of, however good the angle or the room's symmetry: let that collapse it.
    let centred = 0.3 + 0.7 * ramp(dist_diff_m, 0.10, 0.60);
    // Seen from (almost) one direction, or from between them, the pair makes no image at all.
    let spread = ramp(angle_deg, 30.0, 10.0) * ramp(angle_deg, 100.0, 140.0);
    // Without direct line of sight to both speakers (e.g. one sits behind an L/U notch wall or
    // tall cabinet), midrange and treble are shadowed and delayed, collapsing the stereo image.
    let vis_l = eval_direct_path(room, left, seat, obstacles).0;
    let vis_r = eval_direct_path(room, right, seat, obstacles).0;
    let vis_lr = vis_l.min(vis_r);
    ((q_angle + q_dist + q_wall) / 3.0 * centred * spread * vis_lr, angle_deg, dist_diff_m)
}

/// Side-wall gaps of a stereo pair as the listener at `seat` sees it: the wall beside the
/// speaker on the listener's left (looking left) and the one beside the speaker on the right
/// (looking right), with the perpendicular distances. Facing a wall this is the plain left and
/// right wall distance; aimed into a corner it is each speaker's gap to its own corner wall.
fn side_gaps(room: RoomDims, seat: Point3, left: Point3, right: Point3) -> ((Wall, f64), (Wall, f64)) {
    let axis = snap8(facing_lr(seat, left, right));
    let lv = left_of(axis);
    let side = |p: Point3| (p.x - seat.x) * lv.0 + (p.y - seat.y) * lv.1;
    let (pl, pr) = if side(left) >= side(right) { (left, right) } else { (right, left) };
    let (wl, _, gl) = ray_to_wall(room, pl, lv);
    let (wr, _, gr) = ray_to_wall(room, pr, (-lv.0, -lv.1));
    ((wl, gl), (wr, gr))
}

/// Whether Left sits on the listener's right (the seat faces the pair from the other side).
fn lr_swapped(seat: Point3, left: Point3, right: Point3) -> bool {
    let lv = left_of(facing_lr(seat, left, right));
    let side = |p: Point3| (p.x - seat.x) * lv.0 + (p.y - seat.y) * lv.1;
    side(left) < side(right) - 1e-6
}

fn find_lr(speakers: &[PlannedSpeaker]) -> Option<(usize, usize)> {
    let l = speakers.iter().position(|s| s.role == Role::Left)?;
    let r = speakers.iter().position(|s| s.role == Role::Right)?;
    Some((l, r))
}

/// Boundary power quality and woofer position of every main speaker (they don't depend on the
/// seat, so a map over seats computes them once).
fn boundary_powers(room: RoomDims, speakers: &[PlannedSpeaker], lo_hz: f64) -> Vec<(f64, Point3)> {
    speakers
        .iter()
        .filter(|sp| !sp.role.is_sub())
        .map(|sp| (speaker_boundary_power(room, sp.pos, sp.bass_z(), lo_hz).quality, sp.bass_pos()))
        .collect()
}

/// Mean boundary quality of the main speakers heard at `ear`, from [`boundary_powers`].
fn eval_boundary_cached(powers: &[(f64, Point3)], ear: Point3) -> Option<f64> {
    (!powers.is_empty())
        .then(|| powers.iter().map(|&(q, p)| boundary_q_with(q, p, ear)).sum::<f64>() / powers.len() as f64)
}

fn eval_boundary_all(room: RoomDims, speakers: &[PlannedSpeaker], ear: Point3, lo_hz: f64) -> Option<f64> {
    eval_boundary_cached(&boundary_powers(room, speakers, lo_hz), ear)
}

#[inline]
fn combine_overall(
    bass_01: f64,
    consistency_01: Option<f64>,
    image_01: Option<f64>,
    boundary_01: Option<f64>,
    los_01: f64,
) -> f64 {
    let sum = weighted(&[(Some(bass_01), 0.45), (consistency_01, 0.15), (image_01, 0.25), (boundary_01, 0.15)]);
    // A broken stereo image is not made up for by smooth bass (a seat against a side wall must
    // never be the "best seat"): it scales the whole score, not just its own quarter. An occluded
    // main speaker scales it further so unobstructed positions always win.
    sum * image_01.map_or(1.0, |v| 0.55 + 0.45 * v) * los_01
}

fn ordinal(n: u32) -> String {
    let suffix = match (n % 100, n % 10) {
        (11..=13, _) => "th",
        (_, 1) => "st",
        (_, 2) => "nd",
        (_, 3) => "rd",
        _ => "th",
    };
    format!("{n}{suffix}")
}

fn mode_label(n: [u32; 3]) -> String {
    match n {
        [nx, 0, 0] => format!("Width {}", ordinal(nx)),
        [0, ny, 0] => format!("Length {}", ordinal(ny)),
        [0, 0, nz] => format!("Height {}", ordinal(nz)),
        [nx, ny, nz] if nx == 0 || ny == 0 || nz == 0 => format!("Tangential ({nx},{ny},{nz})"),
        [nx, ny, nz] => format!("Oblique ({nx},{ny},{nz})"),
    }
}

fn wall_name(wall: Wall) -> &'static str {
    match wall {
        Wall::Left => "left wall",
        Wall::Right => "right wall",
        Wall::Front => "front wall",
        Wall::Back => "back wall",
    }
}

/// First reflections off the walls beside the listener (the two side walls when facing a wall;
/// the two corner walls when aimed into a corner; plus visible inner alcove walls in L/U rooms):
/// bounded mirror-image method on each wall segment with non-convex occlusion checking.
/// Whether the 3D segment `a → b` is blocked by any furniture obstacle (lowering any obstacle's
/// top below an endpoint inside it, e.g. the sofa under the listening seat).
fn segment_blocked_by_obstacles(a: Point3, b: Point3, obstacles: &[DirectObstacle]) -> bool {
    let pa = [a.x, a.y, a.z];
    let pb = [b.x, b.y, b.z];
    for ob in obstacles {
        let mut hi = ob.hi;
        for p in [pa, pb] {
            if p[0] > ob.lo[0] && p[0] < hi[0] && p[1] > ob.lo[1] && p[1] < hi[1] && p[2] > ob.lo[2] && p[2] < hi[2] {
                hi[2] = (p[2] - 0.05).max(ob.lo[2] + 0.01);
            }
        }
        if crate::acoustics::box_detour_m(pa, pb, ob.lo, hi).is_some() {
            return true;
        }
    }
    false
}

/// First-order side-wall reflections for every non-subwoofer speaker.
///
/// The mirror image of the seat in each wall segment gives the exact bounce point; bounces whose
/// ray leaves the room (L/U cutouts), rises above a sloped/gable/attic roof envelope (low eaves),
/// or is blocked by furniture are excluded.
fn compute_reflections(
    room: RoomDims,
    seat: Point3,
    speakers: &[PlannedSpeaker],
    panels: &[Panel],
    obstacles: &[DirectObstacle],
) -> Vec<Reflection> {
    let mut out = Vec::new();
    let facing = listener_facing(seat, speakers);
    let axis = snap8(facing);
    let walls = room.wall_segments();
    for (idx, sp) in speakers.iter().enumerate() {
        if sp.role.is_sub() {
            continue;
        }
        let s = sp.pos;
        let direct = s.dist(&seat);
        let in_front = (s.x - seat.x) * facing.0 + (s.y - seat.y) * facing.1 > 0.0;
        for seg in &walls {
            // The wall the listener faces and the one behind are not side walls.
            if (seg.normal[0] * axis.0 + seg.normal[1] * axis.1).abs() > 0.9 {
                continue;
            }
            let ds = seg.signed_dist(s.x, s.y);
            let dr = seg.signed_dist(seat.x, seat.y);
            if ds <= 1e-4 || dr <= 1e-4 {
                continue;
            }
            let t = ds / (ds + dr);
            let (mut x, mut y) = (s.x + t * (seat.x - s.x), s.y + t * (seat.y - s.y));
            if seg.is_constant_x() {
                x = seg.coord();
            } else {
                y = seg.coord();
            }
            let (lo, hi) = seg.span();
            let along = if seg.is_constant_x() { y } else { x };
            if along < lo - 1e-4 || along > hi + 1e-4 {
                continue;
            }
            // Non-convex check: bounce path must stay inside the room.
            if room.segment_blocked_2d(s.x, s.y, x, y) || room.segment_blocked_2d(x, y, seat.x, seat.y) {
                continue;
            }
            // From a speaker in front, a bounce well behind the listener is not a first
            // reflection worth treating.
            if in_front && (x - seat.x) * facing.0 + (y - seat.y) * facing.1 < -0.3 {
                continue;
            }
            let bounce = Point3::new(x, y, s.z + t * (seat.z - s.z));
            // Sloped/gable/attic roof envelope: a vertical side wall only exists up to its eave
            // height. Above that height the ray hits the sloped roof inboard instead.
            if bounce.z < -1e-5 || bounce.z > room.ceiling_height_at(x, y) + 1e-5 {
                continue;
            }
            // Furniture occlusion on either leg of the reflection path.
            if segment_blocked_by_obstacles(s, bounce, obstacles)
                || segment_blocked_by_obstacles(bounce, seat, obstacles)
            {
                continue;
            }
            let (ix, iy) = seg.reflect_xy(seat.x, seat.y);
            let image = Point3::new(ix, iy, seat.z);
            let wall = wall_from_side(seg.side);
            let treated = panels.iter().any(|p| p.covers_on_coord(wall, Some(seg.coord()), room, x, y));
            let path = s.dist(&image);
            let extra_m = (path - direct).max(0.0);
            out.push(Reflection {
                speaker: idx,
                wall,
                x,
                y,
                extra_m,
                delay_ms: extra_m / SPEED_OF_SOUND * 1000.0,
                level_db: reflection_level_db(s, seat, bounce, path, treated),
                treated,
            });
        }
    }
    out
}

/// Where each main speaker's sound bounces off the floor on its way to the ears (mirror image
/// of the tweeter in the floor), and whether a rug lies there. Skips speakers whose direct 2D
/// path is blocked by an inner room wall (L/U cutout).
fn compute_floor_reflections(
    room: RoomDims,
    seat: Point3,
    speakers: &[PlannedSpeaker],
    objects: &[RoomObject],
) -> Vec<FloorReflection> {
    speakers
        .iter()
        .enumerate()
        .filter(|(_, sp)| !sp.role.is_sub() && !room.segment_blocked_2d(sp.pos.x, sp.pos.y, seat.x, seat.y))
        .map(|(idx, sp)| {
            let (zs, ze) = (sp.pos.z.max(0.0), seat.z.max(0.0));
            let t = if zs + ze > 1e-9 { zs / (zs + ze) } else { 0.5 };
            let (x, y) = (sp.pos.x + t * (seat.x - sp.pos.x), sp.pos.y + t * (seat.y - sp.pos.y));
            let on_rug = objects.iter().any(|o| o.kind == ObjectKind::Rug && o.gap(x, y) <= 0.0);
            FloorReflection { speaker: idx, x, y, on_rug }
        })
        .collect()
}

/// Two room dimensions within 5 % of a whole-number ratio (1:1, 1:2, 1:3…) put the first axial
/// mode of the longer one's m-th harmonic on top of the shorter one's first: `(Hz, mode a, mode
/// b)` for the lowest such pair below 150 Hz. Coinciding modes reinforce each other into one
/// stronger resonance, which is why room-proportion criteria (ITU-R BS.1116 / EBU Tech 3276)
/// tell you to avoid such ratios.
fn coincident_axial_modes(room: RoomDims) -> Option<(f64, [u32; 3], [u32; 3])> {
    if !room.is_flat() || !room.is_rectangular() {
        return None;
    }
    let dims = [room.width, room.length, room.mean_height()];
    let mut best: Option<(f64, [u32; 3], [u32; 3])> = None;
    for i in 0..3 {
        for j in 0..3 {
            if i == j || dims[i] < dims[j] || (dims[i] == dims[j] && i > j) {
                continue;
            }
            // dims[i] ≥ dims[j]: its m-th mode meets the first of dims[j].
            let r = dims[i] / dims[j];
            let m = r.round().max(1.0);
            let hz = SPEED_OF_SOUND / (2.0 * dims[j]);
            if (r / m - 1.0).abs() <= 0.05 && hz <= 150.0 && best.is_none_or(|b| hz < b.0) {
                let (mut a, mut b) = ([0; 3], [0; 3]);
                a[i] = m as u32;
                b[j] = 1;
                best = Some((hz, a, b));
            }
        }
    }
    best
}

#[allow(clippy::too_many_arguments)]
fn build_tips(
    layout: &Layout,
    room: RoomDims,
    scores: &Scores,
    curve: &[(f64, f64)],
    stereo_angle_deg: Option<f64>,
    distance_diff_m: Option<f64>,
    boundaries: &[Boundary],
    reflections: &[Reflection],
    floor_reflections: &[FloorReflection],
    occluded: &[OccludedSpeaker],
) -> Vec<Tip> {
    if layout.speakers.is_empty() {
        return vec![Tip::new(TipKind::Info, "Add a speaker to analyse the room.", "")];
    }

    let mut items: Vec<(f64, Tip)> = Vec::new();
    let seat = layout.seat;

    // 0. Main speakers blocked from direct line of sight by a wall/notch or tall furniture.
    let wall_blocked: Vec<&OccludedSpeaker> = occluded.iter().filter(|o| o.by_object.is_none()).collect();
    if !wall_blocked.is_empty() {
        let names: Vec<&str> = wall_blocked.iter().map(|o| layout.speakers[o.speaker].role.name()).collect();
        let (subj, verb, pron) = match names.as_slice() {
            [a] => (format!("{a} speaker"), "is", "it"),
            [a, b] => (format!("{a} and {b} speakers"), "are", "them"),
            _ => (format!("{} speakers", names.join(", ")), "are", "them"),
        };
        items.push((
            98.0,
            Tip::new(
                TipKind::Warn,
                format!("{subj} {verb} blocked by a wall. Move {pron} or the seat into line of sight."),
                "There is no direct path from the speaker to your ears — the room wall sits in between. Midrange \
                 and treble only arrive by diffracting around the corner and bouncing off walls, which collapses \
                 the stereo image and dulls the sound.",
            ),
        ));
    }
    for occ in occluded.iter().filter(|o| o.by_object.is_some()) {
        let Some(k) = occ.by_object else { continue };
        let obj = layout.objects.get(k).map_or("furniture", |o| o.kind.name()).to_lowercase();
        let sp = layout.speakers[occ.speaker].role.name();
        items.push((
            95.0,
            Tip::new(
                TipKind::Warn,
                format!(
                    "The {obj} blocks the {sp} speaker (~{:.0} dB loss). Move it out of the line or lower it.",
                    occ.loss_db
                ),
                "It stands directly between the speaker and your ears. Bass bends around it, but midrange and \
                 treble are shadowed, dulling the sound and collapsing the stereo image.",
            ),
        ));
    }

    let facing = listener_facing(seat, &layout.speakers);
    let axis = snap8(facing);

    // 1. Seat close to the wall behind it.
    let (back_wall, _, back_gap) = ray_to_wall(room, seat, (-axis.0, -axis.1));
    if back_gap < 0.8 {
        let prio = if back_gap < 0.45 { 96.0 } else { 80.0 };
        // Listener-boundary interference: the wall's reflection arrives 2d late and cancels the
        // direct sound where that is half a wavelength.
        let notch_hz = SPEED_OF_SOUND / (4.0 * back_gap.max(0.05));
        let notch = if notch_hz <= 400.0 {
            format!(" Its reflection also cancels around {notch_hz:.0} Hz at your ears (quarter-wave notch).")
        } else {
            String::new()
        };
        items.push((
            prio,
            Tip::new(
                TipKind::Warn,
                format!(
                    "Seat {} from the {} behind it. Move it at least {} out.",
                    len(back_gap),
                    wall_name(back_wall),
                    len(1.0)
                ),
                format!("Bass builds up near a wall: every room mode has a pressure maximum there.{notch}"),
            ),
        ));
    }

    // 2. Seat near the middle along the listening axis (45%–55% null of odd axial modes).
    // Uses the actual ray span along `axis` so facing Left/Right checks width (not the lateral
    // symmetry center line) and L/U wings measure their true front-to-back span.
    // Only a rule of thumb: when the model predicts smooth bass at this seat anyway, say nothing.
    let axis_aligned = axis.0.abs() > 0.9 || axis.1.abs() > 0.9;
    if axis_aligned && scores.bass < 75.0 {
        let (_, _, front_gap) = ray_to_wall(room, seat, axis);
        let span = front_gap + back_gap;
        let frac = front_gap / span.max(1e-6);
        if (frac - 0.5).abs() <= 0.05 {
            let dim = if axis.1.abs() > 0.9 { "length" } else { "width" };
            items.push((
                90.0,
                Tip::new(
                    TipKind::Warn,
                    format!(
                        "Seat in the middle of the room's {dim} ({:.0} %). Move it about 10 % forward or back.",
                        frac * 100.0
                    ),
                    "Odd-order axial modes (1st, 3rd, …) have a pressure null halfway between the front and back \
                     walls, so those frequencies go missing at the seat. About 38 % from either wall avoids the \
                     deepest nulls.",
                ),
            ));
        }
    }

    // 3. Stereo L/R distance, side-wall symmetry, angle, or praise.
    if let Some((li, ri)) = find_lr(&layout.speakers) {
        let lpos = layout.speakers[li].pos;
        let rpos = layout.speakers[ri].pos;
        let diff_m = distance_diff_m.unwrap_or(0.0);
        let diff_cm = diff_m * 100.0;
        let ((left_wall, left_gap), (right_wall, right_gap)) = side_gaps(room, seat, lpos, rpos);
        let wall_diff_m = (left_gap - right_gap).abs();
        let angle = stereo_angle_deg.unwrap_or(0.0);
        let swapped = lr_swapped(seat, lpos, rpos);

        if swapped {
            items.push((
                86.0,
                Tip::new(
                    TipKind::Warn,
                    "Left is on your right. Swap the left and right speaker cables.",
                    "Facing the speakers from this seat, the channels are mirrored. Swap the cables, or turn the \
                     seat around.",
                ),
            ));
        }

        if diff_cm > 5.0 {
            let prio = if diff_cm > 15.0 { 88.0 } else { 76.0 };
            items.push((
                prio,
                Tip::new(
                    TipKind::Warn,
                    format!(
                        "L and R distances differ by {} (L {}, R {}). Centre the seat or equalise them.",
                        short(diff_cm / 100.0),
                        len(lpos.dist(&seat)),
                        len(rpos.dist(&seat))
                    ),
                    "1 cm of path difference is about 29 µs of arrival time; about 1 ms pulls the phantom image \
                     fully to the nearer speaker. Within 1–2 cm keeps the centre locked.",
                ),
            ));
        }

        if wall_diff_m > 0.15 {
            items.push((
                70.0,
                Tip::new(
                    TipKind::Warn,
                    format!("Side-wall gaps differ: {} vs {}. Match them.", len(left_gap), len(right_gap)),
                    format!(
                        "The speaker on your left is {} from the {}, the one on your right {} from the {}. Equal gaps \
                         give both the same boundary gain and side reflection, so tonal balance and imaging stay \
                         symmetric.",
                        len(left_gap),
                        wall_name(left_wall),
                        len(right_gap),
                        wall_name(right_wall)
                    ),
                ),
            ));
        }

        let angle_detail = "ITU-R BS.775 puts Left and Right at ±30° (60° in total). A narrower angle shrinks the \
                            stage; a wider one weakens the phantom centre.";
        if angle < 50.0 {
            let prio = if angle < 44.0 { 74.0 } else { 60.0 };
            items.push((
                prio,
                Tip::new(
                    if angle < 40.0 { TipKind::Warn } else { TipKind::Info },
                    format!("Stereo angle {angle:.0}°. Move the speakers apart (or the seat closer) toward 60°."),
                    angle_detail,
                ),
            ));
        } else if angle > 70.0 {
            let prio = if angle > 78.0 { 74.0 } else { 60.0 };
            items.push((
                prio,
                Tip::new(
                    if angle > 82.0 { TipKind::Warn } else { TipKind::Info },
                    format!(
                        "Stereo angle {angle:.0}°. Move the speakers closer together (or the seat back) toward 60°."
                    ),
                    angle_detail,
                ),
            ));
        }

        let lr_occluded = occluded.iter().any(|o| o.speaker == li || o.speaker == ri);
        if !lr_occluded && (angle - 60.0).abs() <= 5.0 && diff_cm <= 2.0 && wall_diff_m <= 0.05 {
            let within = if diff_cm < 1.0 { 1.0 } else { diff_cm.ceil() };
            items.push((
                42.0,
                Tip::new(
                    TipKind::Good,
                    format!(
                        "Stereo triangle on target: {angle:.0}°, distances equal within {}.",
                        short(within / 100.0)
                    ),
                    "",
                ),
            ));
        }
    }

    // 4. Speaker-boundary interference: the floor and the two nearest walls loading each main
    // speaker's woofer (Allison). Similar distances to them pile their cancellations into one dip.
    if let Some(worst) = boundaries.iter().filter(|b| b.dip_db <= -4.0).min_by(|a, b| a.dip_db.total_cmp(&b.dip_db)) {
        let sp = &layout.speakers[worst.speaker];
        let pair = find_lr(&layout.speakers).filter(|&(li, ri)| {
            let (bl, br) = (boundaries.iter().find(|b| b.speaker == li), boundaries.iter().find(|b| b.speaker == ri));
            (worst.speaker == li || worst.speaker == ri)
                && bl.zip(br).is_some_and(|(bl, br)| {
                    (bl.side.1 - br.side.1).abs() <= 0.06
                        && (bl.end.1 - br.end.1).abs() <= 0.06
                        && (bl.floor_m - br.floor_m).abs() <= 0.06
                })
        });
        let (who, who_short) = if pair.is_some() {
            ("Left and right sit".to_string(), "Left and right".to_string())
        } else {
            (format!("{} sits", sp.role.name()), sp.role.name().to_string())
        };
        let woofer = if sp.is_tower() { "woofers" } else { "woofer" };
        let (gx, gy) = room.ceiling_gradient_at(sp.pos.x, sp.pos.y);
        let ceiling = gx * gx + gy * gy < 1e-4 && sp.bass_z() > room.ceiling_clearance(sp.bass_pos());
        let floor_word = if ceiling { "below the ceiling" } else { "above the floor" };
        let walls = if pair.is_some() && worst.side.0 != Wall::Front && worst.side.0 != Wall::Back {
            "the side walls".to_string()
        } else {
            format!("the {}", wall_name(worst.side.0))
        };
        // Do two or three of the distances nearly match?
        let d = [worst.side.1, worst.end.1, worst.floor_m];
        let similar = (0..3).any(|i| (i + 1..3).any(|j| (d[i] / d[j].max(1e-3)).ln().abs() < 0.2));
        let why = if similar {
            "similar distances, so their reflections cancel together"
        } else {
            "their reflections cancel"
        };
        let b_lo = boundary_lo_hz_for(&layout.speakers, layout.crossover_hz);
        let (near, far) =
            better_end_distances_from(worst.side.1, worst.floor_m, sp.depth(), room.length.max(room.width), b_lo);
        let now = boundary_power_from(worst.side.1, worst.end.1, worst.floor_m, b_lo).quality;
        let mut options: Vec<String> = [near, far]
            .into_iter()
            .flatten()
            .filter(|&(dist, q)| q > now + 0.1 && (dist - worst.end.1).abs() > 0.08)
            .map(|(dist, _)| len(dist))
            .collect();
        options.dedup();
        let fix = if options.is_empty() {
            "Change one wall or floor distance by a third.".to_string()
        } else {
            format!("Try {} from the {}.", options.join(" or "), wall_name(worst.end.0))
        };
        items.push((
            if worst.dip_db <= -6.0 { 78.0 } else { 62.0 },
            Tip::new(
                if worst.dip_db <= -6.0 { TipKind::Warn } else { TipKind::Info },
                format!("{who_short}: {:.0} dB boundary dip at {:.0} Hz. {fix}", -worst.dip_db, worst.dip_hz),
                format!(
                    "{who} {} from the {}, {} from {walls}, {woofer} {} {floor_word}: {why}. The floor and the two \
                     nearest walls reflect the woofer's output back at it (Allison effect); distances that differ \
                     spread the dip out.",
                    len(worst.end.1),
                    wall_name(worst.end.0),
                    len(worst.side.1),
                    len(worst.floor_m),
                ),
            ),
        ));
    } else if !boundaries.is_empty() && boundaries.iter().all(|b| b.dip_db > -3.0) {
        items.push((
            32.0,
            Tip::new(
                TipKind::Good,
                "No deep boundary dip between 40 and 300 Hz.",
                "The main speakers' distances to the walls and the floor differ enough that their reflections don't \
                 cancel together (Allison effect).",
            ),
        ));
    }

    // 4b. Floor bounce in 80–250 Hz (stand-mounts at ear height; a tower's low woofers avoid it).
    if let Some(worst) = boundaries
        .iter()
        .filter(|b| (80.0..=250.0).contains(&b.floor_hz))
        .min_by(|a, b| (a.floor_hz / 140.0).ln().abs().total_cmp(&(b.floor_hz / 140.0).ln().abs()))
    {
        let sp = &layout.speakers[worst.speaker];
        let woofers = if sp.is_tower() { "'s woofers" } else { "" };
        items.push((
            44.0,
            Tip::new(
                TipKind::Info,
                format!(
                    "The floor bounce from {}{woofers} cancels around {:.0} Hz at your ears.",
                    sp.role.name(),
                    worst.floor_hz
                ),
                "The floor reflection travels further than the direct sound and cancels it where the difference is \
                 half a wavelength. Lower woofers (a tower's) or sitting further back push the notch higher; a rug \
                 is too thin to absorb this low.",
            ),
        ));
    }

    // 5. Deep cancellation dip or tall modal peak in 30–200 Hz.
    let in_band: Vec<(f64, f64)> =
        curve.iter().copied().filter(|&(f, _)| (SCORE_LO_HZ..=SCORE_HI_HZ).contains(&f)).collect();
    let dip_thr = if layout.eq == EqPlan::Full { -12.0 } else { -9.0 };
    if let Some(&(dip_f, dip_db)) = in_band.iter().min_by(|a, b| a.1.total_cmp(&b.1)) {
        if dip_db < dip_thr {
            let prio = if dip_db < dip_thr - 4.0 { 84.0 } else { 66.0 };
            items.push((
                prio,
                Tip::new(
                    TipKind::Warn,
                    format!(
                        "{:.0} dB bass cancellation around {dip_f:.0} Hz. Use the Best seat or Speaker spot map to \
                         move out of it.",
                        -dip_db
                    ),
                    "A cancellation is missing energy: room EQ cannot fill it, and boosting only wastes amplifier \
                     power. Moving the seat or the speaker is the fix.",
                ),
            ));
        }
    }
    if layout.eq == EqPlan::None {
        if let Some(&(peak_f, peak_db)) = in_band.iter().max_by(|a, b| a.1.total_cmp(&b.1)) {
            if peak_db > 8.0 {
                items.push((
                    58.0,
                    Tip::new(
                        TipKind::Info,
                        format!(
                            "+{peak_db:.0} dB bass peak around {peak_f:.0} Hz. Shift the seat, or cut it with room EQ."
                        ),
                        "A room resonance (mode). Unlike a dip, a peak responds well to EQ cuts.",
                    ),
                ));
            }
        }
    }

    // 6. Seat-to-seat consistency.
    if let Some(c) = scores.consistency {
        if c < 50.0 {
            let n_subs = layout.speakers.iter().filter(|s| s.role.is_sub()).count();
            // Welti & Devantier (JAES 2006): of 1–4 subwoofers, wall midpoints evened out seat-to-seat
            // bass best; two at opposite wall midpoints came close to four.
            let (advice, detail) = if n_subs < 2 {
                (
                    "Move the seat off the walls, or add a second subwoofer.",
                    "Two subwoofers at the midpoints of opposite walls even out the seats almost as well as four, \
                     one per wall midpoint (Welti & Devantier, JAES 2006).",
                )
            } else {
                (
                    "Put the subwoofers at the midpoints of opposite walls.",
                    "Front and back, or left and right; with four, one at the middle of each wall. These layouts \
                     even out the seats best (Welti & Devantier, JAES 2006).",
                )
            };
            items.push((
                55.0,
                Tip::new(TipKind::Info, format!("Bass varies across the seats ({c:.0}/100). {advice}"), detail),
            ));
        } else if c >= 80.0 {
            items.push((30.0, Tip::new(TipKind::Good, "Bass is consistent across the seats.", "")));
        }
    }

    // 7. Early side-wall reflections against ITU-R BS.1116 (≥ 10 dB down within 15 ms). Whether
    // to absorb them is a choice: they blur the image for critical listening, yet they also widen
    // the apparent source (Toole, *Sound Reproduction*, ch. 7).
    let early: Vec<&Reflection> = reflections.iter().filter(|r| r.delay_ms <= EARLY_REFLECTION_MS).collect();
    let strong = |r: &Reflection| r.level_db > EARLY_REFLECTION_DB;
    if let Some(r) = early.iter().filter(|r| strong(r) && !r.treated).max_by(|a, b| a.level_db.total_cmp(&b.level_db)) {
        // Most untreated domestic rooms miss this criterion: only a really strong one ranks high.
        items.push((
            if r.level_db > -5.0 && r.delay_ms < 5.0 { 52.0 } else { 34.0 },
            Tip::new(
                TipKind::Info,
                format!(
                    "The {} reflects the {} speaker {:.0} dB below the direct sound, {:.1} ms late. A panel at its \
                     marker reduces it.",
                    wall_name(r.wall),
                    layout.speakers[r.speaker].role.name(),
                    -r.level_db,
                    r.delay_ms,
                ),
                "ITU-R BS.1116 asks critical listening rooms for reflections within 15 ms to be at least 10 dB below \
                 the direct sound. Absorbing it sharpens the image and centre; lateral reflections also widen the \
                 apparent source, so treating it is optional. Most untreated rooms miss the criterion by a few dB.",
            ),
        ));
    } else if !early.is_empty() && early.iter().any(|r| r.treated) && !early.iter().any(|r| strong(r)) {
        items.push((
            36.0,
            Tip::new(
                TipKind::Good,
                "Early side-wall reflections are ≥ 10 dB below the direct sound (ITU-R BS.1116).",
                "Panels sharpen the image and centre; the bass is unchanged.",
            ),
        ));
    }

    // 7b. A rug under (or next to) the floor reflections of the front speakers.
    if layout.objects.iter().any(|o| o.kind == ObjectKind::Rug) {
        let front: Vec<&FloorReflection> =
            floor_reflections.iter().filter(|f| is_front_main(layout.speakers[f.speaker].role)).collect();
        if !front.is_empty() && front.iter().all(|f| f.on_rug) {
            items.push((
                40.0,
                Tip::new(
                    TipKind::Good,
                    "The rug covers the front speakers' floor reflections.",
                    "It softens them in the mids and treble; the bass is unchanged.",
                ),
            ));
        } else if let Some(off) = front.iter().find(|f| !f.on_rug) {
            items.push((
                46.0,
                Tip::new(
                    TipKind::Info,
                    format!(
                        "The {}'s floor reflection is off the rug. Move the rug under its marker.",
                        layout.speakers[off.speaker].role.name()
                    ),
                    format!(
                        "It lands {} from the front wall, {} from the left wall. A rug there softens that reflection in \
                         the mids and treble.",
                        len(off.y),
                        len(off.x)
                    ),
                ),
            ));
        }
    }

    // 8. Good bass summary.
    if scores.bass >= 80.0 {
        items.push((
            38.0,
            Tip::new(TipKind::Good, format!("Smooth bass: ±{:.1} dB over 30–200 Hz.", scores.rough_db), ""),
        ));
    }

    // 9. Room proportions near a whole-number ratio: two resonances on top of each other.
    if let Some((hz, a, b)) = coincident_axial_modes(room) {
        let name = |n: [u32; 3]| mode_label(n).to_lowercase();
        items.push((
            40.0,
            Tip::new(
                TipKind::Info,
                format!("The room's proportions stack two modes near {hz:.0} Hz."),
                format!(
                    "The {} and the {} coincide: a stronger, longer-ringing resonance. Placement can't move it; the \
                     Standing waves map at {hz:.0} Hz shows where it is weakest.",
                    name(a),
                    name(b)
                ),
            ),
        ));
    }

    items.sort_by(|a, b| b.0.total_cmp(&a.0));
    items.truncate(6);
    items.into_iter().map(|(_, t)| t).collect()
}

// ---------------------------------------------------------------------------
// Public API: analyze
// ---------------------------------------------------------------------------

/// Analyse a layout. Called on every drag step: takes well under 30 ms (release build) for a
/// 5.1 layout in a 5 × 7 m room.
pub fn analyze(layout: &Layout) -> Analysis {
    let room = safe_room(layout.room);
    let seat = room.clamp(layout.seat, 0.05);
    let grid = BassGrid::new();
    let kernel = RoomKernel::new(room, layout.rt60_s, &grid);

    let (pts_arr, n_pts) = layout_points(room, layout);
    let pts = &pts_arr[..n_pts];

    let (bass_01, rough_db, consistency_01, area_db) =
        kernel.eval_bass(&layout.speakers, pts, layout.crossover_hz, layout.eq, &grid);

    // Normalise curve so its mean over 40–160 Hz is 0 dB.
    let nr = grid.norm_range.clone();
    let norm_mean = if layout.speakers.is_empty() || nr.is_empty() {
        0.0
    } else {
        area_db[nr.clone()].iter().sum::<f64>() / (nr.end - nr.start) as f64
    };
    let curve: Vec<(f64, f64)> = grid
        .out
        .iter()
        .zip(&area_db)
        .map(|(&f, &db)| (f, if layout.speakers.is_empty() { 0.0 } else { db - norm_mean }))
        .collect();

    let obstacles = direct_obstacles(room, &layout.objects);
    let lr_eval = find_lr(&layout.speakers)
        .map(|(li, ri)| image_from_lr(room, seat, layout.speakers[li].pos, layout.speakers[ri].pos, &obstacles));
    let image_01 = lr_eval.map(|(q, _, _)| q);
    let stereo_angle_deg = lr_eval.map(|(_, a, _)| a);
    let distance_diff_m = lr_eval.map(|(_, _, d)| d);
    let los_01 = direct_los_factor(room, seat, &layout.speakers, |i| layout.speakers[i].pos, &obstacles);

    let occluded: Vec<OccludedSpeaker> = layout
        .speakers
        .iter()
        .enumerate()
        .filter(|(_, sp)| !sp.role.is_sub())
        .filter_map(|(idx, sp)| {
            let (_, occ) = eval_direct_path(room, sp.pos, seat, &obstacles);
            occ.map(|(by_object, loss_db)| OccludedSpeaker { speaker: idx, by_object, loss_db })
        })
        .collect();

    let reflections = compute_reflections(room, seat, &layout.speakers, &layout.panels, &obstacles);
    let floor_reflections = compute_floor_reflections(room, seat, &layout.speakers, &layout.objects);

    let b_lo = boundary_lo_hz_for(&layout.speakers, layout.crossover_hz);
    let mut boundaries = Vec::new();
    let mut bq_sum = 0.0;
    for (idx, sp) in layout.speakers.iter().enumerate() {
        if !sp.role.is_sub() {
            let (wall, distance_m) = nearest_wall(room, sp.pos);
            let (side, end, floor_m) = loading_surfaces(room, sp.pos, sp.bass_z());
            let power = boundary_power_from(side.1, end.1, floor_m, b_lo);
            bq_sum += boundary_q_with(power.quality, sp.bass_pos(), seat);
            let floor_hz = floor_bounce_hz(sp.bass_pos(), seat);
            boundaries.push(Boundary {
                speaker: idx,
                wall,
                distance_m,
                side,
                end,
                floor_m,
                dip_hz: power.dip_hz,
                dip_db: power.dip_db,
                ripple_db: power.ripple_db,
                floor_hz,
            });
        }
    }
    let boundary_01 = (!boundaries.is_empty()).then(|| bq_sum / boundaries.len() as f64);

    let scores = if layout.speakers.is_empty() {
        Scores::default()
    } else {
        Scores {
            overall: combine_overall(bass_01, consistency_01, image_01, boundary_01, los_01),
            bass: bass_01 * 100.0,
            consistency: consistency_01.map(|c| c * 100.0),
            image: image_01.map(|i| i * 100.0),
            boundary: boundary_01.map_or(100.0, |b| b * 100.0),
            rough_db,
        }
    };

    let modes: Vec<RoomMode> = kernel
        .model
        .lowest_mode_indices(8)
        .into_iter()
        .map(|mi| {
            let m = kernel.model.modes[mi];
            let hz = m.omega / (2.0 * PI);
            RoomMode {
                hz,
                n: m.n,
                label: kernel.model.mode_label(mi),
                at_seat: kernel.model.mode_strength_at(mi, &seat),
                t60_s: kernel.model.mode_t60_at(mi),
            }
        })
        .collect();

    let tips = build_tips(
        layout,
        room,
        &scores,
        &curve,
        stereo_angle_deg,
        distance_diff_m,
        &boundaries,
        &reflections,
        &floor_reflections,
        &occluded,
    );

    let schroeder_hz = 2000.0 * (safe_rt60(layout.rt60_s) / room.volume()).sqrt();
    Analysis {
        scores,
        curve,
        stereo_angle_deg,
        distance_diff_m,
        reflections,
        floor_reflections,
        occluded,
        boundaries,
        modes,
        schroeder_hz,
        tips,
    }
}

// ---------------------------------------------------------------------------
// Public API: heatmap
// ---------------------------------------------------------------------------

/// Compute a heatmap at `cells_per_m` resolution (clamped so neither side exceeds 96 cells).
/// Returns `None` if `cancel` was set meanwhile.
pub fn heatmap(layout: &Layout, kind: MapKind, cells_per_m: f64, cancel: &AtomicBool) -> Option<Heatmap> {
    if cancel.load(Ordering::Relaxed) {
        return None;
    }
    let room = safe_room(layout.room);
    let res = if cells_per_m.is_finite() && cells_per_m > 0.0 { cells_per_m } else { 4.0 };
    let nx = ((room.width * res).round() as usize).clamp(4, 96);
    let ny = ((room.length * res).round() as usize).clamp(4, 96);
    let xs: Vec<f64> = (0..nx).map(|i| (i as f64 + 0.5) * room.width / nx as f64).collect();
    let ys: Vec<f64> = (0..ny).map(|j| (j as f64 + 0.5) * room.length / ny as f64).collect();

    match kind {
        MapKind::Seat => heatmap_seat(layout, room, &xs, &ys, cancel),
        MapKind::Speaker { index, mirror } => heatmap_speaker(layout, room, index, mirror, &xs, &ys, cancel),
        MapKind::Frequency { hz } => heatmap_frequency(layout, room, hz, &xs, &ys, cancel),
        MapKind::Clarity => {
            let (values, at_seat) = crate::acoustics::clarity_map(layout, &xs, &ys, cancel)?;
            Some(Heatmap { kind, nx, ny, values, phase: None, best: None, current: Some(at_seat) })
        }
    }
}

/// Where the seat (Seat map) or the speaker (Speaker map) can really go, in closed form: clear
/// of the walls, of the speakers / the seat, and for a mirrored pair off the centre line with
/// the partner inside the room. The map scores everywhere; this only keeps the "best spot" out
/// of places nobody can put it.
#[derive(Clone, Debug, PartialEq)]
pub struct MapMask {
    pub room: RoomDims,
    /// Allowed only this far from every wall, m.
    pub wall_gap_m: f64,
    /// Not allowed within `r` of `(x, y)`: (x, y, r), m.
    pub keep_out: Vec<(f64, f64, f64)>,
    /// Speaker maps with a mirrored partner: (seat, axis). The spot must be 30 cm off the axis
    /// and its mirror image must be in the room too.
    mirror: Option<(Point3, Dir)>,
    /// Blocking objects, kept this far from (`object_gap_m`).
    pub objects: Vec<RoomObject>,
    pub object_gap_m: f64,
    /// Height of the item being placed (to exclude spots where a sloped ceiling is too low), m.
    pub item_z: f64,
    /// Height of the mirrored partner (for speaker maps with `mirror: true`), m.
    pub mirror_z: f64,
    /// Cabinet depth of the placed speaker (0 for the seat), m.
    cabinet_depth_m: f64,
    /// Cabinet depth of the mirrored partner (0 if none), m.
    mirror_depth_m: f64,
    /// Whether the placed speaker is a subwoofer (centered footprint vs. front-baffle reference).
    is_sub: bool,
    /// Seat position, used to orient main speaker cabinets away from the listener for roof clearance.
    seat_pos: Point3,
    pub kind: MapKind,
}

impl MapMask {
    /// The mask for `heatmap(layout, kind, …)`; `None` for frequency maps (no best spot).
    pub fn new(layout: &Layout, kind: MapKind) -> Option<Self> {
        let room = safe_room(layout.room);
        match kind {
            MapKind::Seat => Some(Self {
                room,
                wall_gap_m: 0.3,
                keep_out: layout.speakers.iter().map(|sp| (sp.pos.x, sp.pos.y, 0.6)).collect(),
                mirror: None,
                objects: layout.objects.iter().copied().filter(|o| o.kind.blocks_seat()).collect(),
                object_gap_m: OBJECT_SEAT_GAP_M,
                item_z: layout.seat.z,
                mirror_z: layout.seat.z,
                cabinet_depth_m: 0.0,
                mirror_depth_m: 0.0,
                is_sub: false,
                seat_pos: layout.seat,
                kind,
            }),
            MapKind::Speaker { index, mirror } => {
                let sp = layout.speakers.get(index)?;
                let seat = room.clamp(layout.seat, 0.05);
                let partner = if mirror { layout.mirror_of(index) } else { None };
                let mirror_z = partner.map_or(sp.pos.z, |p| layout.speakers[p].pos.z);
                let mirror_depth_m = partner.map_or(0.0, |p| layout.speakers[p].depth());
                Some(Self {
                    room,
                    wall_gap_m: 0.1,
                    keep_out: vec![(seat.x, seat.y, 0.7)],
                    mirror: partner.map(|_| (layout.seat, layout.mirror_axis())),
                    objects: layout.objects.iter().copied().filter(|o| o.kind.blocks()).collect(),
                    object_gap_m: OBJECT_SPEAKER_GAP_M,
                    item_z: sp.pos.z,
                    mirror_z,
                    cabinet_depth_m: sp.depth(),
                    mirror_depth_m,
                    is_sub: sp.role.is_sub(),
                    seat_pos: seat,
                    kind,
                })
            }
            MapKind::Frequency { .. } | MapKind::Clarity => None,
        }
    }

    /// Signed distance, m, from `(x, y)` to the edge of the allowed region: ≥ 0 inside it.
    pub fn margin(&self, x: f64, y: f64) -> f64 {
        let g = self.wall_gap_m;
        let walls = |x: f64, y: f64| self.room.signed_wall_distance_xy(x, y) - g;
        let headroom = |x: f64, y: f64, z: f64, depth: f64| {
            if self.room.is_flat() {
                return f64::INFINITY;
            }
            let mut h = self.room.ceiling_height_at(x, y) - 0.05 - z;
            if depth > 0.0 {
                if self.is_sub {
                    let r = 0.5 * depth;
                    for (dx, dy) in [(-r, -r), (-r, r), (r, -r), (r, r)] {
                        h = h.min(self.room.ceiling_height_at(x + dx, y + dy) - 0.05 - z);
                    }
                } else if let Some(u) = unit(self.seat_pos.x - x, self.seat_pos.y - y) {
                    h = h.min(self.room.ceiling_height_at(x - u.0 * depth, y - u.1 * depth) - 0.05 - z);
                }
            }
            h
        };
        let objects =
            |x: f64, y: f64| self.objects.iter().fold(f64::INFINITY, |m, o| m.min(o.gap(x, y) - self.object_gap_m));
        let mut m = walls(x, y).min(objects(x, y)).min(headroom(x, y, self.item_z, self.cabinet_depth_m));
        for &(cx, cy, r) in &self.keep_out {
            m = m.min((x - cx).hypot(y - cy) - r);
        }
        if let Some((seat, axis)) = self.mirror {
            let lv = left_of(axis);
            m = m.min(((x - seat.x) * lv.0 + (y - seat.y) * lv.1).abs() - 0.3);
            let p = reflect(seat, axis, Point3::new(x, y, 0.0));
            m = m.min(walls(p.x, p.y)).min(objects(p.x, p.y)).min(headroom(
                p.x,
                p.y,
                self.mirror_z,
                self.mirror_depth_m,
            ));
        }
        m
    }
}

/// Collapse `B[nx][ny][f]` over `ny` at height `y` into `C[nx][f]`.
#[inline]
fn collapse_y(
    b_re: &[f64],
    b_im: &[f64],
    nx_count: usize,
    ny_count: usize,
    cos_y: &[f64],
    c_re: &mut [f64],
    c_im: &mut [f64],
) {
    c_re.fill(0.0);
    c_im.fill(0.0);
    for nx in 0..nx_count {
        let dst_re = &mut c_re[nx * FINE_POINTS..(nx + 1) * FINE_POINTS];
        let dst_im = &mut c_im[nx * FINE_POINTS..(nx + 1) * FINE_POINTS];
        for (ny, &cy) in cos_y[..ny_count].iter().enumerate() {
            let src_off = (nx * ny_count + ny) * FINE_POINTS;
            let src_re = &b_re[src_off..src_off + FINE_POINTS];
            let src_im = &b_im[src_off..src_off + FINE_POINTS];
            for f in 0..FINE_POINTS {
                dst_re[f] += cy * src_re[f];
                dst_im[f] += cy * src_im[f];
            }
        }
    }
}

/// Evaluate `Σ_k w[k] · C[k][f]` into `(p_re, p_im)`.
#[inline]
fn eval_x_complex(
    c_re: &[f64],
    c_im: &[f64],
    nx_count: usize,
    w_x: &[f64],
    p_re: &mut [f64; FINE_POINTS],
    p_im: &mut [f64; FINE_POINTS],
) {
    p_re.fill(0.0);
    p_im.fill(0.0);
    for nx in 0..nx_count {
        let wx = w_x[nx];
        let sr = &c_re[nx * FINE_POINTS..(nx + 1) * FINE_POINTS];
        let si = &c_im[nx * FINE_POINTS..(nx + 1) * FINE_POINTS];
        for f in 0..FINE_POINTS {
            p_re[f] += wx * sr[f];
            p_im[f] += wx * si[f];
        }
    }
}

/// Combine unaligned main and sub complex pressures with relative sub phase shift `-2π f dt`:
/// `|p_main + p_sub · e^{-j 2π f dt}|^2` (identical in power to causal main/sub delay in
/// [`source_factors_at`] for both signs of `dt`).
#[inline]
fn combine_aligned_power(
    m_re: &[f64; FINE_POINTS],
    m_im: &[f64; FINE_POINTS],
    s_re: &[f64; FINE_POINTS],
    s_im: &[f64; FINE_POINTS],
    fine_hz: &[f64; FINE_POINTS],
    align_dt: f64,
    power: &mut [f64; FINE_POINTS],
) {
    let k = -2.0 * PI * align_dt;
    for f in 0..FINE_POINTS {
        let (sin_p, cos_p) = (k * fine_hz[f]).sin_cos();
        let re = m_re[f] + s_re[f] * cos_p - s_im[f] * sin_p;
        let im = m_im[f] + s_re[f] * sin_p + s_im[f] * cos_p;
        power[f] = re * re + im * im;
    }
}

/// Evaluate `|Σ_nx w_x[nx] * C[nx][f]|^2` into `power`.
#[inline]
fn eval_x_power(
    c_re: &[f64],
    c_im: &[f64],
    nx_count: usize,
    w_x: &[f64],
    base_re: Option<&[f64; FINE_POINTS]>,
    base_im: Option<&[f64; FINE_POINTS]>,
    power: &mut [f64; FINE_POINTS],
) {
    let mut p_re = base_re.copied().unwrap_or([0.0; FINE_POINTS]);
    let mut p_im = base_im.copied().unwrap_or([0.0; FINE_POINTS]);
    for nx in 0..nx_count {
        let wx = w_x[nx];
        let sr = &c_re[nx * FINE_POINTS..(nx + 1) * FINE_POINTS];
        let si = &c_im[nx * FINE_POINTS..(nx + 1) * FINE_POINTS];
        for f in 0..FINE_POINTS {
            p_re[f] += wx * sr[f];
            p_im[f] += wx * si[f];
        }
    }
    for f in 0..FINE_POINTS {
        power[f] = p_re[f] * p_re[f] + p_im[f] * p_im[f];
    }
}

fn heatmap_seat(layout: &Layout, room: RoomDims, xs: &[f64], ys: &[f64], cancel: &AtomicBool) -> Option<Heatmap> {
    let nx = xs.len();
    let ny = ys.len();
    let seat = room.clamp(layout.seat, 0.05);
    let grid = BassGrid::new();
    let kernel = RoomKernel::new(room, layout.rt60_s, &grid);

    if cancel.load(Ordering::Relaxed) {
        return None;
    }
    if !kernel.model.is_separable_xy() {
        return heatmap_seat_general(layout, room, seat, &kernel, &grid, xs, ys, cancel);
    }

    let n_modes = kernel.model.modes.len();
    let (b_roles, n_mains, n_subs) = bass_roles(&layout.speakers);
    let both_groups = n_mains > 0 && n_subs > 0;

    // Precompute B[nx][ny][f] = Σ_nz cos(nz π seat.z / H) * A[nx, ny, nz][f].
    // When both mains and subs exist, keep their unaligned spectra separate so each seat cell can
    // apply its own acoustic time-of-flight sub alignment `sub_align_dt`.
    let nx_count = kernel.nx_count;
    let ny_count = kernel.ny_count;
    let mut b_re = vec![0.0; nx_count * ny_count * FINE_POINTS];
    let mut b_im = vec![0.0; nx_count * ny_count * FINE_POINTS];
    let mut bs_re = vec![0.0; if both_groups { nx_count * ny_count * FINE_POINTS } else { 0 }];
    let mut bs_im = vec![0.0; if both_groups { nx_count * ny_count * FINE_POINTS } else { 0 }];

    if !layout.speakers.is_empty() {
        let mut tx = vec![0.0; nx_count];
        let mut ty = vec![0.0; ny_count];
        let mut tz = vec![0.0; kernel.nz_count];
        let mut shp = vec![0.0; n_modes];
        let mut w_main = vec![0.0; n_modes];
        let mut w_sub = vec![0.0; n_modes];
        for (sp, &br) in layout.speakers.iter().zip(&b_roles) {
            let dst = match br {
                BassRole::Main => &mut w_main,
                BassRole::Sub => &mut w_sub,
                BassRole::None => continue,
            };
            kernel.shapes_into(sp.bass_pos(), &mut shp, &mut tx, &mut ty, &mut tz);
            for (d, &s) in dst.iter_mut().zip(&shp) {
                *d += s;
            }
        }
        kernel.model.eval_z_into(seat.z, &mut tz);
        let mut g_main = [Complex64::new(0.0, 0.0); FINE_POINTS];
        let mut g_sub = [Complex64::new(0.0, 0.0); FINE_POINTS];
        for (fi, &f) in grid.fine.iter().enumerate() {
            let (gm, gs) = source_factors_at(f, n_mains, n_subs, layout.crossover_hz, 0.0);
            g_main[fi] = gm;
            g_sub[fi] = gs;
        }
        for (mi, m) in kernel.model.modes.iter().enumerate() {
            let cz = tz[m.n[2] as usize];
            let wm = w_main[mi] * cz;
            let ws = w_sub[mi] * cz;
            if wm == 0.0 && ws == 0.0 {
                continue;
            }
            let off = (m.n[0] as usize * ny_count + m.n[1] as usize) * FINE_POINTS;
            if both_groups {
                let dr = &mut b_re[off..off + FINE_POINTS];
                let di = &mut b_im[off..off + FINE_POINTS];
                let dsr = &mut bs_re[off..off + FINE_POINTS];
                let dsi = &mut bs_im[off..off + FINE_POINTS];
                for fi in 0..FINE_POINTS {
                    let kr = kernel.k_re[fi * n_modes + mi];
                    let ki = kernel.k_im[fi * n_modes + mi];
                    let gm = g_main[fi];
                    let gs = g_sub[fi];
                    let gm_re = wm * gm.re;
                    let gm_im = wm * gm.im;
                    dr[fi] += kr * gm_re - ki * gm_im;
                    di[fi] += kr * gm_im + ki * gm_re;
                    let gs_re = ws * gs.re;
                    let gs_im = ws * gs.im;
                    dsr[fi] += kr * gs_re - ki * gs_im;
                    dsi[fi] += kr * gs_im + ki * gs_re;
                }
            } else {
                let dr = &mut b_re[off..off + FINE_POINTS];
                let di = &mut b_im[off..off + FINE_POINTS];
                for fi in 0..FINE_POINTS {
                    let kr = kernel.k_re[fi * n_modes + mi];
                    let ki = kernel.k_im[fi * n_modes + mi];
                    let gm = g_main[fi];
                    let gs = g_sub[fi];
                    let g_re = wm * gm.re + ws * gs.re;
                    let g_im = wm * gm.im + ws * gs.im;
                    dr[fi] += kr * g_re - ki * g_im;
                    di[fi] += kr * g_im + ki * g_re;
                }
            }
        }
    }

    // Listening-area points sit at offsets from `AREA_OFFS` (multiples of the seat pitch, times 1/√2 when facing a corner) in x and in y, depending
    // on which way a seat at each cell faces (`area_offsets`): tabulate the x cosines once per
    // offset and collapse each row once per offset.
    let b_lo = boundary_lo_hz_for(&layout.speakers, layout.crossover_hz);
    let boundary_pow = boundary_powers(room, &layout.speakers, b_lo);
    let boundary_pow = &boundary_pow;
    let n_area = area_count(layout.area);
    let n_offs = area_offs_needed(n_area);
    let margin_x = 0.05_f64.min(room.width * 0.5);
    let margin_y = 0.05_f64.min(room.length * 0.5);
    let mut cos_xo = vec![vec![0.0; nx * nx_count]; n_offs];
    for (k, table) in cos_xo.iter_mut().enumerate() {
        for (i, &x) in xs.iter().enumerate() {
            let xo = (x + AREA_OFFS[k]).clamp(margin_x, room.width - margin_x);
            kernel.model.eval_x_into(xo, seat.z, &mut table[i * nx_count..(i + 1) * nx_count]);
        }
    }

    let lr = find_lr(&layout.speakers).map(|(li, ri)| (layout.speakers[li].pos, layout.speakers[ri].pos));
    let obstacles = direct_obstacles(room, &layout.objects);
    let obstacles_ref = &obstacles;
    let has_speakers = !layout.speakers.is_empty();
    let eq = layout.eq;

    let n_threads = std::thread::available_parallelism().map_or(1, |n| n.get()).min(ny).max(1);
    let chunk_rows = ny.div_ceil(n_threads);
    let mut values = vec![f64::NAN; nx * ny];

    let b_re_ref = &b_re;
    let b_im_ref = &b_im;
    let bs_re_ref = &bs_re;
    let bs_im_ref = &bs_im;
    let cos_xo_ref = &cos_xo;
    let grid_ref = &grid;
    let model_ref = &kernel.model;

    std::thread::scope(|scope| {
        for (chunk_idx, chunk) in values.chunks_mut(chunk_rows * nx).enumerate() {
            let j_start = chunk_idx * chunk_rows;
            let rows_in_chunk = chunk.len() / nx;
            scope.spawn(move || {
                let mut cos_y = vec![0.0; ny_count];
                let mut c_re = vec![vec![0.0; nx_count * FINE_POINTS]; n_offs];
                let mut c_im = vec![vec![0.0; nx_count * FINE_POINTS]; n_offs];
                let mut cs_re = vec![vec![0.0; if both_groups { nx_count * FINE_POINTS } else { 0 }]; n_offs];
                let mut cs_im = vec![vec![0.0; if both_groups { nx_count * FINE_POINTS } else { 0 }]; n_offs];

                let mut m_re = [0.0; FINE_POINTS];
                let mut m_im = [0.0; FINE_POINTS];
                let mut s_re = [0.0; FINE_POINTS];
                let mut s_im = [0.0; FINE_POINTS];
                let mut pt_pw = [0.0; FINE_POINTS];
                let mut area_pw = [0.0; FINE_POINTS];
                let mut pt_curves = [[0.0; OUT_POINTS]; 5];
                let inv_pts = 1.0 / n_area as f64;

                for local_j in 0..rows_in_chunk {
                    if cancel.load(Ordering::Relaxed) {
                        return;
                    }
                    let j = j_start + local_j;
                    let y = ys[j];
                    let row = &mut chunk[local_j * nx..(local_j + 1) * nx];

                    if has_speakers {
                        for k in 0..n_offs {
                            let yo = (y + AREA_OFFS[k]).clamp(margin_y, room.length - margin_y);
                            model_ref.eval_y_into(yo, seat.z, &mut cos_y);
                            collapse_y(b_re_ref, b_im_ref, nx_count, ny_count, &cos_y, &mut c_re[k], &mut c_im[k]);
                            if both_groups {
                                collapse_y(
                                    bs_re_ref,
                                    bs_im_ref,
                                    nx_count,
                                    ny_count,
                                    &cos_y,
                                    &mut cs_re[k],
                                    &mut cs_im[k],
                                );
                            }
                        }
                    }

                    for (i, &x) in xs.iter().enumerate() {
                        if !has_speakers {
                            row[i] = 0.0;
                            continue;
                        }

                        let cell = Point3::new(x, y, seat.z);
                        let align_dt =
                            if both_groups { sub_align_dt(room.clamp(cell, 0.05), &layout.speakers) } else { 0.0 };
                        let offsets = area_offsets(snap8(listener_facing(cell, &layout.speakers)));
                        area_pw.fill(0.0);
                        for (pi, off) in offsets.iter().take(n_area).enumerate() {
                            let (xi, yi) = (area_off_index(off.0), area_off_index(off.1));
                            let wx = &cos_xo_ref[xi][i * nx_count..(i + 1) * nx_count];
                            if both_groups {
                                eval_x_complex(&c_re[yi], &c_im[yi], nx_count, wx, &mut m_re, &mut m_im);
                                eval_x_complex(&cs_re[yi], &cs_im[yi], nx_count, wx, &mut s_re, &mut s_im);
                                combine_aligned_power(&m_re, &m_im, &s_re, &s_im, &grid_ref.fine, align_dt, &mut pt_pw);
                            } else {
                                eval_x_power(&c_re[yi], &c_im[yi], nx_count, wx, None, None, &mut pt_pw);
                            }
                            for f in 0..FINE_POINTS {
                                area_pw[f] += pt_pw[f] * inv_pts;
                            }
                            if n_area > 1 {
                                pt_curves[pi] = smooth_sixth_oct(&pt_pw);
                            }
                        }

                        let (bass_01, _, consistency_01, _) =
                            score_from_powers(&area_pw, &pt_curves[..n_area], eq, grid_ref);
                        let image_01 = lr.map(|(lp, rp)| image_from_lr(room, cell, lp, rp, obstacles_ref).0);
                        let los_01 =
                            direct_los_factor(room, cell, &layout.speakers, |k| layout.speakers[k].pos, obstacles_ref);
                        let boundary_01 = eval_boundary_cached(boundary_pow, cell);
                        row[i] = combine_overall(bass_01, consistency_01, image_01, boundary_01, los_01) / 100.0;
                    }
                }
            });
        }
    });

    if cancel.load(Ordering::Relaxed) {
        return None;
    }

    let mask = MapMask::new(layout, MapKind::Seat);
    let best = find_best_cell(&values, xs, ys, None, |x, y| mask.as_ref().is_none_or(|m| m.margin(x, y) >= 0.0));
    let current = Some(eval_overall_with_kernel(layout, &kernel, &grid) / 100.0);
    Some(Heatmap { kind: MapKind::Seat, nx, ny, values, phase: None, best, current })
}

/// Parallel Seat heatmap for non-separable 2D-FEM / 3D modal rooms (L/U footprints and DoubleGable).
#[allow(clippy::too_many_arguments)]
fn heatmap_seat_general(
    layout: &Layout,
    room: RoomDims,
    seat: Point3,
    kernel: &RoomKernel,
    grid: &BassGrid,
    xs: &[f64],
    ys: &[f64],
    cancel: &AtomicBool,
) -> Option<Heatmap> {
    let nx = xs.len();
    let ny = ys.len();
    let n_modes = kernel.model.modes.len();
    let (b_roles, n_mains, n_subs) = bass_roles(&layout.speakers);
    let both_groups = n_mains > 0 && n_subs > 0;
    let has_speakers = !layout.speakers.is_empty();

    let f2d_count = kernel.model.floor2d_count();
    let use_f2d = f2d_count > 0;
    let n_basis = if use_f2d { f2d_count } else { n_modes };

    // Precompute B[basis_idx][f] (with z already collapsed when Floor2D).
    let mut b_re = vec![0.0; n_basis * FINE_POINTS];
    let mut b_im = vec![0.0; n_basis * FINE_POINTS];
    let mut bs_re = vec![0.0; if both_groups { n_basis * FINE_POINTS } else { 0 }];
    let mut bs_im = vec![0.0; if both_groups { n_basis * FINE_POINTS } else { 0 }];
    if has_speakers {
        let mut shp = vec![0.0; n_modes];
        let mut w_main = vec![0.0; n_modes];
        let mut w_sub = vec![0.0; n_modes];
        for (sp, &br) in layout.speakers.iter().zip(&b_roles) {
            let dst = match br {
                BassRole::Main => &mut w_main,
                BassRole::Sub => &mut w_sub,
                BassRole::None => continue,
            };
            kernel.model.shapes_into(&sp.bass_pos(), &mut shp);
            for (d, &s) in dst.iter_mut().zip(&shp) {
                *d += s;
            }
        }
        let mut tz = vec![0.0; kernel.nz_count];
        kernel.model.eval_z_into(seat.z, &mut tz);
        let mut g_main = [Complex64::new(0.0, 0.0); FINE_POINTS];
        let mut g_sub = [Complex64::new(0.0, 0.0); FINE_POINTS];
        for (fi, &f) in grid.fine.iter().enumerate() {
            let (gm, gs) = source_factors_at(f, n_mains, n_subs, layout.crossover_hz, 0.0);
            g_main[fi] = gm;
            g_sub[fi] = gs;
        }
        for (mi, m) in kernel.model.modes.iter().enumerate() {
            let cz = if use_f2d { tz[m.n[2] as usize] } else { 1.0 };
            let wm = w_main[mi] * cz;
            let ws = w_sub[mi] * cz;
            if wm == 0.0 && ws == 0.0 {
                continue;
            }
            let bi = if use_f2d { m.n[0] as usize } else { mi };
            if both_groups {
                let dr = &mut b_re[bi * FINE_POINTS..(bi + 1) * FINE_POINTS];
                let di = &mut b_im[bi * FINE_POINTS..(bi + 1) * FINE_POINTS];
                let dsr = &mut bs_re[bi * FINE_POINTS..(bi + 1) * FINE_POINTS];
                let dsi = &mut bs_im[bi * FINE_POINTS..(bi + 1) * FINE_POINTS];
                for fi in 0..FINE_POINTS {
                    let kr = kernel.k_re[fi * n_modes + mi];
                    let ki = kernel.k_im[fi * n_modes + mi];
                    let gm = g_main[fi];
                    let gs = g_sub[fi];
                    let gm_re = wm * gm.re;
                    let gm_im = wm * gm.im;
                    dr[fi] += kr * gm_re - ki * gm_im;
                    di[fi] += kr * gm_im + ki * gm_re;
                    let gs_re = ws * gs.re;
                    let gs_im = ws * gs.im;
                    dsr[fi] += kr * gs_re - ki * gs_im;
                    dsi[fi] += kr * gs_im + ki * gs_re;
                }
            } else {
                let dr = &mut b_re[bi * FINE_POINTS..(bi + 1) * FINE_POINTS];
                let di = &mut b_im[bi * FINE_POINTS..(bi + 1) * FINE_POINTS];
                for fi in 0..FINE_POINTS {
                    let kr = kernel.k_re[fi * n_modes + mi];
                    let ki = kernel.k_im[fi * n_modes + mi];
                    let gm = g_main[fi];
                    let gs = g_sub[fi];
                    let g_re = wm * gm.re + ws * gs.re;
                    let g_im = wm * gm.im + ws * gs.im;
                    dr[fi] += kr * g_re - ki * g_im;
                    di[fi] += kr * g_im + ki * g_re;
                }
            }
        }
    }

    let b_lo = boundary_lo_hz_for(&layout.speakers, layout.crossover_hz);
    let boundary_pow = boundary_powers(room, &layout.speakers, b_lo);
    let n_area = area_count(layout.area);
    let lr = find_lr(&layout.speakers).map(|(li, ri)| (layout.speakers[li].pos, layout.speakers[ri].pos));
    let obstacles = direct_obstacles(room, &layout.objects);
    let obstacles_ref = &obstacles;
    let eq = layout.eq;

    let n_threads = std::thread::available_parallelism().map_or(1, |n| n.get()).min(ny).max(1);
    let chunk_rows = ny.div_ceil(n_threads);
    let mut values = vec![f64::NAN; nx * ny];

    let b_re_ref = &b_re;
    let b_im_ref = &b_im;
    let bs_re_ref = &bs_re;
    let bs_im_ref = &bs_im;
    let model_ref = &kernel.model;
    let boundary_ref = &boundary_pow;

    std::thread::scope(|scope| {
        for (chunk_idx, chunk) in values.chunks_mut(chunk_rows * nx).enumerate() {
            let j_start = chunk_idx * chunk_rows;
            let rows_in_chunk = chunk.len() / nx;
            scope.spawn(move || {
                let mut basis_buf = vec![0.0; n_basis];
                let mut m_re = [0.0; FINE_POINTS];
                let mut m_im = [0.0; FINE_POINTS];
                let mut s_re = [0.0; FINE_POINTS];
                let mut s_im = [0.0; FINE_POINTS];
                let mut pt_pw = [0.0; FINE_POINTS];
                let mut area_pw = [0.0; FINE_POINTS];
                let mut pt_curves = [[0.0; OUT_POINTS]; 5];
                let inv_pts = 1.0 / n_area as f64;

                for local_j in 0..rows_in_chunk {
                    if cancel.load(Ordering::Relaxed) {
                        return;
                    }
                    let y = ys[j_start + local_j];
                    let row = &mut chunk[local_j * nx..(local_j + 1) * nx];
                    for (i, &x) in xs.iter().enumerate() {
                        if !room.contains_xy(x, y) {
                            continue;
                        }
                        if !has_speakers {
                            row[i] = 0.0;
                            continue;
                        }
                        let cell = Point3::new(x, y, seat.z.min((room.ceiling_height_at(x, y) - 0.05).max(0.05)));
                        let (pts_arr, np) =
                            listening_points(room, cell, layout.area, snap8(listener_facing(cell, &layout.speakers)));
                        let align_dt = if both_groups { sub_align_dt(pts_arr[0], &layout.speakers) } else { 0.0 };
                        area_pw.fill(0.0);
                        for (pi, &pt) in pts_arr.iter().take(np).enumerate() {
                            if use_f2d {
                                model_ref.eval_floor2d_into(pt.x, pt.y, &mut basis_buf);
                            } else {
                                model_ref.shapes_into(&pt, &mut basis_buf);
                            }
                            if both_groups {
                                eval_x_complex(b_re_ref, b_im_ref, n_basis, &basis_buf, &mut m_re, &mut m_im);
                                eval_x_complex(bs_re_ref, bs_im_ref, n_basis, &basis_buf, &mut s_re, &mut s_im);
                                combine_aligned_power(&m_re, &m_im, &s_re, &s_im, &grid.fine, align_dt, &mut pt_pw);
                            } else {
                                eval_x_power(b_re_ref, b_im_ref, n_basis, &basis_buf, None, None, &mut pt_pw);
                            }
                            for f in 0..FINE_POINTS {
                                area_pw[f] += pt_pw[f] * inv_pts;
                            }
                            if np > 1 {
                                pt_curves[pi] = smooth_sixth_oct(&pt_pw);
                            }
                        }
                        let (bass_01, _, consistency_01, _) = score_from_powers(&area_pw, &pt_curves[..np], eq, grid);
                        let image_01 = lr.map(|(lp, rp)| image_from_lr(room, cell, lp, rp, obstacles_ref).0);
                        let los_01 =
                            direct_los_factor(room, cell, &layout.speakers, |k| layout.speakers[k].pos, obstacles_ref);
                        let boundary_01 = eval_boundary_cached(boundary_ref, cell);
                        row[i] = combine_overall(bass_01, consistency_01, image_01, boundary_01, los_01) / 100.0;
                    }
                }
            });
        }
    });

    if cancel.load(Ordering::Relaxed) {
        return None;
    }
    let mask = MapMask::new(layout, MapKind::Seat);
    let best = find_best_cell(&values, xs, ys, None, |x, y| mask.as_ref().is_none_or(|m| m.margin(x, y) >= 0.0));
    let current = Some(eval_overall_with_kernel(layout, kernel, grid) / 100.0);
    Some(Heatmap { kind: MapKind::Seat, nx, ny, values, phase: None, best, current })
}

/// How the mirrored partner's position depends on the map cell, for a separable evaluation.
#[derive(Clone, Copy, PartialEq, Eq)]
enum MirrorGeom {
    /// Axis along y: partner x from the column, y = the row's y.
    Columns,
    /// Axis along x: partner x = the column's x, y from the row.
    Rows,
    /// Diagonal axis: partner x from the row, partner y from the column.
    Diagonal,
}

/// Collapse `B[nx][ny][f]` over `nx` with weights `cos_x` into `D[ny][f]`.
#[inline]
fn collapse_x(
    b_re: &[f64],
    b_im: &[f64],
    nx_count: usize,
    ny_count: usize,
    cos_x: &[f64],
    d_re: &mut [f64],
    d_im: &mut [f64],
) {
    d_re.fill(0.0);
    d_im.fill(0.0);
    for (kx, &cx) in cos_x[..nx_count].iter().enumerate() {
        for ky in 0..ny_count {
            let src_off = (kx * ny_count + ky) * FINE_POINTS;
            let src_re = &b_re[src_off..src_off + FINE_POINTS];
            let src_im = &b_im[src_off..src_off + FINE_POINTS];
            let dst_re = &mut d_re[ky * FINE_POINTS..(ky + 1) * FINE_POINTS];
            let dst_im = &mut d_im[ky * FINE_POINTS..(ky + 1) * FINE_POINTS];
            for f in 0..FINE_POINTS {
                dst_re[f] += cx * src_re[f];
                dst_im[f] += cx * src_im[f];
            }
        }
    }
}

/// `p += Σ_k w[k] · C[k][f]`.
#[inline]
fn add_weighted(c_re: &[f64], c_im: &[f64], w: &[f64], p_re: &mut [f64; FINE_POINTS], p_im: &mut [f64; FINE_POINTS]) {
    for (k, &wk) in w.iter().enumerate() {
        let sr = &c_re[k * FINE_POINTS..(k + 1) * FINE_POINTS];
        let si = &c_im[k * FINE_POINTS..(k + 1) * FINE_POINTS];
        for f in 0..FINE_POINTS {
            p_re[f] += wk * sr[f];
            p_im[f] += wk * si[f];
        }
    }
}

fn heatmap_speaker(
    layout: &Layout,
    room: RoomDims,
    index: usize,
    mirror: bool,
    xs: &[f64],
    ys: &[f64],
    cancel: &AtomicBool,
) -> Option<Heatmap> {
    let nx = xs.len();
    let ny = ys.len();
    let kind = MapKind::Speaker { index, mirror };
    let Some(&sp) = layout.speakers.get(index) else {
        return Some(Heatmap { kind, nx, ny, values: vec![f64::NAN; nx * ny], phase: None, best: None, current: None });
    };

    let seat = room.clamp(layout.seat, 0.05);
    let partner = if mirror { layout.mirror_of(index) } else { None };
    let mir_sp = partner.map(|p| layout.speakers[p]);
    // The pair mirrors about the layout's mirror axis, as a mirrored drag does.
    let maxis = layout.mirror_axis();
    let mlv = left_of(maxis);
    let mseat = layout.seat;
    let geom = if maxis.0 == 0.0 {
        MirrorGeom::Columns
    } else if maxis.1 == 0.0 {
        MirrorGeom::Rows
    } else {
        MirrorGeom::Diagonal
    };
    let mz = mir_sp.map_or(sp.pos.z, |m| m.pos.z);
    let partner_at = |x: f64, y: f64| reflect(mseat, maxis, Point3::new(x, y, mz));

    let grid = BassGrid::new();
    let kernel = RoomKernel::new(room, layout.rt60_s, &grid);
    if cancel.load(Ordering::Relaxed) {
        return None;
    }
    if !kernel.model.is_separable_xy() {
        return heatmap_speaker_general(layout, room, index, mirror, &kernel, &grid, xs, ys, cancel);
    }

    let n_modes = kernel.model.modes.len();
    let nx_count = kernel.nx_count;
    let ny_count = kernel.ny_count;
    let (b_roles, n_mains, n_subs) = bass_roles(&layout.speakers);
    let sp_bass = b_roles[index];
    let mir_bass = partner.map_or(BassRole::None, |p| b_roles[p]);
    let both_groups = n_mains > 0 && n_subs > 0;

    let mut g_main = [Complex64::new(0.0, 0.0); FINE_POINTS];
    let mut g_sub = [Complex64::new(0.0, 0.0); FINE_POINTS];
    let g_zero = [Complex64::new(0.0, 0.0); FINE_POINTS];
    for (fi, &f) in grid.fine.iter().enumerate() {
        let (gm, gs) = source_factors_at(f, n_mains, n_subs, layout.crossover_hz, 0.0);
        g_main[fi] = gm;
        g_sub[fi] = gs;
    }
    let g_sp = match sp_bass {
        BassRole::Main => &g_main,
        BassRole::Sub => &g_sub,
        BassRole::None => &g_zero,
    };

    // Which way the seat faces with the speaker (and partner) at each cell: the listening area
    // turns with it, so cells are evaluated in groups of equal orientation (`snap8` index mod 4:
    // the 3- and 5-seat areas look the same turned by 180°). Every cell is scored, also where
    // the speaker can't really go (`MapMask`): it shows there as it would sound.
    let mut class = vec![u8::MAX; nx * ny];
    for (j, &y) in ys.iter().enumerate() {
        for (i, &x) in xs.iter().enumerate() {
            let p_new = Point3::new(x, y, sp.pos.z);
            let p_mir = partner_at(x, y);
            let face = listener_facing_by(seat, &layout.speakers, |k| {
                if k == index {
                    p_new
                } else if Some(k) == partner {
                    p_mir
                } else {
                    layout.speakers[k].pos
                }
            });
            class[j * nx + i] = (snap8_index(face) % 4) as u8;
        }
    }

    // Fixed parts of boundary and image scores.
    let b_lo = boundary_lo_hz_for(&layout.speakers, layout.crossover_hz);
    let mut fixed_bq_sum = 0.0;
    let mut total_non_sub = 0usize;
    for (idx, s) in layout.speakers.iter().enumerate() {
        if !s.role.is_sub() {
            total_non_sub += 1;
            if idx != index && Some(idx) != partner {
                fixed_bq_sum += speaker_boundary_q(room, s.pos, s.bass_z(), seat, b_lo);
            }
        }
    }
    let lr_idx = find_lr(&layout.speakers);
    let obstacles = direct_obstacles(room, &layout.objects);
    let obstacles_ref = &obstacles;
    let eq = layout.eq;
    let same_mir = mir_sp.is_some_and(|m| (m.bass_z() - sp.bass_z()).abs() < 1e-9 && mir_bass == sp_bass);

    let sp_bass_z = sp.bass_z();
    let mir_bass_z = mir_sp.map_or(sp_bass_z, |m| m.bass_z());
    // Column tables: basis values of the cell's x, and of the partner's x (or y on a diagonal axis).
    let mut cos_x = vec![0.0; nx * nx_count];
    for (i, &x) in xs.iter().enumerate() {
        kernel.model.eval_x_into(x, sp_bass_z, &mut cos_x[i * nx_count..(i + 1) * nx_count]);
    }
    let mir_col_count = if geom == MirrorGeom::Diagonal { ny_count } else { nx_count };
    let mut cos_mcol = vec![0.0; if partner.is_some() { nx * mir_col_count } else { 0 }];
    if partner.is_some() {
        let y0 = mseat.y;
        for (i, &x) in xs.iter().enumerate() {
            let pm = partner_at(x, y0);
            let dst = &mut cos_mcol[i * mir_col_count..(i + 1) * mir_col_count];
            match geom {
                MirrorGeom::Columns => kernel.model.eval_x_into(pm.x, mir_bass_z, dst),
                MirrorGeom::Rows if same_mir => dst.copy_from_slice(&cos_x[i * nx_count..(i + 1) * nx_count]),
                MirrorGeom::Rows => kernel.model.eval_x_into(x, mir_bass_z, dst),
                MirrorGeom::Diagonal => kernel.model.eval_y_into(pm.y, mir_bass_z, dst),
            }
        }
    }

    // Partner at the cell's own row with the same response: one collapse serves both, weighted
    // by the sum of the two column tables.
    let shared_rows = partner.is_some() && same_mir && geom == MirrorGeom::Columns;
    let mut cos_sum = vec![0.0; if shared_rows { nx * nx_count } else { 0 }];
    for (k, v) in cos_sum.iter_mut().enumerate() {
        *v = cos_x[k] + cos_mcol[k];
    }

    let n_threads = std::thread::available_parallelism().map_or(1, |n| n.get()).min(ny).max(1);
    let chunk_rows = ny.div_ceil(n_threads);
    let mut values = vec![f64::NAN; nx * ny];

    for cls in 0..4u8 {
        if !class.contains(&cls) {
            continue;
        }
        if cancel.load(Ordering::Relaxed) {
            return None;
        }
        let (pts_arr, n_pts) = listening_points(room, seat, layout.area, DIRS8[cls as usize]);
        let pts = &pts_arr[..n_pts];

        // Mode shapes of each receiver point and of the fixed speakers.
        let mut tx = vec![0.0; nx_count];
        let mut ty = vec![0.0; ny_count];
        let mut tz = vec![0.0; kernel.nz_count];
        let mut shp = vec![0.0; n_modes];

        let mut rcv_shapes = vec![vec![0.0; n_modes]; n_pts];
        for (pi, &pt) in pts.iter().enumerate() {
            kernel.shapes_into(pt, &mut rcv_shapes[pi], &mut tx, &mut ty, &mut tz);
        }

        let mut w_fixed_main = vec![0.0; n_modes];
        let mut w_fixed_sub = vec![0.0; n_modes];
        let mut has_fixed_main = false;
        let mut has_fixed_sub = false;
        for (idx, s) in layout.speakers.iter().enumerate() {
            if idx == index || Some(idx) == partner {
                continue;
            }
            match b_roles[idx] {
                BassRole::Sub => {
                    has_fixed_sub = true;
                    kernel.shapes_into(s.bass_pos(), &mut shp, &mut tx, &mut ty, &mut tz);
                    for (d, &v) in w_fixed_sub.iter_mut().zip(&shp) {
                        *d += v;
                    }
                }
                BassRole::Main => {
                    has_fixed_main = true;
                    kernel.shapes_into(s.bass_pos(), &mut shp, &mut tx, &mut ty, &mut tz);
                    for (d, &v) in w_fixed_main.iter_mut().zip(&shp) {
                        *d += v;
                    }
                }
                BassRole::None => {}
            }
        }

        // Fixed speakers' complex pressure at each receiver point (mains and subs kept separate so
        // each cell can apply its exact acoustic sub time alignment `sub_align_dt_by`).
        let mut fixed_main_re = [[0.0; FINE_POINTS]; 5];
        let mut fixed_main_im = [[0.0; FINE_POINTS]; 5];
        let mut fixed_sub_re = [[0.0; FINE_POINTS]; 5];
        let mut fixed_sub_im = [[0.0; FINE_POINTS]; 5];
        if has_fixed_main || has_fixed_sub {
            for pi in 0..n_pts {
                let rcv = &rcv_shapes[pi];
                for fi in 0..FINE_POINTS {
                    let kr = &kernel.k_re[fi * n_modes..(fi + 1) * n_modes];
                    let ki = &kernel.k_im[fi * n_modes..(fi + 1) * n_modes];
                    if has_fixed_main {
                        let (mut hm_re, mut hm_im) = (0.0, 0.0);
                        for m in 0..n_modes {
                            let c = rcv[m] * w_fixed_main[m];
                            hm_re += c * kr[m];
                            hm_im += c * ki[m];
                        }
                        let gm = g_main[fi];
                        fixed_main_re[pi][fi] = hm_re * gm.re - hm_im * gm.im;
                        fixed_main_im[pi][fi] = hm_re * gm.im + hm_im * gm.re;
                    }
                    if has_fixed_sub {
                        let (mut hs_re, mut hs_im) = (0.0, 0.0);
                        for m in 0..n_modes {
                            let c = rcv[m] * w_fixed_sub[m];
                            hs_re += c * kr[m];
                            hs_im += c * ki[m];
                        }
                        let gs = g_sub[fi];
                        fixed_sub_re[pi][fi] = hs_re * gs.re - hs_im * gs.im;
                        fixed_sub_im[pi][fi] = hs_re * gs.im + hs_im * gs.re;
                    }
                }
            }
        }

        // B[pi][nx][ny][f] for a source at height z through filter g_filt.
        let xy_f = nx_count * ny_count * FINE_POINTS;
        let build_b = |z: f64, g_filt: &[Complex64; FINE_POINTS]| -> (Vec<f64>, Vec<f64>) {
            let mut tz_loc = vec![0.0; kernel.nz_count];
            kernel.model.eval_z_into(z, &mut tz_loc);
            let mut b_re = vec![0.0; n_pts * xy_f];
            let mut b_im = vec![0.0; n_pts * xy_f];
            for (pi, rcv) in rcv_shapes.iter().enumerate() {
                let base = pi * xy_f;
                for (mi, m) in kernel.model.modes.iter().enumerate() {
                    let wr = rcv[mi] * tz_loc[m.n[2] as usize];
                    if wr == 0.0 {
                        continue;
                    }
                    let off = base + (m.n[0] as usize * ny_count + m.n[1] as usize) * FINE_POINTS;
                    let dr = &mut b_re[off..off + FINE_POINTS];
                    let di = &mut b_im[off..off + FINE_POINTS];
                    for fi in 0..FINE_POINTS {
                        let kr = kernel.k_re[fi * n_modes + mi] * wr;
                        let ki = kernel.k_im[fi * n_modes + mi] * wr;
                        let g = g_filt[fi];
                        dr[fi] += kr * g.re - ki * g.im;
                        di[fi] += kr * g.im + ki * g.re;
                    }
                }
            }
            (b_re, b_im)
        };

        let (b_sp_re, b_sp_im) = build_b(sp.bass_z(), g_sp);
        let b_mir = match mir_sp {
            Some(m) if !same_mir => {
                let gm = match mir_bass {
                    BassRole::Main => &g_main,
                    BassRole::Sub => &g_sub,
                    BassRole::None => &g_zero,
                };
                Some(build_b(m.bass_z(), gm))
            }
            _ => None,
        };
        let (b_mir_re, b_mir_im): (&[f64], &[f64]) =
            b_mir.as_ref().map_or((&b_sp_re, &b_sp_im), |(r, i)| (r.as_slice(), i.as_slice()));

        let b_sp_re_ref = &b_sp_re;
        let b_sp_im_ref = &b_sp_im;
        let cos_x_ref = &cos_x;
        let cos_mcol_ref = &cos_mcol;
        let cos_sum_ref = &cos_sum;
        let class_ref = &class;
        let grid_ref = &grid;
        let fixed_main_re_ref = &fixed_main_re;
        let fixed_main_im_ref = &fixed_main_im;
        let fixed_sub_re_ref = &fixed_sub_re;
        let fixed_sub_im_ref = &fixed_sub_im;
        let partner_at_ref = &partner_at;
        let model_ref = &kernel.model;

        std::thread::scope(|scope| {
            for (chunk_idx, chunk) in values.chunks_mut(chunk_rows * nx).enumerate() {
                let j_start = chunk_idx * chunk_rows;
                let rows_in_chunk = chunk.len() / nx;
                scope.spawn(move || {
                    let mut cos_y = vec![0.0; ny_count];
                    let mut cos_row = vec![0.0; nx_count.max(ny_count)];
                    let nx_f = nx_count * FINE_POINTS;
                    let mir_f = mir_col_count * FINE_POINTS;
                    let mut c_sp_re = vec![0.0; n_pts * nx_f];
                    let mut c_sp_im = vec![0.0; n_pts * nx_f];
                    let mut c_mir_re = vec![0.0; if partner.is_some() { n_pts * mir_f } else { 0 }];
                    let mut c_mir_im = vec![0.0; if partner.is_some() { n_pts * mir_f } else { 0 }];

                    let mut pt_pw = [0.0; FINE_POINTS];
                    let mut area_pw = [0.0; FINE_POINTS];
                    let mut pt_curves = [[0.0; OUT_POINTS]; 5];
                    let inv_pts = 1.0 / n_pts as f64;

                    for local_j in 0..rows_in_chunk {
                        if cancel.load(Ordering::Relaxed) {
                            return;
                        }
                        let j = j_start + local_j;
                        let y = ys[j];
                        let row = &mut chunk[local_j * nx..(local_j + 1) * nx];
                        let row_class = &class_ref[j * nx..(j + 1) * nx];
                        if !row_class.contains(&cls) {
                            continue;
                        }

                        model_ref.eval_y_into(y, sp_bass_z, &mut cos_y);
                        for pi in 0..n_pts {
                            collapse_y(
                                &b_sp_re_ref[pi * xy_f..(pi + 1) * xy_f],
                                &b_sp_im_ref[pi * xy_f..(pi + 1) * xy_f],
                                nx_count,
                                ny_count,
                                &cos_y,
                                &mut c_sp_re[pi * nx_f..(pi + 1) * nx_f],
                                &mut c_sp_im[pi * nx_f..(pi + 1) * nx_f],
                            );
                        }
                        if partner.is_some() && !shared_rows {
                            // The row fixes the partner's y (axis along x or y) or its x (diagonal).
                            let pm = partner_at_ref(mseat.x, y);
                            match geom {
                                MirrorGeom::Columns => model_ref.eval_y_into(y, mir_bass_z, &mut cos_row),
                                MirrorGeom::Rows => model_ref.eval_y_into(pm.y, mir_bass_z, &mut cos_row),
                                MirrorGeom::Diagonal => model_ref.eval_x_into(pm.x, mir_bass_z, &mut cos_row),
                            }
                            for pi in 0..n_pts {
                                let src_re = &b_mir_re[pi * xy_f..(pi + 1) * xy_f];
                                let src_im = &b_mir_im[pi * xy_f..(pi + 1) * xy_f];
                                let dst_re = &mut c_mir_re[pi * mir_f..(pi + 1) * mir_f];
                                let dst_im = &mut c_mir_im[pi * mir_f..(pi + 1) * mir_f];
                                if geom == MirrorGeom::Diagonal {
                                    collapse_x(src_re, src_im, nx_count, ny_count, &cos_row, dst_re, dst_im);
                                } else {
                                    collapse_y(src_re, src_im, nx_count, ny_count, &cos_row, dst_re, dst_im);
                                }
                            }
                        }

                        for (i, &x) in xs.iter().enumerate() {
                            if row_class[i] != cls {
                                continue;
                            }

                            let p_new = Point3::new(x, y, sp.pos.z);
                            let p_mir = mir_sp.map(|_| partner_at_ref(x, y));
                            let align_dt = if both_groups {
                                let p_new_bass = Point3::new(x, y, sp_bass_z);
                                let p_mir_bass = p_mir.map(|pm| Point3::new(pm.x, pm.y, mir_bass_z));
                                sub_align_dt_by(seat, &layout.speakers, |idx| {
                                    if idx == index {
                                        p_new_bass
                                    } else if Some(idx) == partner {
                                        p_mir_bass.unwrap()
                                    } else {
                                        layout.speakers[idx].bass_pos()
                                    }
                                })
                            } else {
                                0.0
                            };

                            area_pw.fill(0.0);
                            let wx = &cos_x_ref[i * nx_count..(i + 1) * nx_count];
                            for pi in 0..n_pts {
                                if both_groups {
                                    let mut m_re = fixed_main_re_ref[pi];
                                    let mut m_im = fixed_main_im_ref[pi];
                                    let mut s_re = fixed_sub_re_ref[pi];
                                    let mut s_im = fixed_sub_im_ref[pi];
                                    if sp_bass != BassRole::None {
                                        let (dst_re, dst_im) = if sp_bass == BassRole::Sub {
                                            (&mut s_re, &mut s_im)
                                        } else {
                                            (&mut m_re, &mut m_im)
                                        };
                                        add_weighted(
                                            &c_sp_re[pi * nx_f..(pi + 1) * nx_f],
                                            &c_sp_im[pi * nx_f..(pi + 1) * nx_f],
                                            if shared_rows {
                                                &cos_sum_ref[i * nx_count..(i + 1) * nx_count]
                                            } else {
                                                wx
                                            },
                                            dst_re,
                                            dst_im,
                                        );
                                    }
                                    if mir_sp.is_some() && !shared_rows && mir_bass != BassRole::None {
                                        let (md_re, md_im) = if mir_bass == BassRole::Sub {
                                            (&mut s_re, &mut s_im)
                                        } else {
                                            (&mut m_re, &mut m_im)
                                        };
                                        add_weighted(
                                            &c_mir_re[pi * mir_f..(pi + 1) * mir_f],
                                            &c_mir_im[pi * mir_f..(pi + 1) * mir_f],
                                            &cos_mcol_ref[i * mir_col_count..(i + 1) * mir_col_count],
                                            md_re,
                                            md_im,
                                        );
                                    }
                                    combine_aligned_power(
                                        &m_re,
                                        &m_im,
                                        &s_re,
                                        &s_im,
                                        &grid_ref.fine,
                                        align_dt,
                                        &mut pt_pw,
                                    );
                                } else {
                                    let mut p_re =
                                        if n_mains > 0 { fixed_main_re_ref[pi] } else { fixed_sub_re_ref[pi] };
                                    let mut p_im =
                                        if n_mains > 0 { fixed_main_im_ref[pi] } else { fixed_sub_im_ref[pi] };
                                    if sp_bass != BassRole::None {
                                        add_weighted(
                                            &c_sp_re[pi * nx_f..(pi + 1) * nx_f],
                                            &c_sp_im[pi * nx_f..(pi + 1) * nx_f],
                                            if shared_rows {
                                                &cos_sum_ref[i * nx_count..(i + 1) * nx_count]
                                            } else {
                                                wx
                                            },
                                            &mut p_re,
                                            &mut p_im,
                                        );
                                    }
                                    if partner.is_some() && !shared_rows && mir_bass != BassRole::None {
                                        add_weighted(
                                            &c_mir_re[pi * mir_f..(pi + 1) * mir_f],
                                            &c_mir_im[pi * mir_f..(pi + 1) * mir_f],
                                            &cos_mcol_ref[i * mir_col_count..(i + 1) * mir_col_count],
                                            &mut p_re,
                                            &mut p_im,
                                        );
                                    }
                                    for f in 0..FINE_POINTS {
                                        pt_pw[f] = p_re[f] * p_re[f] + p_im[f] * p_im[f];
                                    }
                                }
                                for f in 0..FINE_POINTS {
                                    area_pw[f] += pt_pw[f] * inv_pts;
                                }
                                if n_pts > 1 {
                                    pt_curves[pi] = smooth_sixth_oct(&pt_pw);
                                }
                            }

                            let (bass_01, _, consistency_01, _) =
                                score_from_powers(&area_pw, &pt_curves[..n_pts], eq, grid_ref);

                            let pos_of = |idx: usize| -> Point3 {
                                if idx == index {
                                    p_new
                                } else if Some(idx) == partner {
                                    p_mir.unwrap()
                                } else {
                                    layout.speakers[idx].pos
                                }
                            };

                            let image_01 = lr_idx
                                .map(|(li, ri)| image_from_lr(room, seat, pos_of(li), pos_of(ri), obstacles_ref).0);
                            let los_01 = direct_los_factor(room, seat, &layout.speakers, pos_of, obstacles_ref);

                            let boundary_01 = if total_non_sub > 0 {
                                let mut bsum = fixed_bq_sum;
                                if !sp.role.is_sub() {
                                    bsum += speaker_boundary_q(room, p_new, sp.bass_z(), seat, b_lo);
                                }
                                if let (Some(m), Some(pm)) = (mir_sp, p_mir) {
                                    if !m.role.is_sub() {
                                        bsum += speaker_boundary_q(room, pm, m.bass_z(), seat, b_lo);
                                    }
                                }
                                Some(bsum / total_non_sub as f64)
                            } else {
                                None
                            };

                            // A partner pushed out of the room can't follow: fade the spot out.
                            let fits = p_mir.map_or(1.0, |pm| {
                                let out = (-pm.x).max(pm.x - room.width).max(-pm.y).max(pm.y - room.length);
                                ramp(out, 0.0, 0.5)
                            });
                            row[i] =
                                combine_overall(bass_01, consistency_01, image_01, boundary_01, los_01) / 100.0 * fits;
                        }
                    }
                });
            }
        });
    }

    if cancel.load(Ordering::Relaxed) {
        return None;
    }

    // Ties go to the right-hand speaker's side for a mirrored right speaker.
    let prefer = (partner.is_some() && is_right_side(sp.role)).then_some((-mlv.0, -mlv.1));
    let mask = MapMask::new(layout, kind);
    let best = find_best_cell(&values, xs, ys, prefer, |x, y| mask.as_ref().is_none_or(|m| m.margin(x, y) >= 0.0));
    let current = Some(eval_overall_with_kernel(layout, &kernel, &grid) / 100.0);
    Some(Heatmap { kind, nx, ny, values, phase: None, best, current })
}

/// Parallel Speaker heatmap for non-separable 2D-FEM / 3D modal rooms (L/U footprints and DoubleGable).
#[allow(clippy::too_many_arguments)]
fn heatmap_speaker_general(
    layout: &Layout,
    room: RoomDims,
    index: usize,
    mirror: bool,
    kernel: &RoomKernel,
    grid: &BassGrid,
    xs: &[f64],
    ys: &[f64],
    cancel: &AtomicBool,
) -> Option<Heatmap> {
    let nx = xs.len();
    let ny = ys.len();
    let kind = MapKind::Speaker { index, mirror };
    let sp = layout.speakers[index];
    let seat = room.clamp(layout.seat, 0.05);
    let partner = if mirror { layout.mirror_of(index) } else { None };
    let mir_sp = partner.map(|p| layout.speakers[p]);
    let maxis = layout.mirror_axis();
    let mlv = left_of(maxis);
    let mseat = layout.seat;
    let mz = mir_sp.map_or(sp.pos.z, |m| m.pos.z);
    let partner_at = |x: f64, y: f64| reflect(mseat, maxis, Point3::new(x, y, mz));

    let n_modes = kernel.model.modes.len();
    let (b_roles, n_mains, n_subs) = bass_roles(&layout.speakers);
    let sp_bass = b_roles[index];
    let mir_bass = partner.map_or(BassRole::None, |p| b_roles[p]);
    let both_groups = n_mains > 0 && n_subs > 0;
    let f2d_count = kernel.model.floor2d_count();
    let use_f2d = f2d_count > 0;
    let n_basis = if use_f2d { f2d_count } else { n_modes };

    let mut g_main = [Complex64::new(0.0, 0.0); FINE_POINTS];
    let mut g_sub = [Complex64::new(0.0, 0.0); FINE_POINTS];
    let g_zero = [Complex64::new(0.0, 0.0); FINE_POINTS];
    for (fi, &f) in grid.fine.iter().enumerate() {
        let (gm, gs) = source_factors_at(f, n_mains, n_subs, layout.crossover_hz, 0.0);
        g_main[fi] = gm;
        g_sub[fi] = gs;
    }
    let g_sp = match sp_bass {
        BassRole::Main => &g_main,
        BassRole::Sub => &g_sub,
        BassRole::None => &g_zero,
    };
    let same_mir = mir_sp.is_some_and(|m| (m.bass_z() - sp.bass_z()).abs() < 1e-9 && mir_bass == sp_bass);

    let mut class = vec![u8::MAX; nx * ny];
    for (j, &y) in ys.iter().enumerate() {
        for (i, &x) in xs.iter().enumerate() {
            if !room.contains_xy(x, y) {
                continue;
            }
            let p_new = Point3::new(x, y, sp.pos.z);
            let p_mir = partner_at(x, y);
            let face = listener_facing_by(seat, &layout.speakers, |k| {
                if k == index {
                    p_new
                } else if Some(k) == partner {
                    p_mir
                } else {
                    layout.speakers[k].pos
                }
            });
            class[j * nx + i] = (snap8_index(face) % 4) as u8;
        }
    }

    let b_lo = boundary_lo_hz_for(&layout.speakers, layout.crossover_hz);
    let mut fixed_bq_sum = 0.0;
    let mut total_non_sub = 0usize;
    for (idx, s) in layout.speakers.iter().enumerate() {
        if !s.role.is_sub() {
            total_non_sub += 1;
            if idx != index && Some(idx) != partner {
                fixed_bq_sum += speaker_boundary_q(room, s.pos, s.bass_z(), seat, b_lo);
            }
        }
    }
    let lr_idx = find_lr(&layout.speakers);
    let obstacles = direct_obstacles(room, &layout.objects);
    let obstacles_ref = &obstacles;
    let eq = layout.eq;
    let sp_bass_z = sp.bass_z();
    let mir_bass_z = mir_sp.map_or(sp_bass_z, |m| m.bass_z());

    let n_threads = std::thread::available_parallelism().map_or(1, |n| n.get()).min(ny).max(1);
    let chunk_rows = ny.div_ceil(n_threads);
    let mut values = vec![f64::NAN; nx * ny];

    for cls in 0..4u8 {
        if !class.contains(&cls) {
            continue;
        }
        if cancel.load(Ordering::Relaxed) {
            return None;
        }
        let (pts_arr, n_pts) = listening_points(room, seat, layout.area, DIRS8[cls as usize]);
        let pts = &pts_arr[..n_pts];

        let mut rcv_shapes = vec![vec![0.0; n_modes]; n_pts];
        for (pi, &pt) in pts.iter().enumerate() {
            kernel.model.shapes_into(&pt, &mut rcv_shapes[pi]);
        }

        let mut shp = vec![0.0; n_modes];
        let mut w_fixed_main = vec![0.0; n_modes];
        let mut w_fixed_sub = vec![0.0; n_modes];
        let (mut has_fixed_main, mut has_fixed_sub) = (false, false);
        for (idx, s) in layout.speakers.iter().enumerate() {
            if idx == index || Some(idx) == partner {
                continue;
            }
            match b_roles[idx] {
                BassRole::Sub => {
                    has_fixed_sub = true;
                    kernel.model.shapes_into(&s.bass_pos(), &mut shp);
                    for (d, &v) in w_fixed_sub.iter_mut().zip(&shp) {
                        *d += v;
                    }
                }
                BassRole::Main => {
                    has_fixed_main = true;
                    kernel.model.shapes_into(&s.bass_pos(), &mut shp);
                    for (d, &v) in w_fixed_main.iter_mut().zip(&shp) {
                        *d += v;
                    }
                }
                BassRole::None => {}
            }
        }

        let mut fixed_main_re = [[0.0; FINE_POINTS]; 5];
        let mut fixed_main_im = [[0.0; FINE_POINTS]; 5];
        let mut fixed_sub_re = [[0.0; FINE_POINTS]; 5];
        let mut fixed_sub_im = [[0.0; FINE_POINTS]; 5];
        if has_fixed_main || has_fixed_sub {
            for pi in 0..n_pts {
                let rcv = &rcv_shapes[pi];
                for fi in 0..FINE_POINTS {
                    let kr = &kernel.k_re[fi * n_modes..(fi + 1) * n_modes];
                    let ki = &kernel.k_im[fi * n_modes..(fi + 1) * n_modes];
                    if has_fixed_main {
                        let (mut hm_re, mut hm_im) = (0.0, 0.0);
                        for m in 0..n_modes {
                            let c = rcv[m] * w_fixed_main[m];
                            hm_re += c * kr[m];
                            hm_im += c * ki[m];
                        }
                        let gm = g_main[fi];
                        fixed_main_re[pi][fi] = hm_re * gm.re - hm_im * gm.im;
                        fixed_main_im[pi][fi] = hm_re * gm.im + hm_im * gm.re;
                    }
                    if has_fixed_sub {
                        let (mut hs_re, mut hs_im) = (0.0, 0.0);
                        for m in 0..n_modes {
                            let c = rcv[m] * w_fixed_sub[m];
                            hs_re += c * kr[m];
                            hs_im += c * ki[m];
                        }
                        let gs = g_sub[fi];
                        fixed_sub_re[pi][fi] = hs_re * gs.re - hs_im * gs.im;
                        fixed_sub_im[pi][fi] = hs_re * gs.im + hs_im * gs.re;
                    }
                }
            }
        }

        let bf = n_basis * FINE_POINTS;
        let build_b = |z: f64, g_filt: &[Complex64; FINE_POINTS]| -> (Vec<f64>, Vec<f64>) {
            let mut tz_loc = vec![0.0; kernel.nz_count];
            kernel.model.eval_z_into(z, &mut tz_loc);
            let mut b_re = vec![0.0; n_pts * bf];
            let mut b_im = vec![0.0; n_pts * bf];
            for (pi, rcv) in rcv_shapes.iter().enumerate() {
                let base = pi * bf;
                for (mi, m) in kernel.model.modes.iter().enumerate() {
                    let cz = if use_f2d { tz_loc[m.n[2] as usize] } else { 1.0 };
                    let wr = rcv[mi] * cz;
                    if wr == 0.0 {
                        continue;
                    }
                    let bi = if use_f2d { m.n[0] as usize } else { mi };
                    let off = base + bi * FINE_POINTS;
                    let dr = &mut b_re[off..off + FINE_POINTS];
                    let di = &mut b_im[off..off + FINE_POINTS];
                    for fi in 0..FINE_POINTS {
                        let kr = kernel.k_re[fi * n_modes + mi] * wr;
                        let ki = kernel.k_im[fi * n_modes + mi] * wr;
                        let g = g_filt[fi];
                        dr[fi] += kr * g.re - ki * g.im;
                        di[fi] += kr * g.im + ki * g.re;
                    }
                }
            }
            (b_re, b_im)
        };

        let (b_sp_re, b_sp_im) = build_b(sp_bass_z, g_sp);
        let b_mir = match mir_sp {
            Some(_) if !same_mir => {
                let gm = match mir_bass {
                    BassRole::Main => &g_main,
                    BassRole::Sub => &g_sub,
                    BassRole::None => &g_zero,
                };
                Some(build_b(mir_bass_z, gm))
            }
            _ => None,
        };
        let (b_mir_re, b_mir_im): (&[f64], &[f64]) =
            b_mir.as_ref().map_or((&b_sp_re, &b_sp_im), |(r, i)| (r.as_slice(), i.as_slice()));

        let b_sp_re_ref = &b_sp_re;
        let b_sp_im_ref = &b_sp_im;
        let class_ref = &class;
        let fixed_main_re_ref = &fixed_main_re;
        let fixed_main_im_ref = &fixed_main_im;
        let fixed_sub_re_ref = &fixed_sub_re;
        let fixed_sub_im_ref = &fixed_sub_im;
        let partner_at_ref = &partner_at;
        let model_ref = &kernel.model;

        std::thread::scope(|scope| {
            for (chunk_idx, chunk) in values.chunks_mut(chunk_rows * nx).enumerate() {
                let j_start = chunk_idx * chunk_rows;
                let rows_in_chunk = chunk.len() / nx;
                scope.spawn(move || {
                    let mut w_sp = vec![0.0; n_basis];
                    let mut w_mir = vec![0.0; n_basis];
                    let mut pt_pw = [0.0; FINE_POINTS];
                    let mut area_pw = [0.0; FINE_POINTS];
                    let mut pt_curves = [[0.0; OUT_POINTS]; 5];
                    let inv_pts = 1.0 / n_pts as f64;

                    for local_j in 0..rows_in_chunk {
                        if cancel.load(Ordering::Relaxed) {
                            return;
                        }
                        let j = j_start + local_j;
                        let y = ys[j];
                        let row = &mut chunk[local_j * nx..(local_j + 1) * nx];
                        let row_class = &class_ref[j * nx..(j + 1) * nx];
                        if !row_class.contains(&cls) {
                            continue;
                        }
                        for (i, &x) in xs.iter().enumerate() {
                            if row_class[i] != cls {
                                continue;
                            }
                            let p_new = Point3::new(x, y, sp.pos.z);
                            let p_mir = mir_sp.map(|_| partner_at_ref(x, y));
                            let align_dt = if both_groups {
                                let p_new_bass = Point3::new(x, y, sp_bass_z);
                                let p_mir_bass = p_mir.map(|pm| Point3::new(pm.x, pm.y, mir_bass_z));
                                sub_align_dt_by(seat, &layout.speakers, |idx| {
                                    if idx == index {
                                        p_new_bass
                                    } else if Some(idx) == partner {
                                        p_mir_bass.unwrap()
                                    } else {
                                        layout.speakers[idx].bass_pos()
                                    }
                                })
                            } else {
                                0.0
                            };

                            if use_f2d {
                                model_ref.eval_floor2d_into(x, y, &mut w_sp);
                                if let Some(pm) = p_mir {
                                    let pmc = room.clamp(pm, 0.02);
                                    model_ref.eval_floor2d_into(pmc.x, pmc.y, &mut w_mir);
                                }
                            } else {
                                let bz = sp_bass_z.min((room.ceiling_height_at(x, y) - 0.02).max(0.02));
                                model_ref.shapes_into(&Point3::new(x, y, bz), &mut w_sp);
                                if let Some(pm) = p_mir {
                                    let pmc = room.clamp(Point3::new(pm.x, pm.y, mir_bass_z), 0.02);
                                    model_ref.shapes_into(&pmc, &mut w_mir);
                                }
                            }
                            if same_mir && p_mir.is_some() {
                                for (a, &b) in w_sp.iter_mut().zip(&w_mir) {
                                    *a += b;
                                }
                            }

                            area_pw.fill(0.0);
                            for pi in 0..n_pts {
                                if both_groups {
                                    let mut m_re = fixed_main_re_ref[pi];
                                    let mut m_im = fixed_main_im_ref[pi];
                                    let mut s_re = fixed_sub_re_ref[pi];
                                    let mut s_im = fixed_sub_im_ref[pi];
                                    if sp_bass != BassRole::None {
                                        let (dst_re, dst_im) = if sp_bass == BassRole::Sub {
                                            (&mut s_re, &mut s_im)
                                        } else {
                                            (&mut m_re, &mut m_im)
                                        };
                                        add_weighted(
                                            &b_sp_re_ref[pi * bf..(pi + 1) * bf],
                                            &b_sp_im_ref[pi * bf..(pi + 1) * bf],
                                            &w_sp,
                                            dst_re,
                                            dst_im,
                                        );
                                    }
                                    if mir_sp.is_some() && !same_mir && mir_bass != BassRole::None {
                                        let (md_re, md_im) = if mir_bass == BassRole::Sub {
                                            (&mut s_re, &mut s_im)
                                        } else {
                                            (&mut m_re, &mut m_im)
                                        };
                                        add_weighted(
                                            &b_mir_re[pi * bf..(pi + 1) * bf],
                                            &b_mir_im[pi * bf..(pi + 1) * bf],
                                            &w_mir,
                                            md_re,
                                            md_im,
                                        );
                                    }
                                    combine_aligned_power(&m_re, &m_im, &s_re, &s_im, &grid.fine, align_dt, &mut pt_pw);
                                } else {
                                    let mut p_re =
                                        if n_mains > 0 { fixed_main_re_ref[pi] } else { fixed_sub_re_ref[pi] };
                                    let mut p_im =
                                        if n_mains > 0 { fixed_main_im_ref[pi] } else { fixed_sub_im_ref[pi] };
                                    if sp_bass != BassRole::None {
                                        add_weighted(
                                            &b_sp_re_ref[pi * bf..(pi + 1) * bf],
                                            &b_sp_im_ref[pi * bf..(pi + 1) * bf],
                                            &w_sp,
                                            &mut p_re,
                                            &mut p_im,
                                        );
                                    }
                                    if p_mir.is_some() && !same_mir && mir_bass != BassRole::None {
                                        add_weighted(
                                            &b_mir_re[pi * bf..(pi + 1) * bf],
                                            &b_mir_im[pi * bf..(pi + 1) * bf],
                                            &w_mir,
                                            &mut p_re,
                                            &mut p_im,
                                        );
                                    }
                                    for f in 0..FINE_POINTS {
                                        pt_pw[f] = p_re[f] * p_re[f] + p_im[f] * p_im[f];
                                    }
                                }
                                for f in 0..FINE_POINTS {
                                    area_pw[f] += pt_pw[f] * inv_pts;
                                }
                                if n_pts > 1 {
                                    pt_curves[pi] = smooth_sixth_oct(&pt_pw);
                                }
                            }

                            let (bass_01, _, consistency_01, _) =
                                score_from_powers(&area_pw, &pt_curves[..n_pts], eq, grid);
                            let pos_of = |idx: usize| -> Point3 {
                                if idx == index {
                                    p_new
                                } else if Some(idx) == partner {
                                    p_mir.unwrap()
                                } else {
                                    layout.speakers[idx].pos
                                }
                            };
                            let image_01 = lr_idx
                                .map(|(li, ri)| image_from_lr(room, seat, pos_of(li), pos_of(ri), obstacles_ref).0);
                            let los_01 = direct_los_factor(room, seat, &layout.speakers, pos_of, obstacles_ref);
                            let boundary_01 = if total_non_sub > 0 {
                                let mut bsum = fixed_bq_sum;
                                if !sp.role.is_sub() {
                                    bsum += speaker_boundary_q(room, p_new, sp_bass_z, seat, b_lo);
                                }
                                if let (Some(m), Some(pm)) = (mir_sp, p_mir) {
                                    if !m.role.is_sub() {
                                        bsum += speaker_boundary_q(room, pm, m.bass_z(), seat, b_lo);
                                    }
                                }
                                Some(bsum / total_non_sub as f64)
                            } else {
                                None
                            };
                            let fits = p_mir.map_or(1.0, |pm| {
                                let out = (-room.signed_wall_distance_xy(pm.x, pm.y)).max(0.0);
                                ramp(out, 0.0, 0.5)
                            });
                            row[i] =
                                combine_overall(bass_01, consistency_01, image_01, boundary_01, los_01) / 100.0 * fits;
                        }
                    }
                });
            }
        });
    }

    if cancel.load(Ordering::Relaxed) {
        return None;
    }
    let prefer = (partner.is_some() && is_right_side(sp.role)).then_some((-mlv.0, -mlv.1));
    let mask = MapMask::new(layout, kind);
    let best = find_best_cell(&values, xs, ys, prefer, |x, y| mask.as_ref().is_none_or(|m| m.margin(x, y) >= 0.0));
    let current = Some(eval_overall_with_kernel(layout, kernel, grid) / 100.0);
    Some(Heatmap { kind, nx, ny, values, phase: None, best, current })
}

fn heatmap_frequency(
    layout: &Layout,
    room: RoomDims,
    hz: f64,
    xs: &[f64],
    ys: &[f64],
    cancel: &AtomicBool,
) -> Option<Heatmap> {
    let nx = xs.len();
    let ny = ys.len();
    let kind = MapKind::Frequency { hz };
    if layout.speakers.is_empty() {
        return Some(Heatmap {
            kind,
            nx,
            ny,
            values: vec![0.0; nx * ny],
            phase: Some(vec![0.0; nx * ny]),
            best: None,
            current: None,
        });
    }

    let freq = if hz.is_finite() { hz.clamp(10.0, 500.0) } else { 60.0 };
    let f_max = MODAL_MAX_HZ.max(freq * 1.35).min(600.0);
    let rt60 = safe_rt60(layout.rt60_s);
    let model = ModalModel::new(room, f_max, rt60, SPEED_OF_SOUND);
    let seat = room.clamp(layout.seat, 0.05);

    if !model.is_separable_xy() {
        return heatmap_frequency_general(layout, room, seat, &model, freq, xs, ys, cancel);
    }

    let nx_count = model.ix_count();
    let ny_count = model.iy_count();
    let nz_count = model.iz_count();

    let (b_roles, n_mains, n_subs) = bass_roles(&layout.speakers);
    let align_dt = sub_align_dt(seat, &layout.speakers);
    let (g_main, g_sub) = source_factors_at(freq, n_mains, n_subs, layout.crossover_hz, align_dt);

    let mut tx = vec![0.0; nx_count];
    let mut ty = vec![0.0; ny_count];
    let mut tz = vec![0.0; nz_count];
    let mut w_main = vec![0.0; model.modes.len()];
    let mut w_sub = vec![0.0; model.modes.len()];
    for (sp, &br) in layout.speakers.iter().zip(&b_roles) {
        let dst = match br {
            BassRole::Main => &mut w_main,
            BassRole::Sub => &mut w_sub,
            BassRole::None => continue,
        };
        let bz = sp.bass_z();
        model.eval_x_into(sp.pos.x, bz, &mut tx);
        model.eval_y_into(sp.pos.y, bz, &mut ty);
        model.eval_z_into(bz, &mut tz);
        for (d, m) in dst.iter_mut().zip(&model.modes) {
            *d += tx[m.n[0] as usize] * ty[m.n[1] as usize] * tz[m.n[2] as usize];
        }
    }

    model.eval_z_into(seat.z, &mut tz);
    let scale = 4.0 * PI * SPEED_OF_SOUND * SPEED_OF_SOUND / room.volume();
    let w = 2.0 * PI * freq;
    let w2 = w * w;

    let mut b_re = vec![0.0; nx_count * ny_count];
    let mut b_im = vec![0.0; nx_count * ny_count];
    for (mi, m) in model.modes.iter().enumerate() {
        let cz = tz[m.n[2] as usize];
        let g = g_main * (w_main[mi] * cz) + g_sub * (w_sub[mi] * cz);
        if g.re == 0.0 && g.im == 0.0 {
            continue;
        }
        let re_den = m.omega * m.omega - w2;
        let im_den = 2.0 * m.delta * w;
        let factor = scale / (m.lambda * (re_den * re_den + im_den * im_den));
        let kr = factor * re_den;
        let ki = -factor * im_den;
        let idx = m.n[0] as usize * ny_count + m.n[1] as usize;
        b_re[idx] += kr * g.re - ki * g.im;
        b_im[idx] += kr * g.im + ki * g.re;
    }

    let mut cos_x = vec![0.0; nx * nx_count];
    for (i, &x) in xs.iter().enumerate() {
        model.eval_x_into(x, seat.z, &mut cos_x[i * nx_count..(i + 1) * nx_count]);
    }

    let n_threads = std::thread::available_parallelism().map_or(1, |n| n.get()).min(ny).max(1);
    let chunk_rows = ny.div_ceil(n_threads);
    let mut values = vec![0.0; nx * ny];
    let mut phase = vec![0.0; nx * ny];

    let b_re_ref = &b_re;
    let b_im_ref = &b_im;
    let cos_x_ref = &cos_x;
    let model_ref = &model;

    std::thread::scope(|scope| {
        for (chunk_idx, (v_chunk, p_chunk)) in
            values.chunks_mut(chunk_rows * nx).zip(phase.chunks_mut(chunk_rows * nx)).enumerate()
        {
            let j_start = chunk_idx * chunk_rows;
            let rows_in_chunk = v_chunk.len() / nx;
            scope.spawn(move || {
                let mut cos_y = vec![0.0; ny_count];
                let mut c_re = vec![0.0; nx_count];
                let mut c_im = vec![0.0; nx_count];
                for local_j in 0..rows_in_chunk {
                    if cancel.load(Ordering::Relaxed) {
                        return;
                    }
                    let y = ys[j_start + local_j];
                    model_ref.eval_y_into(y, seat.z, &mut cos_y);
                    for kx in 0..nx_count {
                        let (mut rr, mut ri) = (0.0, 0.0);
                        let off = kx * ny_count;
                        for ky in 0..ny_count {
                            let cy = cos_y[ky];
                            rr += cy * b_re_ref[off + ky];
                            ri += cy * b_im_ref[off + ky];
                        }
                        c_re[kx] = rr;
                        c_im[kx] = ri;
                    }
                    let v_row = &mut v_chunk[local_j * nx..(local_j + 1) * nx];
                    let p_row = &mut p_chunk[local_j * nx..(local_j + 1) * nx];
                    for i in 0..nx {
                        let wx = &cos_x_ref[i * nx_count..(i + 1) * nx_count];
                        let (mut pr, mut pi) = (0.0, 0.0);
                        for kx in 0..nx_count {
                            pr += wx[kx] * c_re[kx];
                            pi += wx[kx] * c_im[kx];
                        }
                        v_row[i] = lin_to_db(pr.hypot(pi));
                        p_row[i] = pi.atan2(pr);
                    }
                }
            });
        }
    });

    if cancel.load(Ordering::Relaxed) {
        return None;
    }

    let mean = values.iter().sum::<f64>() / values.len().max(1) as f64;
    for v in &mut values {
        *v -= mean;
    }
    Some(Heatmap { kind, nx, ny, values, phase: Some(phase), best: None, current: None })
}

/// Parallel standing-wave Frequency heatmap for non-separable 2D-FEM / 3D modal rooms.
#[allow(clippy::too_many_arguments)]
fn heatmap_frequency_general(
    layout: &Layout,
    room: RoomDims,
    seat: Point3,
    model: &ModalModel,
    freq: f64,
    xs: &[f64],
    ys: &[f64],
    cancel: &AtomicBool,
) -> Option<Heatmap> {
    let nx = xs.len();
    let ny = ys.len();
    let kind = MapKind::Frequency { hz: freq };
    let n_modes = model.modes.len();
    let f2d_count = model.floor2d_count();
    let use_f2d = f2d_count > 0;
    let n_basis = if use_f2d { f2d_count } else { n_modes };

    let (b_roles, n_mains, n_subs) = bass_roles(&layout.speakers);
    let align_dt = sub_align_dt(seat, &layout.speakers);
    let (g_main, g_sub) = source_factors_at(freq, n_mains, n_subs, layout.crossover_hz, align_dt);

    let mut shp = vec![0.0; n_modes];
    let mut w_main = vec![0.0; n_modes];
    let mut w_sub = vec![0.0; n_modes];
    for (sp, &br) in layout.speakers.iter().zip(&b_roles) {
        let dst = match br {
            BassRole::Main => &mut w_main,
            BassRole::Sub => &mut w_sub,
            BassRole::None => continue,
        };
        model.shapes_into(&sp.bass_pos(), &mut shp);
        for (d, &s) in dst.iter_mut().zip(&shp) {
            *d += s;
        }
    }

    let mut tz = vec![0.0; model.iz_count()];
    model.eval_z_into(seat.z, &mut tz);
    let scale = 4.0 * PI * SPEED_OF_SOUND * SPEED_OF_SOUND / room.volume();
    let w = 2.0 * PI * freq;
    let w2 = w * w;

    let mut c_re = vec![0.0; n_basis];
    let mut c_im = vec![0.0; n_basis];
    for (mi, m) in model.modes.iter().enumerate() {
        let cz = if use_f2d { tz[m.n[2] as usize] } else { 1.0 };
        let g = g_main * (w_main[mi] * cz) + g_sub * (w_sub[mi] * cz);
        if g.re == 0.0 && g.im == 0.0 {
            continue;
        }
        let re_den = m.omega * m.omega - w2;
        let im_den = 2.0 * m.delta * w;
        let factor = scale / (m.lambda * (re_den * re_den + im_den * im_den));
        let kr = factor * re_den;
        let ki = -factor * im_den;
        let bi = if use_f2d { m.n[0] as usize } else { mi };
        c_re[bi] += kr * g.re - ki * g.im;
        c_im[bi] += kr * g.im + ki * g.re;
    }

    let n_threads = std::thread::available_parallelism().map_or(1, |n| n.get()).min(ny).max(1);
    let chunk_rows = ny.div_ceil(n_threads);
    let mut values = vec![f64::NAN; nx * ny];
    let mut phase = vec![f64::NAN; nx * ny];
    let c_re_ref = &c_re;
    let c_im_ref = &c_im;

    std::thread::scope(|scope| {
        for (chunk_idx, (v_chunk, p_chunk)) in
            values.chunks_mut(chunk_rows * nx).zip(phase.chunks_mut(chunk_rows * nx)).enumerate()
        {
            let j_start = chunk_idx * chunk_rows;
            let rows_in_chunk = v_chunk.len() / nx;
            scope.spawn(move || {
                let mut buf = vec![0.0; n_basis];
                for local_j in 0..rows_in_chunk {
                    if cancel.load(Ordering::Relaxed) {
                        return;
                    }
                    let y = ys[j_start + local_j];
                    let v_row = &mut v_chunk[local_j * nx..(local_j + 1) * nx];
                    let p_row = &mut p_chunk[local_j * nx..(local_j + 1) * nx];
                    for (i, &x) in xs.iter().enumerate() {
                        if !room.contains_xy(x, y) {
                            continue;
                        }
                        if use_f2d {
                            model.eval_floor2d_into(x, y, &mut buf);
                        } else {
                            let z = seat.z.min((room.ceiling_height_at(x, y) - 0.02).max(0.02));
                            model.shapes_into(&Point3::new(x, y, z), &mut buf);
                        }
                        let (mut pr, mut pi) = (0.0, 0.0);
                        for k in 0..n_basis {
                            pr += buf[k] * c_re_ref[k];
                            pi += buf[k] * c_im_ref[k];
                        }
                        v_row[i] = lin_to_db(pr.hypot(pi));
                        p_row[i] = pi.atan2(pr);
                    }
                }
            });
        }
    });

    if cancel.load(Ordering::Relaxed) {
        return None;
    }
    let (sum, cnt) = values.iter().filter(|v| v.is_finite()).fold((0.0, 0usize), |(s, n), &v| (s + v, n + 1));
    if cnt > 0 {
        let mean = sum / cnt as f64;
        for v in &mut values {
            if v.is_finite() {
                *v -= mean;
            }
        }
    }
    Some(Heatmap { kind, nx, ny, values, phase: Some(phase), best: None, current: None })
}

/// Best finite cell where `allowed`; on ties (mirror maps are symmetric) the one furthest along
/// `prefer`.
fn find_best_cell(
    values: &[f64],
    xs: &[f64],
    ys: &[f64],
    prefer: Option<Dir>,
    allowed: impl Fn(f64, f64) -> bool,
) -> Option<(f64, f64)> {
    let nx = xs.len();
    let mut best_val = f64::NEG_INFINITY;
    let mut best_pos = None;
    for (j, &y) in ys.iter().enumerate() {
        for (i, &x) in xs.iter().enumerate() {
            let v = values[j * nx + i];
            if !v.is_finite() || !allowed(x, y) {
                continue;
            }
            let better = if let Some(u) = prefer {
                v >= best_val - 1e-12
                    && (v > best_val + 1e-12
                        || best_pos.is_none_or(|(bx, by): (f64, f64)| x * u.0 + y * u.1 > bx * u.0 + by * u.1 + 1e-12))
            } else {
                v > best_val + 1e-12
            };
            if better {
                best_val = v;
                best_pos = Some((x, y));
            }
        }
    }
    best_pos
}

fn eval_overall_with_kernel(layout: &Layout, kernel: &RoomKernel, grid: &BassGrid) -> f64 {
    if layout.speakers.is_empty() {
        return 0.0;
    }
    let room = kernel.model.room;
    let seat = room.clamp(layout.seat, 0.05);
    let (pts_arr, n_pts) = layout_points(room, layout);
    let (bass_01, _, consistency_01, _) =
        kernel.eval_bass(&layout.speakers, &pts_arr[..n_pts], layout.crossover_hz, layout.eq, grid);
    let obstacles = direct_obstacles(room, &layout.objects);
    let image_01 = find_lr(&layout.speakers)
        .map(|(li, ri)| image_from_lr(room, seat, layout.speakers[li].pos, layout.speakers[ri].pos, &obstacles).0);
    let los_01 = direct_los_factor(room, seat, &layout.speakers, |i| layout.speakers[i].pos, &obstacles);
    let b_lo = boundary_lo_hz_for(&layout.speakers, layout.crossover_hz);
    let boundary_01 = eval_boundary_all(room, &layout.speakers, seat, b_lo);
    combine_overall(bass_01, consistency_01, image_01, boundary_01, los_01)
}

// ---------------------------------------------------------------------------
// Public API: optimize
// ---------------------------------------------------------------------------

/// Group speakers into mirror pairs, single mains and subs so the optimiser moves mirror pairs
/// symmetrically about `seat.x`.
struct SpeakerGroups {
    front_lr: Option<(usize, usize)>,
    other_pairs: Vec<(usize, usize)>,
    solo_mains: Vec<usize>,
    subs: Vec<usize>,
}

fn classify_speakers(layout: &Layout) -> SpeakerGroups {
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
        if sp.pinned {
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
            if layout.speakers[j].pinned {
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

/// Whether the cabinet of `sp` fits inside the room (2 cm clear of every wall, including inner L/U
/// walls, and under any sloped/gable/attic roof across the full cabinet footprint).
fn cabinet_fits(room: RoomDims, seat: Point3, sp: &PlannedSpeaker) -> bool {
    const GAP: f64 = 0.02;
    let inside = |x: f64, y: f64, r: f64| room.signed_wall_distance_xy(x, y) >= r + GAP - 1e-9;
    let under_roof = |x: f64, y: f64, z: f64| room.is_flat() || room.ceiling_height_at(x, y) >= z + GAP - 1e-9;
    let p = sp.pos;
    if sp.role.is_sub() {
        let r = 0.5 * sp.depth();
        if !inside(p.x, p.y, r) {
            return false;
        }
        return [(-r, -r), (-r, r), (r, -r), (r, r)].iter().all(|&(dx, dy)| under_roof(p.x + dx, p.y + dy, p.z));
    }
    let Some(to_seat) = unit(seat.x - p.x, seat.y - p.y) else {
        return under_roof(p.x, p.y, p.z);
    };
    let d = sp.depth();
    let bx = p.x - to_seat.0 * d;
    let by = p.y - to_seat.1 * d;
    inside(bx, by, 0.0) && under_roof(p.x, p.y, p.z) && under_roof(bx, by, p.z)
}

/// `sp`'s position moved just far enough that its cabinet fits ([`cabinet_fits`]), if the room
/// allows.
fn fit_cabinet(room: RoomDims, seat: Point3, sp: &PlannedSpeaker) -> Point3 {
    const GAP: f64 = 0.021;
    let mut p = sp.pos;
    if sp.role.is_sub() {
        let r = 0.5 * sp.depth() + GAP;
        p = room.clamp(p, r);
        if !room.is_flat() {
            let hr = 0.5 * sp.depth();
            for _ in 0..8 {
                let mut worst = 0.0;
                let mut wx = p.x;
                let mut wy = p.y;
                for (dx, dy) in [(-hr, -hr), (-hr, hr), (hr, -hr), (hr, hr)] {
                    let def = (p.z + GAP) - room.ceiling_height_at(p.x + dx, p.y + dy);
                    if def > worst {
                        worst = def;
                        wx = p.x + dx;
                        wy = p.y + dy;
                    }
                }
                if worst <= 0.0 {
                    break;
                }
                let (gx, gy) = room.ceiling_gradient_at(wx, wy);
                let g2 = gx * gx + gy * gy;
                if g2 <= 1e-9 {
                    break;
                }
                let step = (worst / g2) * 1.02;
                p = room.clamp(Point3::new(p.x + gx * step, p.y + gy * step, p.z), r);
            }
        }
        return p;
    }
    let d = sp.depth();
    for _ in 0..6 {
        let Some(u) = unit(seat.x - p.x, seat.y - p.y) else { break };
        let back = Point3::new(p.x - u.0 * d, p.y - u.1 * d, p.z);
        let clamped_back = room.clamp(back, GAP);
        p.x += clamped_back.x - back.x;
        p.y += clamped_back.y - back.y;
        if !room.is_flat() {
            let bx = p.x - u.0 * d;
            let by = p.y - u.1 * d;
            let def_b = (p.z + GAP) - room.ceiling_height_at(bx, by);
            let def_f = (p.z + GAP) - room.ceiling_height_at(p.x, p.y);
            let (def, tx, ty) = if def_b >= def_f { (def_b, bx, by) } else { (def_f, p.x, p.y) };
            if def > 0.0 {
                let (gx, gy) = room.ceiling_gradient_at(tx, ty);
                let g2 = gx * gx + gy * gy;
                if g2 > 1e-9 {
                    let step = (def / g2) * 1.02;
                    p.x += gx * step;
                    p.y += gy * step;
                }
            }
        }
    }
    room.clamp(p, GAP)
}

/// Clearance kept between a blocking object and each listening point, m (the chair or sofa).
const OBJECT_SEAT_GAP_M: f64 = 0.3;
/// Clearance kept between a blocking object and a speaker's reference point / cabinet, m.
const OBJECT_SPEAKER_GAP_M: f64 = 0.12;

/// Whether `sp`'s cabinet keeps clear of every blocking object.
fn speaker_clear_of_objects(objects: &[RoomObject], seat: Point3, sp: &PlannedSpeaker) -> bool {
    let p = sp.pos;
    let clear = |x: f64, y: f64, r: f64| objects.iter().filter(|o| o.kind.blocks()).all(|o| o.gap(x, y) >= r - 1e-9);
    if sp.role.is_sub() {
        return clear(p.x, p.y, (0.5 * sp.depth()).max(OBJECT_SPEAKER_GAP_M));
    }
    let d = sp.depth();
    let u = unit(seat.x - p.x, seat.y - p.y).unwrap_or((0.0, 1.0));
    [0.0, 0.5, 1.0].iter().all(|&t| clear(p.x - u.0 * d * t, p.y - u.1 * d * t, OBJECT_SPEAKER_GAP_M))
}

/// Whether everything [`optimize`] may move keeps clear of the blocking objects.
fn movable_clear_of_objects(layout: &Layout, room: RoomDims, what: OptimizeWhat) -> bool {
    if !layout.objects.iter().any(|o| o.kind.blocks()) {
        return true;
    }
    if what.seat {
        let (pts, n) = layout_points(room, layout);
        let blocked = pts[..n]
            .iter()
            .any(|p| layout.objects.iter().any(|o| o.kind.blocks_seat() && o.gap(p.x, p.y) < OBJECT_SEAT_GAP_M - 1e-9));
        if blocked {
            return false;
        }
    }
    layout.speakers.iter().all(|sp| {
        let moved = !sp.pinned && if sp.role.is_sub() { what.subs } else { what.mains };
        !moved || speaker_clear_of_objects(&layout.objects, layout.seat, sp)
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
fn candidate_valid(layout: &Layout, room: RoomDims, what: OptimizeWhat) -> bool {
    let seat = layout.seat;
    if what.seat
        && (room.signed_wall_distance_xy(seat.x, seat.y) < 0.3 - 1e-9
            || !room.fits_under_ceiling(seat.x, seat.y, seat.z, 0.05))
    {
        return false;
    }
    let mut facing: Option<Dir> = None;
    for sp in &layout.speakers {
        let p = sp.pos;
        let moved = !sp.pinned && ((sp.role.is_sub() && what.subs) || (!sp.role.is_sub() && what.mains));
        if moved
            && (room.signed_wall_distance_xy(p.x, p.y) < 0.1 - 1e-9 || !room.fits_under_ceiling(p.x, p.y, p.z, 0.05))
        {
            return false;
        }
        if moved && !cabinet_fits(room, seat, sp) {
            return false;
        }
        let min_sep = if moved { 0.7 } else { 0.6 };
        if (moved || what.seat) && (p.x - seat.x).hypot(p.y - seat.y) < min_sep - 1e-9 {
            return false;
        }
        // Front speakers stay at least 0.5 m in front of the listener (whichever way it faces).
        if is_front_main(sp.role) && (what.mains || what.seat) {
            let axis = facing.get_or_insert_with(|| snap8(listener_facing(seat, &layout.speakers)));
            if (p.x - seat.x) * axis.0 + (p.y - seat.y) * axis.1 < 0.5 - 1e-9 {
                return false;
            }
        }
    }
    movable_clear_of_objects(layout, room, what)
}

fn push_unique(vec: &mut Vec<f64>, val: f64, lo: f64, hi: f64, tol: f64) {
    if val >= lo - 1e-9 && val <= hi + 1e-9 {
        let v = val.clamp(lo, hi);
        if vec.iter().all(|&x| (x - v).abs() > tol) {
            vec.push(v);
        }
    }
}

/// Candidate positions for one subwoofer: perimeter along all walls (including L/U inner walls).
fn sub_coarse_spots(room: RoomDims) -> Vec<(f64, f64)> {
    let mut pts = Vec::new();
    let add = |pts: &mut Vec<(f64, f64)>, x: f64, y: f64| {
        if room.signed_wall_distance_xy(x, y) >= 0.1 - 1e-9 && pts.iter().all(|&(px, py)| (px - x).hypot(py - y) > 0.12)
        {
            pts.push((x, y));
        }
    };
    for seg in room.wall_segments() {
        let len = seg.len();
        let n = ((len / 0.50).round() as usize).clamp(3, 11);
        for &d in &[0.20, 0.38] {
            for i in 0..=n {
                let t = i as f64 / n as f64;
                let x = seg.x0 + t * (seg.x1 - seg.x0) + seg.normal[0] * d;
                let y = seg.y0 + t * (seg.y1 - seg.y0) + seg.normal[1] * d;
                add(&mut pts, x, y);
            }
        }
        // Wall quarter/half points.
        for &t in &[0.25, 0.5, 0.75] {
            let x = seg.x0 + t * (seg.x1 - seg.x0) + seg.normal[0] * 0.25;
            let y = seg.y0 + t * (seg.y1 - seg.y0) + seg.normal[1] * 0.25;
            add(&mut pts, x, y);
        }
    }
    pts
}

fn set_pair(layout: &mut Layout, l_idx: usize, r_idx: usize, half_dx: f64, y: f64) {
    let sx = layout.seat.x;
    layout.speakers[l_idx].pos.x = sx - half_dx;
    layout.speakers[l_idx].pos.y = y;
    layout.speakers[r_idx].pos.x = sx + half_dx;
    layout.speakers[r_idx].pos.y = y;
}

/// Fast coordinate + pattern search refinement around a seed layout.
fn refine_local(
    seed: &Layout,
    groups: &SpeakerGroups,
    what: OptimizeWhat,
    lock_seat_x: bool,
    kernel: &RoomKernel,
    grid: &BassGrid,
    cancel: &AtomicBool,
) -> Option<(Layout, f64)> {
    let room = kernel.model.room;
    let mut best = seed.clone();
    // A seed with something standing on furniture (the starting layout) loses to any valid move.
    let mut best_score = if movable_clear_of_objects(&best, room, what) {
        eval_overall_with_kernel(&best, kernel, grid)
    } else {
        f64::NEG_INFINITY
    };

    for &step in &[0.40, 0.20, 0.10, 0.05, 0.02] {
        for _pass in 0..3 {
            if cancel.load(Ordering::Relaxed) {
                return None;
            }
            let mut improved = false;

            // 1. Seat moves (optionally adjusting front L/R spacing together to track 60°).
            if what.seat {
                let mut seat_trials: Vec<(f64, f64)> = vec![(0.0, -step), (0.0, step)];
                if !lock_seat_x {
                    seat_trials.extend([
                        (-step, 0.0),
                        (step, 0.0),
                        (-step, -step),
                        (step, -step),
                        (-step, step),
                        (step, step),
                    ]);
                }
                let mut next_best = best.clone();
                let mut next_score = best_score;
                for (dx, dy) in seat_trials {
                    let mut cand = best.clone();
                    cand.seat.x += dx;
                    cand.seat.y += dy;
                    if what.mains {
                        // Keep mirror pairs and Center aligned with seat.x when seat.x shifts.
                        if dx != 0.0 {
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
                    }
                    if candidate_valid(&cand, room, what) {
                        let s = eval_overall_with_kernel(&cand, kernel, grid);
                        if s > next_score + 1e-9 {
                            next_score = s;
                            next_best = cand;
                        }
                    }
                    // Also try shifting seat.y while re-aiming front L/R half-spacing to 60°.
                    if what.mains && dy != 0.0 {
                        if let Some((l, r)) = groups.front_lr {
                            let mut cand2 = best.clone();
                            cand2.seat.x += dx;
                            cand2.seat.y += dy;
                            let py = cand2.speakers[l].pos.y;
                            let max_hd = (cand2.seat.x - 0.1).min(room.width - 0.1 - cand2.seat.x);
                            let hd60 = ((cand2.seat.y - py) * 30.0_f64.to_radians().tan()).clamp(0.3, max_hd.max(0.3));
                            set_pair(&mut cand2, l, r, hd60, py);
                            if candidate_valid(&cand2, room, what) {
                                let s = eval_overall_with_kernel(&cand2, kernel, grid);
                                if s > next_score + 1e-9 {
                                    next_score = s;
                                    next_best = cand2;
                                }
                            }
                        }
                    }
                }
                if next_score > best_score + 1e-9 {
                    best = next_best;
                    best_score = next_score;
                    improved = true;
                }
            }

            // 2. Main speakers (mirror pairs and solos).
            if what.mains {
                let all_pairs = groups.front_lr.into_iter().chain(groups.other_pairs.iter().copied());
                for (l, r) in all_pairs {
                    if cancel.load(Ordering::Relaxed) {
                        return None;
                    }
                    let cur_hd = 0.5 * (best.speakers[r].pos.x - best.speakers[l].pos.x).abs();
                    let cur_y = 0.5 * (best.speakers[l].pos.y + best.speakers[r].pos.y);
                    let max_hd = (best.seat.x - 0.1).min(room.width - 0.1 - best.seat.x);
                    let mut next_best = best.clone();
                    let mut next_score = best_score;
                    for &(dhd, dy) in &[
                        (-step, 0.0),
                        (step, 0.0),
                        (0.0, -step),
                        (0.0, step),
                        (-step, -step),
                        (step, -step),
                        (-step, step),
                        (step, step),
                    ] {
                        let hd = cur_hd + dhd;
                        let y = cur_y + dy;
                        if hd < 0.3 - 1e-9 || hd > max_hd + 1e-9 {
                            continue;
                        }
                        let mut cand = best.clone();
                        set_pair(&mut cand, l, r, hd.clamp(0.3, max_hd.max(0.3)), y);
                        if candidate_valid(&cand, room, what) {
                            let s = eval_overall_with_kernel(&cand, kernel, grid);
                            if s > next_score + 1e-9 {
                                next_score = s;
                                next_best = cand;
                            }
                        }
                    }
                    if next_score > best_score + 1e-9 {
                        best = next_best;
                        best_score = next_score;
                        improved = true;
                    }
                }

                for &idx in &groups.solo_mains {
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
                    let mut next_score = best_score;
                    for &(dx, dy) in moves {
                        let mut cand = best.clone();
                        if is_center {
                            cand.speakers[idx].pos.x = cand.seat.x;
                        } else {
                            cand.speakers[idx].pos.x += dx;
                        }
                        cand.speakers[idx].pos.y += dy;
                        if candidate_valid(&cand, room, what) {
                            let s = eval_overall_with_kernel(&cand, kernel, grid);
                            if s > next_score + 1e-9 {
                                next_score = s;
                                next_best = cand;
                            }
                        }
                    }
                    if next_score > best_score + 1e-9 {
                        best = next_best;
                        best_score = next_score;
                        improved = true;
                    }
                }
            }

            // 3. Subwoofers (individual 8-neighbour moves).
            if what.subs {
                for &idx in &groups.subs {
                    if cancel.load(Ordering::Relaxed) {
                        return None;
                    }
                    let mut next_best = best.clone();
                    let mut next_score = best_score;
                    for &(dx, dy) in &[
                        (-step, 0.0),
                        (step, 0.0),
                        (0.0, -step),
                        (0.0, step),
                        (-step, -step),
                        (step, -step),
                        (-step, step),
                        (step, step),
                    ] {
                        let mut cand = best.clone();
                        cand.speakers[idx].pos.x += dx;
                        cand.speakers[idx].pos.y += dy;
                        if candidate_valid(&cand, room, what) {
                            let s = eval_overall_with_kernel(&cand, kernel, grid);
                            if s > next_score + 1e-9 {
                                next_score = s;
                                next_best = cand;
                            }
                        }
                    }
                    if next_score > best_score + 1e-9 {
                        best = next_best;
                        best_score = next_score;
                        improved = true;
                    }
                }
            }

            if !improved {
                break;
            }
        }
    }

    Some((best, best_score))
}

/// Search for a better layout (higher [`Scores::overall`]) keeping the way it faces: mirror
/// pairs stay symmetric about the mirror axis, mains stay in front of the seat, nothing closer
/// than 0.1 m to a wall. A layout facing a wall is turned so it faces the front wall, searched,
/// and turned back; one aimed into a corner keeps its seat on the corner's diagonal. Returns
/// the best layout found (the input if nothing is better), or `None` if cancelled.
pub fn optimize(layout: &Layout, what: OptimizeWhat, cancel: &AtomicBool) -> Option<Layout> {
    if cancel.load(Ordering::Relaxed) {
        return None;
    }
    // Pinned things stay put: drop whatever has nothing left to move.
    let groups = classify_speakers(layout);
    let what = OptimizeWhat {
        seat: what.seat && !layout.seat_pinned,
        mains: what.mains
            && (groups.front_lr.is_some() || !groups.other_pairs.is_empty() || !groups.solo_mains.is_empty()),
        subs: what.subs && !groups.subs.is_empty(),
    };
    if layout.speakers.is_empty() || (!what.seat && !what.mains && !what.subs) {
        return Some(layout.clone());
    }
    // Speakers it may move whose cabinets poke through a wall go back inside first: the search
    // only accepts layouts where every movable cabinet fits.
    let fitted;
    let layout = if layout.speakers.iter().any(|sp| {
        let movable = !sp.pinned && if sp.role.is_sub() { what.subs } else { what.mains };
        movable && !cabinet_fits(safe_room(layout.room), layout.seat, sp)
    }) {
        let room = safe_room(layout.room);
        let mut l = layout.clone();
        for sp in &mut l.speakers {
            let movable = !sp.pinned && if sp.role.is_sub() { what.subs } else { what.mains };
            if movable {
                sp.pos = fit_cabinet(room, l.seat, sp);
            }
        }
        fitted = l;
        &fitted
    } else {
        layout
    };
    match Frame::of(layout.mirror_axis()) {
        Some(Frame::Front) => optimize_front(layout, what, cancel),
        Some(frame) => {
            let canon = frame.layout_to(layout);
            let out = optimize_front(&canon, what, cancel)?;
            Some(frame.layout_from(&out, layout))
        }
        None => optimize_diagonal(layout, what, cancel),
    }
}

/// [`optimize`] for a layout aimed into a corner. The seat slides along the mirror axis (the
/// corner's diagonal), the Left/Right pair stays mirrored about it with its distance and spacing
/// searched, a centre speaker sits between them; subwoofers are searched as usual afterwards.
fn optimize_diagonal(layout: &Layout, what: OptimizeWhat, cancel: &AtomicBool) -> Option<Layout> {
    let room = safe_room(layout.room);
    let grid = BassGrid::new();
    let kernel = RoomKernel::new(room, layout.rt60_s, &grid);
    let groups = classify_speakers(layout);
    let a = layout.mirror_axis();
    let lv = left_of(a);
    let o = layout.seat;
    // A layout with something movable standing on a bed or desk loses to any valid candidate.
    let base_score = if movable_clear_of_objects(layout, room, what) {
        eval_overall_with_kernel(layout, &kernel, &grid)
    } else {
        f64::NEG_INFINITY
    };
    let lr = if what.mains { groups.front_lr } else { None };

    let mut best = layout.clone();
    let mut best_score = base_score;

    if what.seat || lr.is_some() {
        // Parameters: seat at o + t·a, pair at o + m·a ± h·lv (current: t = 0, m0, h0).
        let (m0, h0) = lr.map_or((0.0, 0.0), |(li, ri)| {
            let (pl, pr) = (layout.speakers[li].pos, layout.speakers[ri].pos);
            let mid = ((pl.x + pr.x) * 0.5 - o.x, (pl.y + pr.y) * 0.5 - o.y);
            (mid.0 * a.0 + mid.1 * a.1, 0.5 * (pl.x - pr.x).hypot(pl.y - pr.y))
        });
        let build = |t: f64, m: f64, h: f64| -> Option<Layout> {
            let mut cand = layout.clone();
            if what.seat {
                cand.seat.x = o.x + t * a.0;
                cand.seat.y = o.y + t * a.1;
            }
            if let Some((li, ri)) = lr {
                // The pair stays in front of the seat: the layout keeps facing the same corner.
                if h < 0.3 || m - if what.seat { t } else { 0.0 } < 0.5 {
                    return None;
                }
                let (cx, cy) = (o.x + m * a.0, o.y + m * a.1);
                cand.speakers[li].pos.x = cx + h * lv.0;
                cand.speakers[li].pos.y = cy + h * lv.1;
                cand.speakers[ri].pos.x = cx - h * lv.0;
                cand.speakers[ri].pos.y = cy - h * lv.1;
                for &ci in &groups.solo_mains {
                    if cand.speakers[ci].role == Role::Center {
                        cand.speakers[ci].pos.x = cx;
                        cand.speakers[ci].pos.y = cy;
                    }
                }
            }
            candidate_valid(&cand, room, what).then_some(cand)
        };

        let fwd = ray_to_wall(room, o, a).1;
        let back = ray_to_wall(room, o, (-a.0, -a.1)).1;
        let span = |lo: f64, hi: f64, step: f64| -> Vec<f64> {
            let n = ((hi - lo) / step).floor().max(0.0) as usize;
            (0..=n).map(|k| lo + step * k as f64).collect()
        };
        let mut ts = if what.seat { span(-back, fwd, 0.15) } else { Vec::new() };
        ts.push(0.0);
        let mut ms = if lr.is_some() { span(-back, fwd, 0.15) } else { Vec::new() };
        ms.push(m0);
        let tan30 = 30.0_f64.to_radians().tan();

        // Coarse sweep, one thread per slice of seat positions.
        let n_threads = std::thread::available_parallelism().map_or(1, |n| n.get()).min(ts.len()).max(1);
        let chunk = ts.len().div_ceil(n_threads);
        let mut found: Vec<Option<(f64, f64, f64, f64)>> = vec![None; n_threads];
        std::thread::scope(|scope| {
            for (ti, slot) in found.iter_mut().enumerate() {
                let ts_part = &ts[(ti * chunk).min(ts.len())..((ti + 1) * chunk).min(ts.len())];
                let (ms, build, kernel, grid) = (&ms, &build, &kernel, &grid);
                scope.spawn(move || {
                    for &t in ts_part {
                        for &m in ms {
                            if cancel.load(Ordering::Relaxed) {
                                return;
                            }
                            let mut hs = vec![h0];
                            if lr.is_some() {
                                let h60 = (m - t) * tan30;
                                hs.extend([0.7, 0.85, 1.0, 1.15].map(|k| h60 * k));
                            }
                            for &h in &hs {
                                if let Some(cand) = build(t, m, h) {
                                    let sc = eval_overall_with_kernel(&cand, kernel, grid);
                                    if slot.is_none_or(|(b, ..)| sc > b) {
                                        *slot = Some((sc, t, m, h));
                                    }
                                }
                            }
                        }
                    }
                });
            }
        });
        if cancel.load(Ordering::Relaxed) {
            return None;
        }

        let (mut sc, mut t, mut m, mut h) = (base_score, 0.0, m0, h0);
        for (s2, t2, m2, h2) in found.into_iter().flatten() {
            if s2 > sc + 1e-9 {
                (sc, t, m, h) = (s2, t2, m2, h2);
            }
        }
        // Local refinement of (t, m, h).
        for step in [0.08, 0.04, 0.02, 0.01] {
            loop {
                if cancel.load(Ordering::Relaxed) {
                    return None;
                }
                let mut moved = false;
                for (dt, dm, dh) in [
                    (step, 0.0, 0.0),
                    (-step, 0.0, 0.0),
                    (0.0, step, 0.0),
                    (0.0, -step, 0.0),
                    (0.0, 0.0, step),
                    (0.0, 0.0, -step),
                ] {
                    if (dt != 0.0 && !what.seat) || ((dm != 0.0 || dh != 0.0) && lr.is_none()) {
                        continue;
                    }
                    if let Some(cand) = build(t + dt, m + dm, h + dh) {
                        let s2 = eval_overall_with_kernel(&cand, &kernel, &grid);
                        if s2 > sc + 1e-9 {
                            (sc, t, m, h) = (s2, t + dt, m + dm, h + dh);
                            moved = true;
                        }
                    }
                }
                if !moved {
                    break;
                }
            }
        }
        if sc > best_score + 1e-9 {
            if let Some(cand) = build(t, m, h) {
                best = cand;
                best_score = sc;
            }
        }
    }

    if what.subs && best.speakers.iter().any(|s| s.role.is_sub()) {
        let subs_only = OptimizeWhat { seat: false, mains: false, subs: true };
        let out = optimize_front(&best, subs_only, cancel)?;
        let sc = eval_overall_with_kernel(&out, &kernel, &grid);
        if sc > best_score + 1e-9 {
            best = out;
            best_score = sc;
        }
    }

    Some(if best_score > base_score + 1e-9 { best } else { layout.clone() })
}

/// [`optimize`] for a layout facing the front wall: mirror pairs stay symmetric about the
/// seat's x.
fn optimize_front(layout: &Layout, what: OptimizeWhat, cancel: &AtomicBool) -> Option<Layout> {
    if cancel.load(Ordering::Relaxed) {
        return None;
    }
    if layout.speakers.is_empty() || (!what.seat && !what.mains && !what.subs) {
        return Some(layout.clone());
    }

    let room = safe_room(layout.room);
    let grid = BassGrid::new();
    let kernel = RoomKernel::new(room, layout.rt60_s, &grid);
    let groups = classify_speakers(layout);

    let base_score = if movable_clear_of_objects(layout, room, what) {
        eval_overall_with_kernel(layout, &kernel, &grid)
    } else {
        f64::NEG_INFINITY
    };
    // A centred seat stays centred in rectangular rooms, unless furniture is in the way there.
    let seat_blocked = !movable_clear_of_objects(layout, room, OptimizeWhat { seat: true, mains: false, subs: false });
    let lock_seat_x = room.is_rectangular() && (layout.seat.x - room.width * 0.5).abs() <= 0.05 && !seat_blocked;

    // Build coarse candidate seat positions.
    let mut seat_xs = Vec::new();
    if what.seat {
        if lock_seat_x {
            seat_xs.push(room.width * 0.5);
        } else {
            push_unique(&mut seat_xs, room.width * 0.5, 0.3, room.width - 0.3, 0.05);
            push_unique(&mut seat_xs, layout.seat.x, 0.3, room.width - 0.3, 0.05);
            for k in 0..5 {
                let x = 0.3 + (room.width - 0.6).max(0.0) * (k as f64 / 4.0);
                push_unique(&mut seat_xs, x, 0.3, room.width - 0.3, 0.15);
            }
        }
    } else {
        seat_xs.push(layout.seat.x);
    }

    let mut seat_ys = Vec::new();
    if what.seat {
        let min_sy = if !what.mains {
            layout
                .speakers
                .iter()
                .filter(|s| is_front_main(s.role))
                .map(|s| s.pos.y + 0.6)
                .reduce(f64::max)
                .unwrap_or(0.3)
                .max(0.3)
        } else {
            (room.length * 0.28).max(0.85)
        };
        let max_sy = (room.length - 0.35).max(min_sy);
        push_unique(&mut seat_ys, layout.seat.y, min_sy, max_sy, 0.03);
        push_unique(&mut seat_ys, room.length * 0.62, min_sy, max_sy, 0.03);
        push_unique(&mut seat_ys, room.length * 0.38, min_sy, max_sy, 0.03);
        let n_steps = if what.mains { 10 } else { 20 };
        for k in 0..=n_steps {
            let y = min_sy + (max_sy - min_sy) * (k as f64 / n_steps as f64);
            push_unique(&mut seat_ys, y, min_sy, max_sy, 0.06);
        }
    } else {
        seat_ys.push(layout.seat.y);
    }

    let seat_grid: Vec<(f64, f64)> = seat_xs.iter().flat_map(|&sx| seat_ys.iter().map(move |&sy| (sx, sy))).collect();

    // Stage 1A: Coarse global sweep over seat + front mains (multi-threaded).
    let mut seeds: Vec<(f64, Layout)> = vec![(base_score, layout.clone())];

    if what.seat || what.mains {
        let n_threads = std::thread::available_parallelism().map_or(1, |n| n.get()).min(seat_grid.len()).max(1);
        let chunk = seat_grid.len().div_ceil(n_threads);
        let mut thread_results: Vec<Vec<(f64, Layout)>> = vec![Vec::new(); n_threads];

        let kernel_ref = &kernel;
        let grid_ref = &grid;
        let groups_ref = &groups;
        let seat_grid_ref = &seat_grid;

        std::thread::scope(|scope| {
            for (ti, out_vec) in thread_results.iter_mut().enumerate() {
                let start = ti * chunk;
                let end = (start + chunk).min(seat_grid_ref.len());
                if start >= end {
                    continue;
                }
                scope.spawn(move || {
                    // Keep best overall + best close-to-front-wall + best far-from-front-wall.
                    let mut best_all: Option<(f64, Layout)> = None;
                    let mut best_near: Option<(f64, Layout)> = None;
                    let mut best_far: Option<(f64, Layout)> = None;

                    for &(sx, sy) in &seat_grid_ref[start..end] {
                        if cancel.load(Ordering::Relaxed) {
                            return;
                        }
                        if what.mains {
                            if let Some((li, ri)) = groups_ref.front_lr {
                                let max_py = (sy - 0.55).min(room.length - 0.15);
                                if max_py < 0.12 {
                                    continue;
                                }
                                // Explicitly include close-to-wall (<0.25 m) and far (>1.3 m) depths
                                // so both good SBIR regions are always explored.
                                let mut pys = Vec::new();
                                for &p in &[0.14, 0.20, 0.24, 0.50, 0.80, 1.15, 1.35, 1.55, 1.85] {
                                    push_unique(&mut pys, p, 0.12, max_py, 0.04);
                                }
                                push_unique(&mut pys, layout.speakers[li].pos.y, 0.12, max_py, 0.04);

                                let max_hd = (sx - 0.12).min(room.width - 0.12 - sx);
                                if max_hd < 0.30 {
                                    continue;
                                }

                                for &py in &pys {
                                    if cancel.load(Ordering::Relaxed) {
                                        return;
                                    }
                                    let mut hds = Vec::new();
                                    let hd60 = (sy - py) * 30.0_f64.to_radians().tan();
                                    push_unique(&mut hds, hd60, 0.30, max_hd, 0.03);
                                    for k in 0..7 {
                                        let hd = 0.30 + (max_hd - 0.30) * (k as f64 / 6.0);
                                        push_unique(&mut hds, hd, 0.30, max_hd, 0.08);
                                    }
                                    for &hd in &hds {
                                        let mut cand = layout.clone();
                                        cand.seat.x = sx;
                                        cand.seat.y = sy;
                                        set_pair(&mut cand, li, ri, hd, py);
                                        // Keep Center aligned with seat.x and clear of the seat.
                                        for &ci in &groups_ref.solo_mains {
                                            if cand.speakers[ci].role == Role::Center {
                                                cand.speakers[ci].pos.x = sx;
                                                cand.speakers[ci].pos.y = py.min(sy - 0.55).max(0.12);
                                            }
                                        }
                                        if !candidate_valid(&cand, room, what) {
                                            continue;
                                        }
                                        let sc = eval_overall_with_kernel(&cand, kernel_ref, grid_ref);
                                        if best_all.as_ref().is_none_or(|(b, _)| sc > *b) {
                                            best_all = Some((sc, cand.clone()));
                                        }
                                        if py <= 0.26 && best_near.as_ref().is_none_or(|(b, _)| sc > *b) {
                                            best_near = Some((sc, cand.clone()));
                                        }
                                        if py >= 1.25 && best_far.as_ref().is_none_or(|(b, _)| sc > *b) {
                                            best_far = Some((sc, cand));
                                        }
                                    }
                                }
                            } else {
                                // Mains without L/R pair: vary solo mains' y.
                                let mut cand = layout.clone();
                                cand.seat.x = sx;
                                cand.seat.y = sy;
                                if candidate_valid(&cand, room, what) {
                                    let sc = eval_overall_with_kernel(&cand, kernel_ref, grid_ref);
                                    if best_all.as_ref().is_none_or(|(b, _)| sc > *b) {
                                        best_all = Some((sc, cand));
                                    }
                                }
                            }
                        } else {
                            // Seat only.
                            let mut cand = layout.clone();
                            cand.seat.x = sx;
                            cand.seat.y = sy;
                            if candidate_valid(&cand, room, what) {
                                let sc = eval_overall_with_kernel(&cand, kernel_ref, grid_ref);
                                if best_all.as_ref().is_none_or(|(b, _)| sc > *b) {
                                    best_all = Some((sc, cand));
                                }
                            }
                        }
                    }

                    for item in [best_all, best_near, best_far].into_iter().flatten() {
                        out_vec.push(item);
                    }
                });
            }
        });

        if cancel.load(Ordering::Relaxed) {
            return None;
        }
        for v in thread_results {
            seeds.extend(v);
        }
    }

    // Pick up to 4 diverse top seeds to feed into sub search and local refinement.
    seeds.sort_by(|a, b| b.0.total_cmp(&a.0));
    let mut top_seeds: Vec<(f64, Layout)> = Vec::new();
    for (sc, lay) in seeds {
        let distinct = top_seeds.iter().all(|(_, ex)| {
            let sd = (ex.seat.x - lay.seat.x).hypot(ex.seat.y - lay.seat.y);
            let md = groups.front_lr.map_or(0.0, |(li, _)| {
                (ex.speakers[li].pos.x - lay.speakers[li].pos.x).hypot(ex.speakers[li].pos.y - lay.speakers[li].pos.y)
            });
            sd > 0.25 || md > 0.25
        });
        if distinct {
            top_seeds.push((sc, lay));
            if top_seeds.len() >= 4 {
                break;
            }
        }
    }
    if top_seeds.is_empty() {
        top_seeds.push((base_score, layout.clone()));
    }

    // Stage 1B: Coarse global sweep over subwoofers for each top seed (multi-threaded).
    if what.subs && !groups.subs.is_empty() {
        let spots = sub_coarse_spots(room);
        let kernel_ref = &kernel;
        let grid_ref = &grid;
        let subs_ref = &groups.subs;
        let spots_ref = &spots;

        let mut updated: Vec<Option<(f64, Layout)>> = vec![None; top_seeds.len()];
        std::thread::scope(|scope| {
            for (seed_pair, slot) in top_seeds.iter().zip(updated.iter_mut()) {
                let seed_lay = &seed_pair.1;
                let seed_sc = seed_pair.0;
                scope.spawn(move || {
                    let mut cur = seed_lay.clone();
                    let mut cur_sc = seed_sc;

                    // If exactly 2 subs, first test symmetric perimeter pairs (classic mode cancellation).
                    if subs_ref.len() == 2 {
                        let (s0, s1) = (subs_ref[0], subs_ref[1]);
                        for &(x, y) in spots_ref {
                            if cancel.load(Ordering::Relaxed) {
                                return;
                            }
                            let mx = room.width - x;
                            let mut cand = cur.clone();
                            cand.speakers[s0].pos.x = x;
                            cand.speakers[s0].pos.y = y;
                            cand.speakers[s1].pos.x = mx;
                            cand.speakers[s1].pos.y = y;
                            if candidate_valid(&cand, room, what) {
                                let sc = eval_overall_with_kernel(&cand, kernel_ref, grid_ref);
                                if sc > cur_sc + 1e-9 {
                                    cur_sc = sc;
                                    cur = cand;
                                }
                            }
                            // Also opposing front/back midpoints or opposite corners.
                            let my = room.length - y;
                            let mut cand2 = cur.clone();
                            cand2.speakers[s0].pos.x = x;
                            cand2.speakers[s0].pos.y = y;
                            cand2.speakers[s1].pos.x = mx;
                            cand2.speakers[s1].pos.y = my;
                            if candidate_valid(&cand2, room, what) {
                                let sc = eval_overall_with_kernel(&cand2, kernel_ref, grid_ref);
                                if sc > cur_sc + 1e-9 {
                                    cur_sc = sc;
                                    cur = cand2;
                                }
                            }
                        }
                    }

                    // Coordinate sweep over each individual sub (2 rounds if multiple subs).
                    let rounds = if subs_ref.len() > 1 { 2 } else { 1 };
                    for _ in 0..rounds {
                        let mut changed = false;
                        for &si in subs_ref {
                            if cancel.load(Ordering::Relaxed) {
                                return;
                            }
                            let mut best_sub = cur.clone();
                            let mut best_sub_sc = cur_sc;
                            for &(x, y) in spots_ref {
                                let mut cand = cur.clone();
                                cand.speakers[si].pos.x = x;
                                cand.speakers[si].pos.y = y;
                                if candidate_valid(&cand, room, what) {
                                    let sc = eval_overall_with_kernel(&cand, kernel_ref, grid_ref);
                                    if sc > best_sub_sc + 1e-9 {
                                        best_sub_sc = sc;
                                        best_sub = cand;
                                    }
                                }
                            }
                            if best_sub_sc > cur_sc + 1e-9 {
                                cur = best_sub;
                                cur_sc = best_sub_sc;
                                changed = true;
                            }
                        }
                        if !changed {
                            break;
                        }
                    }
                    *slot = Some((cur_sc, cur));
                });
            }
        });

        if cancel.load(Ordering::Relaxed) {
            return None;
        }
        for (dst, src) in top_seeds.iter_mut().zip(updated) {
            if let Some(v) = src {
                *dst = v;
            }
        }
    }

    // Stage 2: Parallel local refinement of the top seeds (plus the original layout).
    top_seeds.sort_by(|a, b| b.0.total_cmp(&a.0));
    top_seeds.truncate(3);
    if top_seeds.iter().all(|(_, l)| l != layout) {
        top_seeds.push((base_score, layout.clone()));
    }

    let mut refined: Vec<Option<(Layout, f64)>> = vec![None; top_seeds.len()];
    let kernel_ref = &kernel;
    let grid_ref = &grid;
    let groups_ref = &groups;

    std::thread::scope(|scope| {
        for ((_, seed), slot) in top_seeds.iter().zip(refined.iter_mut()) {
            scope.spawn(move || {
                *slot = refine_local(seed, groups_ref, what, lock_seat_x, kernel_ref, grid_ref, cancel);
            });
        }
    });

    if cancel.load(Ordering::Relaxed) {
        return None;
    }

    let mut best_layout = layout.clone();
    let mut best_score = base_score;
    for item in refined.into_iter().flatten() {
        if item.1 > best_score + 1e-9 {
            best_score = item.1;
            best_layout = item.0;
        }
    }
    Some(best_layout)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    fn living_room() -> RoomDims {
        ROOM_PRESETS[2].1
    }

    /// The map's value at its best cell.
    fn value_at_best(map: &Heatmap, room: RoomDims) -> f64 {
        let (bx, by) = map.best.expect("best cell");
        let i = ((bx / room.width * map.nx as f64) as usize).min(map.nx - 1);
        let j = ((by / room.length * map.ny as f64) as usize).min(map.ny - 1);
        map.values[j * map.nx + i]
    }

    #[test]
    fn presets_are_inside_room_and_symmetric() {
        let all_presets =
            [LayoutPreset::Stereo, LayoutPreset::StereoSub, LayoutPreset::StereoTwoSubs, LayoutPreset::Surround51];
        for &(_, room) in &ROOM_PRESETS {
            for preset in all_presets {
                let lay = Layout::preset(room, preset);
                assert!(lay.seat.x >= 0.05 && lay.seat.x <= room.width - 0.05);
                assert!(lay.seat.y >= 0.05 && lay.seat.y <= room.length - 0.05);
                assert!(lay.seat.z >= 0.05 && lay.seat.z <= room.height - 0.05);
                assert!((lay.seat.x - room.width * 0.5).abs() < 1e-9);
                for sp in &lay.speakers {
                    assert!(sp.pos.x >= 0.05 && sp.pos.x <= room.width - 0.05, "{preset:?} {sp:?}");
                    assert!(sp.pos.y >= 0.05 && sp.pos.y <= room.length - 0.05, "{preset:?} {sp:?}");
                    assert!(sp.pos.z >= 0.05 && sp.pos.z <= room.height - 0.05, "{preset:?} {sp:?}");
                }
                // Check every mirror pair is symmetric about the room centre line.
                for (i, sp) in lay.speakers.iter().enumerate() {
                    if let Some(j) = lay.mirror_of(i) {
                        let p = lay.speakers[j].pos;
                        assert!((sp.pos.x + p.x - room.width).abs() < 1e-9, "{preset:?} {i} {j}");
                        assert!((sp.pos.y - p.y).abs() < 1e-9, "{preset:?} {i} {j}");
                        assert!((sp.pos.z - p.z).abs() < 1e-9, "{preset:?} {i} {j}");
                    }
                }
                if preset == LayoutPreset::StereoTwoSubs {
                    let subs: Vec<_> = lay.speakers.iter().filter(|s| s.role.is_sub()).collect();
                    assert_eq!(subs.len(), 2);
                    assert!((subs[0].pos.x + subs[1].pos.x - room.width).abs() < 1e-9);
                }
            }
        }
    }

    #[test]
    fn mirror_of_and_spot_for_new_and_clamp() {
        let mut lay = Layout::preset(living_room(), LayoutPreset::Surround51);
        assert_eq!(lay.mirror_of(0), Some(1));
        assert_eq!(lay.mirror_of(1), Some(0));
        assert_eq!(lay.mirror_of(2), None); // Center
        assert_eq!(lay.mirror_of(3), None); // Sub
        assert_eq!(lay.mirror_of(4), Some(5)); // SL <-> SR
        assert_eq!(lay.mirror_of(5), Some(4));
        assert_eq!(lay.mirror_of(99), None);

        // Adding a new Sub must not land on top of existing speakers or seat.
        let p = lay.spot_for_new(Role::Sub);
        assert!(p.x >= 0.05 && p.x <= lay.room.width - 0.05);
        assert!(p.y >= 0.05 && p.y <= lay.room.length - 0.05);
        for sp in &lay.speakers {
            assert!((p.x - sp.pos.x).hypot(p.y - sp.pos.y) >= 0.30, "{p:?} vs {:?}", sp.pos);
        }

        // Shrinking the room and clamping brings everything inside with >= 5 cm margin.
        lay.room = RoomDims::new(2.5, 3.0, 2.2);
        lay.clamp_into_room();
        assert!(lay.seat.x >= 0.05 && lay.seat.x <= 2.45);
        assert!(lay.seat.y >= 0.05 && lay.seat.y <= 2.95);
        for sp in &lay.speakers {
            assert!(sp.pos.x >= 0.05 && sp.pos.x <= 2.45);
            assert!(sp.pos.y >= 0.05 && sp.pos.y <= 2.95);
            assert!(sp.pos.z >= 0.05 && sp.pos.z <= 2.15);
        }
    }

    #[test]
    fn analyze_scores_curve_modes_reflections_and_boundaries() {
        let lay = Layout::preset(living_room(), LayoutPreset::StereoSub);
        let a = analyze(&lay);
        assert!(a.scores.overall.is_finite() && (0.0..=100.0).contains(&a.scores.overall));
        assert!(a.scores.bass.is_finite() && (0.0..=100.0).contains(&a.scores.bass));
        assert!(a.scores.boundary.is_finite() && (0.0..=100.0).contains(&a.scores.boundary));
        assert!(a.scores.rough_db.is_finite() && a.scores.rough_db >= 0.0);
        assert!(a.scores.consistency.is_some_and(|c| c.is_finite() && (0.0..=100.0).contains(&c)));
        assert!(a.scores.image.is_some_and(|im| im.is_finite() && (0.0..=100.0).contains(&im)));

        // Curve runs from 20 to 250 Hz, normalized over 40–160 Hz.
        assert!((a.curve.first().unwrap().0 - 20.0).abs() < 1e-6);
        assert!((a.curve.last().unwrap().0 - 250.0).abs() < 1e-6);
        assert!(a.curve.iter().all(|(f, db)| f.is_finite() && db.is_finite()));
        let mid: Vec<f64> = a.curve.iter().filter(|(f, _)| (40.0..=160.0).contains(f)).map(|(_, db)| *db).collect();
        let mean_mid = mid.iter().sum::<f64>() / mid.len() as f64;
        assert!(mean_mid.abs() < 1e-6, "mean over 40–160 Hz was {mean_mid}");

        // Modes: 8 lowest, valid labels and at_seat in 0..=1.
        assert_eq!(a.modes.len(), 8);
        assert!(a.modes.windows(2).all(|w| w[0].hz <= w[1].hz));
        assert!(a.modes.iter().all(|m| (0.0..=1.0).contains(&m.at_seat) && !m.label.is_empty()));
        assert_eq!(a.modes[0].label, "Length 1st");

        // Boundaries: one per non-sub speaker.
        assert_eq!(a.boundaries.len(), 2);

        // Reflections: two per non-sub speaker, lying strictly on Left (x=0) and Right (x=width) walls.
        assert_eq!(a.reflections.len(), 4);
        for r in &a.reflections {
            match r.wall {
                Wall::Left => assert!((r.x - 0.0).abs() < 1e-12),
                Wall::Right => assert!((r.x - lay.room.width).abs() < 1e-12),
                _ => panic!("unexpected reflection wall {:?}", r.wall),
            }
            assert!(r.y >= 0.0 && r.y <= lay.room.length);
            assert!(r.extra_m >= 0.0 && r.extra_m.is_finite());
        }

        assert!(a.tips.len() <= 5);
    }

    #[test]
    fn symmetric_60_deg_image_beats_asymmetric() {
        let room = living_room();
        let mut sym = Layout::preset(room, LayoutPreset::Stereo);
        // Equilateral 60° triangle: seat at y = 3.2, speakers at y = 1.2 => dy = 2.0, half_dx = 2 / sqrt(3) ≈ 1.1547.
        sym.seat = Point3::new(room.width * 0.5, 3.2, 1.1);
        let half = 2.0 / 3.0_f64.sqrt();
        sym.speakers[0].pos = Point3::new(room.width * 0.5 - half, 1.2, 1.0);
        sym.speakers[1].pos = Point3::new(room.width * 0.5 + half, 1.2, 1.0);

        let a_sym = analyze(&sym);
        let img_sym = a_sym.scores.image.unwrap();
        assert!(img_sym >= 90.0, "expected >= 90, got {img_sym}");
        assert!((a_sym.stereo_angle_deg.unwrap() - 60.0).abs() < 0.1);
        assert!(a_sym.distance_diff_m.unwrap() < 1e-9);

        let mut asym = sym.clone();
        asym.speakers[0].pos.x -= 0.4;
        asym.speakers[0].pos.y += 0.35;
        let a_asym = analyze(&asym);
        let img_asym = a_asym.scores.image.unwrap();
        assert!(img_asym < img_sym - 20.0, "sym={img_sym}, asym={img_asym}");
    }

    #[test]
    fn seat_at_50_percent_scores_worse_bass_than_38_percent() {
        // Classic 38 % rule physics check: at exactly 50 % of the room length every odd length
        // mode (1st, 3rd, 5th) has a pressure null at the seat (cos(n*pi/2) = 0), leaving deep
        // gaps between even modes. Sitting at 38 % of the length avoids that null and keeps
        // direct-to-reverberant ratio higher, scoring noticeably smoother bass — both on the
        // standard Stereo preset and even more clearly when speakers are near the front wall
        // (avoiding the 107 Hz front-wall SBIR canyon at y = 0.8 m).
        let room = living_room();

        let mut preset_50 = Layout::preset(room, LayoutPreset::Stereo);
        preset_50.seat.y = 0.50 * room.length;
        let mut preset_38 = preset_50.clone();
        preset_38.seat.y = 0.38 * room.length;
        let a50 = analyze(&preset_50);
        let a38 = analyze(&preset_38);
        assert!(
            a38.scores.bass > a50.scores.bass && a38.scores.rough_db < a50.scores.rough_db,
            "preset 38% bass {:.1} ({:.2} dB) vs 50% bass {:.1} ({:.2} dB)",
            a38.scores.bass,
            a38.scores.rough_db,
            a50.scores.bass,
            a50.scores.rough_db
        );

        let mut near_50 = preset_50;
        near_50.speakers[0].pos.y = 0.20;
        near_50.speakers[1].pos.y = 0.20;
        let mut near_38 = near_50.clone();
        near_38.seat.y = 0.38 * room.length;
        let b50 = analyze(&near_50);
        let b38 = analyze(&near_38);
        assert!(
            b38.scores.bass > b50.scores.bass + 10.0,
            "near-wall 38% bass {:.1} ({:.2} dB) vs 50% bass {:.1} ({:.2} dB)",
            b38.scores.bass,
            b38.scores.rough_db,
            b50.scores.bass,
            b50.scores.rough_db
        );
    }

    #[test]
    fn kernel_matches_modal_model_transfer() {
        let room = living_room();
        let grid = BassGrid::new();
        let kernel = RoomKernel::new(room, 0.4, &grid);
        let sp = Point3::new(1.1, 0.8, 1.0);
        let rcv = Point3::new(2.25, 3.72, 1.1);
        let h_ref = kernel.model.transfer(&kernel.model.shapes(&sp), &kernel.model.shapes(&rcv), &grid.fine);
        let mut ref_pw = [0.0; FINE_POINTS];
        for (dst, (v, &f)) in ref_pw.iter_mut().zip(h_ref.iter().zip(&grid.fine)) {
            *dst = (v * bookshelf_hp(f)).norm_sqr();
        }
        let ref_db = smooth_sixth_oct(&ref_pw);
        let (_, _, _, k_db) =
            kernel.eval_bass(&[PlannedSpeaker::new(Role::Left, sp)], &[rcv], 80.0, EqPlan::None, &grid);
        let max_err = ref_db.iter().zip(&k_db).map(|(a, b)| (a - b).abs()).fold(0.0, f64::max);
        assert!(max_err < 1e-11, "max err = {max_err}");
    }

    #[test]
    fn heatmaps_area_variants_sub_surround_and_edge_cases() {
        let cancel = AtomicBool::new(false);
        let room = living_room();

        // Check fast-vs-direct agreement for area = 0, 1, 2 on both Seat and Speaker maps.
        for area in [0u8, 1, 2] {
            let mut lay = Layout::preset(room, LayoutPreset::StereoSub);
            lay.area = area;
            let smap = heatmap(&lay, MapKind::Seat, 3.0, &cancel).unwrap();
            let (bx, by) = smap.best.unwrap();
            let mut at_best = lay.clone();
            at_best.seat.x = bx;
            at_best.seat.y = by;
            let fast = value_at_best(&smap, room);
            let direct = analyze(&at_best).scores.overall / 100.0;
            assert!((fast - direct).abs() < 1e-6, "Seat area={area}: fast={fast} direct={direct}");

            let spmap = heatmap(&lay, MapKind::Speaker { index: 2, mirror: true }, 3.0, &cancel).unwrap();
            // Sub is allowed behind the seat (y > seat.y).
            let ys: Vec<f64> = (0..spmap.ny).map(|j| (j as f64 + 0.5) * room.length / spmap.ny as f64).collect();
            let has_behind = ys.iter().enumerate().any(|(j, &y)| {
                y > lay.seat.y + 0.8 && (0..spmap.nx).any(|i| spmap.values[j * spmap.nx + i].is_finite())
            });
            assert!(has_behind, "Subwoofer should be allowed behind the seat");
            let (sx, sy) = spmap.best.unwrap();
            let mut at_sub = lay.clone();
            at_sub.speakers[2].pos.x = sx;
            at_sub.speakers[2].pos.y = sy;
            let fast_s = value_at_best(&spmap, room);
            let direct_s = analyze(&at_sub).scores.overall / 100.0;
            assert!((fast_s - direct_s).abs() < 1e-6, "Sub area={area}: fast={fast_s} direct={direct_s}");
        }

        // Surround speaker in 5.1 is allowed behind the seat and matches direct analyze.
        let lay51 = Layout::preset(room, LayoutPreset::Surround51);
        let sur_map = heatmap(&lay51, MapKind::Speaker { index: 4, mirror: true }, 3.0, &cancel).unwrap();
        let (sx, sy) = sur_map.best.unwrap();
        let mut at_sur = lay51.clone();
        at_sur.speakers[4].pos.x = sx;
        at_sur.speakers[4].pos.y = sy;
        at_sur.speakers[5].pos.x = 2.0 * lay51.seat.x - sx;
        at_sur.speakers[5].pos.y = sy;
        let fast_sur = value_at_best(&sur_map, room);
        let direct_sur = analyze(&at_sur).scores.overall / 100.0;
        assert!((fast_sur - direct_sur).abs() < 1e-6, "Surround: fast={fast_sur} direct={direct_sur}");

        // Unmirrored Left speaker heatmap agrees with direct analyze.
        let lay2 = Layout::preset(room, LayoutPreset::Stereo);
        let unmir = heatmap(&lay2, MapKind::Speaker { index: 0, mirror: false }, 3.0, &cancel).unwrap();
        let (lx, ly) = unmir.best.unwrap();
        let mut at_l = lay2.clone();
        at_l.speakers[0].pos.x = lx;
        at_l.speakers[0].pos.y = ly;
        let fast_l = value_at_best(&unmir, room);
        let direct_l = analyze(&at_l).scores.overall / 100.0;
        assert!((fast_l - direct_l).abs() < 1e-6, "Unmirrored L: fast={fast_l} direct={direct_l}");

        // Out-of-range speaker index and empty speaker layout do not panic.
        let bad = heatmap(&lay2, MapKind::Speaker { index: 99, mirror: true }, 3.0, &cancel).unwrap();
        assert!(bad.values.iter().all(|v| v.is_nan()) && bad.best.is_none());

        let mut empty = lay2;
        empty.speakers.clear();
        let a_empty = analyze(&empty);
        assert_eq!(a_empty.scores.overall, 0.0);
        assert_eq!(a_empty.curve.len(), OUT_POINTS);
        let f_empty = heatmap(&empty, MapKind::Frequency { hz: 60.0 }, 3.0, &cancel).unwrap();
        assert!(f_empty.values.iter().all(|&v| v == 0.0));
        assert_eq!(optimize(&empty, OptimizeWhat { seat: true, mains: true, subs: true }, &cancel), Some(empty));
    }

    #[test]
    fn boundary_power_reproduces_allison() {
        // In free space the power is 0 dB; against three surfaces at low frequencies, +9 dB.
        let far = boundary_power_db(50.0, 50.0, 50.0);
        assert!(far.iter().all(|v| v.abs() < 0.3), "{far:?}");
        let corner = boundary_power_db(0.01, 0.01, 0.01);
        assert!((corner[0] - 10.0 * 8f64.log10()).abs() < 0.1, "{}", corner[0]);
        // Equal distances to the floor and two walls: one deep dip near 100 Hz (Allison's case).
        let equal = boundary_power(1.0, 1.0, 1.0);
        assert!(equal.dip_db < -9.0 && (85.0..125.0).contains(&equal.dip_hz), "{equal:?}");
        assert!(equal.quality < 0.05);
        // Staggered distances spread it out; close to a wall, the dip moves up out of the band.
        let staggered = boundary_power(0.75, 0.45, 1.05);
        assert!(staggered.dip_db > -4.0 && staggered.quality > 0.75, "{staggered:?}");
        let flush = boundary_power(0.6, 0.1, 0.9);
        assert!(flush.quality > staggered.quality, "{flush:?}");
        // The suggested end-wall distances beat the equal ones and leave room for the cabinet.
        let (near, far) = better_end_distances(1.0, 1.0, 0.25, 6.0);
        let (near, far) = (near.unwrap(), far.unwrap());
        assert!(near.0 >= 0.3 - 1e-9 && near.0 <= 0.6 && near.1 > equal.quality + 0.3, "{near:?}");
        assert!(far.0 >= 0.65 && far.1 > equal.quality + 0.3, "{far:?}");

        // In a layout: staggering the distances raises the boundary score.
        let room = living_room();
        let mut lay = Layout::preset(room, LayoutPreset::Stereo);
        lay.speakers[0].pos = Point3::new(1.0, 1.0, 1.0);
        lay.speakers[1].pos = Point3::new(room.width - 1.0, 1.0, 1.0);
        let worst = analyze(&lay);
        let b = worst.boundaries[0];
        assert_eq!((b.side, b.end), ((Wall::Left, 1.0), (Wall::Front, 1.0)));
        assert!((b.floor_m - 1.0).abs() < 1e-12 && b.dip_db < -9.0);
        lay.speakers[0].pos.y = 0.45;
        lay.speakers[1].pos.y = 0.45;
        lay.speakers[0].pos.x = 0.75;
        lay.speakers[1].pos.x = room.width - 0.75;
        assert!(analyze(&lay).scores.boundary > worst.scores.boundary + 40.0);
    }

    #[test]
    fn modes_ring_longest_on_the_axes_and_proportions_are_checked() {
        let a = analyze(&Layout::default());
        let rt = Layout::default().rt60_s;
        for m in &a.modes {
            let axial = m.n.iter().filter(|&&k| k > 0).count() == 1;
            assert!(m.t60_s >= rt - 1e-9, "{m:?}");
            if axial {
                assert!(m.t60_s > 1.2 * rt, "{m:?}");
            }
        }
        // Schroeder frequency of a 70 m³ room at 0.4 s: ≈ 150 Hz.
        assert!((a.schroeder_hz - 2000.0 * (rt / 70.2f64).sqrt()).abs() < 1e-6, "{}", a.schroeder_hz);
        // 4 × 4 × 2 m: equal width and length, and 2:1 against the height.
        let (hz, ma, mb) = coincident_axial_modes(RoomDims::new(4.0, 4.0, 2.0)).unwrap();
        assert!((hz - SPEED_OF_SOUND / 8.0).abs() < 1e-9, "{hz} {ma:?} {mb:?}");
        // 4.5 × 6 × 2.6 m (3:4, not a whole-number ratio) and 4.2 × 5.5 × 2.5: nothing to report.
        assert!(coincident_axial_modes(living_room()).is_none());
        assert!(coincident_axial_modes(RoomDims::new(4.2, 5.5, 2.5)).is_none());
        let mut lay = Layout::preset(RoomDims::new(4.0, 6.0, 2.0), LayoutPreset::Stereo);
        lay.rt60_s = 0.4;
        assert!(analyze(&lay).tips.iter().any(|t| t.text.contains("proportions")));
    }

    #[test]
    fn tips_cover_warnings_and_good_news() {
        let room = living_room();
        // Problematic layout: seat near the back wall, and the woofers 1 m from the front wall, the
        // side walls and the floor alike (Allison's worst case).
        let mut bad = Layout::preset(room, LayoutPreset::Stereo);
        bad.seat.y = room.length - 0.30;
        bad.speakers[0].pos = Point3::new(1.0, 1.0, 1.0);
        bad.speakers[1].pos = Point3::new(room.width - 1.0, 1.0, 1.0);
        let a_bad = analyze(&bad);
        assert!(a_bad.tips.iter().any(|t| t.kind == TipKind::Warn && t.text.contains("back wall")));
        assert!(a_bad.tips.iter().any(|t| t.kind == TipKind::Warn
            && t.full().contains("Left and right sit")
            && t.full().contains("front wall")
            && t.full().contains("similar distances")));

        // Seat in the exact middle of the room triggers the 50 % warning.
        let mut mid = Layout::preset(room, LayoutPreset::Stereo);
        mid.seat.y = 0.50 * room.length;
        let a_mid = analyze(&mid);
        assert!(a_mid.tips.iter().any(|t| t.kind == TipKind::Warn && t.text.contains("middle of the room")));

        // Spot-on 60° triangle gives Good news.
        let mut good = Layout::preset(room, LayoutPreset::Stereo);
        good.seat = Point3::new(room.width * 0.5, 2.8, 1.1);
        let half = (2.8 - 0.2) * 30.0_f64.to_radians().tan();
        good.speakers[0].pos = Point3::new(room.width * 0.5 - half, 0.2, 1.0);
        good.speakers[1].pos = Point3::new(room.width * 0.5 + half, 0.2, 1.0);
        let a_good = analyze(&good);
        assert!(a_good.tips.iter().any(|t| t.kind == TipKind::Good && t.text.contains("Stereo triangle")));
    }

    #[test]
    fn heatmaps_sizes_nan_rules_consistency_and_cancel() {
        let lay = Layout::preset(living_room(), LayoutPreset::StereoSub);
        let cancel = AtomicBool::new(false);

        // Seat heatmap.
        let smap = heatmap(&lay, MapKind::Seat, 4.0, &cancel).unwrap();
        assert_eq!(smap.values.len(), smap.nx * smap.ny);
        assert!(smap.nx <= 96 && smap.ny <= 96);
        assert!(smap.phase.is_none());
        assert!(smap.values.iter().all(|v| v.is_finite()), "the seat map scores every spot");
        assert!(smap.values.iter().filter(|v| v.is_finite()).all(|&v| (0.0..=1.0).contains(&v)));
        let (bx, by) = smap.best.expect("best seat cell");
        assert!(bx >= 0.3 && bx <= lay.room.width - 0.3);
        assert!(by >= 0.3 && by <= lay.room.length - 0.3);
        assert!(by >= lay.speakers[0].pos.y + 0.6);
        let cur = smap.current.unwrap();
        let direct = analyze(&lay).scores.overall / 100.0;
        assert!((cur - direct).abs() < 1e-9, "cur={cur} direct={direct}");

        // Verify the fast separable Seat evaluator agrees with analyze() at the best cell.
        let mut at_best = lay.clone();
        at_best.seat.x = bx;
        at_best.seat.y = by;
        let best_cell_val = value_at_best(&smap, lay.room);
        let direct_best = analyze(&at_best).scores.overall / 100.0;
        assert!((best_cell_val - direct_best).abs() < 1e-6, "fast={best_cell_val} direct={direct_best}");

        // Speaker heatmap with mirror.
        let spmap = heatmap(&lay, MapKind::Speaker { index: 0, mirror: true }, 4.0, &cancel).unwrap();
        assert_eq!(spmap.values.len(), spmap.nx * spmap.ny);
        assert!(spmap.values.iter().all(|v| v.is_finite()), "the speaker map scores every spot");
        let (sx, sy) = spmap.best.expect("best speaker cell");
        assert!(sx >= 0.1 && sx <= lay.room.width - 0.1);
        assert!(sy >= 0.1 && sy <= lay.room.length - 0.1);
        assert!((sx - lay.seat.x).hypot(sy - lay.seat.y) >= 0.7 - 1e-9);
        assert!((sx - lay.seat.x).abs() >= 0.3);
        let mut at_sp_best = lay.clone();
        at_sp_best.speakers[0].pos.x = sx;
        at_sp_best.speakers[0].pos.y = sy;
        at_sp_best.speakers[1].pos.x = 2.0 * lay.seat.x - sx;
        at_sp_best.speakers[1].pos.y = sy;
        let sp_best_val = value_at_best(&spmap, lay.room);
        let sp_direct = analyze(&at_sp_best).scores.overall / 100.0;
        assert!((sp_best_val - sp_direct).abs() < 1e-6, "fast={sp_best_val} direct={sp_direct}");

        // Frequency map.
        let fmap = heatmap(&lay, MapKind::Frequency { hz: 57.0 }, 4.0, &cancel).unwrap();
        assert_eq!(fmap.values.len(), fmap.nx * fmap.ny);
        assert!(fmap.values.iter().all(|v| v.is_finite()));
        let mean_db = fmap.values.iter().sum::<f64>() / fmap.values.len() as f64;
        assert!(mean_db.abs() < 1e-9);
        let ph = fmap.phase.as_ref().unwrap();
        assert_eq!(ph.len(), fmap.nx * fmap.ny);
        assert!(ph.iter().all(|&p| p.is_finite() && (-PI - 1e-9..=PI + 1e-9).contains(&p)));
        assert!(fmap.best.is_none() && fmap.current.is_none());

        // Clamping at <= 96 cells per side even for high resolution.
        let hi = heatmap(&lay, MapKind::Frequency { hz: 60.0 }, 50.0, &cancel).unwrap();
        assert!(hi.nx <= 96 && hi.ny <= 96);

        // Cancellation returns None.
        let cancelled = AtomicBool::new(true);
        assert!(heatmap(&lay, MapKind::Seat, 4.0, &cancelled).is_none());
        assert!(heatmap(&lay, MapKind::Speaker { index: 0, mirror: true }, 4.0, &cancelled).is_none());
        assert!(heatmap(&lay, MapKind::Frequency { hz: 60.0 }, 4.0, &cancelled).is_none());
    }

    #[test]
    fn optimize_never_lowers_overall_and_respects_constraints() {
        let lay = Layout::preset(living_room(), LayoutPreset::StereoSub);
        let before = analyze(&lay).scores.overall;
        let cancel = AtomicBool::new(false);

        let what_all = OptimizeWhat { seat: true, mains: true, subs: true };
        let opt = optimize(&lay, what_all, &cancel).unwrap();
        let after = analyze(&opt).scores.overall;
        assert!(after >= before - 1e-9, "before={before}, after={after}");
        assert!(after > before + 5.0, "expected meaningful improvement: before={before:.1}, after={after:.1}");
        // Seat stayed on the room's centre line.
        assert!((opt.seat.x - lay.room.width * 0.5).abs() < 1e-9);
        // L/R stayed mirrored about seat.x and in front of seat.
        assert!((opt.speakers[0].pos.x + opt.speakers[1].pos.x - 2.0 * opt.seat.x).abs() < 1e-9);
        assert!((opt.speakers[0].pos.y - opt.speakers[1].pos.y).abs() < 1e-9);
        assert!(opt.speakers[0].pos.y <= opt.seat.y - 0.5 + 1e-9);
        for sp in &opt.speakers {
            assert!(sp.pos.x >= 0.1 - 1e-9 && sp.pos.x <= lay.room.width - 0.1 + 1e-9);
            assert!(sp.pos.y >= 0.1 - 1e-9 && sp.pos.y <= lay.room.length - 0.1 + 1e-9);
        }

        // Subs-only must leave seat and mains untouched.
        let what_sub = OptimizeWhat { seat: false, mains: false, subs: true };
        let opt_sub = optimize(&lay, what_sub, &cancel).unwrap();
        assert_eq!(opt_sub.seat, lay.seat);
        assert_eq!(opt_sub.speakers[0], lay.speakers[0]);
        assert_eq!(opt_sub.speakers[1], lay.speakers[1]);
        assert!(analyze(&opt_sub).scores.overall >= before - 1e-9);

        // Cancelled returns None.
        let cancelled = AtomicBool::new(true);
        assert!(optimize(&lay, what_all, &cancelled).is_none());
    }

    #[test]
    #[ignore]
    fn timing_benchmarks() {
        let cancel = AtomicBool::new(false);

        let lay_51 = Layout::preset(ROOM_PRESETS[3].1, LayoutPreset::Surround51);
        let t0 = Instant::now();
        let mut a_last = Analysis::default();
        for _ in 0..10 {
            a_last = analyze(&lay_51);
        }
        let analyze_ms = t0.elapsed().as_secs_f64() * 1000.0 / 10.0;

        let lay_21 = Layout::preset(ROOM_PRESETS[2].1, LayoutPreset::StereoSub);

        let t1 = Instant::now();
        let smap = heatmap(&lay_21, MapKind::Seat, 10.0, &cancel).unwrap();
        let seat_ms = t1.elapsed().as_secs_f64() * 1000.0;

        let t2 = Instant::now();
        let spmap = heatmap(&lay_21, MapKind::Speaker { index: 0, mirror: true }, 10.0, &cancel).unwrap();
        let speaker_ms = t2.elapsed().as_secs_f64() * 1000.0;

        let t3 = Instant::now();
        let fmap = heatmap(&lay_21, MapKind::Frequency { hz: 57.0 }, 10.0, &cancel).unwrap();
        let freq_ms = t3.elapsed().as_secs_f64() * 1000.0;

        let t4 = Instant::now();
        let opt = optimize(&lay_21, OptimizeWhat { seat: true, mains: true, subs: true }, &cancel).unwrap();
        let opt_ms = t4.elapsed().as_secs_f64() * 1000.0;

        let corner = lay_21.arrange(Anchor::FrontLeft);
        let t5 = Instant::now();
        let cmap = heatmap(&corner, MapKind::Speaker { index: 0, mirror: true }, 10.0, &cancel).unwrap();
        let corner_map_ms = t5.elapsed().as_secs_f64() * 1000.0;
        let t6 = Instant::now();
        let copt = optimize(&corner, OptimizeWhat { seat: true, mains: true, subs: true }, &cancel).unwrap();
        let corner_opt_ms = t6.elapsed().as_secs_f64() * 1000.0;

        println!("=== Room Planner Timings ===");
        println!("heatmap Speaker, corner ({}x{}):       {corner_map_ms:.2} ms", cmap.nx, cmap.ny);
        println!(
            "optimize, corner:                     {corner_opt_ms:.2} ms  (overall {:.1} -> {:.1})",
            analyze(&corner).scores.overall,
            analyze(&copt).scores.overall
        );
        println!("analyze (5.1, 5x7 m):                 {analyze_ms:.2} ms  (overall {:.1})", a_last.scores.overall);
        println!("heatmap Seat (2.1, 4.5x6 m, {}x{}):   {seat_ms:.2} ms  (best {:?})", smap.nx, smap.ny, smap.best);
        println!(
            "heatmap Speaker (2.1, 4.5x6 m, {}x{}):{speaker_ms:.2} ms  (best {:?})",
            spmap.nx, spmap.ny, spmap.best
        );
        println!("heatmap Freq (2.1, 4.5x6 m, {}x{}):   {freq_ms:.2} ms", fmap.nx, fmap.ny);
        println!(
            "optimize (2.1, 4.5x6 m):              {opt_ms:.2} ms  (overall {:.1} -> {:.1})",
            analyze(&lay_21).scores.overall,
            analyze(&opt).scores.overall
        );
    }

    #[test]
    fn best_seat_stays_near_the_centre_line_of_a_stereo_pair() {
        // Regression: with the pair pushed to the front corners, smooth bass at a seat against a
        // side wall used to outweigh a stereo image of zero and win the seat map.
        let mut lay = Layout::preset(living_room(), LayoutPreset::StereoSub);
        let (li, ri) = find_lr(&lay.speakers).unwrap();
        lay.speakers[li].pos = Point3::new(0.66, 0.14, 1.0);
        lay.speakers[ri].pos = Point3::new(3.84, 0.14, 1.0);
        let cancel = AtomicBool::new(false);
        let map = heatmap(&lay, MapKind::Seat, 10.0, &cancel).unwrap();
        let (bx, _) = map.best.unwrap();
        assert!((bx - 2.25).abs() < 0.5, "best seat at x = {bx}");
    }

    fn stereo_with(room: RoomDims, seat: Point3, l: Point3, r: Point3) -> Layout {
        let mut lay = Layout::preset(room, LayoutPreset::Stereo);
        lay.seat = seat;
        lay.speakers[0].pos = l;
        lay.speakers[1].pos = r;
        lay
    }

    #[test]
    fn seat_turns_to_speakers_behind_or_level_with_it() {
        let room = living_room();
        // Front-facing 60° triangle and the same triangle turned around (speakers behind the
        // seat's old direction, near the back wall): same image, seat faces the back wall.
        let half = 2.0 / 3.0_f64.sqrt();
        let front = stereo_with(
            room,
            Point3::new(2.25, 3.2, 1.1),
            Point3::new(2.25 - half, 1.2, 1.0),
            Point3::new(2.25 + half, 1.2, 1.0),
        );
        let back = stereo_with(
            room,
            Point3::new(2.25, 2.8, 1.1),
            Point3::new(2.25 + half, 4.8, 1.0),
            Point3::new(2.25 - half, 4.8, 1.0),
        );
        assert_eq!(front.facing(), (0.0, -1.0));
        assert_eq!(back.facing(), (0.0, 1.0));
        assert_eq!(back.anchor(), Anchor::BackWall);
        let (af, ab) = (analyze(&front), analyze(&back));
        assert!((ab.stereo_angle_deg.unwrap() - 60.0).abs() < 0.1);
        assert!((af.scores.image.unwrap() - ab.scores.image.unwrap()).abs() < 1e-6);
        assert!(!ab.tips.iter().any(|t| t.text.contains("Left is on your right")));
        // Mirror lock mirrors about the seat's line toward the back wall too.
        assert_eq!(back.mirror_of(0), Some(1));
        let m = back.mirror_point(back.speakers[0].pos);
        assert!((m.x - back.speakers[1].pos.x).abs() < 1e-12 && (m.y - back.speakers[1].pos.y).abs() < 1e-12);

        // Left/right as placed for a front-facing listener, but behind the seat: seat turns,
        // Left ends up on its right and a tip says so.
        let swapped = stereo_with(
            room,
            Point3::new(2.25, 2.8, 1.1),
            Point3::new(2.25 - half, 4.8, 1.0),
            Point3::new(2.25 + half, 4.8, 1.0),
        );
        assert!(analyze(&swapped)
            .tips
            .iter()
            .any(|t| t.kind == TipKind::Warn && t.text.contains("Left is on your right")));

        // Level with the seat: faces square to the pair with Left on its left; a 180° spread
        // rates far below the 60° triangle.
        let level =
            stereo_with(room, Point3::new(2.25, 3.0, 1.1), Point3::new(1.25, 3.0, 1.0), Point3::new(3.25, 3.0, 1.0));
        assert_eq!(level.facing(), (0.0, -1.0));
        let al = analyze(&level);
        assert!((al.stereo_angle_deg.unwrap() - 180.0).abs() < 1e-6);
        assert!(al.scores.image.unwrap() < af.scores.image.unwrap() - 30.0);
        assert!(!al.tips.iter().any(|t| t.text.contains("Left is on your right")));

        // Seat map: seats in front of the speakers (between them and the front wall) are rated.
        let cancel = AtomicBool::new(false);
        let mut mid = Layout::preset(room, LayoutPreset::Stereo);
        mid.speakers[0].pos.y = 2.5;
        mid.speakers[1].pos.y = 2.5;
        let map = heatmap(&mid, MapKind::Seat, 4.0, &cancel).unwrap();
        let ys: Vec<f64> = (0..map.ny).map(|j| (j as f64 + 0.5) * room.length / map.ny as f64).collect();
        assert!(ys
            .iter()
            .enumerate()
            .any(|(j, &y)| y < 1.5 && (0..map.nx).any(|i| map.values[j * map.nx + i].is_finite())));
        // Speaker map: Left may go behind the seat.
        let spmap = heatmap(&front, MapKind::Speaker { index: 0, mirror: true }, 4.0, &cancel).unwrap();
        let ys: Vec<f64> = (0..spmap.ny).map(|j| (j as f64 + 0.5) * room.length / spmap.ny as f64).collect();
        assert!(
            ys.iter()
                .enumerate()
                .any(|(j, &y)| y > front.seat.y + 0.5
                    && (0..spmap.nx).any(|i| spmap.values[j * spmap.nx + i].is_finite()))
        );
    }

    #[test]
    fn arrange_faces_every_wall_and_corner() {
        for &(_, room) in &ROOM_PRESETS {
            for preset in [LayoutPreset::Stereo, LayoutPreset::StereoSub, LayoutPreset::Surround51] {
                let base = Layout::preset(room, preset);
                for anchor in Anchor::ALL {
                    let lay = base.arrange(anchor);
                    let ctx = format!("{room:?} {preset:?} {anchor:?}");
                    assert_eq!(lay.anchor(), anchor, "{ctx}");
                    assert_eq!(lay.speakers.len(), base.speakers.len());
                    for p in std::iter::once(lay.seat).chain(lay.speakers.iter().map(|s| s.pos)) {
                        assert!(
                            p.x >= 0.05 && p.x <= room.width - 0.05 && p.y >= 0.05 && p.y <= room.length - 0.05,
                            "{ctx} {p:?}"
                        );
                    }
                    // Subs stay put; heights are kept.
                    for (a, b) in lay.speakers.iter().zip(&base.speakers) {
                        assert_eq!(a.pos.z, b.pos.z);
                        if a.role.is_sub() {
                            assert_eq!(a.pos, b.pos);
                        }
                    }
                    let (li, ri) = find_lr(&lay.speakers).unwrap();
                    let (l, r) = (lay.speakers[li].pos, lay.speakers[ri].pos);
                    assert!(!lr_swapped(lay.seat, l, r), "{ctx}");
                    assert!((l.dist(&lay.seat) - r.dist(&lay.seat)).abs() < 1e-9, "{ctx}");
                    let m = lay.mirror_point(l);
                    assert!((m.x - r.x).abs() < 1e-9 && (m.y - r.y).abs() < 1e-9, "{ctx}");
                    let a = analyze(&lay);
                    assert!(a.stereo_angle_deg.unwrap() > 40.0 && a.stereo_angle_deg.unwrap() < 61.0, "{ctx}");
                    if anchor.wall().is_none() {
                        // Corner: one speaker close to each corner wall, the pair at 45° to both.
                        let near = |p: Point3| p.x.min(room.width - p.x).min(p.y).min(room.length - p.y);
                        assert!(
                            (near(l) - CORNER_GAP_M).abs() < 1e-9 && (near(r) - CORNER_GAP_M).abs() < 1e-9,
                            "{ctx}"
                        );
                        assert!(((l.x - r.x).abs() - (l.y - r.y).abs()).abs() < 1e-9, "{ctx}");
                        assert!((a.stereo_angle_deg.unwrap() - 60.0).abs() < 0.5, "{ctx}");
                        // Reflections come off the two corner walls.
                        let walls: Vec<Wall> = a.reflections.iter().map(|r| r.wall).collect();
                        let (wx, wy) = match anchor {
                            Anchor::FrontLeft => (Wall::Left, Wall::Front),
                            Anchor::FrontRight => (Wall::Right, Wall::Front),
                            Anchor::BackLeft => (Wall::Left, Wall::Back),
                            _ => (Wall::Right, Wall::Back),
                        };
                        assert!(walls.contains(&wx) && walls.contains(&wy), "{ctx} {walls:?}");
                    }
                }
            }
        }
        // Aiming at the front wall keeps a front-facing layout front-facing.
        let lay = Layout::preset(living_room(), LayoutPreset::Stereo).arrange(Anchor::FrontWall);
        assert_eq!(lay.facing(), (0.0, -1.0));
    }

    #[test]
    fn snapping_favours_walls() {
        let deg = |a: f64| (a.to_radians().cos(), a.to_radians().sin());
        assert_eq!(snap8(deg(-90.0)), (0.0, -1.0));
        assert_eq!(snap8(deg(-90.0 + 29.0)), (0.0, -1.0));
        assert_eq!(snap8(deg(-90.0 - 29.0)), (0.0, -1.0));
        assert_eq!(snap8(deg(-45.0 + 14.0)), (R2, -R2));
        assert_eq!(snap8(deg(-45.0 - 14.0)), (R2, -R2));
        assert_eq!(snap8(deg(135.0)), (-R2, R2));
        assert_eq!(snap8(deg(178.0)), (-1.0, 0.0));
        assert_eq!(snap8(deg(-178.0)), (-1.0, 0.0));
        // A seat moved well off the centre of a front-wall pair still mirrors left/right.
        let mut lay = Layout::preset(living_room(), LayoutPreset::Stereo);
        lay.seat.x = 1.0;
        assert_eq!(lay.mirror_axis(), (0.0, -1.0));
        let f = lay.facing();
        assert!(f.0 > 0.2 && f.1 < 0.0, "seat turns toward the pair: {f:?}");
    }

    #[test]
    fn frames_round_trip() {
        let lay = Layout::preset(living_room(), LayoutPreset::Surround51);
        for frame in [Frame::Front, Frame::Back, Frame::Left, Frame::Right] {
            let canon = frame.layout_to(&lay);
            for sp in &canon.speakers {
                let p = frame.point_from(frame.point_to(sp.pos, lay.room), lay.room);
                let q = frame.point_to(frame.point_from(sp.pos, lay.room), lay.room);
                assert!(p.dist(&sp.pos) < 1e-12 || q.dist(&sp.pos) < 1e-12);
            }
            assert_eq!(frame.layout_from(&canon, &lay), lay);
        }
        // Facing the left wall turns into facing the front wall.
        let left = lay.arrange(Anchor::LeftWall);
        assert_eq!(Frame::Left.layout_to(&left).mirror_axis(), (0.0, -1.0));
        let right = lay.arrange(Anchor::RightWall);
        assert_eq!(Frame::Right.layout_to(&right).mirror_axis(), (0.0, -1.0));
    }

    #[test]
    fn rotated_heatmaps_agree_with_analyze() {
        let cancel = AtomicBool::new(false);
        let room = living_room();
        let check_seat = |lay: &Layout, ctx: &str| {
            let map = heatmap(lay, MapKind::Seat, 4.0, &cancel).unwrap();
            let fast = value_at_best(&map, room);
            let (bx, by) = map.best.unwrap();
            let mut at = lay.clone();
            at.seat.x = bx;
            at.seat.y = by;
            let direct = analyze(&at).scores.overall / 100.0;
            assert!((fast - direct).abs() < 1e-6, "{ctx} seat: fast={fast} direct={direct}");
        };
        let check_speaker = |lay: &Layout, index: usize, mirror: bool, ctx: &str| {
            let map = heatmap(lay, MapKind::Speaker { index, mirror }, 4.0, &cancel).unwrap();
            let nx = map.nx;
            let xs: Vec<f64> = (0..nx).map(|i| (i as f64 + 0.5) * room.width / nx as f64).collect();
            let ys: Vec<f64> = (0..map.ny).map(|j| (j as f64 + 0.5) * room.length / map.ny as f64).collect();
            let partner = if mirror { lay.mirror_of(index) } else { None };
            let mut checked = 0;
            // Best cell plus a spread of others.
            for (j, &y) in ys.iter().enumerate().step_by(3) {
                for (i, &x) in xs.iter().enumerate().step_by(3) {
                    let v = map.values[j * nx + i];
                    if !v.is_finite() {
                        continue;
                    }
                    let mut at = lay.clone();
                    at.speakers[index].pos.x = x;
                    at.speakers[index].pos.y = y;
                    if let Some(p) = partner {
                        let m = lay.mirror_point(at.speakers[index].pos);
                        if m.x < 0.0 || m.x > room.width || m.y < 0.0 || m.y > room.length {
                            continue; // faded out on the map: the partner can't follow there
                        }
                        at.speakers[p].pos.x = m.x;
                        at.speakers[p].pos.y = m.y;
                    }
                    let direct = analyze(&at).scores.overall / 100.0;
                    assert!(
                        (v - direct).abs() < 1e-6,
                        "{ctx} speaker {index} at ({x:.2}, {y:.2}): fast={v} direct={direct}"
                    );
                    checked += 1;
                }
            }
            assert!(checked > 10, "{ctx}: only {checked} cells");
            assert!(map.best.is_some());
        };

        for area in [0u8, 1, 2] {
            for anchor in [Anchor::LeftWall, Anchor::BackWall, Anchor::FrontRight, Anchor::BackLeft] {
                let mut lay = Layout::preset(room, LayoutPreset::StereoSub).arrange(anchor);
                lay.area = area;
                let ctx = format!("{anchor:?} area={area}");
                check_seat(&lay, &ctx);
                check_speaker(&lay, 0, true, &ctx);
                check_speaker(&lay, 1, false, &ctx);
                check_speaker(&lay, 2, true, &ctx);
            }
        }
        // Mirrored pair with different heights (separate partner response) on a diagonal.
        let mut lay = Layout::preset(room, LayoutPreset::Stereo).arrange(Anchor::FrontLeft);
        lay.speakers[1].pos.z = 1.4;
        check_speaker(&lay, 0, true, "diagonal, unequal heights");
    }

    #[test]
    fn optimize_keeps_the_way_a_layout_faces() {
        let cancel = AtomicBool::new(false);
        let what = OptimizeWhat { seat: true, mains: true, subs: true };
        for anchor in [Anchor::BackWall, Anchor::LeftWall, Anchor::FrontLeft, Anchor::BackRight] {
            let lay = Layout::preset(living_room(), LayoutPreset::StereoSub).arrange(anchor);
            let before = analyze(&lay).scores.overall;
            let opt = optimize(&lay, what, &cancel).unwrap();
            let after = analyze(&opt).scores.overall;
            assert!(after >= before - 1e-9, "{anchor:?}: before={before} after={after}");
            assert_eq!(opt.anchor(), anchor, "{anchor:?}");
            let (l, r) = (opt.speakers[0].pos, opt.speakers[1].pos);
            let m = opt.mirror_point(l);
            assert!((m.x - r.x).abs() < 1e-6 && (m.y - r.y).abs() < 1e-6, "{anchor:?}: pair not mirrored");
            for p in std::iter::once(opt.seat).chain(opt.speakers.iter().map(|s| s.pos)) {
                assert!(
                    p.x >= 0.1 - 1e-9 && p.x <= 4.4 + 1e-9 && p.y >= 0.1 - 1e-9 && p.y <= 5.9 + 1e-9,
                    "{anchor:?} {p:?}"
                );
            }
        }
    }

    #[test]
    fn spot_for_new_follows_the_layout() {
        // Adding Right to a lone Left in a corner layout mirrors it about the diagonal.
        let mut lay = Layout::preset(living_room(), LayoutPreset::Stereo).arrange(Anchor::FrontLeft);
        let right = lay.speakers.remove(1);
        lay.speakers.push(PlannedSpeaker::new(Role::Center, Point3::new(0.9, 0.9, 1.0)));
        let p = lay.spot_for_new(Role::Right);
        assert!(p.dist(&right.pos) < 0.05, "{p:?} vs {:?}", right.pos);
        // A surround in a back-facing layout lands beside or behind the listener.
        let back = Layout::preset(living_room(), LayoutPreset::Stereo).arrange(Anchor::BackWall);
        let p = back.spot_for_new(Role::SurroundLeft);
        assert!(p.y <= back.seat.y + 0.3, "{p:?} seat {:?}", back.seat);
        assert!(p.x > back.seat.x, "surround left of a back-facing listener is at +x: {p:?}");
    }

    #[test]
    fn pinned_things_stay_put_and_the_rest_still_moves() {
        let cancel = AtomicBool::new(false);
        let all = OptimizeWhat { seat: true, mains: true, subs: true };
        let base = Layout::preset(living_room(), LayoutPreset::StereoSub);

        // Seat pinned: only speakers move.
        let mut lay = base.clone();
        lay.seat_pinned = true;
        let opt = optimize(&lay, all, &cancel).unwrap();
        assert_eq!(opt.seat, lay.seat);
        assert!(analyze(&opt).scores.overall >= analyze(&lay).scores.overall - 1e-9);

        // Left pinned (holds its mirror partner too) and the sub pinned: only the seat moves.
        let mut lay = base.clone();
        lay.seat.y = 4.9;
        lay.speakers[0].pinned = true;
        lay.speakers[2].pinned = true;
        let opt = optimize(&lay, all, &cancel).unwrap();
        for (a, b) in opt.speakers.iter().zip(&lay.speakers) {
            assert_eq!(a.pos, b.pos);
        }
        assert_ne!(opt.seat, lay.seat, "the free seat should find a better spot");

        // Everything pinned: nothing moves.
        let mut lay = base.clone();
        lay.seat_pinned = true;
        for sp in &mut lay.speakers {
            sp.pinned = true;
        }
        assert_eq!(optimize(&lay, all, &cancel).unwrap(), lay);
    }

    #[test]
    fn auto_place_keeps_cabinets_inside_the_room() {
        let cancel = AtomicBool::new(false);
        let all = OptimizeWhat { seat: true, mains: true, subs: true };
        for preset in [LayoutPreset::StereoSub, LayoutPreset::StereoTwoSubs] {
            let lay = Layout::preset(living_room(), preset);
            let opt = optimize(&lay, all, &cancel).unwrap();
            for sp in &opt.speakers {
                assert!(cabinet_fits(opt.room, opt.seat, sp), "{preset:?} {sp:?}");
            }
        }
    }

    #[test]
    fn auto_place_first_pulls_cabinets_out_of_the_walls() {
        let cancel = AtomicBool::new(false);
        let mut lay = Layout::preset(living_room(), LayoutPreset::StereoSub);
        lay.speakers[2].pos.x = 0.08; // sub pushed into the left wall
        lay.speakers[2].pos.y = 0.08;
        let opt = optimize(&lay, OptimizeWhat { seat: true, mains: true, subs: true }, &cancel).unwrap();
        for sp in &opt.speakers {
            assert!(cabinet_fits(opt.room, opt.seat, sp), "{sp:?}");
        }
        // And the seat search was not blocked by it.
        assert!(analyze(&opt).scores.overall > analyze(&lay).scores.overall);
    }

    #[test]
    fn maps_score_everywhere_but_the_best_spot_stays_placeable() {
        let cancel = AtomicBool::new(false);
        let lay = Layout::preset(living_room(), LayoutPreset::StereoSub);
        for kind in
            [MapKind::Seat, MapKind::Speaker { index: 0, mirror: true }, MapKind::Speaker { index: 2, mirror: false }]
        {
            let hm = heatmap(&lay, kind, 8.0, &cancel).unwrap();
            assert!(hm.values.iter().all(|v| v.is_finite() && (0.0..=1.0).contains(v)), "{kind:?}");
            let mask = MapMask::new(&lay, kind).unwrap();
            let (bx, by) = hm.best.unwrap();
            assert!(mask.margin(bx, by) >= 0.0, "{kind:?}: best spot ({bx}, {by}) can't be used");
            // Some cells outside the mask exist and are scored too.
            let (cw, cl) = (lay.room.width / hm.nx as f64, lay.room.length / hm.ny as f64);
            let outside = (0..hm.ny)
                .flat_map(|j| (0..hm.nx).map(move |i| (i, j)))
                .filter(|&(i, j)| mask.margin((i as f64 + 0.5) * cw, (j as f64 + 0.5) * cl) < -0.05)
                .count();
            assert!(outside > 0, "{kind:?}");
        }
        assert!(MapMask::new(&lay, MapKind::Frequency { hz: 50.0 }).is_none());
    }

    #[test]
    fn a_stereo_pair_on_top_of_each_other_or_beside_the_head_has_no_image() {
        let room = living_room();
        let seat = Point3::new(2.25, 4.0, 1.1);
        let (normal, _, _) = image_from_lr(room, seat, Point3::new(1.0, 1.8, 1.0), Point3::new(3.5, 1.8, 1.0), &[]);
        let (stacked, _, _) = image_from_lr(room, seat, Point3::new(2.2, 1.8, 1.0), Point3::new(2.3, 1.8, 1.0), &[]);
        let (beside, _, _) = image_from_lr(room, seat, Point3::new(1.0, 4.0, 1.0), Point3::new(3.5, 4.0, 1.0), &[]);
        assert!(normal > 0.5, "{normal}");
        assert_eq!(stacked, 0.0);
        assert_eq!(beside, 0.0);

        // On the speaker map the centre line (the pair collapsing into one spot) is poor.
        let cancel = AtomicBool::new(false);
        let lay = Layout::preset(room, LayoutPreset::Stereo);
        let hm = heatmap(&lay, MapKind::Speaker { index: 0, mirror: true }, 8.0, &cancel).unwrap();
        let i_mid = ((lay.seat.x / room.width) * hm.nx as f64) as usize;
        let j = ((lay.speakers[0].pos.y / room.length) * hm.ny as f64) as usize;
        let mid = hm.values[j * hm.nx + i_mid];
        assert!(mid < 0.7 * value_at_best(&hm, room), "centre {mid} vs best {}", value_at_best(&hm, room));
    }

    #[test]
    fn towers_radiate_bass_from_low_woofers() {
        let mut sp = PlannedSpeaker::new(Role::Left, Point3::new(1.0, 1.0, 0.95));
        assert_eq!(sp.bass_z(), 0.95);
        assert_eq!(sp.depth(), MAIN_DEPTH_M);
        sp.kind = SpeakerKind::Tower;
        assert_eq!(sp.bass_z(), TOWER_WOOFER_Z_M);
        assert_eq!(sp.depth(), TOWER_DEPTH_M);
        sp.woofer_z = 0.6;
        assert_eq!(sp.bass_pos(), Point3::new(1.0, 1.0, 0.6));
        // A sub never counts as a tower.
        let mut sub = PlannedSpeaker::new(Role::Sub, Point3::new(1.0, 0.3, 0.3));
        sub.kind = SpeakerKind::Tower;
        assert!(!sub.is_tower() && sub.bass_z() == 0.3);

        // The bass prediction follows the woofer height, and the floor bounce moves up.
        let mut lay = Layout::preset(living_room(), LayoutPreset::Stereo);
        lay.seat.y = 2.8; // ~2.3 m from the speakers: a stand-mount's floor bounce near 210 Hz
        let stand = analyze(&lay);
        for sp in &mut lay.speakers {
            sp.kind = SpeakerKind::Tower;
        }
        let tower = analyze(&lay);
        assert_ne!(stand.curve, tower.curve);
        assert!(stand.boundaries[0].floor_hz < 250.0, "{}", stand.boundaries[0].floor_hz);
        assert!(tower.boundaries[0].floor_hz > 350.0, "{}", tower.boundaries[0].floor_hz);
        assert!(tower.scores.boundary > stand.scores.boundary);
        assert!(stand.tips.iter().any(|t| t.text.contains("floor bounce")));
        assert!(!tower.tips.iter().any(|t| t.text.contains("floor bounce")));

        // The fast maps agree with analyze for towers (bass from the woofer height).
        let cancel = AtomicBool::new(false);
        let seat_map = heatmap(&lay, MapKind::Seat, 4.0, &cancel).unwrap();
        let mut at = lay.clone();
        (at.seat.x, at.seat.y) = seat_map.best.unwrap();
        assert!((value_at_best(&seat_map, lay.room) - analyze(&at).scores.overall / 100.0).abs() < 1e-6);
        let sp_map = heatmap(&lay, MapKind::Speaker { index: 0, mirror: true }, 4.0, &cancel).unwrap();
        let mut at = lay.clone();
        (at.speakers[0].pos.x, at.speakers[0].pos.y) = sp_map.best.unwrap();
        let m = lay.mirror_point(at.speakers[0].pos);
        (at.speakers[1].pos.x, at.speakers[1].pos.y) = (m.x, m.y);
        assert!((value_at_best(&sp_map, lay.room) - analyze(&at).scores.overall / 100.0).abs() < 1e-6);
    }

    #[test]
    fn liveliness_maps_to_rt60_and_back() {
        for l in Liveliness::ALL {
            assert_eq!(Liveliness::nearest(l.rt60_s()), l);
        }
        assert_eq!(Liveliness::nearest(0.4), Liveliness::Furnished);
        assert_eq!(Liveliness::nearest(1.5), Liveliness::Bare);
        assert_eq!(Liveliness::nearest(f64::NAN), Liveliness::Furnished);
        // A livelier room rings more: rougher bass.
        let mut lay = Layout::preset(living_room(), LayoutPreset::StereoSub);
        lay.rt60_s = Liveliness::Bare.rt60_s();
        let bare = analyze(&lay).scores.rough_db;
        lay.rt60_s = Liveliness::Treated.rt60_s();
        let treated = analyze(&lay).scores.rough_db;
        assert!(bare > treated, "bare {bare} treated {treated}");
    }

    #[test]
    fn objects_have_edges_gaps_and_stay_in_the_room() {
        let bed = RoomObject { kind: ObjectKind::Bed, x: 1.0, y: 2.0, w: 1.6, d: 2.0, h: 0.0 };
        assert_eq!(bed.centre(), (1.8, 3.0));
        assert!((bed.gap(1.8, 3.0) + 0.8).abs() < 1e-12, "inside: minus the distance to the nearest edge");
        assert!((bed.gap(0.5, 3.0) - 0.5).abs() < 1e-12);
        assert!((bed.gap(3.6, 5.4) - 1.0_f64.hypot(1.4)).abs() < 1e-12, "diagonal from a corner");
        let room = RoomDims::new(3.0, 4.0, 2.4);
        let out = RoomObject { x: 2.5, y: -1.0, ..bed }.clamped(room);
        assert_eq!((out.x, out.y, out.w, out.d), (1.4, 0.0, 1.6, 2.0));
        assert!(ObjectKind::Bed.blocks() && !ObjectKind::Rug.blocks());

        // A frame turn moves an object's centre like any point and keeps its size (turned).
        let mut lay = Layout::preset(living_room(), LayoutPreset::Stereo);
        lay.objects.push(bed);
        let canon = Frame::Left.layout_to(&lay);
        let c = Frame::Left.point_to(Point3::new(1.8, 3.0, 0.0), lay.room);
        let o = canon.objects[0];
        assert!((o.centre().0 - c.x).abs() < 1e-12 && (o.centre().1 - c.y).abs() < 1e-12);
        assert_eq!((o.w, o.d), (2.0, 1.6));
        assert_eq!(Frame::Left.layout_from(&canon, &lay), lay);

        // New objects go somewhere free.
        let lay = Layout::preset(living_room(), LayoutPreset::StereoSub);
        let (pts, n) = layout_points(lay.room, &lay);
        for kind in ObjectKind::ALL {
            let (cx, cy) = lay.spot_for_object(kind);
            let (w, d) = kind.default_size();
            let o = RoomObject { kind, x: cx - 0.5 * w, y: cy - 0.5 * d, w, d, h: 0.0 };
            let r = lay.room;
            assert!(
                o.x >= -1e-9 && o.y >= -1e-9 && o.x + o.w <= r.width + 1e-9 && o.y + o.d <= r.length + 1e-9,
                "{kind:?} {o:?}"
            );
            if kind.blocks_seat() {
                // A crowded room (3-seat sofa): not always with room to walk round, but never on top.
                assert!(pts[..n].iter().all(|p| o.gap(p.x, p.y) > 0.1), "{kind:?} off the seats");
            }
            if kind.blocks() {
                assert!(lay.speakers.iter().all(|sp| o.gap(sp.pos.x, sp.pos.y) > 0.1), "{kind:?} off the speakers");
            }
            if kind == ObjectKind::Sofa {
                assert!(o.gap(lay.seat.x, lay.seat.y) < 0.0, "a sofa goes under the seat");
            }
        }
    }

    #[test]
    fn auto_place_keeps_the_seat_and_speakers_off_furniture() {
        let cancel = AtomicBool::new(false);
        let room = living_room();
        let free = Layout::preset(room, LayoutPreset::StereoSub);
        let best = optimize(&free, OptimizeWhat { seat: true, mains: true, subs: true }, &cancel).unwrap();
        // A desk right where the free optimum put the seat, and a cabinet over the left speaker.
        let mut lay = free.clone();
        lay.objects.push(RoomObject::new(ObjectKind::Desk, best.seat.x, best.seat.y));
        let l = best.speakers[0].pos;
        lay.objects.push(RoomObject::new(ObjectKind::Cabinet, l.x, l.y));
        lay.objects.push(RoomObject::new(ObjectKind::Rug, best.seat.x, best.seat.y - 1.0));
        let opt = optimize(&lay, OptimizeWhat { seat: true, mains: true, subs: true }, &cancel).unwrap();
        let (pts, n) = layout_points(opt.room, &opt);
        for o in opt.objects.iter().filter(|o| o.kind.blocks()) {
            for p in &pts[..n] {
                assert!(o.gap(p.x, p.y) >= OBJECT_SEAT_GAP_M - 1e-6, "seat on the {:?}", o.kind);
            }
        }
        for sp in &opt.speakers {
            assert!(speaker_clear_of_objects(&opt.objects, opt.seat, sp), "{sp:?}");
        }
        // A speaker that starts inside a desk is moved off it.
        let mut stuck = free.clone();
        stuck.speakers[0].pinned = true; // only the sub may move (the desk clips the left cabinet too)
        stuck.speakers[1].pinned = true;
        stuck.seat_pinned = true;
        let p = stuck.speakers[2].pos;
        stuck.objects.push(RoomObject::new(ObjectKind::Desk, p.x, p.y));
        assert!(blocked_by_objects(&stuck));
        let opt = optimize(&stuck, OptimizeWhat { seat: false, mains: false, subs: true }, &cancel).unwrap();
        assert!(speaker_clear_of_objects(&opt.objects, opt.seat, &opt.speakers[2]));
        assert!(!blocked_by_objects(&opt));
        stuck.speakers[2].pinned = true; // pinned: left where it is, so nothing to free
        assert!(!blocked_by_objects(&stuck));

        // The best spot on the seat map is not on the desk either.
        let map = heatmap(&lay, MapKind::Seat, 6.0, &cancel).unwrap();
        let (bx, by) = map.best.unwrap();
        assert!(lay.objects[0].gap(bx, by) >= OBJECT_SEAT_GAP_M - 1e-6);
        // Objects don't change the sound.
        assert_eq!(analyze(&lay).scores, analyze(&free).scores);
    }

    #[test]
    fn panels_treat_reflections_and_rugs_floor_reflections() {
        let mut lay = Layout::preset(living_room(), LayoutPreset::Stereo);
        lay.speakers[0].pos.x = 0.2; // close to the side walls: early reflections
        lay.speakers[1].pos.x = 4.3;
        let a = analyze(&lay);
        assert!(a.reflections.iter().all(|r| !r.treated));
        // So close to the wall the reflection is barely weaker than the direct sound, and early.
        let first = a.reflections.iter().min_by(|x, y| x.delay_ms.total_cmp(&y.delay_ms)).unwrap();
        assert!(first.delay_ms < 1.5 && first.level_db > -4.0 && first.level_db < 0.0, "{first:?}");
        assert!((first.delay_ms - first.extra_m / SPEED_OF_SOUND * 1000.0).abs() < 1e-9);
        assert!(a.tips.iter().any(|t| t.text.contains("reflects the") && t.full().contains("BS.1116")));
        for r in a.reflections.iter().filter(|r| r.delay_ms <= EARLY_REFLECTION_MS) {
            let at = if matches!(r.wall, Wall::Left | Wall::Right) { r.y } else { r.x };
            lay.panels.push(Panel { wall: r.wall, at, width: PANEL_WIDTH_M, coord: None });
        }
        let treated = analyze(&lay);
        assert!(treated.reflections.iter().filter(|r| r.delay_ms <= EARLY_REFLECTION_MS).all(|r| r.treated));
        // A panel takes them ≥ 10 dB down: ITU-R BS.1116's criterion is met.
        assert!(treated.reflections.iter().all(|r| r.level_db <= EARLY_REFLECTION_DB), "{:?}", treated.reflections);
        assert!(!treated.tips.iter().any(|t| t.text.contains("reflects the")));
        assert!(treated.tips.iter().any(|t| t.text.contains("≥ 10 dB below the direct sound")));
        assert_eq!(treated.scores, a.scores, "panels don't change the bass score");

        // Floor reflections sit between each speaker and the seat, nearer the lower end.
        let mut lay = Layout::preset(living_room(), LayoutPreset::Stereo);
        let f = analyze(&lay).floor_reflections[0];
        let sp = lay.speakers[0].pos;
        assert!(f.y > sp.y && f.y < lay.seat.y && !f.on_rug);
        let mid = ((sp.x + lay.seat.x) / 2.0, (sp.y + lay.seat.y) / 2.0);
        assert!(((f.x - sp.x).hypot(f.y - sp.y) - (mid.0 - sp.x).hypot(mid.1 - sp.y)).abs() < 0.2);
        lay.objects.push(RoomObject { kind: ObjectKind::Rug, x: 0.25, y: f.y - 0.7, w: 4.0, d: 1.4, h: 0.0 });
        let rug = analyze(&lay);
        assert!(rug.floor_reflections.iter().all(|f| f.on_rug));
        assert!(rug.tips.iter().any(|t| t.text.contains("The rug covers")));
        lay.objects[0].y += 1.5;
        assert!(analyze(&lay).tips.iter().any(|t| t.text.contains("off the rug")));
    }

    #[test]
    fn older_files_without_new_fields_still_load() {
        let json = r#"{"room":{"width":3.8,"length":4.3,"height":2.3},"seat":{"x":1.9,"y":3.0,"z":1.1},
            "speakers":[{"role":"Left","pos":{"x":1.0,"y":1.0,"z":1.0}}],"area":1,"crossover_hz":80.0,
            "eq":"None","rt60_s":0.4}"#;
        let lay: Layout = serde_json::from_str(json).unwrap();
        assert_eq!(lay.room.width, 3.8);
        assert!(!lay.seat_pinned && !lay.speakers[0].pinned && !lay.speakers[0].is_tower());
        assert!(lay.objects.is_empty() && lay.panels.is_empty());
        assert_eq!(lay.speakers[0].depth(), MAIN_DEPTH_M);
        // Even a file with only the room keeps the room.
        let lay: Layout = serde_json::from_str(r#"{"room":{"width":5.0,"length":7.0,"height":2.8}}"#).unwrap();
        assert_eq!(lay.room.length, 7.0);
    }

    #[test]
    fn slanted_and_gable_heatmaps_frames_and_headroom() {
        use crate::room::RidgeAxis;
        let cancel = AtomicBool::new(false);

        // 1. Frame rotation preserves ceiling_height_at(p) identically for every ceiling & frame.
        let rooms = [
            RoomDims::slanted(4.5, 6.0, 1.6, 3.4, SlopeWall::Back),
            RoomDims::slanted(4.5, 6.0, 1.6, 3.4, SlopeWall::Front),
            RoomDims::slanted(4.5, 6.0, 1.6, 3.4, SlopeWall::Right),
            RoomDims::slanted(4.5, 6.0, 1.6, 3.4, SlopeWall::Left),
            RoomDims::gable(4.5, 6.0, 1.4, 3.4, RidgeAxis::FrontToBack),
            RoomDims::gable(4.5, 6.0, 1.4, 3.4, RidgeAxis::LeftToRight),
        ];
        for r in rooms {
            for frame in [Frame::Front, Frame::Back, Frame::Left, Frame::Right] {
                let r2 = frame.room_to(r);
                for (x, y) in [(0.7, 1.2), (3.8, 4.9), (2.25, 3.0)] {
                    let p2 = frame.point_to(Point3::new(x, y, 1.0), r);
                    let h1 = r.ceiling_height_at(x, y);
                    let h2 = r2.ceiling_height_at(p2.x, p2.y);
                    assert!((h1 - h2).abs() < 1e-9, "{r:?} {frame:?}: {h1} vs {h2}");
                }
            }
        }

        // 2. Separable heatmaps (seat, mirrored speaker, corner diagonal, frequency) agree with analyze()
        //    for slopes along y, slopes along x, and gable roofs.
        for r in [
            RoomDims::slanted(4.5, 6.0, 1.8, 3.4, SlopeWall::Back),
            RoomDims::slanted(4.5, 6.0, 1.8, 3.4, SlopeWall::Right),
            RoomDims::gable(4.5, 6.0, 1.6, 3.4, RidgeAxis::FrontToBack),
        ] {
            let lay = Layout::preset(r, LayoutPreset::StereoSub);
            let a = analyze(&lay);
            assert_eq!(a.modes.len(), 8);
            assert!(a.modes.iter().all(|m| (0.0..=1.0).contains(&m.at_seat) && m.t60_s > 0.1));

            let seat_map = heatmap(&lay, MapKind::Seat, 3.0, &cancel).unwrap();
            let mut at = lay.clone();
            (at.seat.x, at.seat.y) = seat_map.best.unwrap();
            assert!(
                (value_at_best(&seat_map, r) - analyze(&at).scores.overall / 100.0).abs() < 1e-5,
                "seat map mismatch for {r:?}"
            );

            let sp_map = heatmap(&lay, MapKind::Speaker { index: 0, mirror: true }, 3.0, &cancel).unwrap();
            let (bx, by) = sp_map.best.unwrap();
            let mut at = lay.clone();
            at.speakers[0].pos = Point3::new(bx, by, at.speakers[0].pos.z);
            at.speakers[1].pos = lay.mirror_point(at.speakers[0].pos);
            assert!(
                (value_at_best(&sp_map, r) - analyze(&at).scores.overall / 100.0).abs() < 1e-5,
                "speaker map mismatch for {r:?}"
            );

            // Corner diagonal speaker map on slanted ceiling.
            let diag = lay.arrange(Anchor::FrontLeft);
            let d_map = heatmap(&diag, MapKind::Speaker { index: 0, mirror: true }, 3.0, &cancel).unwrap();
            if let Some((dx, dy)) = d_map.best {
                let mut at = diag.clone();
                at.speakers[0].pos = Point3::new(dx, dy, at.speakers[0].pos.z);
                at.speakers[1].pos = diag.mirror_point(at.speakers[0].pos);
                assert!(
                    (value_at_best(&d_map, r) - analyze(&at).scores.overall / 100.0).abs() < 1e-5,
                    "diagonal speaker map mismatch for {r:?}"
                );
            }

            let freq_map = heatmap(&lay, MapKind::Frequency { hz: 55.0 }, 3.0, &cancel).unwrap();
            assert!(freq_map.values.iter().all(|v| v.is_finite()));
        }

        // 3. Low attic eave: MapMask and optimize() keep seat & speakers under the ceiling.
        let attic = RoomDims::slanted(4.5, 6.0, 0.7, 3.2, SlopeWall::Back);
        let mut lay = Layout::preset(attic, LayoutPreset::Stereo);
        lay.seat = Point3::new(2.25, 4.0, 1.1);
        lay.speakers[0].pos = Point3::new(1.2, 2.2, 1.0);
        lay.speakers[1].pos = Point3::new(3.3, 2.2, 1.0);
        let mask = MapMask::new(&lay, MapKind::Seat).unwrap();
        // At y = 0.5 m, ceiling is ~0.91 m < seat.z (1.1 m) -> disallowed.
        assert!(mask.margin(2.25, 0.5) < 0.0);
        // At y = 4.0 m, ceiling is ~2.37 m -> allowed.
        assert!(mask.margin(2.25, 4.0) > 0.0);

        let opt = optimize(&lay, OptimizeWhat { seat: true, mains: true, subs: true }, &cancel).unwrap();
        assert!(attic.fits_under_ceiling(opt.seat.x, opt.seat.y, opt.seat.z, 0.05));
        for sp in &opt.speakers {
            assert!(attic.fits_under_ceiling(sp.pos.x, sp.pos.y, sp.pos.z, 0.05));
        }
    }

    #[test]
    fn l_shape_u_shape_and_double_gable_planner_heatmaps_and_optimize() {
        use crate::room::{CutoutCorner, Footprint, SlopeWall};
        let cancel = AtomicBool::new(false);

        let l_room = RoomDims::new(5.0, 6.0, 2.6).with_footprint(Footprint::LShape {
            corner: CutoutCorner::BackRight,
            cut_width: 2.0,
            cut_length: 2.5,
        });
        let u_room = RoomDims::new(6.0, 5.0, 2.6).with_footprint(Footprint::UShape {
            side: SlopeWall::Back,
            notch_width: 2.0,
            notch_depth: 2.0,
            notch_offset: 0.0,
        });
        let attic = RoomDims::double_gable(5.0, 6.0, 1.3, 3.0, 1.2);
        let combo = attic.with_footprint(l_room.footprint);

        // 1. Frame rotations preserve contains_xy and ceiling_height_at for L, U, and DoubleGable.
        for r in [l_room, u_room, attic, combo] {
            for frame in [Frame::Front, Frame::Back, Frame::Left, Frame::Right] {
                let r2 = frame.room_to(r);
                for (x, y) in [(0.9, 1.1), (4.2, 1.2), (1.1, 4.3), (3.8, 4.4)] {
                    let p2 = frame.point_to(Point3::new(x, y, 1.0), r);
                    assert_eq!(r.contains_xy(x, y), r2.contains_xy(p2.x, p2.y), "{r:?} {frame:?}");
                    assert!(
                        (r.ceiling_height_at(x, y) - r2.ceiling_height_at(p2.x, p2.y)).abs() < 1e-9,
                        "{r:?} {frame:?}"
                    );
                }
            }
        }

        // 2. Heatmaps agree with analyze() at best, mask cutouts to NaN, and optimize() stays inside room.
        for r in [l_room, u_room, attic, combo] {
            let lay = Layout::preset(r, LayoutPreset::StereoSub);
            assert!(r.contains_xy(lay.seat.x, lay.seat.y));
            for sp in &lay.speakers {
                assert!(r.contains_xy(sp.pos.x, sp.pos.y));
            }
            let a = analyze(&lay);
            assert_eq!(a.modes.len(), 8);
            assert!(a.scores.overall.is_finite());

            let seat_map = heatmap(&lay, MapKind::Seat, 2.5, &cancel).unwrap();
            let (bx, by) = seat_map.best.unwrap();
            assert!(r.contains_xy(bx, by), "best seat outside room for {r:?}");
            let mut at = lay.clone();
            (at.seat.x, at.seat.y) = (bx, by);
            assert!(
                (value_at_best(&seat_map, r) - analyze(&at).scores.overall / 100.0).abs() < 1e-5,
                "seat map mismatch for {r:?}"
            );

            let sp_map = heatmap(&lay, MapKind::Speaker { index: 0, mirror: true }, 2.5, &cancel).unwrap();
            if let Some((sx, sy)) = sp_map.best {
                assert!(r.contains_xy(sx, sy), "best speaker outside room for {r:?}");
                let mut at = lay.clone();
                at.speakers[0].pos = Point3::new(sx, sy, at.speakers[0].pos.z);
                at.speakers[1].pos = lay.mirror_point(at.speakers[0].pos);
                assert!(
                    (value_at_best(&sp_map, r) - analyze(&at).scores.overall / 100.0).abs() < 1e-5,
                    "speaker map mismatch for {r:?}"
                );
            }

            let freq_map = heatmap(&lay, MapKind::Frequency { hz: 55.0 }, 2.5, &cancel).unwrap();
            assert!(freq_map.values.iter().any(|v| v.is_finite()));
            if !r.is_rectangular() {
                assert!(freq_map.values.iter().any(|v| v.is_nan()), "cutout must be NaN in freq map");
            }

            let opt = optimize(&lay, OptimizeWhat { seat: true, mains: true, subs: true }, &cancel).unwrap();
            assert!(r.contains_xy(opt.seat.x, opt.seat.y), "opt seat outside {r:?}");
            assert!(r.fits_under_ceiling(opt.seat.x, opt.seat.y, opt.seat.z, 0.05));
            for sp in &opt.speakers {
                assert!(r.contains_xy(sp.pos.x, sp.pos.y), "opt speaker outside {r:?}");
                assert!(r.fits_under_ceiling(sp.pos.x, sp.pos.y, sp.pos.z, 0.05));
            }
        }
    }

    #[test]
    fn occluded_speaker_behind_notch_collapses_stereo_image_and_guides_seat_into_sight() {
        use crate::room::{Footprint, SlopeWall};
        let cancel = AtomicBool::new(false);

        // U-shaped room with a deep front-wall notch; Left sits behind the notch wall while Right
        // is in full view, with equal distances and ~65° stereo angle.
        let room = RoomDims::new(3.8, 3.8, 2.5).with_footprint(Footprint::UShape {
            side: SlopeWall::Front,
            notch_width: 1.35,
            notch_depth: 1.4,
            notch_offset: 0.0,
        });
        let mut lay = Layout::preset(room, LayoutPreset::Stereo);
        lay.area = 0;
        lay.seat = Point3::new(0.45, 1.9, 1.1);
        lay.speakers[0].pos = Point3::new(3.2, 0.25, 1.0);
        lay.speakers[0].pinned = true;
        lay.speakers[1].pos = Point3::new(3.2, 3.55, 1.0);
        lay.speakers[1].pinned = true;

        assert!(room.segment_blocked_2d(lay.seat.x, lay.seat.y, lay.speakers[0].pos.x, lay.speakers[0].pos.y));
        assert!(!room.segment_blocked_2d(lay.seat.x, lay.seat.y, lay.speakers[1].pos.x, lay.speakers[1].pos.y));

        let a = analyze(&lay);
        assert_eq!(a.occluded.len(), 1);
        assert_eq!(a.occluded[0].speaker, 0);
        assert_eq!(a.occluded[0].by_object, None);
        assert_eq!(a.scores.image, Some(0.0), "wall-occluded Left speaker must collapse stereo image");
        assert!(a.scores.overall < 15.0, "occluded placement must score low, got {}", a.scores.overall);
        assert!(
            a.tips.iter().any(|t| t.kind == TipKind::Warn && t.text.contains("blocked by a wall")),
            "tips should warn about wall occlusion: {:?}",
            a.tips
        );
        assert!(
            !a.tips.iter().any(|t| t.text.contains("Stereo triangle on target")),
            "must not praise stereo triangle when a speaker is occluded: {:?}",
            a.tips
        );
        assert_eq!(a.floor_reflections.len(), 1);
        assert_eq!(a.floor_reflections[0].speaker, 1, "wall-blocked speaker has no valid floor reflection");

        // Seat heatmap moves the best spot out of the notch shadow into line of sight of both speakers,
        // and matches analyze() at the best cell.
        let seat_map = heatmap(&lay, MapKind::Seat, 4.0, &cancel).unwrap();
        let (bx, by) = seat_map.best.unwrap();
        assert!(!room.segment_blocked_2d(bx, by, lay.speakers[0].pos.x, lay.speakers[0].pos.y));
        assert!(!room.segment_blocked_2d(bx, by, lay.speakers[1].pos.x, lay.speakers[1].pos.y));
        let mut at = lay.clone();
        (at.seat.x, at.seat.y) = (bx, by);
        let at_analysis = analyze(&at);
        assert!((value_at_best(&seat_map, room) - at_analysis.scores.overall / 100.0).abs() < 1e-5);
        assert!(at_analysis.scores.overall > a.scores.overall);

        // Auto-place (seat free, speakers pinned) moves the seat into clear view of both speakers.
        let opt = optimize(&lay, OptimizeWhat { seat: true, mains: false, subs: false }, &cancel).unwrap();
        assert!(!room.segment_blocked_2d(opt.seat.x, opt.seat.y, opt.speakers[0].pos.x, opt.speakers[0].pos.y));
        assert!(!room.segment_blocked_2d(opt.seat.x, opt.seat.y, opt.speakers[1].pos.x, opt.speakers[1].pos.y));
        assert!(analyze(&opt).scores.overall > a.scores.overall);

        // Tall furniture blocking direct line of sight also collapses stereo image and agrees with heatmap.
        let mut furn = Layout::preset(living_room(), LayoutPreset::Stereo);
        let l = furn.speakers[0].pos;
        let s = furn.seat;
        let mut cab = RoomObject::new(ObjectKind::Cabinet, 0.5 * (l.x + s.x), 0.5 * (l.y + s.y));
        cab.h = 1.8;
        furn.objects.push(cab);
        let af = analyze(&furn);
        assert_eq!(af.occluded.len(), 1);
        assert_eq!(af.occluded[0].speaker, 0);
        assert_eq!(af.occluded[0].by_object, Some(0));
        assert!(af.scores.image.unwrap() < 5.0, "tall cabinet blocking L should collapse image: {:?}", af.scores.image);
        assert!(af.tips.iter().any(|t| t.kind == TipKind::Warn && t.text.contains("cabinet")));
        let fm = heatmap(&furn, MapKind::Seat, 4.0, &cancel).unwrap();
        let (fbx, fby) = fm.best.unwrap();
        let mut fat = furn.clone();
        (fat.seat.x, fat.seat.y) = (fbx, fby);
        assert!((value_at_best(&fm, furn.room) - analyze(&fat).scores.overall / 100.0).abs() < 1e-5);
    }

    #[test]
    fn coherent_crossover_sub_hp_alignment_and_crossover_gated_sbir() {
        // 1. Coherent pressure sum across LR4 crossover is level-matched for 2.1 and 5.1, and
        //    subwoofer 22 Hz HPF rolls off sub-20 Hz energy cleanly.
        for (n_mains, n_subs) in [(2usize, 1usize), (5, 1), (2, 2)] {
            let (gm_lo, gs_lo) = source_factors_at(45.0, n_mains, n_subs, 80.0, 0.0);
            let (gm_xo, gs_xo) = source_factors_at(80.0, n_mains, n_subs, 80.0, 0.0);
            let (gm_hi, gs_hi) = source_factors_at(160.0, n_mains, n_subs, 80.0, 0.0);
            let sum_lo = (gm_lo * n_mains as f64 + gs_lo * n_subs as f64).norm();
            let sum_xo = (gm_xo * n_mains as f64 + gs_xo * n_subs as f64).norm();
            let sum_hi = (gm_hi * n_mains as f64 + gs_hi * n_subs as f64).norm();
            assert!(
                (sum_hi - sum_lo).abs() < 0.08 && (sum_xo - sum_hi).abs() < 0.08,
                "{n_mains}.{n_subs} crossover sum should stay flat: lo={sum_lo:.3}, xo={sum_xo:.3}, hi={sum_hi:.3}"
            );
            let (_, gs_sub20) = source_factors_at(12.0, n_mains, n_subs, 80.0, 0.0);
            assert!(
                (gs_sub20 * n_subs as f64).norm() < 0.35,
                "{n_mains}.{n_subs} sub HPF must roll off 12 Hz: {}",
                (gs_sub20 * n_subs as f64).norm()
            );
        }

        // 2. Sub-to-mains time alignment in Seat and Speaker heatmaps matches analyze() for both
        //    sub-closer (dt > 0) and sub-farther (dt < 0) geometries, including non-separable rooms.
        let cancel = AtomicBool::new(false);
        let l_room = RoomDims::new(5.5, 4.5, 2.5).with_footprint(crate::room::Footprint::LShape {
            corner: crate::room::CutoutCorner::BackRight,
            cut_width: 2.0,
            cut_length: 2.0,
        });
        for (label, room) in [("rect", living_room()), ("l_shape", l_room)] {
            let mut lay = Layout::preset(room, LayoutPreset::StereoSub);
            // Place sub at the rear wall (opposite side of seat from front L/R) so align_dt != 0.
            let sub_idx = lay.speakers.iter().position(|s| s.role.is_sub()).unwrap();
            lay.speakers[sub_idx].pos = room.clamp(Point3::new(0.5, room.length - 0.4, 0.25), 0.2);

            let seat_map = heatmap(&lay, MapKind::Seat, 4.0, &cancel).unwrap();
            let (bx, by) = seat_map.best.unwrap();
            let mut at_seat = lay.clone();
            (at_seat.seat.x, at_seat.seat.y) = (bx, by);
            assert!(
                (value_at_best(&seat_map, room) - analyze(&at_seat).scores.overall / 100.0).abs() < 1e-5,
                "{label} 2.1 Seat heatmap must match analyze() with sub_align_dt"
            );

            let sub_map = heatmap(&lay, MapKind::Speaker { index: sub_idx, mirror: false }, 4.0, &cancel).unwrap();
            let (sx, sy) = sub_map.best.unwrap();
            let mut at_sub = lay.clone();
            (at_sub.speakers[sub_idx].pos.x, at_sub.speakers[sub_idx].pos.y) = (sx, sy);
            assert!(
                (value_at_best(&sub_map, room) - analyze(&at_sub).scores.overall / 100.0).abs() < 1e-5,
                "{label} 2.1 Sub heatmap must match analyze() with sub_align_dt"
            );

            let main_map = heatmap(&lay, MapKind::Speaker { index: 0, mirror: true }, 4.0, &cancel).unwrap();
            let (mx, my) = main_map.best.unwrap();
            let mut at_main = lay.clone();
            let p_mir = reflect(lay.seat, lay.mirror_axis(), Point3::new(mx, my, lay.speakers[1].pos.z));
            (at_main.speakers[0].pos.x, at_main.speakers[0].pos.y) = (mx, my);
            (at_main.speakers[1].pos.x, at_main.speakers[1].pos.y) = (p_mir.x, p_mir.y);
            assert!(
                (value_at_best(&main_map, room) - analyze(&at_main).scores.overall / 100.0).abs() < 1e-5,
                "{label} 2.1 mirrored Main heatmap must match analyze() with sub_align_dt"
            );
        }

        // 3. Crossover-gated SBIR: a speaker 2.0 m from three perpendicular surfaces has a deep
        //    Waterhouse/Allison dip around ~61 Hz (`4.493 c / (4π d)`). With a 100 Hz sub crossover
        //    (`b_lo = 75 Hz`) that sub-crossover dip is gated out, yielding much higher boundary quality.
        let bp_full = boundary_power_from(2.0, 2.0, 2.0, BOUNDARY_LO_HZ);
        let bp_xover = boundary_power_from(2.0, 2.0, 2.0, 75.0);
        assert!(bp_full.dip_hz < 70.0 && bp_full.dip_db < -6.0, "expected ~61 Hz Allison dip: {bp_full:?}");
        assert!(
            bp_xover.quality > bp_full.quality + 0.15,
            "crossover-gated SBIR (75 Hz) should ignore 61 Hz Allison dip: full={bp_full:?}, xover={bp_xover:?}"
        );
    }

    #[test]
    fn surround51_bass_matches_stereo_sub_without_surround_comb_filtering() {
        let room = living_room();
        let lay21 = Layout::preset(room, LayoutPreset::StereoSub);
        let lay51 = Layout::preset(room, LayoutPreset::Surround51);
        let a21 = analyze(&lay21);
        let a51 = analyze(&lay51);

        // Front L/R + Sub are in identical positions in StereoSub and Surround51, so coherent
        // bass curve, bass score, and subwoofer time-of-flight alignment must match identically.
        assert!(
            (a51.scores.bass - a21.scores.bass).abs() < 1e-9,
            "5.1 bass={} vs 2.1 bass={}",
            a51.scores.bass,
            a21.scores.bass
        );
        assert!((sub_align_dt(lay51.seat, &lay51.speakers) - sub_align_dt(lay21.seat, &lay21.speakers)).abs() < 1e-12);
        for (p51, p21) in a51.curve.iter().zip(&a21.curve) {
            assert!((p51.1 - p21.1).abs() < 1e-9, "curve mismatch at {} Hz: {} vs {}", p51.0, p51.1, p21.1);
        }

        // Verify Seat and Speaker heatmaps (including Surround and Center) still match analyze()
        // on both separable and non-separable rooms.
        let cancel = AtomicBool::new(false);
        let l_room = RoomDims::new(5.5, 5.0, 2.5).with_footprint(crate::room::Footprint::LShape {
            corner: crate::room::CutoutCorner::BackRight,
            cut_width: 2.0,
            cut_length: 2.0,
        });
        for (label, r) in [("rect", room), ("l_shape", l_room)] {
            let l51 = Layout::preset(r, LayoutPreset::Surround51);
            let sm = heatmap(&l51, MapKind::Seat, 3.0, &cancel).unwrap();
            let (bx, by) = sm.best.unwrap();
            let mut at = l51.clone();
            (at.seat.x, at.seat.y) = (bx, by);
            assert!((value_at_best(&sm, r) - analyze(&at).scores.overall / 100.0).abs() < 1e-5, "{label} 5.1 Seat");

            for (idx, mirror) in [(0, true), (2, false), (3, false), (4, true)] {
                let spm = heatmap(&l51, MapKind::Speaker { index: idx, mirror }, 3.0, &cancel).unwrap();
                let (sx, sy) = spm.best.unwrap();
                let mut at_sp = l51.clone();
                (at_sp.speakers[idx].pos.x, at_sp.speakers[idx].pos.y) = (sx, sy);
                if mirror {
                    if let Some(p) = l51.mirror_of(idx) {
                        let pm = reflect(l51.seat, l51.mirror_axis(), Point3::new(sx, sy, l51.speakers[p].pos.z));
                        (at_sp.speakers[p].pos.x, at_sp.speakers[p].pos.y) = (pm.x, pm.y);
                    }
                }
                assert!(
                    (value_at_best(&spm, r) - analyze(&at_sp).scores.overall / 100.0).abs() < 1e-5,
                    "{label} 5.1 Speaker idx={idx} mirror={mirror}"
                );
            }
        }
    }

    #[test]
    fn side_wall_reflections_respect_low_eaves_and_furniture_occlusion() {
        // Low-eave gable roof (0.6 m side walls, 3.0 m center ridge): tweeters & ears at 1.0 m
        // sit above the 0.6 m knee-wall height, so there is no vertical side wall at bounce.z!
        let attic = RoomDims::gable(5.0, 6.0, 0.6, 3.0, crate::room::RidgeAxis::FrontToBack);
        let mut lay = Layout::preset(attic, LayoutPreset::Stereo);
        lay.seat = Point3::new(2.5, 3.7, 1.05);
        lay.speakers[0].pos = Point3::new(1.5, 1.0, 1.0);
        lay.speakers[1].pos = Point3::new(3.5, 1.0, 1.0);
        let a = analyze(&lay);
        assert!(
            a.reflections.is_empty(),
            "low 0.6 m eave walls must not report phantom vertical side-wall reflections at z~1 m: {:?}",
            a.reflections
        );

        // In a flat-ceiling room, placing a tall cabinet directly across the left speaker's
        // left-wall reflection leg suppresses that reflection.
        let mut flat = Layout::preset(living_room(), LayoutPreset::Stereo);
        let a_clear = analyze(&flat);
        let left_refl = *a_clear
            .reflections
            .iter()
            .find(|r| r.speaker == 0 && r.wall == Wall::Left)
            .expect("clear room has left-wall reflection");
        // Place a tall cabinet midway between speaker 0 and its left-wall bounce point.
        let mx = 0.5 * (flat.speakers[0].pos.x + left_refl.x);
        let my = 0.5 * (flat.speakers[0].pos.y + left_refl.y);
        flat.objects.push(RoomObject { kind: ObjectKind::Cabinet, x: mx - 0.2, y: my - 0.2, w: 0.4, d: 0.4, h: 1.8 });
        let a_blocked = analyze(&flat);
        assert!(
            !a_blocked.reflections.iter().any(|r| r.speaker == 0 && r.wall == Wall::Left),
            "cabinet across reflection leg must suppress left-wall reflection"
        );
    }

    #[test]
    fn arrange_respects_cutouts_mid_length_follows_facing_and_cabinet_checks_rear_roof() {
        // 1. Layout::arrange keeps seat and L/R speakers inside L-shape and U-shape rooms for all 8 anchors.
        let l_room = RoomDims::new(6.0, 6.0, 2.6).with_footprint(crate::room::Footprint::LShape {
            corner: crate::room::CutoutCorner::BackRight,
            cut_width: 2.5,
            cut_length: 2.5,
        });
        let u_room = RoomDims::new(6.0, 5.0, 2.6).with_footprint(crate::room::Footprint::UShape {
            side: crate::room::SlopeWall::Front,
            notch_width: 2.0,
            notch_depth: 1.8,
            notch_offset: 0.0,
        });
        for room in [l_room, u_room] {
            let base = Layout::preset(room, LayoutPreset::Stereo);
            for anchor in Anchor::ALL {
                let arr = base.arrange(anchor);
                assert!(room.contains_xy(arr.seat.x, arr.seat.y), "{anchor:?} seat outside room");
                for sp in &arr.speakers {
                    assert!(room.contains_xy(sp.pos.x, sp.pos.y), "{anchor:?} speaker outside room");
                    assert!(
                        !room.segment_blocked_2d(sp.pos.x, sp.pos.y, arr.seat.x, arr.seat.y),
                        "{anchor:?} speaker blocked by cutout wall"
                    );
                }
            }
        }

        // 2. Mid-length 50% warning follows listener facing axis (does not falsely trigger on the
        //    lateral symmetry line when facing LeftWall).
        let base = Layout::preset(RoomDims::new(5.0, 6.0, 2.6), LayoutPreset::Stereo);
        let mut left_ok = base.arrange(Anchor::LeftWall);
        // Seat is at y = 3.0 (exact 50% of room.length, lateral center!) and x = 62% of width.
        assert!((left_ok.seat.y / left_ok.room.length - 0.5).abs() < 1e-6);
        let a_ok = analyze(&left_ok);
        assert!(
            !a_ok.tips.iter().any(|t| t.text.contains("middle of the room")),
            "symmetric seat facing LeftWall must not trigger mid-length warning: {:?}",
            a_ok.tips
        );
        // Move seat to x = 50% of width (mid-width along facing axis) -> triggers warning (if bass < 75).
        left_ok.seat.x = 0.5 * left_ok.room.width;
        let a_mid = analyze(&left_ok);
        if a_mid.scores.bass < 75.0 {
            assert!(
                a_mid.tips.iter().any(|t| t.text.contains("middle of the room's width")),
                "seat at 50% width facing LeftWall should warn about room's width: {:?}",
                a_mid.tips
            );
        }

        // 3. Cabinet roof clearance rejects a deep floorstander whose front baffle clears a sloped
        //    eave but whose rear top edge (`sp.depth()` closer to the wall) pokes above the roof.
        let sloped = RoomDims::slanted(4.5, 6.0, 0.7, 3.2, crate::room::SlopeWall::Back);
        // Slope along y is (3.2 - 0.7) / 6.0 = 0.4167 m/m. At y = 1.1 m, h = 0.7 + 0.458 = 1.158 m
        // (clears 1.05 m tweeter at front), but rear of a 0.35 m tower is at y = 0.75 m where
        // h = 1.0125 m < 1.05 + 0.02 m!
        let mut lay = Layout::preset(sloped, LayoutPreset::Stereo);
        lay.seat = Point3::new(2.25, 4.0, 1.1);
        lay.speakers[0].kind = SpeakerKind::Tower;
        lay.speakers[0].cabinet_m = 0.35;
        lay.speakers[0].pos = Point3::new(1.5, 1.1, 1.05);
        assert!(
            !cabinet_fits(sloped, lay.seat, &lay.speakers[0]),
            "rear of deep tower pokes through sloped roof and must fail cabinet_fits"
        );
        let fitted = fit_cabinet(sloped, lay.seat, &lay.speakers[0]);
        let mut sp_fitted = lay.speakers[0];
        sp_fitted.pos = fitted;
        assert!(cabinet_fits(sloped, lay.seat, &sp_fitted), "fit_cabinet must restore roof clearance");
        let mask = MapMask::new(&lay, MapKind::Speaker { index: 0, mirror: false }).unwrap();
        assert!(mask.margin(1.5, 1.1) < 0.0, "MapMask must also exclude rear-clipped roof spot");
    }
}
