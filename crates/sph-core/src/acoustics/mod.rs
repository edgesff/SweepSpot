//! 3D room acoustics above the bass: what the furniture, rugs and panels do to the sound at
//! the listening seat.
//!
//! The planner's bass model ([`crate::room`]) treats the room as an empty box, which is right
//! where it is used: below the Schroeder frequency (≈ 2000·√(T/V), 100–250 Hz in a living
//! room) the wavelengths are metres long and a bed or a desk barely changes the modes. Above
//! it sound behaves like rays, and the things in the room matter: a rug soaks up the floor
//! bounce, a sofa or a bed shortens the reverberation, a desk top throws a strong reflection
//! at the ears, a tall cabinet can stand in the way of the direct sound.
//!
//! The scene is the room box with its surfaces split by material (the floor has its covering,
//! [`FloorCovering`]; rugs are patches of the floor, [`Panel`]s, doorways and window glass
//! patches of the walls) and the furniture as boxes (a desk is its top), each with octave-band
//! absorption and a scattering coefficient. On it, per main speaker (subwoofers only play bass):
//!
//! - **direct sound**, exact, with the speaker's directivity (aimed at the seat) and, when an
//!   object is in the way, diffraction over or around it (Maekawa's barrier formula on the
//!   shortest detour, so the bass bends round and the treble is shadowed);
//! - **first-order reflections** by image sources off every wall, the floor, the ceiling and
//!   every face of every piece of furniture, each checked for visibility: the list of
//!   reflections with delay, level and where they land;
//! - **stochastic ray tracing** (specular + Lambert-scattered reflections, air absorption) to a
//!   spherical receiver at the ears: the energy–time curve per octave band, and from it the
//!   reverberation time (T20, Schroeder integration), early decay time, clarity (C50, C80) and
//!   direct-to-reverberant ratio.
//!
//! What isn't drawn (curtains away from a drawn window, shelves, cushions, people) is the
//! planner's *Room sound* setting ([`Liveliness`]), added as an equivalent absorption spread
//! through the volume.
//! Sabine/Eyring estimates from the same surfaces are kept as a check and for "what if"
//! suggestions. Like any geometric model this ignores wave effects above the Schroeder
//! frequency except the diffraction of the direct sound; it is a planning aid, accurate to a
//! few tenths of a second and a couple of dB, not a measurement.
//!
//! Coordinates as in [`crate::room`]: x from the left wall, y from the front wall, z up, metres.

mod report;
mod scene;
mod trace;

pub use report::{clarity_map, clarity_side_map, clarity_side_map_y, describe_surface, rt_target, surface_wall};
use scene::safe_room;
pub use scene::Scene;
pub(crate) use trace::first_reflections_at;
pub use trace::simulate;
#[cfg(test)]
use trace::trace;
use trace::{db, dir_mean};

use crate::floor_covering::FloorCovering;
use crate::panel_type::PanelType;
use crate::planner::{Liveliness, ObjectKind, RoomObject, Tip, Wall};
use crate::room::{FloorBlockers, Point3, RoomDims};

/// Number of octave bands.
pub const NB: usize = 6;
/// A value per octave band.
pub type Bands = [f64; NB];
/// Octave-band centre frequencies, Hz.
pub const BANDS_HZ: Bands = [125.0, 250.0, 500.0, 1000.0, 2000.0, 4000.0];
/// Short labels of the bands.
pub const BAND_LABELS: [&str; NB] = ["125", "250", "500", "1k", "2k", "4k"];
/// The bands averaged for "the mids" (500 Hz and 1 kHz), as reverberation time is quoted.
const MID: [usize; 2] = [2, 3];
/// Band index of 2 kHz, where comb filtering by a reflection is most audible.
const B2K: usize = 4;
/// Band index of 4 kHz.
const B4K: usize = 5;

const C: f64 = crate::SPEED_OF_SOUND;
/// Width of an energy–time histogram bin, s.
pub const BIN_S: f64 = 0.001;
/// Length of [`Acoustics::echogram`], ms after the direct sound.
pub const ECHO_MS: usize = 150;
/// Radius of the receiver sphere around the ears, m.
const RECEIVER_R: f64 = 0.3;
/// Absorbing panels cover the wall from this height to this one, m (centred on ear height).
pub const PANEL_Z_M: (f64, f64) = (0.5, 1.7);
/// Thickness of a desk / table top, m.
const DESK_TOP_M: f64 = 0.04;
/// Energy attenuation of air at 20 °C, 50 % RH, 1/m (ISO 9613-1).
pub(crate) const AIR_M: Bands = [0.0001, 0.00025, 0.0006, 0.0011, 0.0022, 0.0065];
/// Ray tracing stops following a ray 60 dB below its start.
const RAY_FLOOR: f64 = 1e-6;
/// The largest diffraction loss of the direct sound counted, dB.
const MAX_SHADOW_DB: f64 = 25.0;

/// How a surface treats sound.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Material {
    pub name: &'static str,
    /// Absorption coefficient per band (0 reflects everything, 1 absorbs everything).
    pub alpha: Bands,
    /// Share of the reflected energy scattered diffusely (Lambert) instead of specularly.
    pub scattering: f64,
}

