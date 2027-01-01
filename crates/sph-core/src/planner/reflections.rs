//! Direct line-of-sight obstacles, stereo image scoring, and first-order reflections.

use super::*;
use crate::channels::Role;
use crate::room::{Point3, RoomDims};
use crate::score::{angle_quality, ramp, weighted};

pub(super) use crate::openings::{wall_material_at, window_glass, WindowGlass};

/// Level of a first reflection off a surface of the material `mat` relative to the direct sound
/// (see [`Reflection::level_db`]).
pub(super) fn reflection_level_db(
    s: Point3,
    axis: (f64, f64, f64),
    seat: Point3,
    bounce: Point3,
    path_m: f64,
    mat: &crate::acoustics::Material,
) -> f64 {
    use crate::acoustics::{AIR_M, BANDS_HZ};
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
    [3usize, 4, 5]
        .iter()
        .map(|&b| {
            let f = BANDS_HZ[b];
            let dir = crate::sim::directivity(f, theta_bounce) / crate::sim::directivity(f, theta_direct).max(1e-6);
            let spec_refl = ((1.0 - mat.alpha[b]) * (1.0 - mat.scattering[b])).max(1e-6);
            let air = (-AIR_M[b] * extra).exp();
            20.0 * (direct / path * dir).log10() + 10.0 * (spec_refl * air).log10()
        })
        .fold(f64::NEG_INFINITY, f64::max)
}

/// The material a first reflection meets at the treatment piece `o` that takes it, as the 3D
/// simulation has it ([`crate::acoustics::Scene`]): that of its panel type, or of a ceiling
/// panel's own thickness, with the air gap it has in `room` ([`crate::mounting::material_gap`]).
/// A built-in piece with neither is [`crate::acoustics::PANELS`], as a panel drawn on the wall
/// is ([`Panel`]).
pub(super) fn taker_material(
    room: RoomDims,
    o: &RoomObject,
    types: &[crate::panel_type::PanelType],
) -> crate::acoustics::Material {
    let typed = crate::panel_type::panel_type_of(types, o).is_some_and(|t| t.octave_alpha().is_some());
    if !typed && o.thickness_override().is_none() {
        return crate::acoustics::PANELS;
    }
    crate::mounting::material_gap(o, types, crate::mounting::mounting(room, o).gap).unwrap_or(crate::acoustics::PANELS)
}

/// Precomputed 3D axis-aligned furniture box for fast line-of-sight checks.
#[derive(Clone, Copy, Debug)]
pub(super) struct DirectObstacle {
    pub(super) lo: [f64; 3],
    pub(super) hi: [f64; 3],
    pub(super) yaw_rad: f64,
    pub(super) object: usize,
}

/// Collect sound-blocking furniture boxes for `layout` (matches `acoustics::Scene`).
pub(super) fn direct_obstacles(room: RoomDims, objects: &[RoomObject]) -> Vec<DirectObstacle> {
    objects
        .iter()
        .enumerate()
        .filter_map(|(k, o)| {
            let (lo, hi, yaw_rad) = crate::acoustics::obstacle_obb(room, o)?;
            Some(DirectObstacle { lo, hi, yaw_rad, object: k })
        })
        .collect()
}

