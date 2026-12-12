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
//! The scene is the room box with its surfaces split by material (rugs are patches of the
//! floor, [`Panel`]s patches of the walls) and the furniture as boxes (a desk is its top),
//! each with octave-band absorption and a scattering coefficient. On it, per main speaker
//! (subwoofers only play bass):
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
//! What isn't drawn (curtains, shelves, cushions, people) is the planner's *Room sound*
//! setting ([`Liveliness`]), added as an equivalent absorption spread through the volume.
//! Sabine/Eyring estimates from the same surfaces are kept as a check and for "what if"
//! suggestions. Like any geometric model this ignores wave effects above the Schroeder
//! frequency except the diffraction of the direct sound; it is a planning aid, accurate to a
//! few tenths of a second and a couple of dB, not a measurement.
//!
//! Coordinates as in [`crate::room`]: x from the left wall, y from the front wall, z up, metres.

use crate::planner::{Layout, Liveliness, ObjectKind, Panel, PlannedSpeaker, RoomObject, Tip, TipKind, Wall};
use crate::rng::Rng;
use crate::room::{Ceiling, Point3, RoomDims, RoomPlane, SlopeWall, WallSegment};
use crate::sim::directivity;
use crate::units::len;
use std::f64::consts::PI;
use std::sync::atomic::{AtomicBool, Ordering};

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
/// 5 cm mineral-wool / foam panels.
pub const PANELS: Material =
    Material { name: "Absorbing panels", alpha: [0.20, 0.60, 0.95, 0.98, 0.95, 0.92], scattering: 0.10 };
/// Mattress and bedding.
pub const BED: Material = Material { name: "Bed", alpha: [0.35, 0.50, 0.65, 0.70, 0.70, 0.70], scattering: 0.30 };
/// An upholstered sofa or armchair.
pub const SOFA: Material = Material { name: "Sofa", alpha: [0.30, 0.45, 0.60, 0.65, 0.65, 0.60], scattering: 0.30 };
/// A wooden desk or table top.
pub const DESK: Material = Material { name: "Desk", alpha: [0.15, 0.11, 0.10, 0.07, 0.06, 0.07], scattering: 0.10 };
/// A cabinet, bookcase or TV stand: wood, with books and shelves that scatter.
pub const CABINET: Material =
    Material { name: "Cabinet", alpha: [0.18, 0.14, 0.10, 0.09, 0.09, 0.09], scattering: 0.40 };

/// The material of a piece of furniture (`None`: acoustically not there, e.g. a door's swing).
pub fn object_material(kind: ObjectKind) -> Option<&'static Material> {
    match kind {
        ObjectKind::Bed => Some(&BED),
        ObjectKind::Desk => Some(&DESK),
        ObjectKind::Cabinet => Some(&CABINET),
        ObjectKind::Sofa => Some(&SOFA),
        ObjectKind::Rug => Some(&RUG),
        ObjectKind::Door => None,
    }
}

/// Equivalent absorption per m³ of room volume of what the plan doesn't draw (curtains,
/// shelves, cushions, people…) for each *Room sound* setting, m²/m³.
pub const fn furnishings_per_m3(l: Liveliness) -> Bands {
    match l {
        Liveliness::Bare => [0.01, 0.02, 0.03, 0.03, 0.03, 0.03],
        Liveliness::Furnished => [0.06, 0.12, 0.18, 0.20, 0.20, 0.20],
        Liveliness::Treated => [0.20, 0.28, 0.33, 0.35, 0.35, 0.35],
    }
}