/// Painted plaster / plasterboard walls.
pub const WALLS: Material = Material { name: "Walls", alpha: [0.12, 0.08, 0.05, 0.04, 0.05, 0.05], scattering: 0.05 };
/// Wood, laminate or tiles.
pub const FLOOR: Material = Material { name: "Floor", alpha: [0.10, 0.08, 0.07, 0.06, 0.06, 0.07], scattering: 0.05 };
pub const CEILING: Material =
    Material { name: "Ceiling", alpha: [0.12, 0.08, 0.05, 0.04, 0.05, 0.06], scattering: 0.05 };
/// A pile rug on a hard floor (the floor's own low-frequency absorption included).
pub const RUG: Material = Material { name: "Rug", alpha: [0.10, 0.15, 0.30, 0.45, 0.60, 0.65], scattering: 0.10 };
/// The first band of the mids and treble: 500 Hz.
const MID_TREBLE_FROM: usize = 2;

/// Mean absorption over the bands from 500 Hz up (the mids and treble).
const fn mid_treble_mean(alpha: Bands) -> f64 {
    let (mut sum, mut i) = (0.0, MID_TREBLE_FROM);
    while i < NB {
        sum += alpha[i];
        i += 1;
    }
    sum / (NB - MID_TREBLE_FROM) as f64
}

/// Whether a surface that absorbs `alpha` treats a first reflection off it: over the mids and
/// treble (500 Hz to 4 kHz) it absorbs on average at least as much as a rug ([`RUG`]). One rule
/// for a floor covering under a floor reflection and for a panel that takes a wall or ceiling
/// reflection, decided from the values the simulation uses for the reflection.
pub const fn treats_reflection(alpha: Bands) -> bool {
    mid_treble_mean(alpha) >= mid_treble_mean(RUG.alpha)
}

/// A closed door: "Solid wooden door" (`wooden_door`) in the pyroomacoustics materials database,
/// pyroomacoustics.readthedocs.io (stable), Materials Database, Wood.
pub const DOOR: Material = Material { name: "Door", alpha: [0.14, 0.10, 0.06, 0.08, 0.10, 0.10], scattering: 0.05 };
/// An open doorway: what goes through does not come back (α = 1, the open-window definition of
/// the sabin).
pub const OPEN_DOORWAY: Material =
    Material { name: "Open doorway", alpha: [1.0, 1.0, 1.0, 1.0, 1.0, 1.0], scattering: 0.0 };
/// Single glazing: "ordinary window glass" in the absorption tables of sengpielaudio.com
/// ("Absorption coefficients") and the MTSU reverberation notes (w1.mtsu.edu, reverb_2).
/// Published values for glass disagree: pyroomacoustics' `glass_window` has 0.10 at 125 Hz.
pub const GLASS_SINGLE: Bands = [0.35, 0.25, 0.18, 0.12, 0.07, 0.04];
/// Double glazing, 2–3 mm panes, > 30 mm gap: pyroomacoustics materials database
/// (`double_glazing_30mm`, Glazing).
pub const GLASS_DOUBLE: Bands = [0.15, 0.05, 0.03, 0.03, 0.02, 0.02];
/// Light drapes: 10 oz/sq yd (340 g/m²) molleton, sengpielaudio.com absorption table.
pub const DRAPES_LIGHT: Bands = [0.03, 0.04, 0.11, 0.17, 0.24, 0.35];
/// Heavy drapes: 18 oz/sq yd (610 g/m²), MTSU reverberation notes and sengpielaudio.com.
pub const DRAPES_HEAVY: Bands = [0.14, 0.35, 0.55, 0.72, 0.70, 0.65];
/// Share of a window that open drapes, gathered at the sides, still cover (an estimate).
pub const OPEN_DRAPES_SHARE: f64 = 0.25;

/// Drapes drawn across glass: what the fabric does not absorb reaches the glass (an
/// approximation: `1 − (1 − α_glass)(1 − α_drapes)`).
const fn layered(glass: Bands, drapes: Bands) -> Bands {
    let mut out = [0.0; NB];
    let mut i = 0;
    while i < NB {
        out[i] = 1.0 - (1.0 - glass[i]) * (1.0 - drapes[i]);
        i += 1;
    }
    out
}

/// Drapes gathered at the sides: they cover [`OPEN_DRAPES_SHARE`] of the window.
const fn gathered(glass: Bands, drapes: Bands) -> Bands {
    let covered = layered(glass, drapes);
    let mut out = [0.0; NB];
    let mut i = 0;
    while i < NB {
        out[i] = (1.0 - OPEN_DRAPES_SHARE) * glass[i] + OPEN_DRAPES_SHARE * covered[i];
        i += 1;
    }
    out
}

const fn window_mat(name: &'static str, alpha: Bands, scattering: f64) -> Material {
    Material { name, alpha, scattering }
}

