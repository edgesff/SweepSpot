use super::mesh::{rgb, Block, Mesh, MAT_DRAPE, MAT_FLAT, MAT_GLASS, MAT_METAL, MAT_WALL, MAT_WOOD};
use glam::{vec2, vec3, Vec2, Vec3};
use sph_core::openings::{
    bay_glass_z, door_hinge, door_leaf_box, door_wall, doorway_box, wall_opening_box, wall_opening_wall, window_box,
    window_z,
};
use sph_core::planner::{Drapes, ObjectKind, RoomObject, Wall};
use sph_core::room::{RoomDims, RoomPlane, SlopeWall, WallSegment};

const DOOR_WALL_TOL_M: f64 = 0.065;

/// Main-room ceiling planes without the extra flat bay ceiling plane appended by
/// [`RoomDims::ceiling_planes`], so main-room ceiling seams and horizontal cutting planes are not
/// clipped by a lower bay ceiling.
pub(super) fn main_ceiling_planes(room: RoomDims) -> Vec<RoomPlane> {
    let mut planes = room.ceiling_planes();
    if room.has_any_bay() {
        let [x0, y0, x1, y1] = room.main_box();
        let main_n = RoomDims { width: x1 - x0, length: y1 - y0, bay: None, extra_bays: [None; 4], ..room }
            .ceiling_planes()
            .len();
        planes.truncate(main_n);
    }
    planes
}

/// Parametric spans `(t0, t1, height_m, plain_opening)` along `seg` where an active open door or
/// doorless wall opening creates a real through-wall cutout.
pub(super) fn wall_door_cutouts(
    room: RoomDims,
    seg: WallSegment,
    objects: &[RoomObject],
) -> Vec<(f32, f32, f32, bool)> {
    if !seg.is_axis() {
        return Vec::new();
    }
    let seg_wall = match seg.side {
        SlopeWall::Left => Wall::Left,
        SlopeWall::Right => Wall::Right,
        SlopeWall::Front => Wall::Front,
        SlopeWall::Back => Wall::Back,
    };
    let a = vec2(seg.x0 as f32, seg.y0 as f32);
    let b = vec2(seg.x1 as f32, seg.y1 as f32);
    let ab = b - a;
    let len2 = ab.length_squared();
    if len2 < 1e-6 {
        return Vec::new();
    }
    let mut out = Vec::new();
    for o in objects {
        if o.disabled {
            continue;
        }
        let (plain, bbox) = match o.kind {
            ObjectKind::Door if o.open && door_wall(room, o) == Some(seg_wall) => (false, doorway_box(room, o)),
            ObjectKind::Opening if wall_opening_wall(room, o) == Some(seg_wall) => (true, wall_opening_box(room, o)),
            _ => continue,
        };
        let Some((lo, hi)) = bbox else { continue };
        let flush = match seg.side {
            SlopeWall::Left => (lo[0] - seg.coord()).abs() <= DOOR_WALL_TOL_M,
            SlopeWall::Right => (hi[0] - seg.coord()).abs() <= DOOR_WALL_TOL_M,
            SlopeWall::Front => (lo[1] - seg.coord()).abs() <= DOOR_WALL_TOL_M,
            SlopeWall::Back => (hi[1] - seg.coord()).abs() <= DOOR_WALL_TOL_M,
        };
        if !flush {
            continue;
        }
        let (p0, p1) = match seg.side {
            SlopeWall::Left | SlopeWall::Right => {
                (vec2(seg.coord() as f32, lo[1] as f32), vec2(seg.coord() as f32, hi[1] as f32))
            }
            SlopeWall::Front | SlopeWall::Back => {
                (vec2(lo[0] as f32, seg.coord() as f32), vec2(hi[0] as f32, seg.coord() as f32))
            }
        };
        let t0 = (p0 - a).dot(ab) / len2;
        let t1 = (p1 - a).dot(ab) / len2;
        let (lo_t, hi_t) = (t0.min(t1).clamp(0.0, 1.0), t0.max(t1).clamp(0.0, 1.0));
        if hi_t - lo_t > 1e-4 && hi[2] > 0.2 {
            out.push((lo_t, hi_t, hi[2] as f32, plain));
        }
    }
    out.sort_by(|x, y| x.0.total_cmp(&y.0));
    out
}