/// Smoothly interpolated equivalent absorption per m³ for a continuous low-frequency `rt60_s`,
/// matching [`furnishings_per_m3`] exactly at the three [`Liveliness`] anchors.
fn furnishings_per_m3_for_rt60(rt60_s: f64) -> Bands {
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

/// What one piece of furniture or a rug adds to the room's sound absorption, m² per band
/// (equivalent open-window area, net of the floor it covers); `None` for a door.
pub fn object_absorption(o: &RoomObject) -> Option<Bands> {
    let mat = object_material(o.kind)?;
    let (w, d) = (o.w.max(0.0), o.d.max(0.0));
    let h = o.height();
    Some(std::array::from_fn(|b| match o.kind {
        ObjectKind::Rug => w * d * (mat.alpha[b] - FLOOR.alpha[b]),
        ObjectKind::Desk => (2.0 * w * d + 2.0 * DESK_TOP_M * (w + d)) * mat.alpha[b],
        _ => (w * d + 2.0 * h * (w + d)) * mat.alpha[b] - w * d * FLOOR.alpha[b],
    }))
}

type V3 = [f64; 3];

fn p3(p: Point3) -> V3 {
    [p.x, p.y, p.z]
}

fn sub(a: V3, b: V3) -> V3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

fn cross(a: V3, b: V3) -> V3 {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}

fn dot(a: V3, b: V3) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn norm(a: V3) -> f64 {
    dot(a, a).sqrt()
}

fn dist(a: V3, b: V3) -> f64 {
    norm(sub(a, b))
}

fn unit3(a: V3) -> V3 {
    let n = norm(a);
    if n < 1e-12 {
        [0.0, 1.0, 0.0]
    } else {
        [a[0] / n, a[1] / n, a[2] / n]
    }
}

fn lerp3(a: V3, b: V3, t: f64) -> V3 {
    [a[0] + t * (b[0] - a[0]), a[1] + t * (b[1] - a[1]), a[2] + t * (b[2] - a[2])]
}

fn to_point(a: V3) -> Point3 {
    Point3::new(a[0], a[1], a[2])
}

/// Where a reflection happens.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Surface {
    Wall(Wall),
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
struct Obstacle {
    lo: V3,
    hi: V3,
    mat: &'static Material,
    object: usize,
}

impl Obstacle {
    fn contains(&self, p: V3) -> bool {
        (0..3).all(|i| p[i] > self.lo[i] && p[i] < self.hi[i])
    }

    /// Area of the faces sound can reach (a box on the floor has no bottom), m².
    fn exposed_area(&self) -> f64 {
        let (w, d, h) = (self.hi[0] - self.lo[0], self.hi[1] - self.lo[1], self.hi[2] - self.lo[2]);
        let bottom = if self.lo[2] > 0.01 { w * d } else { 0.0 };
        w * d + bottom + 2.0 * h * (w + d)
    }
}

/// Entry and exit of the line `o + t·d` through the box `[lo, hi]`: (t_in, axis entered, t_out).
fn ray_box(o: V3, d: V3, lo: V3, hi: V3) -> Option<(f64, usize, f64)> {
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
fn clip_2d(a: V3, b: V3, lo: V3, hi: V3) -> Option<(f64, f64)> {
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

/// 3D bounding box `(lo, hi)` of a furniture object that blocks sound (`None` for rugs and doors).
pub(crate) fn obstacle_box(room: RoomDims, o: &RoomObject) -> Option<([f64; 3], [f64; 3])> {
    if matches!(o.kind, ObjectKind::Rug | ObjectKind::Door) {
        return None;
    }
    let o = o.clamped(room);
    let max_h = room.min_ceiling_over_rect(o.x, o.y, o.x + o.w, o.y + o.d);
    let h = o.height().min((max_h - 0.05).max(0.05));
    let lo_z = match o.kind {
        ObjectKind::Desk => (h - DESK_TOP_M).max(0.0),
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
    let direct = dist(s, r);
    let corners = dims.inner_corners();
    let mut best_path = f64::INFINITY;
    let dz = r[2] - s[2];
    // Single-corner detour (L-shape or adjacent wing of U-shape): both legs must stay inside the room.
    for &[cx, cy] in &corners {
        if dims.segment_blocked_2d(s[0], s[1], cx, cy) || dims.segment_blocked_2d(cx, cy, r[0], r[1]) {
            continue;
        }
        let d1_xy = (cx - s[0]).hypot(cy - s[1]);
        let d2_xy = (r[0] - cx).hypot(r[1] - cy);
        let path_3d = (d1_xy + d2_xy).hypot(dz);
        if path_3d < best_path {
            best_path = path_3d;
        }
    }
    // Two-corner detour (across a U-notch between opposite wings).
    if corners.len() == 2 {
        let [c0, c1] = [corners[0], corners[1]];
        let d01_xy = (c1[0] - c0[0]).hypot(c1[1] - c0[1]);
        for (a, b) in [(c0, c1), (c1, c0)] {
            if !dims.segment_blocked_2d(s[0], s[1], a[0], a[1]) && !dims.segment_blocked_2d(b[0], b[1], r[0], r[1]) {
                let xy = (a[0] - s[0]).hypot(a[1] - s[1]) + d01_xy + (r[0] - b[0]).hypot(r[1] - b[1]);
                best_path = best_path.min(xy.hypot(dz));
            }
        }
    }
    Some(if best_path.is_finite() { (best_path - direct).max(0.05) } else { 1.0 })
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

/// Directivity power gain per band at `theta` off axis.
fn dir_power(theta: f64) -> Bands {
    BANDS_HZ.map(|f| directivity(f, theta).powi(2))
}

/// Fibonacci-sphere directions, rotated about z by `phase` (even coverage, no clumps).
fn sphere_dirs(n: usize, phase: f64) -> Vec<V3> {
    let golden = PI * (3.0 - 5f64.sqrt());
    (0..n)
        .map(|i| {
            let z = 1.0 - (2.0 * i as f64 + 1.0) / n as f64;
            let r = (1.0 - z * z).max(0.0).sqrt();
            let a = i as f64 * golden + phase;
            [r * a.cos(), r * a.sin(), z]
        })
        .collect()
}

/// Mean directivity power over the sphere per band: emitted power is the same in every band.
fn dir_mean() -> Bands {
    let dirs = sphere_dirs(4000, 0.0);
    let mut m = [0.0; NB];
    for d in &dirs {
        // Axis along +z.
        let g = dir_power(d[2].clamp(-1.0, 1.0).acos());
        for b in 0..NB {
            m[b] += g[b];
        }
    }
    m.map(|v| v / dirs.len() as f64)
}

/// The room and what is in it, as seen by sound.
#[derive(Clone, Debug)]
pub struct Scene {
    dims: RoomDims,
    walls: Vec<WallSegment>,
    ceiling_planes: Vec<RoomPlane>,
    obstacles: Vec<Obstacle>,
    /// Rugs: (x0, y0, x1, y1).
    rugs: Vec<[f64; 4]>,
    panels: Vec<Panel>,
    /// Equivalent absorption of what isn't drawn, m² per band.
    furnishings: Bands,
    /// Energy attenuation per metre travelled by a ray: air + the furnishings spread through the
    /// volume (A / 4V), 1/m.
    atten: Bands,
}

/// Valid room dimensions (non-finite or absurd values replaced).
fn safe_room(r: RoomDims) -> RoomDims {
    let c = |v: f64, d: f64, lo: f64, hi: f64| if v.is_finite() { v.clamp(lo, hi) } else { d };
    let w = c(r.width, 4.5, 1.5, 40.0);
    let l = c(r.length, 6.0, 1.5, 40.0);
    let base = match r.ceiling {
        Ceiling::Flat => RoomDims::new(w, l, c(r.height, 2.6, 1.5, 40.0)),
        Ceiling::Slanted { high_wall, high_height } => {
            let mut out =
                RoomDims::slanted(w, l, c(r.height, 2.0, 0.5, 40.0), c(high_height, 3.0, 0.5, 40.0), high_wall)
                    .normalized();
            if let Ceiling::Slanted { high_height: ref mut hh, .. } = out.ceiling {
                *hh = (*hh).max(1.5).max(out.height);
            }
            out
        }
        Ceiling::Gable { ridge, peak_height } => {
            let mut out =
                RoomDims::gable(w, l, c(r.height, 2.0, 0.5, 40.0), c(peak_height, 3.2, 0.5, 40.0), ridge).normalized();
            if let Ceiling::Gable { peak_height: ref mut ph, .. } = out.ceiling {
                *ph = (*ph).max(1.5).max(out.height);
            }
            out
        }
        Ceiling::DoubleGable { flat_height, slope_run } => {
            let max_run = 0.5 * w.min(l);
            let mut out = RoomDims::double_gable(
                w,
                l,
                c(r.height, 1.5, 0.5, 40.0),
                c(flat_height, 2.8, 0.5, 40.0),
                c(slope_run, 0.25 * w.min(l), 0.1, max_run),
            )
            .normalized();
            if let Ceiling::DoubleGable { flat_height: ref mut fh, .. } = out.ceiling {
                *fh = (*fh).max(1.5).max(out.height);
            }
            out
        }
    };
    base.with_footprint(r.footprint).normalized()
}

fn wall_from_side(side: SlopeWall) -> Wall {
    match side {
        SlopeWall::Left => Wall::Left,
        SlopeWall::Right => Wall::Right,
        SlopeWall::Front => Wall::Front,
        SlopeWall::Back => Wall::Back,
    }
}

impl Scene {
    pub fn new(layout: &Layout) -> Self {
        let room = safe_room(layout.room);
        let mut obstacles = Vec::new();
        let mut rugs = Vec::new();
        for (k, o) in layout.objects.iter().enumerate() {
            let o = o.clamped(room);
            let Some(mat) = object_material(o.kind) else { continue };
            let max_h = room.min_ceiling_over_rect(o.x, o.y, o.x + o.w, o.y + o.d);
            let h = o.height().min((max_h - 0.05).max(0.05));
            let (lo_z, hi_z) = match o.kind {
                ObjectKind::Rug => {
                    rugs.push([o.x, o.y, o.x + o.w, o.y + o.d]);
                    continue;
                }
                ObjectKind::Desk => ((h - DESK_TOP_M).max(0.0), h),
                _ => (0.0, h),
            };
            obstacles.push(Obstacle { lo: [o.x, o.y, lo_z], hi: [o.x + o.w, o.y + o.d, hi_z], mat, object: k });
        }
        let per_m3 = furnishings_per_m3_for_rt60(layout.rt60_s);
        let furnishings = per_m3.map(|k| k * room.volume());
        let mut atten = [0.0; NB];
        for b in 0..NB {
            atten[b] = AIR_M[b] + per_m3[b] / 4.0;
        }
        let walls = room.wall_segments();
        let ceiling_planes = room.ceiling_planes();
        Self { dims: room, walls, ceiling_planes, obstacles, rugs, panels: layout.panels.clone(), furnishings, atten }
    }

    pub fn volume(&self) -> f64 {
        self.dims.volume()
    }

    /// Lower any piece of furniture `p` would be inside (a speaker standing on it).
    fn make_room_for(&mut self, p: V3) {
        for ob in &mut self.obstacles {
            if ob.contains(p) {
                ob.hi[2] = (p[2] - 0.05).max(ob.lo[2] + 0.01);
            }
        }
    }

    fn on_rug(&self, x: f64, y: f64) -> bool {
        self.rugs.iter().any(|r| x >= r[0] && x <= r[2] && y >= r[1] && y <= r[3])
    }

    fn panel_at_seg(&self, seg: WallSegment, p: V3) -> bool {
        let h_here = self.dims.ceiling_height_at(p[0], p[1]);
        let (z0, z1) = (PANEL_Z_M.0, PANEL_Z_M.1.min(h_here));
        let wall = wall_from_side(seg.side);
        let coord = seg.coord();
        p[2] >= z0
            && p[2] <= z1
            && self.panels.iter().any(|pn| pn.covers_on_coord(wall, Some(coord), self.dims, p[0], p[1]))
    }

    /// Nearest surface along the ray `o + t·d` (`d` a unit vector): `(t, inward_unit_normal, material)`.
    /// Works accurately for both convex and non-convex (L/U-shaped) rooms and multi-facet ceilings.
    fn hit(&self, o: V3, d: V3) -> (f64, V3, &'static Material) {
        let mut t_best = f64::INFINITY;
        let mut hit_nrm = [0.0, 0.0, 1.0];
        let mut hit_mat: &'static Material = &WALLS;

        // 1. Floor (z = 0).
        if d[2] < -1e-12 {
            let t = -o[2] / d[2];
            if t >= -1e-9 && t < t_best {
                let tc = t.max(0.0);
                let px = o[0] + tc * d[0];
                let py = o[1] + tc * d[1];
                if self.dims.contains_xy(px, py) {
                    t_best = tc;
                    hit_nrm = [0.0, 0.0, 1.0];
                    hit_mat = if self.on_rug(px, py) { &RUG } else { &FLOOR };
                }
            }
        }

        // 2. Ceiling plane(s) (1 for flat/slanted, 2 for gable, up to 5 for double gable).
        for &pl in &self.ceiling_planes {
            let denom = dot(pl.normal, d);
            if denom < -1e-12 {
                let t = -pl.signed_dist(o) / denom;
                if t >= -1e-9 && t < t_best {
                    let tc = t.max(0.0);
                    let p = [o[0] + tc * d[0], o[1] + tc * d[1], o[2] + tc * d[2]];
                    if self.dims.contains_xy(p[0], p[1])
                        && self.ceiling_planes.iter().all(|other| other.signed_dist(p) >= -1e-5)
                    {
                        t_best = tc;
                        hit_nrm = pl.normal;
                        hit_mat = &CEILING;
                    }
                }
            }
        }

        // 3. Bounded vertical wall segments (4 for Rect, 6 for L, 8 for U).
        for &seg in &self.walls {
            let denom = seg.normal[0] * d[0] + seg.normal[1] * d[1];
            if denom < -1e-12 {
                let t = -seg.signed_dist(o[0], o[1]) / denom;
                if t >= -1e-9 && t < t_best {
                    let tc = t.max(0.0);
                    let p = [o[0] + tc * d[0], o[1] + tc * d[1], o[2] + tc * d[2]];
                    let (lo, hi) = seg.span();
                    let along = if seg.is_constant_x() { p[1] } else { p[0] };
                    if along >= lo - 1e-5
                        && along <= hi + 1e-5
                        && p[2] >= -1e-5
                        && p[2] <= self.dims.ceiling_height_at(p[0], p[1]) + 1e-5
                    {
                        t_best = tc;
                        hit_nrm = [seg.normal[0], seg.normal[1], 0.0];
                        hit_mat = if self.panel_at_seg(seg, p) { &PANELS } else { &WALLS };
                    }
                }
            }
        }

        // 4. Furniture obstacles.
        for ob in &self.obstacles {
            if let Some((t0, ax, _)) = ray_box(o, d, ob.lo, ob.hi) {
                if t0 > 1e-9 && t0 < t_best {
                    t_best = t0;
                    let mut n = [0.0; 3];
                    n[ax] = if d[ax] < 0.0 { 1.0 } else { -1.0 };
                    hit_nrm = n;
                    hit_mat = ob.mat;
                }
            }
        }

        (t_best, hit_nrm, hit_mat)
    }

    /// True if the open segment `a → b` passes outside a non-convex room cutout (blocked by an inner wall).
    fn wall_blocked(&self, a: V3, b: V3) -> bool {
        self.dims.segment_blocked_2d(a[0], a[1], b[0], b[1])
    }

    /// The first object (index into `Layout::objects`) the segment `a → b` passes through.
    fn blocked(&self, a: V3, b: V3, skip: Option<usize>) -> Option<usize> {
        let d = sub(b, a);
        self.obstacles.iter().filter(|ob| Some(ob.object) != skip).find_map(|ob| {
            let (t0, _, t1) = ray_box(a, d, ob.lo, ob.hi)?;
            (t1.min(1.0) - t0.max(0.0) > 1e-6).then_some(ob.object)
        })
    }

    fn obstacle(&self, object: usize) -> Option<&Obstacle> {
        self.obstacles.iter().find(|o| o.object == object)
    }

    /// The direct sound's loss to objects or inner room corners in the way per band (dB), and those objects.
    fn shadow(&self, s: V3, r: V3) -> (Bands, Vec<usize>) {
        let mut total_delta = 0.0;
        let mut by = Vec::new();
        for ob in &self.obstacles {
            let Some(delta) = box_detour_m(s, r, ob.lo, ob.hi) else { continue };
            total_delta += delta;
            by.push(ob.object);
        }
        // Re-entrant wall corner diffraction (L/U-shaped rooms when speaker and seat lack line of sight).
        if let Some(delta) = wall_detour_m(self.dims, s, r) {
            total_delta += delta;
        }
        let loss = if total_delta > 0.0 {
            std::array::from_fn(|b| barrier_loss_db(total_delta, BANDS_HZ[b]))
        } else {
            [0.0; NB]
        };
        (loss, by)
    }

    /// Absorption by what it comes from: (name, equivalent area per band, m²); and the total
    /// surface area, m².
    pub fn absorption(&self) -> (Vec<(String, Bands)>, f64) {
        let floor_total = self.dims.floor_area();
        let mut out: Vec<(String, Bands)> = Vec::new();
        let mut add = |name: &str, area: f64, alpha: &Bands| {
            let a = alpha.map(|v| v * area.max(0.0));
            match out.iter_mut().find(|(n, _)| n == name) {
                Some((_, acc)) => (0..NB).for_each(|b| acc[b] += a[b]),
                None => out.push((name.to_string(), a)),
            }
        };
        let floor_obs: Vec<&Obstacle> = self.obstacles.iter().filter(|o| o.lo[2] < 0.01).collect();
        let footprint: f64 =
            floor_obs.iter().map(|o| (o.hi[0] - o.lo[0]) * (o.hi[1] - o.lo[1])).sum::<f64>().min(floor_total);
        // Subtract any floor-standing furniture footprint sitting on top of a rug so exposed rug
        // + footprint + bare floor conserve total floor area (matching ray tracing).
        let rug_area: f64 = self
            .rugs
            .iter()
            .map(|r| {
                let raw = (r[2] - r[0]).max(0.0) * (r[3] - r[1]).max(0.0);
                let covered: f64 = floor_obs
                    .iter()
                    .map(|o| {
                        let ox = (r[2].min(o.hi[0]) - r[0].max(o.lo[0])).max(0.0);
                        let oy = (r[3].min(o.hi[1]) - r[1].max(o.lo[1])).max(0.0);
                        ox * oy
                    })
                    .sum();
                (raw - covered).max(0.0)
            })
            .sum::<f64>()
            .min((floor_total - footprint).max(0.0));
        let panel_area: f64 = self
            .panels
            .iter()
            .map(|p| {
                let ((x0, y0), (x1, y1)) = p.ends(self.dims);
                let h_here = self.dims.ceiling_height_at(0.5 * (x0 + x1), 0.5 * (y0 + y1));
                let panel_h = (PANEL_Z_M.1.min(h_here) - PANEL_Z_M.0).max(0.0);
                p.width.max(0.0) * panel_h
            })
            .sum();
        let mut surface = 0.0;
        let floor = (floor_total - footprint - rug_area).max(0.0);
        add(FLOOR.name, floor, &FLOOR.alpha);
        add(RUG.name, rug_area, &RUG.alpha);
        let walls = (self.dims.wall_area_total() - panel_area).max(0.0);
        add(WALLS.name, walls, &WALLS.alpha);
        add(PANELS.name, panel_area, &PANELS.alpha);
        let ceil = self.dims.ceiling_area();
        add(CEILING.name, ceil, &CEILING.alpha);
        surface += floor + rug_area + walls + panel_area + ceil;
        for ob in &self.obstacles {
            let a = ob.exposed_area();
            add(ob.mat.name, a, &ob.mat.alpha);
            surface += a;
        }
        out.retain(|(_, a)| a.iter().any(|v| *v > 1e-9));
        out.push(("Furnishings not drawn".to_string(), self.furnishings));
        let v = self.volume();
        out.push(("Air".to_string(), AIR_M.map(|m| 4.0 * m * v)));
        (out, surface)
    }

    /// Eyring reverberation time per band with `extra` m² of equivalent surface absorption and
    /// `extra_surface` m² of net added surface area (e.g. a new piece of furniture).
    fn eyring_with(&self, extra: Bands, extra_surface: f64) -> Bands {
        let (parts, s) = self.absorption();
        let s_eff = (s + extra_surface).max(1e-3);
        let v = self.volume();
        let mut rt = [0.0; NB];
        for b in 0..NB {
            // Surfaces through ln(1 − ᾱ); the volume terms (furnishings, air) add as they are.
            let (mut surf, mut vol) = (0.0, 0.0);
            for (name, a) in &parts {
                if name == "Air" || name == "Furnishings not drawn" {
                    vol += a[b];
                } else {
                    surf += a[b];
                }
            }
            let mean = ((surf + extra[b]) / s_eff).clamp(1e-4, 0.99);
            rt[b] = 0.161 * v / (-s_eff * (1.0 - mean).ln() + vol).max(1e-6);
        }
        rt
    }

    /// Eyring reverberation time per band, s.
    pub fn eyring(&self) -> Bands {
        self.eyring_with([0.0; NB], 0.0)
    }

    /// Sabine reverberation time per band, s.
    pub fn sabine(&self) -> Bands {
        let (parts, _) = self.absorption();
        let v = self.volume();
        let mut rt = [0.0; NB];
        for b in 0..NB {
            let a: f64 = parts.iter().map(|(_, a)| a[b]).sum();
            rt[b] = 0.161 * v / a.max(1e-6);
        }
        rt
    }
}

/// A first-order (single-bounce) reflection heard at the seat.
#[derive(Clone, Debug, PartialEq)]
pub struct EarlyReflection {
    /// Index into `Layout::speakers`.
    pub speaker: usize,
    pub surface: Surface,
    /// What it bounced off: "Walls", "Rug", "Desk"…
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

fn mid(v: &Bands) -> f64 {
    MID.iter().map(|&b| v[b]).sum::<f64>() / MID.len() as f64
}

/// Schroeder frequency f = 2000·√(T(f)/V), with T the reverberation time *at* f (interpolated
/// between the octave bands on a log-frequency axis) rather than in the mids: the modes stop
/// standing out where their own damping makes them overlap, and a room's bass usually rings
/// differently from its mids. Solved by damped fixed-point iteration from the mid-band value.
fn schroeder_frequency(rt60: &Bands, volume_m3: f64) -> f64 {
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

/// Least-squares slope of `ys` against `xs`.
fn slope(xs: &[f64], ys: &[f64]) -> Option<f64> {
    let n = xs.len() as f64;
    if xs.len() < 4 {
        return None;
    }
    let (mx, my) = (xs.iter().sum::<f64>() / n, ys.iter().sum::<f64>() / n);
    let sxx: f64 = xs.iter().map(|x| (x - mx).powi(2)).sum();
    let sxy: f64 = xs.iter().zip(ys).map(|(x, y)| (x - mx) * (y - my)).sum();
    (sxx > 1e-15).then(|| sxy / sxx)
}

/// Decay time from the Schroeder curve `sch_db` (0 dB at index 0, 1 ms bins), fitted between
/// `top` and `bottom` dB and extrapolated to −60 dB, s.
fn decay_time(sch_db: &[f64], top: f64, bottom: f64) -> Option<f64> {
    let start = sch_db.iter().position(|&v| v <= top)?;
    let end = sch_db.iter().position(|&v| v <= bottom)?;
    let (xs, ys): (Vec<f64>, Vec<f64>) =
        (start..=end).map(|i| (i as f64 * BIN_S, sch_db[i])).filter(|(_, y)| y.is_finite()).unzip();
    let s = slope(&xs, &ys)?;
    (s < -1e-6).then(|| -60.0 / s)
}

fn db(v: f64) -> f64 {
    10.0 * v.max(1e-30).log10()
}

/// Ray-trace one source: the reflected energy reaching the receiver, per 1 ms bin and band, in
/// intensity per unit source power (so the direct sound is g/(4πd²)).
#[allow(clippy::too_many_arguments)]
fn trace(
    scene: &Scene,
    src: V3,
    axis: V3,
    rcv: V3,
    rays: usize,
    t_max: f64,
    seed: u64,
    norm_g: &Bands,
    cancel: &AtomicBool,
) -> Option<Vec<Bands>> {
    let n_bins = (t_max / BIN_S).ceil() as usize + 1;
    let mut hist = vec![[0.0; NB]; n_bins];
    let max_dist = t_max * C;
    let v_rcv = 4.0 / 3.0 * PI * RECEIVER_R.powi(3);
    let r2 = RECEIVER_R * RECEIVER_R;
    let mut rng = Rng::new(seed);
    let dirs = sphere_dirs(rays, rng.range(0.0, 2.0 * PI));
    for (i, &d0) in dirs.iter().enumerate() {
        if i % 256 == 0 && cancel.load(Ordering::Relaxed) {
            return None;
        }
        let g = dir_power(dot(d0, axis).clamp(-1.0, 1.0).acos());
        let mut e = [0.0; NB];
        for b in 0..NB {
            e[b] = g[b] / norm_g[b] / rays as f64;
        }
        let e0 = e;
        let (mut pos, mut dir, mut travelled, mut order) = (src, d0, 0.0, 0u32);
        loop {
            let (t, normal, mat) = scene.hit(pos, dir);
            if !t.is_finite() || t <= 0.0 {
                break;
            }
            if order > 0 {
                // Through the receiver sphere?
                let oc = sub(pos, rcv);
                let bq = dot(dir, oc);
                let disc = bq * bq - (dot(oc, oc) - r2);
                if disc > 0.0 {
                    let sq = disc.sqrt();
                    let (t1, t2) = ((-bq - sq).max(0.0), (-bq + sq).min(t));
                    if t2 > t1 {
                        let tm = 0.5 * (t1 + t2);
                        let bin = ((travelled + tm) / C / BIN_S) as usize;
                        if bin < n_bins {
                            let w = (t2 - t1) / v_rcv;
                            for b in 0..NB {
                                hist[bin][b] += e[b] * (-scene.atten[b] * tm).exp() * w;
                            }
                        }
                    }
                }
            }
            travelled += t;
            if travelled > max_dist {
                break;
            }
            pos = [pos[0] + t * dir[0], pos[1] + t * dir[1], pos[2] + t * dir[2]];
            let mut alive = false;
            for b in 0..NB {
                e[b] *= (1.0 - mat.alpha[b]) * (-scene.atten[b] * t).exp();
                alive |= e[b] > RAY_FLOOR * e0[b];
            }
            if !alive {
                break;
            }
            if rng.uniform() < mat.scattering {
                // Lambert: cosine-weighted about `normal`.
                let (u1, u2) = (rng.uniform(), rng.uniform());
                let (r, phi) = (u1.sqrt(), 2.0 * PI * u2);
                let cos_th = (1.0 - u1).max(0.0).sqrt();
                let up = if normal[2].abs() < 0.9 { [0.0, 0.0, 1.0] } else { [1.0, 0.0, 0.0] };
                let t1 = unit3(cross(up, normal));
                let t2 = cross(normal, t1);
                let (cp, sp) = (r * phi.cos(), r * phi.sin());
                dir = [
                    normal[0] * cos_th + t1[0] * cp + t2[0] * sp,
                    normal[1] * cos_th + t1[1] * cp + t2[1] * sp,
                    normal[2] * cos_th + t1[2] * cp + t2[2] * sp,
                ];
            } else {
                let vn = dot(dir, normal);
                dir = [dir[0] - 2.0 * vn * normal[0], dir[1] - 2.0 * vn * normal[1], dir[2] - 2.0 * vn * normal[2]];
            }
            pos = [pos[0] + normal[0] * 1e-7, pos[1] + normal[1] * 1e-7, pos[2] + normal[2] * 1e-7];
            order += 1;
        }
    }
    Some(hist)
}

/// Image-source reflections of order one off every surface, visible from both ends.
#[allow(clippy::too_many_arguments)]
fn first_reflections(
    scene: &Scene,
    idx: usize,
    s: V3,
    axis: V3,
    r: V3,
    d_arr: f64,
    direct: &Bands,
    norm_g: &Bands,
) -> Vec<EarlyReflection> {
    let mut out = Vec::new();
    let emit = |surface: Surface, mat: &'static Material, image: V3, p: V3| {
        let skip = match surface {
            Surface::Object { index, .. } => Some(index),
            _ => None,
        };
        if scene.blocked(s, p, skip).is_some()
            || scene.blocked(p, r, skip).is_some()
            || scene.wall_blocked(s, p)
            || scene.wall_blocked(p, r)
        {
            return None;
        }
        let path = dist(image, r);
        let g = dir_power(dot(unit3(sub(p, s)), axis).clamp(-1.0, 1.0).acos());
        let mut level = [0.0; NB];
        for b in 0..NB {
            let i = g[b] / norm_g[b] / (4.0 * PI * path * path)
                * (1.0 - mat.alpha[b])
                * (1.0 - mat.scattering)
                * (-AIR_M[b] * path).exp();
            level[b] = db(i / direct[b]);
        }
        Some(EarlyReflection {
            speaker: idx,
            surface,
            material: mat.name,
            point: to_point(p),
            delay_ms: (path - d_arr).max(0.0) / C * 1000.0,
            level_db: level,
        })
    };
    // 1. Floor (z = 0).
    if s[2] > 1e-6 && r[2] > 1e-6 {
        let image = [s[0], s[1], -s[2]];
        let t = s[2] / (s[2] + r[2]);
        let p = lerp3(image, r, t);
        if scene.dims.contains_xy(p[0], p[1]) {
            let mat = if scene.on_rug(p[0], p[1]) { &RUG } else { &FLOOR };
            if let Some(refl) = emit(Surface::Floor, mat, image, p) {
                out.push(refl);
            }
        }
    }
    // 2. Ceiling facets (flat, slanted, gable slopes, or 5-plane double gable).
    for &pl in &scene.ceiling_planes {
        let image = pl.reflect_point(s);
        let denom = dot(pl.normal, sub(r, image));
        if denom.abs() < 1e-9 {
            continue;
        }
        let t = -pl.signed_dist(image) / denom;
        if !(0.0..=1.0).contains(&t) {
            continue;
        }
        let p = lerp3(image, r, t);
        if !scene.dims.contains_xy(p[0], p[1])
            || !scene.ceiling_planes.iter().all(|other| other.signed_dist(p) >= -1e-5)
        {
            continue;
        }
        if let Some(refl) = emit(Surface::Ceiling, &CEILING, image, p) {
            out.push(refl);
        }
    }
    // 3. Bounded vertical walls (4 for Rect, 6 for L, 8 for U).
    for &seg in &scene.walls {
        if seg.signed_dist(s[0], s[1]) <= 1e-6 || seg.signed_dist(r[0], r[1]) <= 1e-6 {
            continue;
        }
        let pl = seg.to_plane();
        let image = pl.reflect_point(s);
        let denom = dot(pl.normal, sub(r, image));
        if denom.abs() < 1e-9 {
            continue;
        }
        let t = -pl.signed_dist(image) / denom;
        if !(0.0..=1.0).contains(&t) {
            continue;
        }
        let p = lerp3(image, r, t);
        let (lo, hi) = seg.span();
        let along = if seg.is_constant_x() { p[1] } else { p[0] };
        if along < lo - 1e-5
            || along > hi + 1e-5
            || p[2] < -1e-5
            || p[2] > scene.dims.ceiling_height_at(p[0], p[1]) + 1e-5
        {
            continue;
        }
        let surface = Surface::Wall(wall_from_side(seg.side));
        let mat = if scene.panel_at_seg(seg, p) { &PANELS } else { &WALLS };
        if let Some(refl) = emit(surface, mat, image, p) {
            out.push(refl);
        }
    }
    // Every outer face of every piece of furniture.
    for ob in &scene.obstacles {
        for ax in 0..3 {
            for high in [false, true] {
                if ax == 2 && !high && ob.lo[2] < 0.01 {
                    continue; // standing on the floor
                }
                let (plane, sign) = if high { (ob.hi[ax], 1.0) } else { (ob.lo[ax], -1.0) };
                if (s[ax] - plane) * sign <= 1e-6 || (r[ax] - plane) * sign <= 1e-6 {
                    continue;
                }
                let mut image = s;
                image[ax] = 2.0 * plane - s[ax];
                let denom = r[ax] - image[ax];
                if denom.abs() < 1e-9 {
                    continue;
                }
                let t = (plane - image[ax]) / denom;
                if !(0.0..=1.0).contains(&t) {
                    continue;
                }
                let p = lerp3(image, r, t);
                let inside = (0..3).filter(|&i| i != ax).all(|i| p[i] >= ob.lo[i] - 1e-9 && p[i] <= ob.hi[i] + 1e-9);
                if !inside {
                    continue;
                }
                let surface = Surface::Object { index: ob.object, top: ax == 2 && high };
                if let Some(refl) = emit(surface, ob.mat, image, p) {
                    out.push(refl);
                }
            }
        }
    }
    out.sort_by(|a, b| a.delay_ms.total_cmp(&b.delay_ms));
    out
}

/// One speaker at the seat.
#[allow(clippy::too_many_arguments)]
fn simulate_speaker(
    scene: &Scene,
    idx: usize,
    sp: &PlannedSpeaker,
    seat: V3,
    opts: &SimOptions,
    t_max: f64,
    norm_g: &Bands,
    fallback_rt: &Bands,
    cancel: &AtomicBool,
) -> Option<SpeakerAcoustics> {
    let mut scene = scene.clone();
    let s = p3(sp.pos);
    scene.make_room_for(s);
    scene.make_room_for(seat);
    let d = dist(s, seat).max(0.05);
    let axis = unit3(sub(seat, s));
    let wall_detour = wall_detour_m(scene.dims, s, seat);
    let wall_blocked = wall_detour.is_some();
    // Physical arrival distance (around an inner corner when wall-blocked, never through the wall).
    let d_arr = d + wall_detour.unwrap_or(0.0);
    let (shadow_db, blocked_by) = scene.shadow(s, seat);
    let clear_below_m = blocked_by
        .iter()
        .map(|&k| {
            let ob = scene.obstacle(k).copied();
            ob.and_then(|ob| {
                clip_2d(s, seat, ob.lo, ob.hi).map(|(u0, u1)| lerp3(s, seat, u0)[2].min(lerp3(s, seat, u1)[2]))
            })
            .unwrap_or(0.0)
                - 0.05
        })
        .collect();
    let g = dir_power(0.0);
    let mut direct = [0.0; NB];
    for b in 0..NB {
        direct[b] = g[b] / norm_g[b] / (4.0 * PI * d_arr * d_arr)
            * (-AIR_M[b] * d_arr).exp()
            * 10f64.powf(-shadow_db[b] / 10.0);
    }
    let reflections = first_reflections(&scene, idx, s, axis, seat, d_arr, &direct, norm_g);
    let seed = opts.seed ^ (idx as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15);
    let hist = trace(&scene, s, axis, seat, opts.rays.max(64), t_max, seed, norm_g, cancel)?;

    let i0 = ((d_arr / C / BIN_S) as usize).min(hist.len() - 1);
    let (mut rt60, mut edt, mut c50, mut c80, mut dr_db) = ([0.0; NB], [0.0; NB], [0.0; NB], [0.0; NB], [0.0; NB]);
    for b in 0..NB {
        // Fold any reflected energy that intersected the 0.3 m receiver sphere slightly before `i0`
        // into bin 0 instead of dropping it (keeps C50/C80/EDT consistent with D/R).
        let pre_refl: f64 = hist[..i0].iter().map(|h| h[b]).sum();
        let mut total: Vec<f64> = hist[i0..].iter().map(|h| h[b]).collect();
        total[0] += direct[b] + pre_refl;
        let refl: f64 = hist.iter().map(|h| h[b]).sum();
        let early = |ms: usize| total.iter().take(ms).sum::<f64>();
        let all: f64 = total.iter().sum();
        c50[b] = db(early(50) / (all - early(50)).max(1e-30));
        c80[b] = db(early(80) / (all - early(80)).max(1e-30));
        dr_db[b] = db(direct[b] / refl.max(1e-30));
        let mut sch = vec![0.0; total.len()];
        let mut acc = 0.0;
        for i in (0..total.len()).rev() {
            acc += total[i];
            sch[i] = acc;
        }
        let sch_db: Vec<f64> = sch.iter().map(|v| db(v / sch[0].max(1e-30))).collect();
        rt60[b] = decay_time(&sch_db, -5.0, -25.0).unwrap_or(fallback_rt[b]).clamp(0.05, 10.0);
        edt[b] = decay_time(&sch_db, -0.01, -10.0).unwrap_or(rt60[b]).clamp(0.01, 10.0);
    }
    let mids = [2usize, 3, 4];
    let ref_e: f64 = mids.iter().map(|&b| direct[b]).sum();
    let pre_mids: f64 = mids.iter().map(|&b| hist[..i0].iter().map(|h| h[b]).sum::<f64>()).sum();
    let echogram = (0..ECHO_MS)
        .map(|i| {
            let e: f64 = mids
                .iter()
                .map(|&b| hist.get(i0 + i).map_or(0.0, |h| h[b]) + if i == 0 { direct[b] } else { 0.0 })
                .sum::<f64>()
                + if i == 0 { pre_mids } else { 0.0 };
            db(e / ref_e.max(1e-30)).max(-60.0)
        })
        .collect();
    Some(SpeakerAcoustics {
        speaker: idx,
        distance_m: d,
        wall_blocked,
        blocked_by,
        shadow_db,
        clear_below_m,
        rt60,
        edt,
        c50,
        c80,
        dr_db,
        reflections,
        echogram,
    })
}

/// Simulate the sound of every main speaker at the seat (`None` if cancelled). Runs the speakers
/// in parallel; a few tens of ms per speaker with the default options.
pub fn simulate(layout: &Layout, opts: &SimOptions, cancel: &AtomicBool) -> Option<Acoustics> {
    let scene = Scene::new(layout);
    let room = safe_room(layout.room);
    let seat = p3(room.clamp(layout.seat, 0.05));
    let eyring = scene.eyring();
    let sabine = scene.sabine();
    let (absorption, surface) = scene.absorption();
    let t_max = (1.2 * eyring.iter().copied().fold(0.0, f64::max)).clamp(0.3, 6.0);
    let norm_g = dir_mean();
    let mains: Vec<(usize, PlannedSpeaker)> = layout
        .speakers
        .iter()
        .enumerate()
        .filter(|(_, sp)| !sp.role.is_sub())
        .map(|(i, sp)| (i, PlannedSpeaker { pos: room.clamp(sp.pos, 0.02), ..*sp }))
        .collect();
    let threads = std::thread::available_parallelism().map_or(4, |n| n.get()).clamp(1, 8);
    let results: Vec<Option<SpeakerAcoustics>> = std::thread::scope(|scope| {
        let chunks: Vec<Vec<(usize, PlannedSpeaker)>> = (0..threads)
            .map(|t| mains.iter().skip(t).step_by(threads).copied().collect())
            .filter(|c: &Vec<_>| !c.is_empty())
            .collect();
        let handles: Vec<_> = chunks
            .into_iter()
            .map(|chunk| {
                let (scene, norm_g, eyring) = (&scene, &norm_g, &eyring);
                scope.spawn(move || {
                    chunk
                        .iter()
                        .map(|(i, sp)| simulate_speaker(scene, *i, sp, seat, opts, t_max, norm_g, eyring, cancel))
                        .collect::<Vec<_>>()
                })
            })
            .collect();
        handles.into_iter().flat_map(|h| h.join().unwrap_or_default()).collect()
    });
    if cancel.load(Ordering::Relaxed) || results.iter().any(Option::is_none) {
        return None;
    }
    let mut speakers: Vec<SpeakerAcoustics> = results.into_iter().flatten().collect();
    speakers.sort_by_key(|s| s.speaker);

    let n = speakers.len().max(1) as f64;
    let avg = |f: &dyn Fn(&SpeakerAcoustics) -> Bands, fallback: Bands| -> Bands {
        if speakers.is_empty() {
            return fallback;
        }
        let mut out = [0.0; NB];
        for s in &speakers {
            let v = f(s);
            for b in 0..NB {
                out[b] += v[b] / n;
            }
        }
        out
    };
    let rt60 = avg(&|s| s.rt60, eyring);
    let edt = avg(&|s| s.edt, eyring);
    let c50 = avg(&|s| s.c50, [0.0; NB]);
    let c80 = avg(&|s| s.c80, [0.0; NB]);
    let dr_db = avg(&|s| s.dr_db, [0.0; NB]);
    let echogram = (0..ECHO_MS)
        .map(|i| {
            if speakers.is_empty() {
                return -60.0;
            }
            let e: f64 = speakers.iter().map(|s| 10f64.powf(s.echogram[i] / 10.0)).sum::<f64>() / n;
            db(e).max(-60.0)
        })
        .collect();
    let volume_m3 = scene.volume();
    let schroeder_hz = schroeder_frequency(&rt60, volume_m3);
    let mut out = Acoustics {
        volume_m3,
        surface_m2: surface,
        eyring,
        sabine,
        absorption,
        schroeder_hz,
        speakers,
        rt60,
        edt,
        c50,
        c80,
        dr_db,
        echogram,
        tips: Vec::new(),
    };
    out.tips = tips(layout, &scene, &out);
    Some(out)
}

/// What the clarity map needs of the room: per main speaker its position and aim, and per band
/// the Eyring reverberation time and effective absorption area `A_eff = 0.161·V/T = −S ln(1−ᾱ_s) + A_vol`, m².
struct ClarityModel {
    scene: Scene,
    sources: Vec<(V3, V3)>,
    rt: Bands,
    a_eff: Bands,
    norm_g: Bands,
}

impl ClarityModel {
    fn new(layout: &Layout) -> Self {
        let mut scene = Scene::new(layout);
        let room = safe_room(layout.room);
        let seat = p3(room.clamp(layout.seat, 0.05));
        let sources: Vec<(V3, V3)> = layout
            .speakers
            .iter()
            .filter(|sp| !sp.role.is_sub())
            .map(|sp| {
                let s = p3(room.clamp(sp.pos, 0.02));
                (s, unit3(sub(seat, s)))
            })
            .collect();
        for (s, _) in &sources {
            scene.make_room_for(*s);
        }
        let rt = scene.eyring();
        let v = scene.volume();
        // Barron & Lee (1988) revised theory uses A_eff = 0.161·V / T (the exponential factor
        // exp(−13.82·d/(c·T)) already accounts for missing energy before arrival, so dividing by
        // (1 − ᾱ) as well would double-count it and conflate volume absorption with surface α).
        let a_eff = std::array::from_fn(|b| 0.161 * v / rt[b].max(1e-6));
        Self { scene, sources, rt, a_eff, norm_g: dir_mean() }
    }

    /// Clarity C50 in the mids (mean of 500 Hz and 1 kHz, dB) for ears at `r`, all main speakers
    /// playing; NaN inside furniture that reaches above the ears.
    fn c50_at(&self, r: V3) -> f64 {
        if self.sources.is_empty()
            || !self.scene.dims.contains_xy(r[0], r[1])
            || !self.scene.dims.fits_under_ceiling(r[0], r[1], r[2], 0.02)
            || self.scene.obstacles.iter().any(|ob| ob.contains(r))
        {
            return f64::NAN;
        }
        let mut sum = 0.0;
        for b in MID {
            let (mut early, mut late) = (0.0, 0.0);
            let decay = 13.82 / self.rt[b].max(0.05);
            let reverb = 4.0 / self.a_eff[b].max(1e-6);
            for &(s, axis) in &self.sources {
                let d = dist(s, r).max(0.1);
                let d_arr = d + wall_detour_m(self.scene.dims, s, r).unwrap_or(0.0);
                let g = dir_power(dot(unit3(sub(r, s)), axis).clamp(-1.0, 1.0).acos())[b] / self.norm_g[b];
                let (loss, _) = self.scene.shadow(s, r);
                early += g / (4.0 * PI * d_arr * d_arr) * (-AIR_M[b] * d_arr).exp() * 10f64.powf(-loss[b] / 10.0);
                // Barron & Lee: the reflected energy decays from the moment of emission.
                let at_direct = (-decay * d_arr / C).exp();
                let after_50 = (-decay * 0.05).exp();
                early += reverb * at_direct * (1.0 - after_50);
                late += reverb * at_direct * after_50;
            }
            sum += db(early / late.max(1e-30));
        }
        sum / MID.len() as f64
    }
}

/// Clarity C50 in the mids (dB) if you sat at each cell `(xs[i], ys[j])` (row-major, row 0 at
/// the front wall) with your ears at the seat's height, the speakers where they are and aimed
/// at the seat; and at the seat itself. `None` if cancelled.
///
/// A closed form per cell, so it is fast enough for a live map: the direct sound exactly (with
/// directivity and the shadow of any furniture in the way) against Barron & Lee's revised
/// theory for the reflected sound (an exponentially decaying diffuse field, Eyring decay,
/// starting at emission), which is what makes clarity fall with distance.
pub fn clarity_map(layout: &Layout, xs: &[f64], ys: &[f64], cancel: &AtomicBool) -> Option<(Vec<f64>, f64)> {
    let model = ClarityModel::new(layout);
    let room = safe_room(layout.room);
    let seat = room.clamp(layout.seat, 0.05);
    let mut values = vec![f64::NAN; xs.len() * ys.len()];
    for (j, &y) in ys.iter().enumerate() {
        if cancel.load(Ordering::Relaxed) {
            return None;
        }
        for (i, &x) in xs.iter().enumerate() {
            if room.fits_under_ceiling(x, y, seat.z, 0.05) {
                values[j * xs.len() + i] = model.c50_at([x, y, seat.z]);
            }
        }
    }
    Some((values, model.c50_at(p3(seat))))
}

/// The recommended reverberation time in the mids for a listening room of `volume` m³: (low,
/// high), s.
///
/// ITU-R BS.1116 and EBU Tech 3276 set the nominal Tm = 0.25·(V / 100 m³)^⅓ (mean of the
/// 200 Hz–4 kHz third octaves) for critical listening, within ±0.05 s; the low end is that
/// tolerance. The high end is relaxed to 2·Tm (at least 0.4 s) for a living room: furnished
/// homes measure around 0.3–0.5 s and are pleasant to listen in.
pub fn rt_target(volume: f64) -> (f64, f64) {
    let t = 0.25 * (volume.max(10.0) / 100.0).cbrt();
    ((t - 0.05).max(0.15), (t * 2.0).max(0.4))
}

fn speaker_label(layout: &Layout, idx: usize) -> String {
    let Some(sp) = layout.speakers.get(idx) else { return "a speaker".into() };
    let same = layout.speakers.iter().filter(|s| s.role == sp.role).count();
    if same > 1 {
        let ord = layout.speakers[..idx].iter().filter(|s| s.role == sp.role).count() + 1;
        format!("the {} speaker {ord}", sp.role.name())
    } else {
        format!("the {} speaker", sp.role.name())
    }
}

fn object_label(layout: &Layout, k: usize) -> String {
    layout.objects.get(k).map_or_else(|| "something".into(), |o| o.kind.name().to_lowercase())
}

fn surface_label(layout: &Layout, s: Surface, material: &str) -> String {
    match s {
        Surface::Wall(w) => {
            let wall = match w {
                Wall::Left => "left wall",
                Wall::Right => "right wall",
                Wall::Front => "front wall",
                Wall::Back => "back wall",
            };
            if material == PANELS.name {
                format!("panel on the {wall}")
            } else {
                wall.to_string()
            }
        }
        Surface::Floor => {
            if material == RUG.name {
                "rug".into()
            } else {
                "floor".into()
            }
        }
        Surface::Ceiling => "ceiling".into(),
        Surface::Object { index, top } => {
            let name = object_label(layout, index);
            if top {
                format!("{name} top")
            } else {
                format!("side of the {name}")
            }
        }
    }
}

/// A short description of where a reflection comes from: "desk top", "rug", "left wall".
pub fn describe_surface(layout: &Layout, r: &EarlyReflection) -> String {
    surface_label(layout, r.surface, r.material)
}

/// Plain-language hints from the simulation, most important first (at most 4).
fn tips(layout: &Layout, scene: &Scene, a: &Acoustics) -> Vec<Tip> {
    let mut items: Vec<(f64, Tip)> = Vec::new();
    if a.speakers.is_empty() {
        return Vec::new();
    }
    // 1. Something in the way of the direct sound (room wall / notch, or furniture).
    for s in &a.speakers {
        if s.wall_blocked {
            items.push((
                98.0,
                Tip::new(
                    TipKind::Warn,
                    format!(
                        "A wall blocks {}: the treble arrives {:.0} dB weaker. Move it or the seat into line of sight.",
                        speaker_label(layout, s.speaker),
                        s.shadow_db[B4K],
                    ),
                    "There is no direct path around the room corner. Midrange and treble diffract around it weakly, \
                     dulling the sound and collapsing the stereo image.",
                ),
            ));
        }
        for (j, &k) in s.blocked_by.iter().enumerate() {
            let below = s.clear_below_m.get(j).copied().unwrap_or(0.0);
            let fix = if below > 0.15 {
                format!("keep it lower than {} or move it out of the line", len(below))
            } else {
                "move it out of the line between them".to_string()
            };
            items.push((
                95.0,
                Tip::new(
                    TipKind::Warn,
                    format!(
                        "The {} blocks {}: the treble arrives {:.0} dB weaker. {}.",
                        object_label(layout, k),
                        speaker_label(layout, s.speaker),
                        s.shadow_db[B4K],
                        capitalise(&fix)
                    ),
                    "It stands between the speaker and your ears. The bass bends round it, the treble does not, \
                     which dulls the sound and blurs the image.",
                ),
            ));
        }
    }
    // 2. Strong early reflections off furniture (walls, floor and ceiling have their own tips).
    let mut worst: Option<&EarlyReflection> = None;
    for s in &a.speakers {
        for r in &s.reflections {
            if matches!(r.surface, Surface::Object { .. })
                && r.delay_ms < 15.0
                && r.level_db[B2K] > -8.0
                && worst.is_none_or(|w| r.level_db[B2K] > w.level_db[B2K])
            {
                worst = Some(r);
            }
        }
    }
    if let Some(r) = worst {
        let where_ = surface_label(layout, r.surface, r.material);
        let rel_db = r.level_db[B2K];
        let rel_phrase = if rel_db <= -0.5 {
            format!("{:.0} dB below the direct sound", -rel_db)
        } else if rel_db >= 0.5 {
            format!("{:.0} dB above the direct sound", rel_db)
        } else {
            "as loud as the direct sound".to_string()
        };
        items.push((
            85.0,
            Tip::new(
                TipKind::Warn,
                format!(
                    "The {where_} reflects {} {rel_phrase}, {:.1} ms late. Move it or cover it with something soft.",
                    speaker_label(layout, r.speaker),
                    r.delay_ms,
                ),
                "A reflection this strong and this early adds a comb filter: regularly spaced peaks and dips that \
                 colour the treble.",
            ),
        ));
    }
    // 3. Reverberation in the mids against the target for the room's size.
    let rt = a.rt_mid();
    let (lo, hi) = rt_target(a.volume_m3);
    if rt > hi {
        let mut ideas = Vec::new();
        let floor_a = FLOOR.alpha;
        if scene.rugs.is_empty() {
            let area = 2.8_f64.min(0.3 * scene.dims.width * scene.dims.length);
            let gain = (0..NB).map(|b| area * (RUG.alpha[b] - floor_a[b])).collect::<Vec<_>>();
            let after = scene.eyring_with(std::array::from_fn(|b| gain[b]), 0.0);
            ideas.push(format!("a rug → {:.2} s", mid(&after)));
        }
        if !layout.objects.iter().any(|o| o.kind == ObjectKind::Sofa || o.kind == ObjectKind::Bed) {
            // Typical 2.0 × 0.9 × 0.85 m sofa: 6.73 m² exposed surface covering 1.8 m² of floor.
            let (exposed, footprint) = (6.73, 1.8);
            let after = scene.eyring_with(
                std::array::from_fn(|b| exposed * SOFA.alpha[b] - footprint * floor_a[b]),
                exposed - footprint,
            );
            ideas.push(format!("a sofa → {:.2} s", mid(&after)));
        }
        let panel_area =
            4.0 * crate::planner::PANEL_WIDTH_M * (PANEL_Z_M.1.min(scene.dims.mean_height()) - PANEL_Z_M.0).max(0.0);
        let after = scene.eyring_with(std::array::from_fn(|b| panel_area * (PANELS.alpha[b] - WALLS.alpha[b])), 0.0);
        ideas.push(format!("four panels at the reflection points → {:.2} s", mid(&after)));
        items.push((
            if rt > 1.5 * hi { 80.0 } else { 60.0 },
            Tip::new(
                TipKind::Warn,
                format!("The room is lively: {rt:.2} s in the mids, target {lo:.2}–{hi:.2} s. Add soft furnishings."),
                format!(
                    "A long decay smears detail and speech. Predicted mid-band reverberation time with: {}.",
                    ideas.join("; ")
                ),
            ),
        ));
    } else if rt < lo {
        items.push((
            55.0,
            Tip::new(
                TipKind::Info,
                format!("The room is dry: {rt:.2} s in the mids, target {lo:.2}–{hi:.2} s. Remove some absorption."),
                "A very dry room sounds flat and closed-in. Bookshelves or diffusers keep reflections without adding \
                 absorption.",
            ),
        ));
    } else {
        items.push((
            30.0,
            Tip::new(
                TipKind::Good,
                format!("Reverberation {rt:.2} s in the mids: on target ({lo:.2}–{hi:.2} s)."),
                format!("Clarity C50 at the seat: {:+.0} dB.", mid(&a.c50)),
            ),
        ));
    }
    // 4. Bass rings much longer than the mids, or the treble dies much sooner.
    let bass = a.rt60[0];
    if bass > 1.6 * rt && bass > hi {
        items.push((
            50.0,
            Tip::new(
                TipKind::Info,
                format!(
                    "125 Hz decays {bass:.2} s, {:.1}× longer than the mids. Bass traps in the corners help.",
                    bass / rt.max(1e-6)
                ),
                "Thin absorbers (rugs, curtains) don't work this low. Thick porous or membrane traps in the corners, \
                 where every mode has a pressure maximum, do.",
            ),
        ));
    } else if a.rt60[B4K] < 0.6 * rt && rt > 0.0 {
        items.push((
            45.0,
            Tip::new(
                TipKind::Info,
                format!("The treble decays much faster than the mids ({:.2} s at 4 kHz vs {rt:.2} s).", a.rt60[B4K]),
                "Many thin absorbers take out only the treble, which makes a room sound dull. Thicker panels or \
                 diffusers absorb more evenly.",
            ),
        ));
    }
    items.sort_by(|a, b| b.0.total_cmp(&a.0));
    items.into_iter().take(4).map(|(_, t)| t).collect()
}

fn capitalise(s: &str) -> String {
    let mut c = s.chars();
    c.next().map_or_else(String::new, |f| f.to_uppercase().collect::<String>() + c.as_str())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::channels::Role;
    use crate::planner::LayoutPreset;

    fn stereo(live: Liveliness) -> Layout {
        let mut l = Layout::preset(RoomDims::new(4.5, 6.0, 2.6), LayoutPreset::Stereo);
        l.rt60_s = live.rt60_s();
        l
    }

    #[test]
    fn schroeder_frequency_uses_the_reverb_where_the_modes_overlap() {
        // Flat reverb: the textbook 2000·√(T/V).
        let flat = schroeder_frequency(&[0.5; NB], 50.0);
        assert!((flat - 2000.0 * (0.5f64 / 50.0).sqrt()).abs() < 0.01, "{flat}");
        // Bass deader than the mids: the answer follows T near 200 Hz, not the mid-band T.
        let rt = [0.3, 0.4, 0.8, 0.9, 0.9, 0.8];
        let f = schroeder_frequency(&rt, 50.0);
        let t_mid = mid(&rt);
        assert!(f < 2000.0 * (t_mid / 50.0).sqrt() - 30.0, "{f}");
        // And it is self-consistent: f = 2000·√(T(f)/V) with T read off the bands at f.
        let x = (f / BANDS_HZ[0]).log2();
        let i = x.floor() as usize;
        let t = rt[i] + (rt[i + 1] - rt[i]) * (x - i as f64);
        assert!((f - 2000.0 * (t / 50.0).sqrt()).abs() < 0.5, "{f} vs T {t}");
    }

    fn run(l: &Layout) -> Acoustics {
        simulate(l, &SimOptions { rays: 8000, ..SimOptions::default() }, &AtomicBool::new(false))
            .expect("not cancelled")
    }

    #[test]
    fn ray_box_and_clip() {
        let (lo, hi) = ([1.0, 1.0, 0.0], [2.0, 2.0, 1.0]);
        let (t0, ax, t1) = ray_box([0.0, 1.5, 0.5], [1.0, 0.0, 0.0], lo, hi).unwrap();
        assert!((t0 - 1.0).abs() < 1e-12 && ax == 0 && (t1 - 2.0).abs() < 1e-12);
        assert!(ray_box([0.0, 1.5, 1.5], [1.0, 0.0, 0.0], lo, hi).is_none());
        let (u0, u1) = clip_2d([0.0, 1.5, 0.0], [4.0, 1.5, 0.0], lo, hi).unwrap();
        assert!((u0 - 0.25).abs() < 1e-12 && (u1 - 0.5).abs() < 1e-12);
        assert!(clip_2d([0.0, 0.0, 0.0], [4.0, 0.5, 0.0], lo, hi).is_none());
    }

    #[test]
    fn barrier_loss_grows_with_frequency_and_detour() {
        assert_eq!(barrier_loss_db(0.0, 1000.0), 0.0);
        let lo = barrier_loss_db(0.1, 125.0);
        let hi = barrier_loss_db(0.1, 4000.0);
        assert!(lo > 4.0 && lo < 10.0, "{lo}");
        assert!(hi > lo + 8.0, "{hi}");
        assert!(barrier_loss_db(0.5, 4000.0) >= hi);
        assert!(barrier_loss_db(10.0, 4000.0) <= MAX_SHADOW_DB);
    }

    #[test]
    fn ray_traced_decay_agrees_with_eyring_and_is_deterministic() {
        let l = stereo(Liveliness::Furnished);
        let a = run(&l);
        assert_eq!(a.speakers.len(), 2);
        for b in 0..NB {
            let ratio = a.rt60[b] / a.eyring[b];
            assert!((0.75..1.3).contains(&ratio), "band {b}: traced {:.3} s, Eyring {:.3} s", a.rt60[b], a.eyring[b]);
        }
        assert_eq!(a, run(&l), "same layout, same result");
        // Sabine is always the longer estimate.
        assert!((0..NB).all(|b| a.sabine[b] >= a.eyring[b]));
    }

    #[test]
    fn direct_to_reverberant_matches_diffuse_field_theory() {
        // D/R = Q·R / (16π r²), R = A / (1 − ᾱ): the energy scale of the rays is right.
        let l = stereo(Liveliness::Furnished);
        let a = run(&l);
        let scene = Scene::new(&l);
        let (parts, s) = scene.absorption();
        for b in [2usize, 3] {
            let total: f64 = parts.iter().map(|(_, a)| a[b]).sum();
            let alpha = (total / s).min(0.9);
            let r_const = total / (1.0 - alpha);
            let q = dir_power(0.0)[b] / dir_mean()[b];
            for sp in &a.speakers {
                let theory = db(q * r_const / (16.0 * PI * sp.distance_m.powi(2)));
                assert!(
                    (sp.dr_db[b] - theory).abs() < 3.0,
                    "band {b}: traced {:.1} dB, theory {theory:.1} dB",
                    sp.dr_db[b]
                );
            }
        }
    }

    #[test]
    fn a_rug_shortens_the_treble_reverb_not_the_bass() {
        let bare = stereo(Liveliness::Bare);
        let mut rug = bare.clone();
        rug.objects.push(RoomObject { kind: ObjectKind::Rug, x: 0.5, y: 0.5, w: 3.5, d: 4.0, h: 0.0 });
        let (a0, a1) = (run(&bare), run(&rug));
        assert!(a1.rt60[B4K] < 0.8 * a0.rt60[B4K], "4 kHz {:.2} → {:.2}", a0.rt60[B4K], a1.rt60[B4K]);
        let bass = (a1.eyring[0] - a0.eyring[0]).abs() / a0.eyring[0];
        assert!(bass < 0.05, "125 Hz changed {:.0} %", bass * 100.0);
        assert!(a1.eyring[B4K] < a0.eyring[B4K]);
    }

    #[test]
    fn floor_bounce_landing_on_a_rug_is_softened_in_the_treble() {
        let bare = stereo(Liveliness::Furnished);
        let mut rug = bare.clone();
        rug.objects.push(RoomObject { kind: ObjectKind::Rug, x: 0.25, y: 0.5, w: 4.0, d: 3.5, h: 0.0 });
        let floor = |a: &Acoustics| {
            a.speakers[0].reflections.iter().find(|r| r.surface == Surface::Floor).cloned().expect("floor bounce")
        };
        let (f0, f1) = (floor(&run(&bare)), floor(&run(&rug)));
        assert_eq!(f0.material, "Floor");
        assert_eq!(f1.material, "Rug");
        assert!((f0.delay_ms - f1.delay_ms).abs() < 1e-9);
        assert!(f1.level_db[B2K] < f0.level_db[B2K] - 3.0, "{:.1} vs {:.1}", f1.level_db[B2K], f0.level_db[B2K]);
        assert!((f1.level_db[0] - f0.level_db[0]).abs() < 1.0);
    }

    #[test]
    fn desk_top_reflection_has_the_image_source_delay() {
        let mut l = stereo(Liveliness::Furnished);
        let (s, r) = (l.speakers[0].pos, l.seat);
        // A desk half way between the left speaker and the seat, its top below both.
        let (cx, cy) = (0.5 * (s.x + r.x), 0.5 * (s.y + r.y));
        l.objects.push(RoomObject::new(ObjectKind::Desk, cx, cy));
        let a = run(&l);
        let sp = &a.speakers[0];
        assert!(sp.blocked_by.is_empty(), "the desk top is below the line");
        let top = sp
            .reflections
            .iter()
            .find(|x| x.surface == Surface::Object { index: 0, top: true })
            .expect("desk-top reflection");
        let image = Point3::new(s.x, s.y, 2.0 * 0.75 - s.z);
        let want = (image.dist(&r) - s.dist(&r)) / C * 1000.0;
        assert!((top.delay_ms - want).abs() < 1e-6, "{} vs {want}", top.delay_ms);
        assert!((top.point.z - 0.75).abs() < 1e-9);
        assert!(top.level_db[B2K] > -10.0, "a hard top close to the path is strong: {:.1}", top.level_db[B2K]);
        assert!(a.tips.iter().any(|t| t.text.contains("desk top")), "{:?}", a.tips);
    }

    #[test]
    fn a_tall_cabinet_in_the_way_shadows_the_treble() {
        let mut l = stereo(Liveliness::Furnished);
        let (s, r) = (l.speakers[0].pos, l.seat);
        let (cx, cy) = (0.5 * (s.x + r.x), 0.5 * (s.y + r.y));
        let free = run(&l);
        l.objects.push(RoomObject { h: 1.6, ..RoomObject::new(ObjectKind::Cabinet, cx, cy) });
        let a = run(&l);
        let sp = &a.speakers[0];
        assert_eq!(sp.blocked_by, vec![0]);
        assert!(sp.shadow_db[B4K] > 12.0, "{:?}", sp.shadow_db);
        assert!(sp.shadow_db[0] < sp.shadow_db[B4K] - 5.0, "bass bends round: {:?}", sp.shadow_db);
        assert!(sp.dr_db[B4K] < free.speakers[0].dr_db[B4K] - 8.0);
        assert!(a.speakers[1].blocked_by.is_empty(), "the right speaker sees the seat");
        assert!(a.tips[0].text.contains("cabinet") && a.tips[0].text.contains("Left"), "{:?}", a.tips[0]);
        assert!(sp.clear_below_m[0] > 0.8 && sp.clear_below_m[0] < 1.1, "{:?}", sp.clear_below_m);
        // A low one (a TV stand) is not in the way.
        l.objects[0].h = 0.5;
        assert!(run(&l).speakers[0].blocked_by.is_empty());
    }

    #[test]
    fn soft_furniture_and_treatment_shorten_the_reverb() {
        let bare = stereo(Liveliness::Bare);
        let mut furnished = bare.clone();
        let f = furnished.facing();
        furnished.objects.push(RoomObject::new(ObjectKind::Sofa, bare.seat.x - 0.15 * f.0, bare.seat.y - 0.15 * f.1));
        furnished.objects.push(RoomObject::new(ObjectKind::Bed, 1.0, 5.0));
        let (a0, a1) = (run(&bare), run(&furnished));
        assert!(a1.rt_mid() < 0.75 * a0.rt_mid(), "{:.2} → {:.2}", a0.rt_mid(), a1.rt_mid());
        assert!(mid(&a1.c50) > mid(&a0.c50));
        let names: Vec<&str> = a1.absorption.iter().map(|(n, _)| n.as_str()).collect();
        assert!(names.contains(&"Sofa") && names.contains(&"Bed"), "{names:?}");
        // The seat sits above the sofa, not in it, and the sofa doesn't block the speakers.
        assert!(a1.speakers.iter().all(|s| s.blocked_by.is_empty()));
        // A bare room is lively and says so, with what would help.
        assert!(a0.tips.iter().any(|t| t.kind == TipKind::Warn && t.text.contains("lively")), "{:?}", a0.tips);
    }

    #[test]
    fn clarity_map_falls_with_distance_shows_shadows_and_matches_the_rays_at_the_seat() {
        let mut l = stereo(Liveliness::Furnished);
        let room = safe_room(l.room);
        let xs: Vec<f64> = (0..18).map(|i| (i as f64 + 0.5) * room.width / 18.0).collect();
        let ys: Vec<f64> = (0..24).map(|j| (j as f64 + 0.5) * room.length / 24.0).collect();
        let (v, at_seat) = clarity_map(&l, &xs, &ys, &AtomicBool::new(false)).unwrap();
        assert_eq!(v.len(), xs.len() * ys.len());
        assert!(v.iter().all(|c| c.is_finite()));
        // Clarity falls monotonically with distance from the speakers toward the back of the room.
        let row = |j: usize| v[j * xs.len()..(j + 1) * xs.len()].iter().sum::<f64>() / xs.len() as f64;
        assert!(row(2) > row(5) && row(5) > row(22), "r2={:.1}, r5={:.1}, r22={:.1}", row(2), row(5), row(22));
        assert!(row(2) > row(22) + 2.5, "near-front {:.1} dB, back {:.1} dB", row(2), row(22));
        assert!(row(5) > row(22) + 2.0, "front {:.1} dB, back {:.1} dB", row(5), row(22));
        // The statistical estimate agrees with the ray tracer at the seat.
        let traced = mid(&run(&l).c50);
        assert!((at_seat - traced).abs() < 3.0, "map {at_seat:.1} dB, rays {traced:.1} dB");
        // A tall cabinet in front of a single speaker shadows a cone behind it, and is itself a
        // hole in the map. (With two speakers the other one's direct sound and the early
        // reflections of both dilute it to a few tenths of a dB.)
        l.speakers.truncate(1);
        let (v, _) = clarity_map(&l, &xs, &ys, &AtomicBool::new(false)).unwrap();
        let s = l.speakers[0].pos;
        l.objects.push(RoomObject { h: 1.8, ..RoomObject::new(ObjectKind::Cabinet, s.x, s.y + 0.8) });
        let (v2, _) = clarity_map(&l, &xs, &ys, &AtomicBool::new(false)).unwrap();
        let cell = |x: f64, y: f64| {
            let i = xs.iter().position(|&c| (c - x).abs() <= 0.5 * room.width / 18.0 + 1e-9).unwrap();
            let j = ys.iter().position(|&c| (c - y).abs() <= 0.5 * room.length / 24.0 + 1e-9).unwrap();
            j * xs.len() + i
        };
        let behind = cell(s.x, s.y + 2.0);
        assert!(v2[behind] < v[behind] - 0.5, "{:.1} → {:.1}", v[behind], v2[behind]);
        assert!(v2[cell(s.x, s.y + 0.8)].is_nan());
        let far_side = cell(room.width - s.x, s.y + 2.0);
        assert!((v2[far_side] - v[far_side]).abs() < 0.3);
        assert!(clarity_map(&l, &xs, &ys, &AtomicBool::new(true)).is_none());
    }

    #[test]
    fn subwoofers_are_left_out_and_cancel_stops_it() {
        let mut l = stereo(Liveliness::Furnished);
        l.speakers.push(PlannedSpeaker::new(Role::Sub, Point3::new(2.0, 0.4, 0.3)));
        let a = run(&l);
        assert_eq!(a.speakers.iter().map(|s| s.speaker).collect::<Vec<_>>(), vec![0, 1]);
        assert_eq!(a.echogram.len(), ECHO_MS);
        assert!(a.echogram[0] > -0.5 && a.echogram[0] < 3.0, "direct sound at 0 dB: {}", a.echogram[0]);
        assert!(simulate(&l, &SimOptions::default(), &AtomicBool::new(true)).is_none());
        // No speakers: statistics only.
        l.speakers.clear();
        let a = run(&l);
        assert!(a.speakers.is_empty() && a.tips.is_empty() && a.rt60 == a.eyring);
    }

    #[test]
    fn slanted_and_gable_ceilings_trace_cleanly_and_shift_ceiling_reflection() {
        use crate::room::{RidgeAxis, SlopeWall};
        let flat = stereo(Liveliness::Furnished);
        let mut sloped = flat.clone();
        sloped.room = RoomDims::slanted(4.5, 6.0, 1.8, 3.4, SlopeWall::Back);
        let a_flat = run(&flat);
        let a_sloped = run(&sloped);
        // Same volume, slightly larger surface area (slanted ceiling is longer than floor).
        assert!((a_flat.volume_m3 - a_sloped.volume_m3).abs() < 1e-9);
        assert!(a_sloped.surface_m2 > a_flat.surface_m2 + 0.1);
        // Ray-traced decay matches Eyring on the sloped room.
        for b in 0..NB {
            let ratio = a_sloped.rt60[b] / a_sloped.eyring[b];
            assert!(
                (0.75..1.35).contains(&ratio),
                "sloped band {b}: traced {:.3} Eyring {:.3}",
                a_sloped.rt60[b],
                a_sloped.eyring[b]
            );
        }
        // First ceiling reflection lands on the slanted ceiling plane (exact z = h(x, y)) and
        // arrives earlier than in the 2.6 m flat room because the front half is lower.
        let c_flat = a_flat.speakers[0].reflections.iter().find(|r| r.surface == Surface::Ceiling).unwrap();
        let c_sloped = a_sloped.speakers[0].reflections.iter().find(|r| r.surface == Surface::Ceiling).unwrap();
        let expected_z = sloped.room.ceiling_height_at(c_sloped.point.x, c_sloped.point.y);
        assert!((c_sloped.point.z - expected_z).abs() < 1e-6, "z={} vs {expected_z}", c_sloped.point.z);
        assert!(
            c_sloped.delay_ms < c_flat.delay_ms,
            "sloped {:.2} ms vs flat {:.2} ms",
            c_sloped.delay_ms,
            c_flat.delay_ms
        );

        // Gable ceiling with low eaves: ray tracing matches Eyring and clarity_map masks low eaves.
        let mut gable = flat.clone();
        gable.room = RoomDims::gable(4.5, 6.0, 0.9, 3.5, RidgeAxis::FrontToBack);
        gable.clamp_into_room();
        let a_gable = run(&gable);
        for b in 0..NB {
            let ratio = a_gable.rt60[b] / a_gable.eyring[b];
            assert!(
                (0.7..1.4).contains(&ratio),
                "gable band {b}: traced {:.3} Eyring {:.3}",
                a_gable.rt60[b],
                a_gable.eyring[b]
            );
        }
        let xs: Vec<f64> = (0..18).map(|i| (i as f64 + 0.5) * gable.room.width / 18.0).collect();
        let ys: Vec<f64> = (0..12).map(|j| (j as f64 + 0.5) * gable.room.length / 12.0).collect();
        let (v, _) = clarity_map(&gable, &xs, &ys, &AtomicBool::new(false)).unwrap();
        // Near left/right walls where ceiling < ear height, clarity is NaN; near centre it's finite.
        assert!(v[0].is_nan());
        assert!(v[9].is_finite());
    }

    #[test]
    fn l_shape_u_shape_and_double_gable_ray_tracing_occlusion_and_diffraction() {
        use crate::room::{CutoutCorner, Footprint, SlopeWall};

        // 1. L-shape room: ray-traced decay agrees with Eyring and clarity_map masks cutout.
        let l_room = RoomDims::new(5.0, 6.0, 2.6).with_footprint(Footprint::LShape {
            corner: CutoutCorner::BackRight,
            cut_width: 2.2,
            cut_length: 2.8,
        });
        let mut lay = Layout::preset(l_room, LayoutPreset::Stereo);
        lay.rt60_s = Liveliness::Furnished.rt60_s();
        let a_l = run(&lay);
        for b in 0..NB {
            let ratio = a_l.rt60[b] / a_l.eyring[b];
            assert!(
                (0.65..1.45).contains(&ratio),
                "L-shape band {b}: traced {:.3} Eyring {:.3}",
                a_l.rt60[b],
                a_l.eyring[b]
            );
        }
        let xs: Vec<f64> = (0..10).map(|i| (i as f64 + 0.5) * l_room.width / 10.0).collect();
        let ys: Vec<f64> = (0..12).map(|j| (j as f64 + 0.5) * l_room.length / 12.0).collect();
        let (cv, _) = clarity_map(&lay, &xs, &ys, &AtomicBool::new(false)).unwrap();
        // Cutout cell at bottom-right is NaN; valid interior cell is finite.
        assert!(cv[11 * 10 + 9].is_nan(), "L cutout cell must be NaN");
        assert!(cv[3 * 10 + 2].is_finite(), "L interior cell must be finite");

        // Around-the-corner occlusion triggers Maekawa corner diffraction loss!
        let mut around = lay.clone();
        around.seat = Point3::new(2.2, 5.5, 1.1);
        around.speakers[0].pos = Point3::new(4.6, 2.8, 1.0);
        around.speakers[1].pos = Point3::new(1.2, 1.2, 1.0);
        let a_around = run(&around);
        assert!(
            a_around.speakers[0].shadow_db[B2K] > 6.0,
            "around-corner speaker should have Maekawa diffraction loss, got {:.2} dB",
            a_around.speakers[0].shadow_db[B2K]
        );
        assert!(
            a_around.speakers[1].shadow_db[B2K] < 0.1,
            "line-of-sight speaker should have ~0 shadow loss, got {:.2} dB",
            a_around.speakers[1].shadow_db[B2K]
        );

        // 2. U-shape room: ray-traced decay is finite and clarity_map masks the U-notch.
        let u_room = RoomDims::new(6.0, 5.0, 2.6).with_footprint(Footprint::UShape {
            side: SlopeWall::Back,
            notch_width: 2.0,
            notch_depth: 2.0,
            notch_offset: 0.0,
        });
        let mut u_lay = Layout::preset(u_room, LayoutPreset::Stereo);
        u_lay.rt60_s = Liveliness::Furnished.rt60_s();
        let a_u = run(&u_lay);
        assert!(a_u.rt60.iter().all(|v| v.is_finite() && *v > 0.1));
        let uxs: Vec<f64> = (0..12).map(|i| (i as f64 + 0.5) * u_room.width / 12.0).collect();
        let uys: Vec<f64> = (0..10).map(|j| (j as f64 + 0.5) * u_room.length / 10.0).collect();
        let (ucv, _) = clarity_map(&u_lay, &uxs, &uys, &AtomicBool::new(false)).unwrap();
        // Centre-back notch cell (x=3.0, y=4.5) is NaN; left wing (x=1.0, y=4.5) is finite.
        assert!(ucv[9 * 12 + 6].is_nan(), "U notch cell must be NaN");
        assert!(ucv[9 * 12 + 2].is_finite(), "U wing cell must be finite");

        // 3. DoubleGable (Attic): ray-traced decay agrees with Eyring and ceiling bounce hits exact z = h(x, y).
        let attic = RoomDims::double_gable(5.0, 6.0, 1.2, 3.0, 1.3);
        let mut a_lay = Layout::preset(attic, LayoutPreset::Stereo);
        a_lay.rt60_s = Liveliness::Furnished.rt60_s();
        a_lay.clamp_into_room();
        let res_a = run(&a_lay);
        for b in 0..NB {
            let ratio = res_a.rt60[b] / res_a.eyring[b];
            assert!(
                (0.70..1.40).contains(&ratio),
                "DoubleGable band {b}: traced {:.3} Eyring {:.3}",
                res_a.rt60[b],
                res_a.eyring[b]
            );
        }
        let c_refl = res_a.speakers[0].reflections.iter().find(|r| r.surface == Surface::Ceiling).unwrap();
        let hz = attic.ceiling_height_at(c_refl.point.x, c_refl.point.y);
        assert!((c_refl.point.z - hz).abs() < 1e-6, "attic ceiling hit z={} vs {hz}", c_refl.point.z);
    }

    #[test]
    fn u_shape_notch_detour_stays_inside_room_and_reports_wall_blocked() {
        use crate::room::{Footprint, SlopeWall};

        let u_room = RoomDims::new(3.8, 3.8, 2.5).with_footprint(Footprint::UShape {
            side: SlopeWall::Front,
            notch_width: 1.4,
            notch_depth: 1.4,
            notch_offset: 0.0,
        });
        let mut lay = Layout::preset(u_room, LayoutPreset::Stereo);
        lay.seat = Point3::new(0.45, 1.9, 1.1);
        lay.speakers[0].pos = Point3::new(3.2, 0.25, 1.0);
        lay.speakers[1].pos = Point3::new(3.2, 3.55, 1.0);

        // Detour from Left (3.2, 0.25) to seat (0.45, 1.9) must go around the right corner (2.6, 1.4),
        // not cut illegally through the notch to the left corner (1.2, 1.4).
        let delta = wall_detour_m(u_room, p3(lay.speakers[0].pos), p3(lay.seat)).expect("wall blocked");
        assert!(delta > 0.25, "expected valid corner detour > 0.25 m, got {delta:.3} m");
        assert!(wall_detour_m(u_room, p3(lay.speakers[1].pos), p3(lay.seat)).is_none());

        let a = run(&lay);
        assert!(a.speakers[0].wall_blocked);
        assert!(!a.speakers[1].wall_blocked);
        assert!(a.speakers[0].shadow_db[B4K] > 15.0, "got {:.1} dB", a.speakers[0].shadow_db[B4K]);
        assert!(a.tips.iter().any(|t| t.kind == TipKind::Warn && t.text.contains("wall blocks")));
    }

    #[test]
    fn continuous_furnishings_smooth_maekawa_rug_overlap_and_clarity_barron_lee() {
        // 1. Continuous furnishings interpolation matches Liveliness presets and is monotonic.
        for l in Liveliness::ALL {
            let got = furnishings_per_m3_for_rt60(l.rt60_s());
            let want = furnishings_per_m3(l);
            for b in 0..NB {
                assert!((got[b] - want[b]).abs() < 1e-12);
            }
        }
        let mid_f = furnishings_per_m3_for_rt60(0.55);
        assert!(
            mid_f[3] > furnishings_per_m3(Liveliness::Bare)[3]
                && mid_f[3] < furnishings_per_m3(Liveliness::Furnished)[3]
        );

        // 2. Smooth Maekawa onset at tiny detours (no 4.77 dB cliff for 0.1 mm grazing).
        assert!(barrier_loss_db(1e-4, 125.0) < 0.5, "grazing loss too high: {}", barrier_loss_db(1e-4, 125.0));

        // 3. Sofa resting on a rug conserves total floor area (no double-subtraction).
        let mut lay = stereo(Liveliness::Bare);
        lay.objects.push(RoomObject { kind: ObjectKind::Rug, x: 1.0, y: 2.0, w: 2.5, d: 2.0, h: 0.0 });
        lay.objects.push(RoomObject { kind: ObjectKind::Sofa, x: 1.2, y: 2.5, w: 2.0, d: 0.9, h: 0.85 });
        let scene = Scene::new(&lay);
        let (parts, surface) = scene.absorption();
        let rug_a = parts.iter().find(|(n, _)| n == RUG.name).unwrap().1[3];
        // Exposed rug = 2.5*2.0 - 2.0*0.9 = 3.2 m².
        assert!((rug_a / RUG.alpha[3] - 3.2).abs() < 1e-6, "exposed rug area = {}", rug_a / RUG.alpha[3]);
        // Total surface = floor_total - sofa_footprint + sofa_exposed + walls + ceiling.
        let expected_surf = lay.room.surface() - 1.8 + (1.8 + 2.0 * 0.85 * (2.0 + 0.9));
        assert!((surface - expected_surf).abs() < 1e-6, "surface {surface} vs {expected_surf}");

        // 4. Barron & Lee ClarityModel in a large treated room matches ray tracing (no double (1-α)).
        let mut big = Layout::preset(RoomDims::new(8.0, 10.0, 4.0), LayoutPreset::Stereo);
        big.rt60_s = Liveliness::Treated.rt60_s();
        let traced = mid(&run(&big).c50);
        let (_, map_seat) = clarity_map(&big, &[4.0], &[6.2], &AtomicBool::new(false)).unwrap();
        assert!((map_seat - traced).abs() < 2.5, "large treated room: map {map_seat:.2} dB vs rays {traced:.2} dB");

        // 5. Tall rooms (> 10 m ceiling) keep their full height up to 40 m (matching RoomDims::is_valid).
        let tall = Layout::preset(RoomDims::new(10.0, 12.0, 14.0), LayoutPreset::Stereo);
        let at = run(&tall);
        assert!((at.volume_m3 - tall.room.volume()).abs() < 1e-6, "tall room clamped: {}", at.volume_m3);

        // 6. When furniture heavily shadows the direct path so an unblocked reflection is louder
        //    than the direct sound, the tip prose must not print a negative "dB below" value.
        let mut shad = stereo(Liveliness::Bare);
        // Place a tall cabinet right in front of Left speaker (blocking direct path, leaving right wall open).
        let sp = shad.speakers[0].pos;
        let seat = shad.seat;
        let mx = 0.5 * (sp.x + seat.x);
        let my = 0.5 * (sp.y + seat.y);
        shad.objects.push(RoomObject { kind: ObjectKind::Cabinet, x: mx - 0.35, y: my - 0.15, w: 0.7, d: 0.3, h: 2.2 });
        let a_shad = run(&shad);
        for tip in &a_shad.tips {
            assert!(!tip.text.contains(" -") || !tip.text.contains("dB below"), "sign flip in tip: {}", tip.text);
        }
    }
}