/// The name of a bay's glass of material `mat` in the absorption list: "Bay window", "Bay
/// double-glazed window, heavy drapes closed".
pub(super) fn bay_glass_name(mat: &Material) -> String {
    let mut c = mat.name.chars();
    let rest = c.next().map_or_else(String::new, |f| f.to_lowercase().collect::<String>() + c.as_str());
    format!("Bay {rest}")
}

/// Window materials by `[double glazing][drapes]`, drapes in the order none, light open, light
/// closed, heavy open, heavy closed.
pub const WINDOWS: [[Material; 5]; 2] = [
    [
        window_mat("Window", GLASS_SINGLE, 0.05),
        window_mat("Window, light drapes open", gathered(GLASS_SINGLE, DRAPES_LIGHT), 0.05),
        window_mat("Window, light drapes closed", layered(GLASS_SINGLE, DRAPES_LIGHT), 0.10),
        window_mat("Window, heavy drapes open", gathered(GLASS_SINGLE, DRAPES_HEAVY), 0.05),
        window_mat("Window, heavy drapes closed", layered(GLASS_SINGLE, DRAPES_HEAVY), 0.10),
    ],
    [
        window_mat("Double-glazed window", GLASS_DOUBLE, 0.05),
        window_mat("Double-glazed window, light drapes open", gathered(GLASS_DOUBLE, DRAPES_LIGHT), 0.05),
        window_mat("Double-glazed window, light drapes closed", layered(GLASS_DOUBLE, DRAPES_LIGHT), 0.10),
        window_mat("Double-glazed window, heavy drapes open", gathered(GLASS_DOUBLE, DRAPES_HEAVY), 0.05),
        window_mat("Double-glazed window, heavy drapes closed", layered(GLASS_DOUBLE, DRAPES_HEAVY), 0.10),
    ],
];
/// 5 cm mineral-wool / foam wall panels (matches [`crate::treatment::PANEL_5_MAT`]).
pub const PANELS: Material =
    Material { name: "Absorbing panels", alpha: crate::treatment::PANEL_5_MAT.alpha, scattering: 0.10 };
/// Mattress and bedding.
pub const BED: Material = Material { name: "Bed", alpha: [0.35, 0.50, 0.65, 0.70, 0.70, 0.70], scattering: 0.30 };
/// An upholstered sofa or armchair.
pub const SOFA: Material = Material { name: "Sofa", alpha: [0.30, 0.45, 0.60, 0.65, 0.65, 0.60], scattering: 0.30 };
/// A wooden desk or table top.
pub const DESK: Material = Material { name: "Desk", alpha: [0.15, 0.11, 0.10, 0.07, 0.06, 0.07], scattering: 0.10 };
/// A wooden dining table top (open underneath, slight scattering from apron and legs).
pub const DINING_TABLE: Material =
    Material { name: "Dining table", alpha: [0.15, 0.11, 0.10, 0.08, 0.07, 0.08], scattering: 0.15 };
/// An upholstered or dining chair.
pub const CHAIR: Material = Material { name: "Chair", alpha: [0.20, 0.30, 0.40, 0.45, 0.45, 0.40], scattering: 0.25 };
/// An open bookshelf loaded with books (stronger mid/treble scattering than a smooth cabinet).
pub const BOOKSHELF: Material =
    Material { name: "Bookshelf", alpha: [0.18, 0.22, 0.25, 0.24, 0.22, 0.20], scattering: 0.55 };
/// A cabinet, bookcase or wardrobe: wood, with books and shelves that scatter.
pub const CABINET: Material =
    Material { name: "Cabinet", alpha: [0.18, 0.14, 0.10, 0.09, 0.09, 0.09], scattering: 0.40 };
/// A low media unit / TV console: smooth wood or MDF cabinet, less irregular than a bookcase.
pub const TV_CONSOLE: Material =
    Material { name: "TV console", alpha: [0.16, 0.12, 0.09, 0.08, 0.08, 0.08], scattering: 0.25 };
/// A flat-screen TV: large, hard glass/acrylic specular reflector (very low absorption & scattering).
pub const TV: Material = Material { name: "TV", alpha: [0.06, 0.04, 0.03, 0.02, 0.02, 0.02], scattering: 0.05 };

/// The material of a piece of furniture or acoustic treatment (`None`: e.g. a door's swing).
pub fn object_material(kind: ObjectKind) -> Option<&'static Material> {
    if let Some(m) = crate::treatment::material_for(kind) {
        return Some(m);
    }
    match kind {
        ObjectKind::Bed => Some(&BED),
        ObjectKind::Desk => Some(&DESK),
        ObjectKind::DiningTable => Some(&DINING_TABLE),
        ObjectKind::Chair => Some(&CHAIR),
        ObjectKind::Bookshelf => Some(&BOOKSHELF),
        ObjectKind::Wall => Some(&WALLS),
        ObjectKind::Cabinet => Some(&CABINET),
        ObjectKind::TvConsole => Some(&TV_CONSOLE),
        ObjectKind::Tv => Some(&TV),
        ObjectKind::Sofa => Some(&SOFA),
        ObjectKind::Rug => Some(&RUG),
        ObjectKind::Door | ObjectKind::Window | ObjectKind::Opening => None,
        ObjectKind::Soffit | ObjectKind::Panel5 | ObjectKind::Panel10 | ObjectKind::Panel15 => unreachable!(),
    }
}