/// Evaluate direct-sound occlusion from `src` to `seat`: returns `(visibility_01, occlusion)`.
///
/// - Wall / cutout occlusion (L/U inner walls): `visibility = 0.0`, `by_object = None`.
/// - 3D furniture occlusion: Maekawa diffraction loss at 2 kHz mapped via `ramp(loss_db, 0, 15)`.
/// - Clear path: `(1.0, None)`.
pub(super) fn eval_direct_path(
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
            if crate::acoustics::obb_contains(p, ob.lo, hi, ob.yaw_rad) {
                hi[2] = (p[2] - 0.05).max(ob.lo[2] + 0.01);
            }
        }
        if let Some(delta) = crate::acoustics::obb_detour_in_room(room, s, r, ob.lo, hi, ob.yaw_rad) {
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
pub(super) fn direct_los_factor(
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
        if !sp.is_active_main() {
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
pub(super) fn image_from_lr(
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
pub(super) fn side_gaps(room: RoomDims, seat: Point3, left: Point3, right: Point3) -> ((Wall, f64), (Wall, f64)) {
    side_gaps_in(room, &room.wall_segments(), seat, left, right)
}

/// [`side_gaps`] to the nearest of `walls`.
pub(super) fn side_gaps_in(
    room: RoomDims,
    walls: &[WallSegment],
    seat: Point3,
    left: Point3,
    right: Point3,
) -> ((Wall, f64), (Wall, f64)) {
    let axis = snap8(facing_lr(seat, left, right));
    let lv = left_of(axis);
    let side = |p: Point3| (p.x - seat.x) * lv.0 + (p.y - seat.y) * lv.1;
    let (pl, pr) = if side(left) >= side(right) { (left, right) } else { (right, left) };
    let (wl, _, gl) = ray_to_wall_in(room, walls, pl, lv);
    let (wr, _, gr) = ray_to_wall_in(room, walls, pr, (-lv.0, -lv.1));
    ((wl, gl), (wr, gr))
}

/// Whether Left sits on the listener's right (the seat faces the pair from the other side).
pub(super) fn lr_swapped(seat: Point3, left: Point3, right: Point3) -> bool {
    let lv = left_of(facing_lr(seat, left, right));
    let side = |p: Point3| (p.x - seat.x) * lv.0 + (p.y - seat.y) * lv.1;
    side(left) < side(right) - 1e-6
}

pub(super) fn find_lr(speakers: &[PlannedSpeaker]) -> Option<(usize, usize)> {
    let l = speakers.iter().position(|s| !s.disabled && s.role == Role::Left)?;
    let r = speakers.iter().position(|s| !s.disabled && s.role == Role::Right)?;
    Some((l, r))
}

/// Boundary power quality, woofer position, and active band of every main speaker
/// (they don't depend on the seat, so a map over seats computes them once).
pub(super) fn boundary_powers(
    room: RoomDims,
    speakers: &[PlannedSpeaker],
    wall: WallConstruction,
    rear_is_x: bool,
    band: Option<(f64, f64)>,
) -> Vec<(f64, Point3, f64, f64)> {
    let Some((lo_hz, hi_hz)) = band else {
        return Vec::new();
    };
    speakers
        .iter()
        .filter(|sp| sp.is_active_main())
        .map(|sp| {
            (
                speaker_boundary_power_for(
                    room,
                    sp.pos,
                    sp.bass_z(),
                    lo_hz,
                    hi_hz,
                    BoundarySource::from_speaker_facing(sp, wall, rear_is_x_for_role(sp.role, rear_is_x)),
                )
                .quality,
                sp.bass_pos(),
                lo_hz,
                hi_hz,
            )
        })
        .collect()
}

/// Mean boundary quality of the main speakers heard at `ear`, from [`boundary_powers`].
pub(super) fn eval_boundary_cached(powers: &[(f64, Point3, f64, f64)], ear: Point3) -> Option<f64> {
    (!powers.is_empty()).then(|| {
        powers.iter().map(|&(q, p, lo, hi)| boundary_q_with(q, p, ear, lo, hi)).sum::<f64>() / powers.len() as f64
    })
}

pub(super) fn eval_boundary_all(
    room: RoomDims,
    speakers: &[PlannedSpeaker],
    ear: Point3,
    wall: WallConstruction,
    band: Option<(f64, f64)>,
) -> Option<f64> {
    let rear_is_x = speakers_rear_is_x(speakers, |i| speakers[i].pos);
    eval_boundary_cached(&boundary_powers(room, speakers, wall, rear_is_x, band), ear)
}

#[inline]
pub(super) fn combine_overall(
    bass_01: Option<f64>,
    consistency_01: Option<f64>,
    image_01: Option<f64>,
    boundary_01: Option<f64>,
    reflections_01: Option<f64>,
    los_01: f64,
) -> f64 {
    let sum = weighted(&[
        (bass_01, 0.40),
        (consistency_01, 0.10),
        (image_01, 0.20),
        (boundary_01, 0.15),
        (reflections_01, 0.15),
    ]);
    // A broken stereo image is not made up for by smooth bass (a seat against a side wall must
    // never be the "best seat"): it scales the whole score, not just its own quarter. An occluded
    // main speaker scales it further so unobstructed positions always win.
    sum * image_01.map_or(1.0, |v| 0.55 + 0.45 * v) * los_01
}

pub(super) fn ordinal(n: u32) -> String {
    let suffix = match (n % 100, n % 10) {
        (11..=13, _) => "th",
        (_, 1) => "st",
        (_, 2) => "nd",
        (_, 3) => "rd",
        _ => "th",
    };
    format!("{n}{suffix}")
}

pub(super) fn mode_label(n: [u32; 3]) -> String {
    match n {
        [nx, 0, 0] => format!("Width {}", ordinal(nx)),
        [0, ny, 0] => format!("Length {}", ordinal(ny)),
        [0, 0, nz] => format!("Height {}", ordinal(nz)),
        [nx, ny, nz] if nx == 0 || ny == 0 || nz == 0 => format!("Tangential ({nx},{ny},{nz})"),
        [nx, ny, nz] => format!("Oblique ({nx},{ny},{nz})"),
    }
}

pub(super) fn wall_name(wall: Wall) -> &'static str {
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
/// The objects whose obstacle box blocks the 3D segment `a → b`, as indices into the layout's
/// objects (an obstacle's top is lowered below an endpoint inside it, e.g. the sofa under the
/// listening seat).
pub(super) fn objects_blocking_segment(
    a: Point3,
    b: Point3,
    obstacles: &[DirectObstacle],
    skip_obj: Option<usize>,
) -> impl Iterator<Item = usize> + '_ {
    let pa = [a.x, a.y, a.z];
    let pb = [b.x, b.y, b.z];
    obstacles.iter().filter(move |ob| skip_obj != Some(ob.object)).filter_map(move |ob| {
        let mut hi = ob.hi;
        for p in [pa, pb] {
            if crate::acoustics::obb_contains(p, ob.lo, hi, ob.yaw_rad) {
                hi[2] = (p[2] - 0.05).max(ob.lo[2] + 0.01);
            }
        }
        crate::acoustics::obb_detour_m(pa, pb, ob.lo, hi, ob.yaw_rad).map(|_| ob.object)
    })
}

/// Whether anything but object `skip` stands in the way of the path `a → p → b`: an object
/// (also one that `p` lies inside, such as a panel in front of the panel `skip`), or an inner
/// room wall (L/U cutout).
pub(super) fn bounce_blocked(
    room: RoomDims,
    a: Point3,
    p: Point3,
    b: Point3,
    obstacles: &[DirectObstacle],
    skip: usize,
) -> bool {
    let q = [p.x, p.y, p.z];
    obstacles.iter().any(|ob| ob.object != skip && crate::acoustics::obb_contains(q, ob.lo, ob.hi, ob.yaw_rad))
        || room.segment_blocked_2d(a.x, a.y, p.x, p.y)
        || room.segment_blocked_2d(p.x, p.y, b.x, b.y)
        || objects_blocking_segment(a, p, obstacles, Some(skip)).next().is_some()
        || objects_blocking_segment(p, b, obstacles, Some(skip)).next().is_some()
}

/// The first reflection of a speaker at `s`, heard at `seat`, off the front face of the wall
/// panel that is object `k`, mounted on `wall` at `coord`
/// ([`crate::mounting::backing_wall_coord`]), as the 3D simulation finds it
/// ([`crate::acoustics`]): the bounce point, the point of the wall behind it, and the length of
/// the path. `None` when the bounce misses the face or something else is in the way.
fn wall_panel_bounce(
    room: RoomDims,
    (wall, coord): (Wall, f64),
    k: usize,
    s: Point3,
    seat: Point3,
    obstacles: &[DirectObstacle],
) -> Option<(Point3, (f64, f64), f64)> {
    let ob = obstacles.iter().find(|ob| ob.object == k)?;
    // The face towards the room: across x on a side wall, across y on an end wall.
    let (ax, high) = match wall {
        Wall::Left => (0, true),
        Wall::Right => (0, false),
        Wall::Front => (1, true),
        Wall::Back => (1, false),
    };
    let r = [seat.x, seat.y, seat.z];
    let (image, p) = crate::acoustics::box_face_bounce([s.x, s.y, s.z], r, ob.lo, ob.hi, ax, high)?;
    let point = Point3::new(p[0], p[1], p[2]);
    if bounce_blocked(room, s, point, seat, obstacles, k) {
        return None;
    }
    let behind = if ax == 0 { (coord, p[1]) } else { (p[0], coord) };
    Some((point, behind, Point3::new(image[0], image[1], image[2]).dist(&seat)))
}

/// First-order side-wall reflections for every non-subwoofer speaker; with `ends`, those off the
/// wall the listener faces and the wall behind them instead, and, from a speaker in front, any
/// bounce behind the listener (off the two walls behind them when they face a corner).
///
/// The mirror image of the seat in each wall segment gives the exact bounce point; bounces whose
/// ray leaves the room (L/U cutouts), rises above a sloped/gable/attic roof envelope (low eaves),
/// or is blocked by furniture are excluded.
///
/// Where a wall panel mounted on the wall covers that point or stands in a leg of the path, the
/// sound bounces off the panel's front face instead: the reflection is then the one off that
/// face ([`wall_panel_bounce`]), if there is one.
///
/// The level of a reflection that a treatment piece takes is worked out with that piece's own
/// material ([`taker_material`], with the panel types `types`), and the reflection is treated
/// only if that material absorbs enough there ([`crate::acoustics::treats_reflection`]).
#[allow(clippy::too_many_arguments)]
pub(super) fn compute_reflections(
    room: RoomDims,
    seat: Point3,
    speakers: &[PlannedSpeaker],
    panels: &[Panel],
    objects: &[RoomObject],
    types: &[crate::panel_type::PanelType],
    obstacles: &[DirectObstacle],
    ends: bool,
) -> Vec<Reflection> {
    let mut out = Vec::new();
    let facing = listener_facing(seat, speakers);
    let axis = snap8(facing);
    let frame = AimFrame::of(room, seat, speakers, |i| speakers[i].pos);
    let walls = room.wall_segments();
    let glass = window_glass(room, objects);
    // The wall each wall panel is mounted on and where that wall is, worked out the first time
    // it is asked for: the objects stay as they are for every speaker and wall.
    let backings: Vec<std::cell::OnceCell<Option<(Wall, f64)>>> = objects.iter().map(|_| Default::default()).collect();
    let backing_of =
        |k: usize| *backings.get(k)?.get_or_init(|| crate::mounting::backing_wall_coord(room, &objects[k]));
    for (idx, sp) in speakers.iter().enumerate() {
        if !sp.is_active_main() {
            continue;
        }
        let s = sp.pos;
        let sp_axis = speaker_axis_3d(room, seat, frame, sp);
        let direct = s.dist(&seat);
        let in_front = (s.x - seat.x) * facing.0 + (s.y - seat.y) * facing.1 > 0.0;
        // The panels whose front face already has a reflection of this speaker.
        let mut faces_used: Vec<usize> = Vec::new();
        for seg in &walls {
            // The wall the listener faces and the one behind are not side walls.
            let end_wall = (seg.normal[0] * axis.0 + seg.normal[1] * axis.1).abs() > 0.9;
            if end_wall && !ends {
                continue;
            }
            let ds = seg.signed_dist(s.x, s.y);
            let dr = seg.signed_dist(seat.x, seat.y);
            if ds <= 1e-4 || dr <= 1e-4 {
                continue;
            }
            let t = ds / (ds + dr);
            // Where the line from the speaker to the seat's mirror image crosses the wall (on a
            // wall along an axis, exactly at the wall's coordinate across it).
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
            // Non-convex check: bounce path must stay inside the room.
            if room.segment_blocked_2d(s.x, s.y, x, y) || room.segment_blocked_2d(x, y, seat.x, seat.y) {
                continue;
            }
            // From a speaker in front, a bounce well behind the listener is not a side-wall
            // reflection worth treating: it is shown with those off the wall behind them.
            let behind = in_front && (x - seat.x) * facing.0 + (y - seat.y) * facing.1 < -0.3;
            if (end_wall || behind) != ends {
                continue;
            }
            let bounce = Point3::new(x, y, s.z + t * (seat.z - s.z));
            // Sloped/gable/attic roof envelope: a vertical side wall only exists up to its eave
            // height. Above that height the ray hits the sloped roof inboard instead.
            if bounce.z < -1e-5 || bounce.z > room.ceiling_height_at(x, y) + 1e-5 {
                continue;
            }
            let wall = wall_from_side(seg.side);
            // An open door or wall opening: no wall there, the sound leaves the room.
            if crate::openings::in_open_doorway_on(room, objects, *seg, x, y, bounce.z) {
                continue;
            }
            // Treatments and panels only sit on walls along the axes (not on a bay's angled panes).
            let axis_coord = seg.is_axis().then(|| seg.coord());
            let treat_obj = match axis_coord {
                Some(c) => crate::treatment::covers_wall_reflection(room, objects, wall, c, x, y, bounce.z)
                    .or_else(|| super::planner_objects_obb::rotated_wall_treatment(room, objects, x, y, bounce.z)),
                None => super::planner_objects_obb::angled_wall_treatment(room, objects, x, y, bounce.z),
            };
            // Furniture occlusion on either leg of the reflection path (ignoring a wall treatment covering this bounce).
            // A panel mounted on this same wall that a leg passes through (the bounce lies just
            // beside it, and the panel is thick or stands off the wall) does not remove the
            // reflection: the sound goes through the panel, so the reflection is treated.
            // Only a panel mounted on this stretch of wall: L/U rooms can have two parallel
            // segments on the same side. On a bay's angled pane (`axis_coord` is `None`) sharing
            // the wall's name, a leg crossing the adjacent flat-wall panel still counts as treated
            // so the reflection stays on the pane rather than disappearing (`mounted_here` keeps
            // the bounce off the panel's front face).
            let on_this_wall = |k: usize| {
                if let Some((on, at)) = backing_of(k) {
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
                objects.get(k).and_then(|o| angled_wall_backing(room, o)).is_some_and(|b| {
                    (b.normal[0] * seg.normal[0] + b.normal[1] * seg.normal[1]) > 0.96
                        && seg.dist_xy(0.5 * (b.x0 + b.x1), 0.5 * (b.y0 + b.y1)) <= 0.05
                })
            };
            let mounted_here = |k: usize| {
                axis_coord.is_some_and(|c| {
                    backing_of(k).is_some_and(|(on, at)| on == wall && (at - c).abs() <= crate::treatment::WALL_FLUSH_M)
                })
            };
            // The panels on this wall that take the reflection: the one over the bounce and
            // those a leg passes through.
            let mut takers: Vec<usize> = treat_obj.filter(|&k| on_this_wall(k)).into_iter().collect();
            let mut through_panel = false;
            let mut blocked = false;
            for k in objects_blocking_segment(s, bounce, obstacles, treat_obj)
                .chain(objects_blocking_segment(bounce, seat, obstacles, treat_obj))
            {
                if on_this_wall(k) {
                    through_panel = true;
                    if !takers.contains(&k) {
                        takers.push(k);
                    }
                } else {
                    blocked = true;
                    break;
                }
            }
            if blocked {
                continue;
            }
            let (ix, iy) = seg.reflect_xy(seat.x, seat.y);
            let image = Point3::new(ix, iy, seat.z);
            let drawn = axis_coord.is_some_and(|c| {
                let z_hi = crate::acoustics::PANEL_Z_M.1.min(room.ceiling_height_at(x, y));
                bounce.z >= crate::acoustics::PANEL_Z_M.0
                    && bounce.z <= z_hi
                    && panels.iter().any(|p| p.covers_on_coord(wall, Some(c), room, x, y))
            });
            let covered = treat_obj.is_some() || through_panel || drawn;
            // Off the front face of one of those panels, where the simulation has it; on the
            // wall when none of them has such a bounce.
            let off_face = takers.iter().filter(|&&k| !faces_used.contains(&k)).find_map(|&k| {
                if mounted_here(k) {
                    wall_panel_bounce(room, backing_of(k)?, k, s, seat, obstacles).map(|found| (k, found))
                } else if !seg.bay && on_this_wall(k) {
                    super::planner_objects_obb::angled_wall_panel_bounce(room, *seg, k, s, seat, obstacles)
                        .map(|found| (k, found))
                } else {
                    None
                }
            });
            let (bounce, (wall_x, wall_y), path, panel) = match off_face {
                Some((k, (point, behind, path))) => {
                    faces_used.push(k);
                    (point, behind, path, Some(k))
                }
                None => (bounce, (x, y), s.dist(&image), None),
            };
            // With no bounce off a face, the panel that takes it: the one a click removes.
            let through = if panel.is_none() { takers.first().copied() } else { None };
            // What the sound meets: a panel drawn on the wall (the one a click removes first),
            // else the piece that takes the reflection, in the order a click removes them (the
            // panel it bounces off, the piece over the wall's point, a panel in a leg of the
            // path), else the wall where it bounces: a window's glass with its drapes, a bay's
            // glass, or the bare wall ([`wall_material_at`]).
            let taker = panel.or(treat_obj).or(through).filter(|_| !drawn);
            let mat = match taker {
                Some(k) => taker_material(room, &objects[k], types),
                None if covered => crate::acoustics::PANELS,
                None => *wall_material_at(room, &glass, seg, bounce),
            };
            let treated = covered && crate::acoustics::treats_reflection(mat.alpha);
            let extra_m = (path - direct).max(0.0);
            out.push(Reflection {
                speaker: idx,
                wall,
                x: bounce.x,
                y: bounce.y,
                z: bounce.z,
                wall_x,
                wall_y,
                panel,
                through,
                extra_m,
                delay_ms: extra_m / SPEED_OF_SOUND * 1000.0,
                level_db: reflection_level_db(s, sp_axis, seat, bounce, path, &mat),
                covered,
                treated,
            });
        }
    }
    out
}

/// Where each main speaker's sound bounces off the floor on its way to the ears (mirror image
/// of the tweeter in the floor), and whether a rug lies there or the floor covering `covering`
/// softens it as a rug does. Skips speakers whose direct 2D path is blocked by an inner room
/// wall (L/U cutout).
pub(super) fn compute_floor_reflections(
    room: RoomDims,
    seat: Point3,
    speakers: &[PlannedSpeaker],
    objects: &[RoomObject],
    covering: crate::floor_covering::FloorCovering,
) -> Vec<FloorReflection> {
    speakers
        .iter()
        .enumerate()
        .filter(|(_, sp)| sp.is_active_main() && !room.segment_blocked_2d(sp.pos.x, sp.pos.y, seat.x, seat.y))
        .map(|(idx, sp)| {
            let (zs, ze) = (sp.pos.z.max(0.0), seat.z.max(0.0));
            let t = if zs + ze > 1e-9 { zs / (zs + ze) } else { 0.5 };
            let (x, y) = (sp.pos.x + t * (seat.x - sp.pos.x), sp.pos.y + t * (seat.y - sp.pos.y));
            let on_rug = objects.iter().any(|o| !o.disabled && o.kind == ObjectKind::Rug && o.gap(x, y) <= 0.0);
            FloorReflection { speaker: idx, x, y, on_rug, treated: on_rug || covering.treats_floor_reflection() }
        })
        .collect()
}

/// Two room dimensions within 5 % of a whole-number ratio (1:1, 1:2, 1:3…) put the first axial
/// mode of the longer one's m-th harmonic on top of the shorter one's first: `(Hz, mode a, mode
/// b)` for the lowest such pair below 150 Hz. Coinciding modes reinforce each other into one
/// stronger resonance, which is why room-proportion criteria (ITU-R BS.1116 / EBU Tech 3276)
/// tell you to avoid such ratios.
pub(super) fn coincident_axial_modes(room: RoomDims) -> Option<(f64, [u32; 3], [u32; 3])> {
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
