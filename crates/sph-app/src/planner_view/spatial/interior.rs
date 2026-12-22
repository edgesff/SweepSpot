pub(super) use super::items::{driver_clearances, populate};
use super::mesh::{pile, rgb, Block, Mesh, MAT_FLAT, MAT_WALL};
use super::openings;
use glam::{vec2, vec3, Vec2, Vec3};
use sph_core::floor_covering::FloorCovering;
use sph_core::planner::RoomObject;
use sph_core::room::{RoomDims, RoomPlane};

fn underside(plane: &RoomPlane, p: Vec2) -> f32 {
    (-(plane.normal[0] * p.x as f64 + plane.normal[1] * p.y as f64 + plane.offset) / plane.normal[2]) as f32
}

fn ceiling_edges(room: RoomDims) -> Vec<[Vec3; 2]> {
    let planes = openings::main_ceiling_planes(room);
    let mut seams = Vec::new();
    if planes.len() < 2 {
        return seams;
    }
    for [x, y, r, b] in room.floor_rects() {
        for (i, p) in planes.iter().enumerate() {
            let mut poly = vec![
                vec2(x as f32, y as f32),
                vec2(r as f32, y as f32),
                vec2(r as f32, b as f32),
                vec2(x as f32, b as f32),
            ];
            for other in &planes {
                if p.kind == other.kind {
                    continue;
                }
                let delta = |a| underside(other, a) - underside(p, a);
                let mut out = Vec::new();
                for j in 0..poly.len() {
                    let a = poly[j];
                    let b = poly[(j + 1) % poly.len()];
                    let (u, v) = (delta(a), delta(b));
                    if u >= 0. {
                        out.push(a);
                    }
                    if (u >= 0.) != (v >= 0.) {
                        out.push(a.lerp(b, u / (u - v)));
                    }
                }
                poly = out;
            }
            for j in 0..poly.len() {
                let a = poly[j];
                let b = poly[(j + 1) % poly.len()];
                let shared = planes[i + 1..]
                    .iter()
                    .any(|q| [a, b].iter().all(|&x| (underside(q, x) - underside(p, x)).abs() < 0.0001));
                if shared && a.distance(b) > 0.001 {
                    seams.push([a.extend(underside(p, a)), b.extend(underside(p, b))]);
                }
            }
        }
    }
    seams
}

/// The floor's base colour: the wood tone for a hard floor, a neutral grey about as light as the
/// wood for a carpet, a little darker for a deeper pile.
pub(super) fn floor_colour(covering: FloorCovering, dark: bool) -> Vec3 {
    if covering.is_hard() {
        rgb(if dark { 0xac9176 } else { 0xe2cbae })
    } else {
        rgb(if dark { 0x98958f } else { 0xd2d0cb }) * (1.03 - 0.03 * pile(covering))
    }
}