/// The material of the object `o` in a layout with the panel types `types`: as
/// [`object_material`], but a treatment piece with a panel type absorbs as the type says
/// ([`crate::treatment::material_of`]). Its name stays that of its kind.
pub fn object_material_typed(o: &RoomObject, types: &[PanelType]) -> Option<Material> {
    if o.kind.is_treatment() {
        return crate::treatment::material_of(o, types);
    }
    object_material(o.kind).copied()
}

/// Equivalent absorption per m³ of room volume of what the plan doesn't draw (curtains away
/// from a drawn window, shelves, cushions, people…) for each *Room sound* setting, m²/m³.
pub const fn furnishings_per_m3(l: Liveliness) -> Bands {
    match l {
        Liveliness::Bare => [0.01, 0.02, 0.03, 0.03, 0.03, 0.03],
        Liveliness::Furnished => [0.06, 0.12, 0.18, 0.20, 0.20, 0.20],
        Liveliness::Treated => [0.20, 0.28, 0.33, 0.35, 0.35, 0.35],
    }
}

/// Smoothly interpolated equivalent absorption per m³ for a continuous low-frequency `rt60_s`,
/// matching [`furnishings_per_m3`] exactly at the three [`Liveliness`] anchors.
pub(super) fn furnishings_per_m3_for_rt60(rt60_s: f64) -> Bands {
    let t = if rt60_s.is_finite() { rt60_s.clamp(0.15, 1.5) } else { Liveliness::Furnished.rt60_s() };
    let t_tr = Liveliness::Treated.rt60_s();
    let t_fu = Liveliness::Furnished.rt60_s();
    let t_ba = Liveliness::Bare.rt60_s();
    let treated = furnishings_per_m3(Liveliness::Treated);
    let furnished = furnishings_per_m3(Liveliness::Furnished);
    let bare = furnishings_per_m3(Liveliness::Bare);
    if t <= t_tr {
        // Slightly more absorption than Treated when RT60 < 0.25 s (capped smoothly).
        let scale = (t_tr / t).clamp(1.0, 1.5);
        treated.map(|v| v * scale)
    } else if t <= t_fu {
        let u = (t / t_tr).ln() / (t_fu / t_tr).ln();
        std::array::from_fn(|b| treated[b] + u * (furnished[b] - treated[b]))
    } else if t <= t_ba {
        let u = (t / t_fu).ln() / (t_ba / t_fu).ln();
        std::array::from_fn(|b| furnished[b] + u * (bare[b] - furnished[b]))
    } else {
        let scale = (t_ba / t).clamp(0.4, 1.0);
        bare.map(|v| v * scale)
    }
}

/// What one piece of furniture, rug, or acoustic treatment adds to the room's sound absorption in
/// `room`, m² per band (equivalent open-window area, net of any floor or wall it covers); `None`
/// for a door or window. A treatment piece counts at the built-in values of its kind, and the
/// floor is the bare hard floor ([`object_absorption_on`] takes the panel types and the floor
/// covering of a layout).
pub fn object_absorption_in(room: RoomDims, o: &RoomObject) -> Option<Bands> {
    object_absorption_on(room, o, &[], FloorCovering::Hard)
}

/// [`object_absorption_in`] in a layout with the panel types `types` and the floor covering
/// `floor`: a treatment piece with a panel type counts at the type's values. A wall panel with
/// an air gap behind it counts the area of the flush panel at the values the gap gives it. A
/// ceiling panel counts its underside and edge faces, net of the ceiling and any wall it covers.
/// The floor a piece covers is that covering's, and a rug absorbs as it does lying on it
/// ([`FloorCovering::rug_material`]).
pub fn object_absorption_on(
    room: RoomDims,
    o: &RoomObject,
    types: &[PanelType],
    floor: FloorCovering,
) -> Option<Bands> {
    if o.kind.is_treatment() {
        return treatment_absorption_on(room, o, types, floor, &crate::mounting::mounting(room, o));
    }
    if o.kind == ObjectKind::Wall {
        let (lo, hi) = obstacle_box(room, o)?;
        let (exp, cov) = crate::treatment::exposed_and_covered_areas(room, lo, hi);
        let floor_cover = (hi[0] - lo[0]).max(0.0) * (hi[1] - lo[1]).max(0.0);
        let fa = floor.material().alpha;
        return Some(std::array::from_fn(|b| (exp - cov) * WALLS.alpha[b] - floor_cover * fa[b]));
    }
    furniture_absorption(o, floor)
}