/// Draw the wooden doorway jamb reveals (vertical sides through wall thickness, underside lintel,
/// floor threshold, and slim room-side casing) for an open-door cutout, or a plain drywalled reveal
/// for a doorless wall opening.
#[allow(clippy::too_many_arguments)]
pub(super) fn doorway_jamb(
    m: &mut Mesh,
    start: Vec3,
    end: Vec3,
    n: Vec3,
    thickness: Vec3,
    door_h: f32,
    dark: bool,
    at_lo: bool,
    at_hi: bool,
    plain: bool,
) {
    let jamb =
        if plain { rgb(if dark { 0x627084 } else { 0xc8d2de }) } else { rgb(if dark { 0x8f7153 } else { 0xb78f68 }) };
    let trim = rgb(if dark { 0x9b7c5d } else { 0xc7a078 });
    let mat = if plain { MAT_WALL } else { MAT_WOOD };
    let hs = start + Vec3::Z * door_h;
    let he = end + Vec3::Z * door_h;
    let dir = (end - start).normalize_or_zero();
    m.face([hs, he, he - thickness, hs - thickness], jamb * 0.84, mat);
    if !plain {
        let thr = Vec3::Z * 0.012;
        m.face([start + thr, end + thr, end - thickness + thr, start - thickness + thr], jamb * 0.92, MAT_WOOD);
    }
    if at_lo {
        m.face([start, start - thickness, hs - thickness, hs], jamb * 0.90, mat);
    }
    if at_hi {
        m.face([end, end - thickness, he - thickness, he], jamb * 0.78, mat);
    }
    if plain {
        return;
    }
    let lip = n * 0.016;
    let cw = 0.055;
    if at_lo {
        let s0 = start - dir * cw + lip;
        let s1 = start + lip;
        m.face([s0, s1, s1 + Vec3::Z * (door_h + cw), s0 + Vec3::Z * (door_h + cw)], trim, MAT_WOOD);
    }
    if at_hi {
        let e0 = end + lip;
        let e1 = end + dir * cw + lip;
        m.face([e0, e1, e1 + Vec3::Z * (door_h + cw), e0 + Vec3::Z * (door_h + cw)], trim, MAT_WOOD);
    }
    let top_l = hs - dir * if at_lo { cw } else { 0.0 } + lip;
    let top_r = he + dir * if at_hi { cw } else { 0.0 } + lip;
    m.face([top_l, top_r, top_r + Vec3::Z * cw, top_l + Vec3::Z * cw], trim * 1.04, MAT_WOOD);
}

/// Draw the bay window floor slabs (with horizontal heatmap support via the floor material) and outer
/// skirt edges down to `-0.13` m for every active bay.
pub(super) fn bay_floor(m: &mut Mesh, floor: Vec3, outline: Vec3) {
    for (_, q) in m.room.bay_outlines() {
        let top: [Vec3; 4] = q.map(|[x, y]| vec3(x as f32, y as f32, 0.0));
        let bot: [Vec3; 4] = q.map(|[x, y]| vec3(x as f32, y as f32, -0.13));
        m.floor_face(top, floor);
        for (i, j) in [(0, 1), (1, 2), (2, 3)] {
            m.face([bot[i], bot[j], top[j], top[i]], outline * 0.85, MAT_FLAT);
        }
    }
}