pub fn shell(m: &mut Mesh, objects: &[RoomObject], dark: bool, side_slice: Option<f64>) {
    let r = m.room;
    let floor = floor_colour(m.covering, dark);
    let wall = rgb(if dark { 0x748298 } else { 0xdde5ee });
    let trim = rgb(if dark { 0x9caec2 } else { 0xf6f7fa });
    let outline = rgb(if dark { 0x99a9c2 } else { 0x7d8da5 });
    for [x, y, x1, y1] in r.floor_rects() {
        let base = Block::aligned(vec3(x as f32, y as f32, -0.13), vec3(x1 as f32, y1 as f32, 0.));
        m.block_mat(base, outline, MAT_FLAT);
        m.floor_face(base.corners(1.), floor);
    }
    openings::bay_floor(m, floor, outline);
    let seams = ceiling_edges(r);
    for seg in r.wall_segments() {
        let a = vec3(seg.x0 as f32, seg.y0 as f32, 0.);
        let b = vec3(seg.x1 as f32, seg.y1 as f32, 0.);
        let n = vec3(seg.normal[0] as f32, seg.normal[1] as f32, 0.);
        let facing = n.dot(m.projection.toward);
        let cutouts = openings::wall_door_cutouts(r, seg, objects);
        let mut cuts = vec![0., 1.];
        for &v in seams.iter().flatten() {
            let t = (v - a).dot(b - a) / a.distance_squared(b);
            if t > 0.0001 && t < 0.9999 && (v - a).dot(n).abs() < 0.001 {
                cuts.push(t);
            }
        }
        for &(t0, t1, _, _) in &cutouts {
            if t0 > 0.0001 && t0 < 0.9999 {
                cuts.push(t0);
            }
            if t1 > 0.0001 && t1 < 0.9999 {
                cuts.push(t1);
            }
        }
        cuts.sort_by(f32::total_cmp);
        cuts.dedup_by(|x, y| (*x - *y).abs() < 1e-4);
        let bay_top = seg.bay.then(|| r.ceiling_height_at(0.5 * (seg.x0 + seg.x1), 0.5 * (seg.y0 + seg.y1)) as f32);
        let top = |v: Vec3| v + Vec3::Z * bay_top.unwrap_or_else(|| r.ceiling_height_at(v.x as f64, v.y as f64) as f32);
        for pair in cuts.windows(2) {
            let start = a.lerp(b, pair[0]);
            let end = a.lerp(b, pair[1]);
            let (s, t) = (top(start), top(end));
            let mid = 0.5 * (pair[0] + pair[1]);
            let cutout = cutouts.iter().copied().find(|&(t0, t1, _, _)| mid > t0 && mid < t1);
            if facing > 0.001 {
                let thickness = n * 0.075;
                let paint = wall * (0.95 + 0.07 * n.y);
                if let Some((t0, t1, door_h, plain)) = cutout {
                    // Open door or wall opening: cut a real hole from z = 0..door_h.
                    let hs = start + Vec3::Z * door_h.min(s.z);
                    let he = end + Vec3::Z * door_h.min(t.z);
                    if s.z > hs.z + 0.01 || t.z > he.z + 0.01 {
                        m.face([hs, he, t, s], paint, MAT_WALL);
                    }
                    m.face([s, t, t - thickness, s - thickness], trim, MAT_FLAT);
                    let at_lo = (pair[0] - t0).abs() < 1e-3;
                    let at_hi = (pair[1] - t1).abs() < 1e-3;
                    openings::doorway_jamb(
                        m,
                        start,
                        end,
                        n,
                        thickness,
                        door_h.min(s.z.min(t.z)),
                        dark,
                        at_lo,
                        at_hi,
                        plain,
                    );
                } else {
                    m.face([start, end, t, s], paint, MAT_WALL);
                    m.face([s, t, t - thickness, s - thickness], trim, MAT_FLAT);
                    if pair[0] <= 1e-4 {
                        m.face([start, s, s - thickness, start - thickness], wall * 0.81, MAT_FLAT);
                    }
                    if pair[1] >= 1.0 - 1e-4 {
                        m.face([end, t, t - thickness, end - thickness], wall * 0.81, MAT_FLAT);
                    }
                    if !(m.projection.side && side_slice.is_some()) {
                        let lip = n * 0.012;
                        let h = Vec3::Z * 0.10;
                        m.face([start + lip, end + lip, end + lip + h, start + lip + h], trim * 0.91, MAT_FLAT);
                    }
                }
                m.stroke(s, t, 1., outline, false);
            } else if !m.projection.side {
                m.dashed(s, t, 1., outline, false);
            }
        }
        if seg.bay && facing > 0.001 {
            openings::bay_pane_glass(m, seg, dark);
        }
    }
    openings::bay_header(m, &seams, wall, outline);
    for [a, b] in seams {
        m.stroke(a, b, 1.5, outline, false);
    }
    if let Some(slice_pos) = side_slice.filter(|_| m.projection.side) {
        super::side_slice::side_slice_mesh(m, slice_pos, wall * 0.95, outline);
    }
}

fn clip_poly_2d(poly: &[Vec2], signed_dist: impl Fn(Vec2) -> f32) -> Vec<Vec2> {
    let mut out = Vec::new();
    let n = poly.len();
    for i in 0..n {
        let a = poly[i];
        let b = poly[(i + 1) % n];
        let da = signed_dist(a);
        let db = signed_dist(b);
        if da >= 0.0 {
            out.push(a);
        }
        if (da >= 0.0) != (db >= 0.0) {
            let denom = da - db;
            if denom.abs() > 1e-7 {
                out.push(a.lerp(b, da / denom));
            }
        }
    }
    out
}