/// [`object_absorption_on`] for the treatment piece `o` whose mounting `m`
/// ([`crate::mounting::mounting`]) is already worked out; `None` for anything else.
pub fn treatment_absorption_on(
    room: RoomDims,
    o: &RoomObject,
    types: &[PanelType],
    floor: FloorCovering,
    m: &crate::mounting::Mounting,
) -> Option<Bands> {
    if !o.kind.is_treatment() {
        return None;
    }
    let floor_alpha = floor.material().alpha;
    let mat = crate::mounting::material_gap(o, types, m.gap)?;
    if m.ceiling {
        let (exposed, covered, covered_wall) = crate::treatment::ceiling_panel_areas(room, m.panel.0, m.panel.1);
        return Some(std::array::from_fn(|b| {
            exposed * mat.alpha[b] - covered * CEILING.alpha[b] - covered_wall * WALLS.alpha[b]
        }));
    }
    let (lo, hi) = m.flush;
    let (exposed, covered_wall) = crate::treatment::exposed_and_covered_areas(room, lo, hi);
    let floor_cover = if lo[2] < 0.01 { (hi[0] - lo[0]).max(0.0) * (hi[1] - lo[1]).max(0.0) } else { 0.0 };
    Some(std::array::from_fn(|b| exposed * mat.alpha[b] - covered_wall * WALLS.alpha[b] - floor_cover * floor_alpha[b]))
}

/// What one piece of furniture or a rug adds to the room's sound absorption, m² per band
/// (equivalent open-window area, net of the bare hard floor it covers); `None` for a door.
pub fn object_absorption(o: &RoomObject) -> Option<Bands> {
    furniture_absorption(o, FloorCovering::Hard)
}

/// [`object_absorption`] on a floor with the covering `floor`.
fn furniture_absorption(o: &RoomObject, floor: FloorCovering) -> Option<Bands> {
    let mat = match o.kind {
        ObjectKind::Rug => floor.rug_material(),
        _ => *object_material(o.kind)?,
    };
    let floor_alpha = floor.material().alpha;
    let (w, d) = (o.w.max(0.0), o.d.max(0.0));
    let h = o.height();
    Some(std::array::from_fn(|b| match o.kind {
        ObjectKind::Rug => w * d * (mat.alpha[b] - floor_alpha[b]),
        ObjectKind::Desk | ObjectKind::DiningTable => (2.0 * w * d + 2.0 * DESK_TOP_M * (w + d)) * mat.alpha[b],
        ObjectKind::Tv => {
            let raw_lo = o.mount_z.filter(|v| v.is_finite()).unwrap_or(crate::planner::TV_BOTTOM_M);
            let lo = raw_lo.clamp(0.0, (h - crate::planner::MIN_TV_HEIGHT_M).max(0.0));
            let span = (h - lo).max(crate::planner::MIN_TV_HEIGHT_M);
            let face_loss = if lo < 0.01 { w * d * floor_alpha[b] } else { 0.0 };
            let cap_faces = if lo < 0.01 { 1.0 } else { 2.0 };
            (cap_faces * w * d + 2.0 * span * (w + d)) * mat.alpha[b] - face_loss
        }
        _ => (w * d + 2.0 * h * (w + d)) * mat.alpha[b] - w * d * floor_alpha[b],
    }))
}

type V3 = [f64; 3];

pub(super) fn p3(p: Point3) -> V3 {
    [p.x, p.y, p.z]
}

pub(super) fn sub(a: V3, b: V3) -> V3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

pub(super) fn cross(a: V3, b: V3) -> V3 {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}

pub(super) fn dot(a: V3, b: V3) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

pub(super) fn norm(a: V3) -> f64 {
    dot(a, a).sqrt()
}

pub(super) fn dist(a: V3, b: V3) -> f64 {
    norm(sub(a, b))
}

pub(super) fn unit3(a: V3) -> V3 {
    let n = norm(a);
    if n < 1e-12 {
        [0.0, 1.0, 0.0]
    } else {
        [a[0] / n, a[1] / n, a[2] / n]
    }
}

pub(super) fn lerp3(a: V3, b: V3, t: f64) -> V3 {
    [a[0] + t * (b[0] - a[0]), a[1] + t * (b[1] - a[1]), a[2] + t * (b[2] - a[2])]
}

pub(super) fn to_point(a: V3) -> Point3 {
    Point3::new(a[0], a[1], a[2])
}

/// Where a reflection happens.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Surface {
    Wall(Wall),
    /// One of a bay's panes (its glass, or the wall below or above the glass).
    Bay,
    Floor,
    Ceiling,
    /// `Layout::objects[index]`; `top` for its upper face (a desk top, a bed).
    Object {
        index: usize,
        top: bool,
    },
}

/// A piece of furniture as a box.
#[derive(Clone, Copy, Debug)]
pub(super) struct Obstacle {
    pub(super) lo: V3,
    pub(super) hi: V3,
    pub(super) mat: Material,
    object: usize,
    /// Its panel type, if it has one: the position of the type's name in `Scene::type_names`.
    pub(super) type_name: Option<usize>,
    /// The box its absorbing area is that of, where that is not `lo`..`hi`: the flush panel of
    /// a wall panel with an air gap behind it, or a ceiling panel where it hangs.
    pub(super) area_box: Option<(V3, V3)>,
    /// A panel under the ceiling: its areas are those of [`crate::treatment::ceiling_panel_areas`].
    pub(super) ceiling: bool,
}

