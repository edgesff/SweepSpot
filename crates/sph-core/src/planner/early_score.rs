//! Fast analytic early-reflection quality scoring for the Room Planner.
//!
//! Evaluates first-order reflections off all visible room walls, the floor (accounting for rugs),
//! and the ceiling (flat, slanted, gable, or 4-way attic) within [`EARLY_REFLECTION_MS`] (15 ms),
//! using the same broadband 1–4 kHz energy weighting and [`EarlyReflections::quality`] function as
//! the measurement scorer so Planner and Measure judge early reflections on the same scale. What
//! diffusers scatter to the seat is added to them ([`super::scattered`]).
//!
//! Designed to be zero-allocation per cell so `analyze`, `optimize`, and all 2D/side heatmaps
//! share the exact same objective and match to `< 1e-6`.

use super::reflections::{
    objects_blocking_segment, taker_material, wall_material_at, window_glass, DirectObstacle, WindowGlass,
};
use super::scattered::{step_of, Diffusers, Mirrored, Scattered, NONE_MIRRORED, SCORE_BANDS};
use super::{
    speaker_axis_3d, wall_from_side, AimFrame, ObjectKind, Panel, PlannedSpeaker, RoomObject, Wall,
    EARLY_REFLECTION_MS, SPEED_OF_SOUND,
};
use crate::acoustics::{Material, AIR_M, BANDS_HZ, CEILING, PANELS};
use crate::floor_covering::FloorCovering;
use crate::panel_type::PanelType;
use crate::room::{Point3, RoomDims, RoomPlane, WallSegment};
use crate::score::EarlyReflections;

fn segment_blocked_by_obstacles(a: Point3, b: Point3, obstacles: &[DirectObstacle], skip_obj: Option<usize>) -> bool {
    objects_blocking_segment(a, b, obstacles, skip_obj).next().is_some()
}

fn drawn_panel_covers(panels: &[Panel], wall: Wall, axis_coord: Option<f64>, room: RoomDims, bounce: Point3) -> bool {
    let Some(c) = axis_coord else { return false };
    let z_hi = crate::acoustics::PANEL_Z_M.1.min(room.ceiling_height_at(bounce.x, bounce.y));
    bounce.z >= crate::acoustics::PANEL_Z_M.0
        && bounce.z <= z_hi
        && panels.iter().any(|p| p.covers_on_coord(wall, Some(c), room, bounce.x, bounce.y))
}

pub(super) fn header_blocks_segment(headers: &[(WallSegment, f64)], a: Point3, b: Point3) -> bool {
    let (dx, dy, dz) = (b.x - a.x, b.y - a.y, b.z - a.z);
    headers.iter().any(|&(seg, h)| {
        let denom = seg.normal[0] * dx + seg.normal[1] * dy;
        if denom.abs() <= 1e-12 {
            return false;
        }
        let t = -seg.signed_dist(a.x, a.y) / denom;
        if !(1e-6..(1.0 - 1e-6)).contains(&t) {
            return false;
        }
        let (px, py, pz) = (a.x + t * dx, a.y + t * dy, a.z + t * dz);
        seg.covers(px, py, 1e-5) && pz >= h - 1e-5
    })
}

/// Owned precomputed room walls, ceiling planes, and panel metadata for fast per-cell reflection
/// scoring across heatmaps, `optimize`, and `analyze`.
pub(super) struct ReflectionCache {
    pub(super) room: RoomDims,
    pub(super) walls: Vec<WallSegment>,
    pub(super) ceilings: Vec<RoomPlane>,
    pub(super) backing: Vec<Option<(Wall, f64)>>,
    pub(super) ceiling_faces: Vec<(usize, [f64; 4], f64)>,
    /// The glass of the windows, with their drapes.
    pub(super) glass: Vec<WindowGlass>,
    pub(super) diffusers: Diffusers,
    pub(super) include: bool,
}

impl ReflectionCache {
    pub(super) fn new(room: RoomDims, layout: &super::Layout) -> Self {
        let include = layout.rating_limits.includes_reflections(None);
        let walls = if include { room.wall_segments() } else { Vec::new() };
        let ceilings = if include { room.ceiling_planes() } else { Vec::new() };
        let backing = if include {
            layout
                .objects
                .iter()
                .map(|o| {
                    (!o.disabled && o.is_wall_panel()).then(|| crate::mounting::backing_wall_coord(room, o)).flatten()
                })
                .collect()
        } else {
            Vec::new()
        };
        let ceiling_faces =
            if include { crate::treatment::ceiling_panel_faces(room, &layout.objects) } else { Vec::new() };
        let glass = if include { window_glass(room, &layout.objects) } else { Vec::new() };
        let diffusers = if include { Diffusers::new(room, layout) } else { Diffusers::default() };
        Self { room, walls, ceilings, backing, ceiling_faces, glass, diffusers, include }
    }