/// Draw the glass pane, sill, mullions, curtain rod, and twin pleated drapes on one facing bay
/// wall segment.
pub(super) fn bay_pane_glass(m: &mut Mesh, seg: WallSegment, dark: bool) {
    let r = m.room;
    let (mx, my) = (0.5 * (seg.x0 + seg.x1), 0.5 * (seg.y0 + seg.y1));
    let Some(bay) = r.bay_for_point(mx, my) else { return };
    let Some((z0, z1)) = bay_glass_z(r, mx, my) else { return };
    if z1 - z0 < 0.05 {
        return;
    }
    let a = vec3(seg.x0 as f32, seg.y0 as f32, 0.0);
    let b = vec3(seg.x1 as f32, seg.y1 as f32, 0.0);
    let n = vec3(seg.normal[0] as f32, seg.normal[1] as f32, 0.0);
    let len = a.distance(b);
    if len < 0.05 {
        return;
    }
    let inset = (0.04 / len).min(0.12);
    let p0 = a.lerp(b, inset);
    let p1 = a.lerp(b, 1.0 - inset);
    let lift = n * 0.015;
    let glass = rgb(if bay.glass.double {
        if dark {
            0x4b87ba
        } else {
            0x7bc2eb
        }
    } else if dark {
        0x5b9bd0
    } else {
        0x9bd4f5
    });
    let frame = rgb(if dark { 0x8d9eb4 } else { 0xe5ebf2 });
    let z0f = z0 as f32;
    let z1f = z1 as f32;

    // Frame border + sill ledge.
    let pad = (0.035 / len).min(0.08);
    let f0 = a.lerp(b, (inset - pad).max(0.0)) + n * 0.011;
    let f1 = a.lerp(b, (1.0 - inset + pad).min(1.0)) + n * 0.011;
    m.face(
        [
            f0 + Vec3::Z * (z0f - 0.035).max(0.0),
            f1 + Vec3::Z * (z0f - 0.035).max(0.0),
            f1 + Vec3::Z * (z1f + 0.035),
            f0 + Vec3::Z * (z1f + 0.035),
        ],
        frame,
        MAT_WOOD,
    );
    if z0f > 0.05 {
        let sill_out = n * 0.055;
        let sz = Vec3::Z * z0f;
        m.face([f0 + sz, f1 + sz, f1 + sill_out + sz, f0 + sill_out + sz], frame * 1.05, MAT_WOOD);
    }

    // Glazed pane with procedural architectural glass shader.
    let quad =
        [p0 + lift + Vec3::Z * z0f, p1 + lift + Vec3::Z * z0f, p1 + lift + Vec3::Z * z1f, p0 + lift + Vec3::Z * z1f];
    m.face(quad, glass, MAT_GLASS);
    // Center vertical mullion on wider panes.
    if len > 0.95 {
        let mid_l = p0.lerp(p1, 0.488) + n * 0.020;
        let mid_r = p0.lerp(p1, 0.512) + n * 0.020;
        m.face(
            [mid_l + Vec3::Z * z0f, mid_r + Vec3::Z * z0f, mid_r + Vec3::Z * z1f, mid_l + Vec3::Z * z1f],
            frame * 0.92,
            MAT_WOOD,
        );
    }

    // Curtain rod + twin pleated drapes (two distinct panels even when closed!).
    if bay.glass.drapes != Drapes::None {
        let rod = rgb(if dark { 0x9aa6b8 } else { 0x4d596b });
        let rz = z1f + 0.055;
        let r0 = f0 + n * 0.034 + Vec3::Z * rz;
        let r1 = f1 + n * 0.034 + Vec3::Z * rz;
        m.face(
            [r0 - Vec3::Z * 0.014, r1 - Vec3::Z * 0.014, r1 + Vec3::Z * 0.014, r0 + Vec3::Z * 0.014],
            rod,
            MAT_METAL,
        );

        let drape = rgb(match (bay.glass.drapes, dark) {
            (Drapes::Heavy, true) => 0x675b7c,
            (Drapes::Heavy, false) => 0x86789c,
            (_, true) => 0x878099,
            (_, false) => 0xb5afc4,
        });
        let dlift = n * 0.032;
        let dz0 = (z0f - 0.02).max(0.02);
        let dz1 = z1f + 0.04;
        let spans: &[(f32, f32)] =
            if bay.glass.drapes_closed { &[(0.0, 0.486), (0.514, 1.0)] } else { &[(0.0, 0.20), (0.80, 1.0)] };
        for &(u0, u1) in spans {
            let d0 = p0.lerp(p1, u0) + dlift;
            let d1 = p0.lerp(p1, u1) + dlift;
            m.face([d0 + Vec3::Z * dz0, d1 + Vec3::Z * dz0, d1 + Vec3::Z * dz1, d0 + Vec3::Z * dz1], drape, MAT_DRAPE);
        }
        if bay.glass.drapes_closed {
            let seam = p0.lerp(p1, 0.5) + dlift + n * 0.002;
            m.stroke(seam + Vec3::Z * dz0, seam + Vec3::Z * dz1, 1.3, drape * 0.45, false);
        }
    }
}