impl Obstacle {
    pub(super) fn contains(&self, p: V3) -> bool {
        (0..3).all(|i| p[i] > self.lo[i] && p[i] < self.hi[i])
    }
}

/// Entry and exit of the line `o + t·d` through the box `[lo, hi]`: (t_in, axis entered, t_out).
pub(super) fn ray_box(o: V3, d: V3, lo: V3, hi: V3) -> Option<(f64, usize, f64)> {
    let (mut t0, mut t1, mut axis) = (f64::NEG_INFINITY, f64::INFINITY, 0);
    for i in 0..3 {
        if d[i].abs() < 1e-12 {
            if o[i] <= lo[i] || o[i] >= hi[i] {
                return None;
            }
        } else {
            let inv = 1.0 / d[i];
            let (mut a, mut b) = ((lo[i] - o[i]) * inv, (hi[i] - o[i]) * inv);
            if a > b {
                std::mem::swap(&mut a, &mut b);
            }
            if a > t0 {
                t0 = a;
                axis = i;
            }
            t1 = t1.min(b);
        }
    }
    (t0 < t1 && t1 > 0.0).then_some((t0, axis, t1))
}

/// Liang–Barsky: the part `[u0, u1]` of the segment `a → b` (top view) inside the rectangle.
pub(super) fn clip_2d(a: V3, b: V3, lo: V3, hi: V3) -> Option<(f64, f64)> {
    let (mut u0, mut u1) = (0.0f64, 1.0f64);
    for i in 0..2 {
        let d = b[i] - a[i];
        for (p, q) in [(-d, a[i] - lo[i]), (d, hi[i] - a[i])] {
            if p.abs() < 1e-12 {
                if q < 0.0 {
                    return None;
                }
            } else {
                let r = q / p;
                if p < 0.0 {
                    u0 = u0.max(r);
                } else {
                    u1 = u1.min(r);
                }
            }
        }
    }
    (u0 <= u1).then_some((u0, u1))
}

/// Where sound from `s` heard at `r` bounces off one face of the box `[lo, hi]`: the face across
/// axis `ax` at `hi[ax]` (`high`) or at `lo[ax]`. Gives the mirror image of `s` in the face's
/// plane and the bounce point, when both ends are in front of the face and the point is on it.
pub(crate) fn box_face_bounce(s: V3, r: V3, lo: V3, hi: V3, ax: usize, high: bool) -> Option<(V3, V3)> {
    let (plane, sign) = if high { (hi[ax], 1.0) } else { (lo[ax], -1.0) };
    if (s[ax] - plane) * sign <= 1e-6 || (r[ax] - plane) * sign <= 1e-6 {
        return None;
    }
    let mut image = s;
    image[ax] = 2.0 * plane - s[ax];
    let denom = r[ax] - image[ax];
    if denom.abs() < 1e-9 {
        return None;
    }
    let t = (plane - image[ax]) / denom;
    if !(0.0..=1.0).contains(&t) {
        return None;
    }
    let p = lerp3(image, r, t);
    let inside = (0..3).filter(|&i| i != ax).all(|i| p[i] >= lo[i] - 1e-9 && p[i] <= hi[i] + 1e-9);
    inside.then_some((image, p))
}

/// 3D bounding box `(lo, hi)` of a furniture or treatment object that interacts with sound
/// (`None` for rugs, windows and doors, but for the leaf of an open single door).
pub(crate) fn obstacle_box(room: RoomDims, o: &RoomObject) -> Option<([f64; 3], [f64; 3])> {
    if o.kind == ObjectKind::Door {
        return crate::openings::door_leaf_box(room, o);
    }
    if o.disabled || matches!(o.kind, ObjectKind::Rug | ObjectKind::Window | ObjectKind::Opening) {
        return None;
    }
    if o.kind.is_treatment() {
        // With an air gap behind it, from the wall to its front face; under the ceiling, from
        // the ceiling down to its underside.
        return Some(crate::mounting::mounting(room, o).solid);
    }
    let o = o.clamped(room);
    if o.kind == ObjectKind::Tv {
        let (lo_z, hi_z) = o.tv_z(room);
        return Some(([o.x, o.y, lo_z], [o.x + o.w, o.y + o.d, hi_z]));
    }
    if o.kind == ObjectKind::Wall {
        return Some(([o.x, o.y, 0.0], [o.x + o.w, o.y + o.d, o.wall_height(room)]));
    }
    let max_h = room.min_ceiling_over_rect(o.x, o.y, o.x + o.w, o.y + o.d);
    let h = o.height().min((max_h - 0.05).max(0.05));
    let lo_z = match o.kind {
        ObjectKind::Desk | ObjectKind::DiningTable => (h - DESK_TOP_M).max(0.0),
        _ => 0.0,
    };
    Some(([o.x, o.y, lo_z], [o.x + o.w, o.y + o.d, h]))
}