    pub(super) fn with_speakers(mut self, obstacles: &[DirectObstacle], speakers: &[PlannedSpeaker]) -> Self {
        if self.include {
            self.diffusers.precompute_speakers(obstacles, speakers);
        }
        self
    }

    pub(super) fn eval(
        &self,
        layout: &super::Layout,
        obstacles: &[DirectObstacle],
        seat: Point3,
        pos_of: impl Fn(usize) -> Point3,
    ) -> Option<f64> {
        let env = ReflectionEnv {
            room: self.room,
            walls: &self.walls,
            ceilings: &self.ceilings,
            panels: &layout.panels,
            objects: &layout.objects,
            panel_types: &layout.panel_types,
            backing: &self.backing,
            ceiling_faces: &self.ceiling_faces,
            glass: &self.glass,
            diffusers: &self.diffusers,
            obstacles,
            floor_covering: layout.floor_covering,
            include: self.include,
        };
        eval_reflections_score(&env, seat, &layout.speakers, pos_of)
    }
}

/// Precomputed room geometry & treatment context shared across heatmap cells and `analyze`.
pub(super) struct ReflectionEnv<'a> {
    pub(super) room: RoomDims,
    pub(super) walls: &'a [WallSegment],
    pub(super) ceilings: &'a [RoomPlane],
    pub(super) panels: &'a [Panel],
    pub(super) objects: &'a [RoomObject],
    pub(super) panel_types: &'a [PanelType],
    pub(super) backing: &'a [Option<(Wall, f64)>],
    pub(super) ceiling_faces: &'a [(usize, [f64; 4], f64)],
    pub(super) glass: &'a [WindowGlass],
    pub(super) diffusers: &'a Diffusers,
    pub(super) obstacles: &'a [DirectObstacle],
    pub(super) floor_covering: FloorCovering,
    pub(super) include: bool,
}

/// Broadband 1–4 kHz power-averaged reflection level relative to direct sound, dB.
///
/// Matches the 700 Hz – 5 kHz Hilbert-envelope reflection measurement band in
/// [`crate::insights::early_reflections`] rather than the conservative single-octave worst-case
/// peak used for ITU-R BS.1116 tip markers.
fn reflection_broadband_db(
    s: Point3,
    axis: (f64, f64, f64),
    seat: Point3,
    bounce: Point3,
    path_m: f64,
    mat: &Material,
) -> f64 {
    let to_seat = (seat.x - s.x, seat.y - s.y, seat.z - s.z);
    let out = (bounce.x - s.x, bounce.y - s.y, bounce.z - s.z);
    let angle = |v: (f64, f64, f64)| {
        let nv = (v.0 * v.0 + v.1 * v.1 + v.2 * v.2).sqrt();
        if nv > 1e-9 {
            ((axis.0 * v.0 + axis.1 * v.1 + axis.2 * v.2) / nv).clamp(-1.0, 1.0).acos()
        } else {
            0.0
        }
    };
    let theta_direct = angle(to_seat);
    let theta_bounce = angle(out);
    let direct = s.dist(&seat).max(0.05);
    let path = path_m.max(direct);
    let extra = (path - direct).max(0.0);
    let dist_ratio = direct / path;

    let mut refl_power = 0.0;
    let mut direct_power = 0.0;
    for b in SCORE_BANDS {
        let f = BANDS_HZ[b];
        let d_b = crate::sim::directivity(f, theta_bounce);
        let d_d = crate::sim::directivity(f, theta_direct);
        let spec_refl = ((1.0 - mat.alpha[b]) * (1.0 - mat.scattering[b])).max(1e-6);
        refl_power += d_b * d_b / (path * path) * spec_refl * (-AIR_M[b] * path).exp();
        direct_power += d_d * d_d / (direct * direct) * (-AIR_M[b] * direct).exp();
    }
    let _ = (extra, dist_ratio);
    10.0 * (refl_power / direct_power.max(1e-30)).max(1e-12).log10()
}