/// Draw the vertical drop header walls between each bay's flat ceiling and a higher sloped/gable
/// main-room ceiling, splitting at ceiling seams so gable/attic rooflines are followed accurately.
pub(super) fn bay_header(m: &mut Mesh, seams: &[[Vec3; 2]], wall: Vec3, outline: Vec3) {
    let r = m.room;
    for (seg, bay_h) in r.bay_headers() {
        let a0 = vec3(seg.x0 as f32, seg.y0 as f32, bay_h as f32);
        let b0 = vec3(seg.x1 as f32, seg.y1 as f32, bay_h as f32);
        let dir = b0 - a0;
        let len2 = dir.x * dir.x + dir.y * dir.y;
        if len2 < 1e-8 {
            continue;
        }
        let n = vec3(seg.normal[0] as f32, seg.normal[1] as f32, 0.0);
        let mut cuts = vec![0.0_f32, 1.0];
        for v in seams.iter().flatten() {
            let t = ((v.x - a0.x) * dir.x + (v.y - a0.y) * dir.y) / len2;
            let perp = (v.x - a0.x) * n.x + (v.y - a0.y) * n.y;
            if t > 1e-4 && t < 1.0 - 1e-4 && perp.abs() < 0.02 {
                cuts.push(t);
            }
        }
        // Also intersect seam segments crossing the opening line.
        for [s0, s1] in seams {
            let d0 = (s0.x - a0.x) * n.x + (s0.y - a0.y) * n.y;
            let d1 = (s1.x - a0.x) * n.x + (s1.y - a0.y) * n.y;
            if (d0 >= 0.0) != (d1 >= 0.0) && (d0 - d1).abs() > 1e-6 {
                let p = s0.lerp(*s1, d0 / (d0 - d1));
                let t = ((p.x - a0.x) * dir.x + (p.y - a0.y) * dir.y) / len2;
                if t > 1e-4 && t < 1.0 - 1e-4 {
                    cuts.push(t);
                }
            }
        }
        cuts.sort_by(f32::total_cmp);
        cuts.dedup_by(|x, y| (*x - *y).abs() < 1e-4);
        let main_top = |x: f64, y: f64| r.ceiling_height_at(x + 0.01 * seg.normal[0], y + 0.01 * seg.normal[1]) as f32;
        if n.dot(m.projection.toward) > 0.001 {
            let paint = wall * (0.95 + 0.07 * n.y);
            for pair in cuts.windows(2) {
                let a = a0.lerp(b0, pair[0]);
                let b = a0.lerp(b0, pair[1]);
                let ta = vec3(a.x, a.y, main_top(a.x as f64, a.y as f64).max(bay_h as f32));
                let tb = vec3(b.x, b.y, main_top(b.x as f64, b.y as f64).max(bay_h as f32));
                if ta.z > bay_h as f32 + 1e-3 || tb.z > bay_h as f32 + 1e-3 {
                    m.face([a, b, tb, ta], paint, MAT_WALL);
                }
            }
            m.stroke(a0, b0, 1.2, outline, false);
        } else if !m.projection.side {
            m.dashed(a0, b0, 1.0, outline, false);
        }
    }
}

/// Append each active bay floor polygon to horizontal Z cutting planes if `z` is below its ceiling.
pub(super) fn push_bay_horiz_poly(room: RoomDims, z: f32, out: &mut Vec<Vec<Vec2>>) {
    for (_, q) in room.bay_outlines() {
        let cx = 0.25 * (q[0][0] + q[1][0] + q[2][0] + q[3][0]);
        let cy = 0.25 * (q[0][1] + q[1][1] + q[2][1] + q[3][1]);
        if z <= room.ceiling_height_at(cx, cy) as f32 + 1e-4 {
            out.push(q.iter().map(|&[x, y]| vec2(x as f32, y as f32)).collect());
        }
    }
}