/// If the 3D segment `s → r` passes through the axis-aligned box `[lo, hi]`, return the shortest
/// detour over, under (a desk) or around the box compared to the direct distance `|r − s|`, m.
pub(crate) fn box_detour_m(s: [f64; 3], r: [f64; 3], lo: [f64; 3], hi: [f64; 3]) -> Option<f64> {
    let d = sub(r, s);
    let (t0, _, t1) = ray_box(s, d, lo, hi)?;
    if t1.min(1.0) - t0.max(0.0) <= 1e-6 {
        return None;
    }
    let direct = dist(s, r);
    let (u0, u1) = clip_2d(s, r, lo, hi).unwrap_or((0.0, 1.0));
    let (a, b) = (lerp3(s, r, u0), lerp3(s, r, u1));
    let over = |z: f64| {
        let (a, b) = ([a[0], a[1], z], [b[0], b[1], z]);
        dist(s, a) + dist(a, b) + dist(b, r)
    };
    let mut best = over(hi[2]);
    if lo[2] > 0.05 {
        best = best.min(over(lo[2]));
    }
    // Around a vertical edge on either side of the line (top view).
    let (dx, dy) = (r[0] - s[0], r[1] - s[1]);
    let len2 = (dx * dx + dy * dy).max(1e-12);
    let corners = [[lo[0], lo[1]], [hi[0], lo[1]], [hi[0], hi[1]], [lo[0], hi[1]]];
    for side in [1.0, -1.0] {
        let far = corners
            .iter()
            .map(|c| (side * (dx * (c[1] - s[1]) - dy * (c[0] - s[0])), c))
            .max_by(|a, b| a.0.total_cmp(&b.0));
        if let Some((_, c)) = far.filter(|f| f.0 > 0.0) {
            let u = (((c[0] - s[0]) * dx + (c[1] - s[1]) * dy) / len2).clamp(0.0, 1.0);
            let p = [c[0], c[1], s[2] + u * (r[2] - s[2])];
            best = best.min(dist(s, p) + dist(p, r));
        }
    }
    Some((best - direct).max(0.0))
}

/// If the 2D segment `s → r` crosses outside a non-convex room cutout (L-shape or U-shape),
/// return the shortest unobstructed corner-diffraction detour compared to `|r − s|`, m.
pub(crate) fn wall_detour_m(dims: RoomDims, s: [f64; 3], r: [f64; 3]) -> Option<f64> {
    if !dims.segment_blocked_2d(s[0], s[1], r[0], r[1]) {
        return None;
    }
    Some(WallDetour::new(dims).around_corners(s, r))
}

/// [`wall_detour_m`] for one room, with its geometry worked out once for many paths.
#[derive(Clone, Debug)]
pub(crate) struct WallDetour {
    blockers: FloorBlockers,
    corners: Vec<[f64; 2]>,
}

impl WallDetour {
    pub(crate) fn new(dims: RoomDims) -> Self {
        Self { blockers: dims.floor_blockers(), corners: dims.inner_corners() }
    }

    /// [`wall_detour_m`] in this room.
    pub(crate) fn detour_m(&self, s: [f64; 3], r: [f64; 3]) -> Option<f64> {
        if !self.blockers.segment_blocked_2d(s[0], s[1], r[0], r[1]) {
            return None;
        }
        Some(self.around_corners(s, r))
    }

    /// The detour of a blocked path round the room's inner corners, m.
    fn around_corners(&self, s: [f64; 3], r: [f64; 3]) -> f64 {
        let blocked = |ax: f64, ay: f64, bx: f64, by: f64| self.blockers.segment_blocked_2d(ax, ay, bx, by);
        let direct = dist(s, r);
        let corners = &self.corners;
        let mut best_path = f64::INFINITY;
        let dz = r[2] - s[2];
        // Single-corner detour (L-shape or adjacent wing of U-shape): both legs must stay inside the room.
        for &[cx, cy] in corners {
            if blocked(s[0], s[1], cx, cy) || blocked(cx, cy, r[0], r[1]) {
                continue;
            }
            let d1_xy = (cx - s[0]).hypot(cy - s[1]);
            let d2_xy = (r[0] - cx).hypot(r[1] - cy);
            let path_3d = (d1_xy + d2_xy).hypot(dz);
            if path_3d < best_path {
                best_path = path_3d;
            }
        }
        // Two-corner detour (across a U-notch between opposite wings, or round a bay's corners).
        for (i, &a) in corners.iter().enumerate() {
            for &b in &corners[i + 1..] {
                if blocked(a[0], a[1], b[0], b[1]) {
                    continue;
                }
                let d_ab = (b[0] - a[0]).hypot(b[1] - a[1]);
                for (a, b) in [(a, b), (b, a)] {
                    if !blocked(s[0], s[1], a[0], a[1]) && !blocked(b[0], b[1], r[0], r[1]) {
                        let xy = (a[0] - s[0]).hypot(a[1] - s[1]) + d_ab + (r[0] - b[0]).hypot(r[1] - b[1]);
                        best_path = best_path.min(xy.hypot(dz));
                    }
                }
            }
        }
        if best_path.is_finite() {
            (best_path - direct).max(0.05)
        } else {
            1.0
        }
    }
}