fn horiz_slice_polys(room: RoomDims, z: f32) -> Vec<Vec<Vec2>> {
    let planes = openings::main_ceiling_planes(room);
    let mut out = Vec::new();
    for [x0, y0, x1, y1] in room.floor_rects() {
        let mut poly = vec![
            vec2(x0 as f32, y0 as f32),
            vec2(x1 as f32, y0 as f32),
            vec2(x1 as f32, y1 as f32),
            vec2(x0 as f32, y1 as f32),
        ];
        for p in &planes {
            poly = clip_poly_2d(&poly, |pt| underside(p, pt) - z);
            if poly.len() < 3 {
                break;
            }
        }
        if poly.len() >= 3 {
            out.push(poly);
        }
    }
    openings::push_bay_horiz_poly(room, z, &mut out);
    out
}

fn vert_slice_polys(room: RoomDims, x_slice: f64) -> Vec<Vec<Vec2>> {
    let rects = room.maximal_rects();
    let planes = openings::main_ceiling_planes(room);
    let mut cuts = vec![0.0_f64, room.length];
    for rect in &rects {
        cuts.push(rect[1]);
        cuts.push(rect[3]);
    }
    openings::push_bay_vert_cuts(room, x_slice, &mut cuts);
    for i in 0..planes.len() {
        for j in (i + 1)..planes.len() {
            let (p, q) = (&planes[i], &planes[j]);
            let a = p.normal[1] / p.normal[2] - q.normal[1] / q.normal[2];
            if a.abs() > 1e-9 {
                let b =
                    (p.normal[0] * x_slice + p.offset) / p.normal[2] - (q.normal[0] * x_slice + q.offset) / q.normal[2];
                let y = -b / a;
                if y > 1e-5 && y < room.length - 1e-5 {
                    cuts.push(y);
                }
            }
        }
    }
    cuts.sort_by(f64::total_cmp);
    cuts.dedup_by(|a, b| (*a - *b).abs() < 1e-5);
    let mut out = Vec::new();
    for pair in cuts.windows(2) {
        let (y0, y1) = (pair[0], pair[1]);
        let ym = 0.5 * (y0 + y1);
        if !room.contains_xy(x_slice, ym) {
            continue;
        }
        let eps = 1e-5_f64.min(0.25 * (y1 - y0));
        let z0 = room.ceiling_height_at(x_slice, y0 + eps) as f32;
        let z1 = room.ceiling_height_at(x_slice, y1 - eps) as f32;
        if z0 <= 0.001 && z1 <= 0.001 {
            continue;
        }
        out.push(vec![vec2(y0 as f32, 0.), vec2(y1 as f32, 0.), vec2(y1 as f32, z1), vec2(y0 as f32, z0)]);
    }
    out
}