/// Collect extra `y` cut coordinates where the vertical slice plane `x = x_slice` intersects any
/// bay window's boundary edges or crosses its opening line.
pub(super) fn push_bay_vert_cuts(room: RoomDims, x_slice: f64, cuts: &mut Vec<f64>) {
    for (_, q) in room.bay_outlines() {
        for i in 0..4 {
            let [x0, y0] = q[i];
            let [x1, y1] = q[(i + 1) % 4];
            if (x0 - x_slice).abs() < 1e-6 {
                cuts.push(y0);
            }
            if (x1 - x_slice).abs() < 1e-6 {
                cuts.push(y1);
            }
            let dx = x1 - x0;
            if dx.abs() > 1e-9 {
                let t = (x_slice - x0) / dx;
                if t > 0.0 && t < 1.0 {
                    cuts.push(y0 + t * (y1 - y0));
                }
            }
        }
    }
}

fn box_block(lo: [f64; 3], hi: [f64; 3]) -> Block {
    Block::aligned(Vec3::from_array(lo.map(|v| v as f32)), Vec3::from_array(hi.map(|v| v as f32)))
}

/// Draw a paneled wooden door slab (used for both closed doors and open standing single-door leaves).
fn wooden_door_slab(m: &mut Mesh, slab: Block, color: Option<Vec3>, handle_near_hi: bool) {
    let wood = color.unwrap_or(rgb(0xad7e52));
    let trim = wood * 0.86;
    let panel_col = wood * 1.08;
    let brass = rgb(0xd4b06a);
    let along_x = slab.width.length() >= slab.depth.length();
    m.block_mat(slab, wood, MAT_WOOD);
    // Two architectural recessed/raised wooden panels.
    for z_span in [[0.09, 0.44], [0.54, 0.90]] {
        let inset = if along_x {
            slab.section([0.14, 0.86], [-0.18, 1.18], z_span)
        } else {
            slab.section([-0.18, 1.18], [0.14, 0.86], z_span)
        };
        m.block_mat(inset, panel_col, MAT_WOOD);
    }
    // Outer stile frame outline + brushed-brass lever handle.
    let h_pos = if handle_near_hi { [0.82, 0.90] } else { [0.10, 0.18] };
    let handle = if along_x {
        slab.section(h_pos, [-0.55, 1.55], [0.47, 0.50])
    } else {
        slab.section([-0.55, 1.55], h_pos, [0.47, 0.50])
    };
    m.block_mat(handle, brass, MAT_METAL);
    m.outline(slab.corners(1.0), trim, false);
}

/// Draw a discrete quarter-arc on the floor showing the door's opening swing profile (no solid floor square).
fn door_swing_arc(m: &mut Mesh, center: Vec3, r_a: Vec3, r_b: Vec3, color: Vec3, dashed: bool) {
    const STEPS: usize = 16;
    let pt = |i: usize| {
        let t = std::f32::consts::FRAC_PI_2 * i as f32 / STEPS as f32;
        center + r_a * t.cos() + r_b * t.sin()
    };
    for i in 0..STEPS {
        if dashed && i % 2 == 1 {
            continue;
        }
        m.stroke(pt(i), pt(i + 1), if dashed { 1.3 } else { 1.6 }, color, false);
    }
}