/// Diffraction loss of a path whose detour over/around an obstacle is `delta` m longer than the
/// straight line, at `f` Hz (Maekawa: `10·log10(3 + 20 N)`, `N = 2δ/λ`, with a smooth onset over
/// `N ∈ (0, 0.02)` so grazing rays do not jump discontinuously by 4.8 dB), dB.
pub fn barrier_loss_db(delta: f64, f: f64) -> f64 {
    if delta <= 0.0 {
        return 0.0;
    }
    let n = 2.0 * delta * f / C;
    let base = 1.0 + 2.0 * (n / 0.02).min(1.0);
    (10.0 * (base + 20.0 * n).log10()).min(MAX_SHADOW_DB)
}

/// A first-order (single-bounce) reflection heard at the seat.
#[derive(Clone, Debug, PartialEq)]
pub struct EarlyReflection {
    /// Index into `Layout::speakers`.
    pub speaker: usize,
    pub surface: Surface,
    /// What it bounced off: "Walls", "Rug", "Desk"… A treatment piece keeps the name of its kind
    /// when it has a panel type ([`describe_surface`] gives the type's name).
    pub material: &'static str,
    /// Where it bounced, m.
    pub point: Point3,
    /// Arrival after the direct sound, ms.
    pub delay_ms: f64,
    /// Level relative to the direct sound as heard (after any shadowing), dB per band.
    pub level_db: Bands,
}

/// Everything about one speaker's sound at the seat.
#[derive(Clone, Debug, PartialEq)]
pub struct SpeakerAcoustics {
    pub speaker: usize,
    pub distance_m: f64,
    /// True if an inner room wall (L-shape cutout or U-shape notch) blocks the direct sound.
    pub wall_blocked: bool,
    /// Objects in the way of the direct sound (indices into `Layout::objects`).
    pub blocked_by: Vec<usize>,
    /// What they take off the direct sound, dB per band.
    pub shadow_db: Bands,
    /// Highest the objects in the way may be to leave the direct sound clear, m (per object in
    /// `blocked_by`).
    pub clear_below_m: Vec<f64>,
    pub rt60: Bands,
    pub edt: Bands,
    pub c50: Bands,
    pub c80: Bands,
    pub dr_db: Bands,
    /// Sorted by arrival.
    pub reflections: Vec<EarlyReflection>,
    /// Energy–time curve of the mids (500 Hz–2 kHz), 1 ms bins from the direct sound, dB
    /// relative to it.
    pub echogram: Vec<f64>,
}

/// The result of [`simulate`].
#[derive(Clone, Debug, PartialEq)]
pub struct Acoustics {
    pub volume_m3: f64,
    pub surface_m2: f64,
    /// Statistical estimates for the whole room, s per band.
    pub eyring: Bands,
    pub sabine: Bands,
    /// Where the absorption comes from: (name, m² per band), surfaces then objects, then the
    /// furnishings not drawn and air.
    pub absorption: Vec<(String, Bands)>,
    /// Above it this model holds; below it the room modes rule, Hz.
    pub schroeder_hz: f64,
    pub speakers: Vec<SpeakerAcoustics>,
    /// At the seat, averaged over the main speakers (dB values averaged in dB).
    pub rt60: Bands,
    pub edt: Bands,
    pub c50: Bands,
    pub c80: Bands,
    pub dr_db: Bands,
    /// Average of the speakers' echograms (energy), dB re the direct sound.
    pub echogram: Vec<f64>,
    /// Most important first.
    pub tips: Vec<Tip>,
}

impl Acoustics {
    /// Reverberation time in the mids (500 Hz and 1 kHz), s.
    pub fn rt_mid(&self) -> f64 {
        mid(&self.rt60)
    }
}

pub(super) fn mid(v: &Bands) -> f64 {
    MID.iter().map(|&b| v[b]).sum::<f64>() / MID.len() as f64
}

/// Schroeder frequency f = 2000·√(T(f)/V), with T the reverberation time *at* f (interpolated
/// between the octave bands on a log-frequency axis) rather than in the mids: the modes stop
/// standing out where their own damping makes them overlap, and a room's bass usually rings
/// differently from its mids. Solved by damped fixed-point iteration from the mid-band value.
pub(super) fn schroeder_frequency(rt60: &Bands, volume_m3: f64) -> f64 {
    let v = volume_m3.max(1.0);
    let t_at = |f: f64| {
        let x = (f / BANDS_HZ[0]).log2().clamp(0.0, (NB - 1) as f64);
        let i = (x.floor() as usize).min(NB - 2);
        let w = x - i as f64;
        (rt60[i] * (1.0 - w) + rt60[i + 1] * w).max(0.05)
    };
    let mut f = 2000.0 * (mid(rt60).max(0.05) / v).sqrt();
    for _ in 0..40 {
        f = 0.5 * (f + 2000.0 * (t_at(f) / v).sqrt());
    }
    f
}

/// How hard [`simulate`] works.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SimOptions {
    /// Rays per speaker.
    pub rays: usize,
    pub seed: u64,
}

impl Default for SimOptions {
    fn default() -> Self {
        Self { rays: 6000, seed: 0x5EED_AC05 }
    }
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod reverb_stability_tests;