struct Accum {
    strongest_db: f64,
    strongest_delay_ms: f64,
    strongest_extra_m: f64,
    ultra_db: f64,
    lateral_db: f64,
    energy_lin: f64,
    strong_count: usize,
    mirrored: Mirrored,
}

impl Accum {
    fn new() -> Self {
        Self {
            strongest_db: -60.0,
            strongest_delay_ms: 0.0,
            strongest_extra_m: 0.0,
            ultra_db: -60.0,
            lateral_db: -60.0,
            energy_lin: 0.0,
            strong_count: 0,
            mirrored: NONE_MIRRORED,
        }
    }

    fn push(&mut self, delay_ms: f64, extra_m: f64, level_db: f64) {
        if !(delay_ms > 0.0 && delay_ms <= EARLY_REFLECTION_MS && level_db.is_finite()) {
            return;
        }
        if level_db > self.strongest_db {
            self.strongest_db = level_db;
            self.strongest_delay_ms = delay_ms;
            self.strongest_extra_m = extra_m;
        }
        if delay_ms < 5.0 {
            self.ultra_db = self.ultra_db.max(level_db);
        } else {
            self.lateral_db = self.lateral_db.max(level_db);
        }
        if level_db >= -10.0 {
            self.strong_count += 1;
        }
        let energy = 10.0_f64.powf(level_db / 10.0);
        self.energy_lin += energy;
        if let Some(step) = step_of(delay_ms) {
            self.mirrored[step] = self.mirrored[step].max(energy);
        }
    }

    /// Add what diffusers scatter to the seat, after all the reflections.
    fn scatter(&mut self, scattered: &Scattered) {
        self.energy_lin += scattered.energy();
        let [early, late] = scattered.arrivals(&self.mirrored).map(|(energy, delay_ms)| {
            let level_db = 10.0 * energy.max(1e-12).log10();
            if level_db > self.strongest_db + 1e-4 {
                self.strongest_db = level_db;
                self.strongest_delay_ms = delay_ms;
                self.strongest_extra_m = delay_ms / 1000.0 * SPEED_OF_SOUND;
            }
            level_db
        });
        self.ultra_db = self.ultra_db.max(early);
        self.lateral_db = self.lateral_db.max(late);
    }

    fn finish(self) -> EarlyReflections {
        EarlyReflections {
            strongest_db: self.strongest_db,
            strongest_delay_ms: self.strongest_delay_ms,
            strongest_extra_m: self.strongest_extra_m,
            energy_db: 10.0 * self.energy_lin.max(1e-6).log10(),
            strong_count: self.strong_count,
            ultra_early_db: Some(self.ultra_db),
            lateral_window_db: Some(self.lateral_db),
        }
    }
}

#[cfg(test)]
pub(super) fn test_accum_for_delay(delay_ms: f64, level_db: f64) -> TestAccum {
    let mut acc = Accum::new();
    acc.push(delay_ms, delay_ms / 1000.0 * SPEED_OF_SOUND, level_db);
    TestAccum(acc)
}

#[cfg(test)]
pub(super) struct TestAccum(Accum);

#[cfg(test)]
impl TestAccum {
    pub(super) fn scatter(&mut self, scattered: &Scattered) {
        self.0.scatter(scattered);
    }

    pub(super) fn strongest_delay_ms(&self) -> f64 {
        self.0.strongest_delay_ms
    }
}