/// Emit translucent 3D cutting planes (horizontal `Z` and/or vertical `X`) into `m.slices`,
/// split at their intersection line and sorted back-to-front for exact alpha blending from
/// every camera orbit angle.
pub fn cutting_planes(m: &mut Mesh, dark: bool, slice_z: Option<f64>, slice_x: Option<f64>) {
    let r = m.room;
    let tint = rgb(if dark { 0x64748b } else { 0x94a3b8 });
    let border = rgb(if dark { 0xe2e8f0 } else { 0x1e293b });
    let seam = Vec3::ONE;
    let toward = m.projection.toward;

    // Each region is (depth_key, material, triangles_3d).
    let mut regions: Vec<(f32, f32, Vec<[Vec3; 3]>)> = Vec::new();
    let mut border_edges: Vec<[Vec3; 2]> = Vec::new();
    let mut seam_edges: Vec<[Vec3; 2]> = Vec::new();

    let push_poly_3d =
        |polys: &[Vec<Vec2>], to_3d: &dyn Fn(Vec2) -> Vec3, mat: f32, dst: &mut Vec<(f32, f32, Vec<[Vec3; 3]>)>| {
            let mut tris = Vec::new();
            let mut sum = Vec3::ZERO;
            let mut cnt = 0usize;
            for poly in polys {
                if poly.len() < 3 {
                    continue;
                }
                let v0 = to_3d(poly[0]);
                for k in 1..poly.len() - 1 {
                    let v1 = to_3d(poly[k]);
                    let v2 = to_3d(poly[k + 1]);
                    tris.push([v0, v1, v2]);
                    sum += (v0 + v1 + v2) / 3.0;
                    cnt += 1;
                }
            }
            if cnt > 0 {
                let centroid = sum / cnt as f32;
                dst.push((centroid.dot(toward), mat, tris));
            }
        };

    if let Some(z_val) = slice_z {
        let z = (z_val as f32).clamp(0.01, (r.max_height() as f32 - 0.01).max(0.01));
        let polys = horiz_slice_polys(r, z);
        for poly in &polys {
            for k in 0..poly.len() {
                let a = poly[k];
                let b = poly[(k + 1) % poly.len()];
                border_edges.push([vec3(a.x, a.y, z), vec3(b.x, b.y, z)]);
            }
        }
        if let Some(x_val) = slice_x {
            let x = x_val as f32;
            let left: Vec<_> = polys.iter().map(|p| clip_poly_2d(p, |pt| x - pt.x)).filter(|p| p.len() >= 3).collect();
            let right: Vec<_> = polys.iter().map(|p| clip_poly_2d(p, |pt| pt.x - x)).filter(|p| p.len() >= 3).collect();
            push_poly_3d(&left, &|pt| vec3(pt.x, pt.y, z), 7., &mut regions);
            push_poly_3d(&right, &|pt| vec3(pt.x, pt.y, z), 7., &mut regions);
        } else {
            push_poly_3d(&polys, &|pt| vec3(pt.x, pt.y, z), 7., &mut regions);
        }
    }

    if let Some(x_val) = slice_x {
        let x = x_val as f32;
        let polys = vert_slice_polys(r, x_val);
        for poly in &polys {
            for k in 0..poly.len() {
                let a = poly[k];
                let b = poly[(k + 1) % poly.len()];
                border_edges.push([vec3(x, a.x, a.y), vec3(x, b.x, b.y)]);
            }
        }
        if let Some(z_val) = slice_z {
            let z = (z_val as f32).clamp(0.01, (r.max_height() as f32 - 0.01).max(0.01));
            let below: Vec<_> = polys.iter().map(|p| clip_poly_2d(p, |pt| z - pt.y)).filter(|p| p.len() >= 3).collect();
            let above: Vec<_> = polys.iter().map(|p| clip_poly_2d(p, |pt| pt.y - z)).filter(|p| p.len() >= 3).collect();
            push_poly_3d(&below, &|pt| vec3(x, pt.x, pt.y), 8., &mut regions);
            push_poly_3d(&above, &|pt| vec3(x, pt.x, pt.y), 8., &mut regions);
            // Intersection seam line where horizontal Z slice meets vertical X slice.
            for poly in &polys {
                let mut ys = Vec::new();
                for k in 0..poly.len() {
                    let a = poly[k];
                    let b = poly[(k + 1) % poly.len()];
                    let da = a.y - z;
                    let db = b.y - z;
                    if da.abs() < 1e-4 {
                        ys.push(a.x);
                    } else if (da > 0.0) != (db > 0.0) {
                        ys.push(a.x + (b.x - a.x) * (da / (da - db)));
                    }
                }
                ys.sort_by(f32::total_cmp);
                ys.dedup_by(|a, b| (*a - *b).abs() < 1e-3);
                if ys.len() >= 2 {
                    seam_edges.push([vec3(x, ys[0], z), vec3(x, *ys.last().unwrap(), z)]);
                }
            }
        } else {
            push_poly_3d(&polys, &|pt| vec3(x, pt.x, pt.y), 8., &mut regions);
        }
    }

    // Sort back-to-front: smaller dot(centroid, toward) is farther from camera.
    regions.sort_by(|a, b| a.0.total_cmp(&b.0));
    for (_, mat, tris) in regions {
        for tri in tris {
            m.slice_tri(tri, tint, mat);
        }
    }
    for [a, b] in border_edges {
        m.slice_stroke(a, b, 1.4, border, 0.72);
    }
    for [a, b] in seam_edges {
        m.slice_stroke(a, b, 2.2, seam, 0.92);
    }
}