/// Render a [`ObjectKind::Door`] in 3D/Side view: discrete floor-level opening-angle arc(s) without
/// any solid floor square, plus a detailed closed wooden door or a standing 90° open wooden leaf
/// (the through-wall opening itself is cut directly in `interior::shell`).
pub(super) fn door(m: &mut Mesh, o: &RoomObject, b: Block, color: Option<Vec3>) -> Block {
    let (hinge_right, hinge_back) = door_hinge(m.room, o);
    let arc_col = color.unwrap_or(rgb(if o.open { 0xd97706 } else { 0x8f6b48 }));
    let z_arc = 0.012;
    let (x0, y0) = (b.base.x, b.base.y);
    let (w, d) = (b.width.x, b.depth.y);
    let on_side = sph_core::openings::leaf_on_side_wall(m.room, o);

    if o.double_door {
        if on_side {
            let hx = if hinge_right { x0 + w } else { x0 };
            let nx = if hinge_right { -1.0 } else { 1.0 };
            let half = 0.5 * d;
            door_swing_arc(m, vec3(hx, y0, z_arc), vec3(0., half, 0.), vec3(nx * half, 0., 0.), arc_col, !o.open);
            door_swing_arc(m, vec3(hx, y0 + d, z_arc), vec3(0., -half, 0.), vec3(nx * half, 0., 0.), arc_col, !o.open);
        } else {
            let hy = if hinge_back { y0 + d } else { y0 };
            let ny = if hinge_back { -1.0 } else { 1.0 };
            let half = 0.5 * w;
            door_swing_arc(m, vec3(x0, hy, z_arc), vec3(half, 0., 0.), vec3(0., ny * half, 0.), arc_col, !o.open);
            door_swing_arc(m, vec3(x0 + w, hy, z_arc), vec3(-half, 0., 0.), vec3(0., ny * half, 0.), arc_col, !o.open);
        }
    } else {
        let hx = if hinge_right { x0 + w } else { x0 };
        let hy = if hinge_back { y0 + d } else { y0 };
        let rx = if hinge_right { -w } else { w };
        let ry = if hinge_back { -d } else { d };
        door_swing_arc(m, vec3(hx, hy, z_arc), vec3(rx, 0., 0.), vec3(0., ry, 0.), arc_col, !o.open);
    }

    let single_handle_near_hi = |slab: Block| {
        if slab.width.length() >= slab.depth.length() {
            !hinge_right
        } else {
            !hinge_back
        }
    };

    let mut select_block = Block { up: Vec3::Z * 0.014, ..b };

    if let Some((lo, hi)) = doorway_box(m.room, o) {
        if o.open {
            if let Some((llo, lhi)) = door_leaf_box(m.room, o) {
                let mut leaf = box_block(llo, lhi);
                // Thicken slightly to 4 cm so the open wooden leaf reads cleanly in 3D.
                if leaf.width.length() < 0.035 {
                    let c = leaf.base.x + leaf.width.x * 0.5;
                    leaf.base.x = c - 0.02;
                    leaf.width.x = 0.04;
                } else if leaf.depth.length() < 0.035 {
                    let c = leaf.base.y + leaf.depth.y * 0.5;
                    leaf.base.y = c - 0.02;
                    leaf.depth.y = 0.04;
                }
                wooden_door_slab(m, leaf, color, single_handle_near_hi(leaf));
                select_block = leaf;
            } else {
                // Open double door: draw a subtle floor threshold strip across the opening for picking & clarity.
                let thresh = box_block(lo, [hi[0], hi[1], 0.018]);
                m.block_mat(thresh, arc_col, MAT_WOOD);
                select_block = box_block(lo, hi);
            }
        } else {
            let mut panel = box_block(lo, hi);
            // Frame casing slightly wider/taller than the closed door leaf.
            let frame = if panel.width.length() >= panel.depth.length() {
                panel.section([-0.04, 1.04], [-0.25, 1.25], [0.0, 1.02])
            } else {
                panel.section([-0.25, 1.25], [-0.04, 1.04], [0.0, 1.02])
            };
            m.block_mat(frame, color.unwrap_or(rgb(0x8a613c)), MAT_WOOD);
            if panel.width.length() < 0.035 {
                let c = panel.base.x + panel.width.x * 0.5;
                panel.base.x = c - 0.0175;
                panel.width.x = 0.035;
            } else if panel.depth.length() < 0.035 {
                let c = panel.base.y + panel.depth.y * 0.5;
                panel.base.y = c - 0.0175;
                panel.depth.y = 0.035;
            }
            if o.double_door {
                let (l, r) = if panel.width.length() >= panel.depth.length() {
                    (
                        panel.section([0.0, 0.492], [0.0, 1.0], [0.0, 1.0]),
                        panel.section([0.508, 1.0], [0.0, 1.0], [0.0, 1.0]),
                    )
                } else {
                    (
                        panel.section([0.0, 1.0], [0.0, 0.492], [0.0, 1.0]),
                        panel.section([0.0, 1.0], [0.508, 1.0], [0.0, 1.0]),
                    )
                };
                wooden_door_slab(m, l, color, true);
                wooden_door_slab(m, r, color, false);
            } else {
                wooden_door_slab(m, panel, color, single_handle_near_hi(panel));
            }
            select_block = panel;
        }
    }
    select_block
}