/// Evaluate analytic first-order early reflections (walls, floor, ceiling) and the sound diffusers
/// scatter for one main speaker.
pub(super) fn eval_speaker_early_reflections(
    env: &ReflectionEnv<'_>,
    seat: Point3,
    frame: AimFrame,
    sp: &PlannedSpeaker,
) -> EarlyReflections {
    let room = env.room;
    let s = sp.pos;
    let direct = s.dist(&seat);
    let sp_axis = speaker_axis_3d(room, seat, frame, sp);
    let mut acc = Accum::new();

    // 1. All visible vertical wall segments (side walls, rear wall behind seat, front wall, alcoves).
    for seg in env.walls {
        let ds = seg.signed_dist(s.x, s.y);
        let dr = seg.signed_dist(seat.x, seat.y);
        if ds <= 1e-4 || dr <= 1e-4 {
            continue;
        }
        let t = ds / (ds + dr);
        let (x, y) = if seg.is_axis() {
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
            (x, y)
        } else {
            let (ix, iy) = seg.reflect_xy(seat.x, seat.y);
            let (x, y) = (s.x + t * (ix - s.x), s.y + t * (iy - s.y));
            if !seg.covers(x, y, 1e-4) {
                continue;
            }
            (x, y)
        };
        let (ix, iy) = seg.reflect_xy(seat.x, seat.y);
        let path = s.dist(&Point3::new(ix, iy, seat.z));
        let extra_m = (path - direct).max(0.0);
        let delay_ms = extra_m / SPEED_OF_SOUND * 1000.0;
        if delay_ms <= 0.0 || delay_ms > EARLY_REFLECTION_MS {
            continue;
        }
        let bounce = Point3::new(x, y, s.z + t * (seat.z - s.z));
        if bounce.z < -1e-5 || bounce.z > room.ceiling_height_at(x, y) + 1e-5 {
            continue;
        }
        if room.segment_blocked_2d(s.x, s.y, x, y) || room.segment_blocked_2d(x, y, seat.x, seat.y) {
            continue;
        }
        let wall = wall_from_side(seg.side);
        if crate::openings::in_open_doorway_on(room, env.objects, *seg, x, y, bounce.z) {
            continue;
        }
        let axis_coord = seg.is_axis().then(|| seg.coord());
        let treat_obj = match axis_coord {
            Some(c) => crate::treatment::covers_wall_reflection(room, env.objects, wall, c, x, y, bounce.z)
                .or_else(|| super::planner_objects_obb::rotated_wall_treatment(room, env.objects, x, y, bounce.z)),
            None => super::planner_objects_obb::angled_wall_treatment(room, env.objects, x, y, bounce.z),
        };
        let on_this_wall = |k: usize| {
            if let Some((on, at)) = env.backing.get(k).copied().flatten() {
                if on != wall {
                    return false;
                }
                return match axis_coord {
                    Some(c) => (at - c).abs() <= crate::treatment::WALL_FLUSH_M,
                    None => {
                        let (lo, hi) = match wall {
                            Wall::Left | Wall::Right => (seg.x0.min(seg.x1), seg.x0.max(seg.x1)),
                            Wall::Front | Wall::Back => (seg.y0.min(seg.y1), seg.y0.max(seg.y1)),
                        };
                        at >= lo - crate::treatment::WALL_FLUSH_M && at <= hi + crate::treatment::WALL_FLUSH_M
                    }
                };
            }
            env.objects.get(k).and_then(|o| super::angled_wall_backing(room, o)).is_some_and(|b| {
                (b.normal[0] * seg.normal[0] + b.normal[1] * seg.normal[1]) > 0.96
                    && seg.dist_xy(0.5 * (b.x0 + b.x1), 0.5 * (b.y0 + b.y1)) <= 0.05
            })
        };
        let mut through_obj: Option<usize> = None;
        let mut blocked = false;
        for k in objects_blocking_segment(s, bounce, env.obstacles, treat_obj).chain(objects_blocking_segment(
            bounce,
            seat,
            env.obstacles,
            treat_obj,
        )) {
            if on_this_wall(k) {
                through_obj.get_or_insert(k);
            } else {
                blocked = true;
                break;
            }
        }
        if blocked {
            continue;
        }
        let drawn = drawn_panel_covers(env.panels, wall, axis_coord, room, bounce);
        let custom_mat;
        let mat = if let Some(oidx) = treat_obj.or(through_obj).filter(|&k| !drawn || env.diffusers.has(k)) {
            custom_mat = taker_material(room, &env.objects[oidx], env.panel_types);
            &custom_mat
        } else if drawn {
            &PANELS
        } else {
            wall_material_at(room, env.glass, seg, bounce)
        };
        let lv = reflection_broadband_db(s, sp_axis, seat, bounce, path, mat);
        acc.push(delay_ms, extra_m, lv);
    }

    // 2. Floor reflection (with rug absorption when a rug lies under the bounce point).
    if s.z > 1e-4 && seat.z > 1e-4 && !room.segment_blocked_2d(s.x, s.y, seat.x, seat.y) {
        let img = Point3::new(seat.x, seat.y, -seat.z);
        let path = s.dist(&img);
        let extra_m = (path - direct).max(0.0);
        let delay_ms = extra_m / SPEED_OF_SOUND * 1000.0;
        if delay_ms > 0.0 && delay_ms <= EARLY_REFLECTION_MS {
            let t = s.z / (s.z + seat.z);
            let bx = s.x + t * (seat.x - s.x);
            let by = s.y + t * (seat.y - s.y);
            let bounce = Point3::new(bx, by, 0.0);
            if room.contains_xy(bx, by)
                && !segment_blocked_by_obstacles(s, bounce, env.obstacles, None)
                && !segment_blocked_by_obstacles(bounce, seat, env.obstacles, None)
            {
                let on_rug =
                    env.objects.iter().any(|o| !o.disabled && o.kind == ObjectKind::Rug && o.gap(bx, by) <= 0.0);
                let mat = if on_rug { env.floor_covering.rug_material() } else { *env.floor_covering.material() };
                let lv = reflection_broadband_db(s, sp_axis, seat, bounce, path, &mat);
                acc.push(delay_ms, extra_m, lv);
            }
        }
    }

    // 3. Ceiling reflection(s) across flat, slanted, gable, or 4-way attic ceiling planes.
    let sp3 = [s.x, s.y, s.z];
    let st3 = [seat.x, seat.y, seat.z];
    for plane in env.ceilings {
        let ds = plane.signed_dist(sp3);
        let dr = plane.signed_dist(st3);
        if ds <= 1e-4 || dr <= 1e-4 {
            continue;
        }
        let img = plane.reflect_point(st3);
        let path = s.dist(&Point3::new(img[0], img[1], img[2]));
        let extra_m = (path - direct).max(0.0);
        let delay_ms = extra_m / SPEED_OF_SOUND * 1000.0;
        if delay_ms <= 0.0 || delay_ms > EARLY_REFLECTION_MS {
            continue;
        }
        let t = ds / (ds + dr);
        let bp = [s.x + t * (img[0] - s.x), s.y + t * (img[1] - s.y), s.z + t * (img[2] - s.z)];
        if !room.contains_xy(bp[0], bp[1]) || !room.on_ceiling(env.ceilings, bp) {
            continue;
        }
        if room.segment_blocked_2d(s.x, s.y, bp[0], bp[1]) || room.segment_blocked_2d(bp[0], bp[1], seat.x, seat.y) {
            continue;
        }
        let bounce = Point3::new(bp[0], bp[1], bp[2]);
        let headers = room.bay_headers();
        if header_blocks_segment(&headers, s, bounce) || header_blocks_segment(&headers, bounce, seat) {
            continue;
        }
        let covering = crate::treatment::ceiling_face_over(env.ceiling_faces, bp[0], bp[1]);
        let mut in_leg: Option<usize> = None;
        let mut blocked = false;
        for k in objects_blocking_segment(s, bounce, env.obstacles, None).chain(objects_blocking_segment(
            bounce,
            seat,
            env.obstacles,
            None,
        )) {
            if env.objects.get(k).is_some_and(|o| !o.disabled && o.is_ceiling_panel()) {
                if Some(k) != covering {
                    in_leg.get_or_insert(k);
                }
            } else {
                blocked = true;
                break;
            }
        }
        if blocked {
            continue;
        }
        let custom_mat;
        let mat = if let Some(oidx) = covering.or(in_leg) {
            custom_mat = taker_material(room, &env.objects[oidx], env.panel_types);
            &custom_mat
        } else {
            &CEILING
        };
        let lv = reflection_broadband_db(s, sp_axis, seat, bounce, path, mat);
        acc.push(delay_ms, extra_m, lv);
    }

    // 4. What diffusers scatter.
    if let Some(scattered) = Scattered::to_seat(env.diffusers, env.obstacles, s, sp_axis, seat) {
        acc.scatter(&scattered);
    }

    acc.finish()
}

/// Mean early-reflection quality (`0..1`) across all active non-subwoofer speakers, or `None` when
/// there are no main speakers or reflections lie outside the configured rating limits.
pub(super) fn eval_reflections_score(
    env: &ReflectionEnv<'_>,
    seat: Point3,
    speakers: &[PlannedSpeaker],
    pos_of: impl Fn(usize) -> Point3,
) -> Option<f64> {
    if !env.include {
        return None;
    }
    let frame = AimFrame::of(env.room, seat, speakers, &pos_of);
    let mut sum = 0.0;
    let mut count = 0usize;
    for (idx, sp) in speakers.iter().enumerate() {
        if sp.role.is_sub() || sp.disabled {
            continue;
        }
        let probe = sp.at_pos(pos_of(idx));
        sum += eval_speaker_early_reflections(env, seat, frame, &probe).quality();
        count += 1;
    }
    (count > 0).then_some(sum / count as f64)
}