/// Render a [`ObjectKind::Window`] in 3D/Side view: framed architectural glass from sill to top,
/// center mullion, sill ledge, metallic curtain rod, and TWO distinct pleated drapes (meeting at a
/// center parting seam when closed, or gathered to the sides when open).
pub(super) fn window(m: &mut Mesh, o: &RoomObject, color: Option<Vec3>) -> Block {
    let (lo, hi) = window_box(m.room, o).unwrap_or_else(|| {
        let (z0, z1) = window_z(m.room, o);
        // Clamp thin axis to 2 cm (matching PATCH_DEPTH_M) so disabled/off-wall windows keep
        // normal trim/sill/drape proportions instead of scaling up to 35 cm slabs.
        if o.w >= o.d {
            let cy = o.y + 0.5 * o.d;
            ([o.x, cy - 0.01, z0], [o.x + o.w, cy + 0.01, z1])
        } else {
            let cx = o.x + 0.5 * o.w;
            ([cx - 0.01, o.y, z0], [cx + 0.01, o.y + o.d, z1])
        }
    });
    let pane = box_block(lo, hi);
    let along_x = (hi[0] - lo[0]) >= (hi[1] - lo[1]);
    let span_m = (hi[0] - lo[0]).max(hi[1] - lo[1]) as f32;
    let frame_col = rgb(0xdde4ec);
    let sill_col = rgb(0xcbd5e1);

    // Outer casing frame + interior sill ledge.
    let frame = if along_x {
        pane.section([-0.03, 1.03], [-0.20, 1.20], [-0.03, 1.03])
    } else {
        pane.section([-0.20, 1.20], [-0.03, 1.03], [-0.03, 1.03])
    };
    m.block_mat(frame, frame_col, MAT_WOOD);
    if lo[2] > 0.05 {
        let sill = if along_x {
            pane.section([-0.05, 1.05], [-0.9, 1.9], [-0.04, 0.01])
        } else {
            pane.section([-0.9, 1.9], [-0.05, 1.05], [-0.04, 0.01])
        };
        m.block_mat(sill, sill_col, MAT_WOOD);
    }

    // Glazed window pane with procedural sky/reflection glass shader.
    let glass_block = if along_x {
        pane.section([0.02, 0.98], [-0.30, 1.30], [0.02, 0.98])
    } else {
        pane.section([-0.30, 1.30], [0.02, 0.98], [0.02, 0.98])
    };
    let glass_col = color.unwrap_or(rgb(if o.window.double { 0x62addf } else { 0x8bcaf0 }));
    m.block_mat(glass_block, glass_col, MAT_GLASS);

    // Mullion bar(s) across the glass so panes look architectural.
    if span_m > 0.85 {
        let mullion = if along_x {
            pane.section([0.485, 0.515], [-0.42, 1.42], [0.02, 0.98])
        } else {
            pane.section([-0.42, 1.42], [0.485, 0.515], [0.02, 0.98])
        };
        m.block_mat(mullion, frame_col * 0.94, MAT_WOOD);
    }

    // Metallic curtain rod + TWO distinct pleated drapes.
    if o.window.drapes != Drapes::None {
        let rod = if along_x {
            pane.section([-0.08, 1.08], [-1.35, 2.35], [1.03, 1.055])
        } else {
            pane.section([-1.35, 2.35], [-0.08, 1.08], [1.03, 1.055])
        };
        m.block_mat(rod, rgb(0x526074), MAT_METAL);

        let drape = color.unwrap_or(rgb(if o.window.drapes == Drapes::Heavy { 0x76688c } else { 0xa8a1bc }));
        let spans: &[(f32, f32)] =
            if o.window.drapes_closed { &[(0.0, 0.486), (0.514, 1.0)] } else { &[(0.0, 0.21), (0.79, 1.0)] };
        for &(u0, u1) in spans {
            let strip = if along_x {
                pane.section([u0, u1], [-1.25, 2.25], [-0.03, 1.03])
            } else {
                pane.section([-1.25, 2.25], [u0, u1], [-0.03, 1.03])
            };
            m.block_mat(strip, drape, MAT_DRAPE);
        }
    }
    pane
}
