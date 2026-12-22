//! 3D acoustic scene geometry: walls, openings, furniture boxes, ray intersection, and Eyring/Sabine.

use super::*;
use crate::planner::{Layout, ObjectKind, Panel, Wall};
use crate::room::{Ceiling, FloorBlockers, RoomDims, RoomPlane, RoomShape, SlopeWall, WallSegment};

/// The room and what is in it, as seen by sound.
#[derive(Clone, Debug)]
pub struct Scene {
    pub(super) dims: RoomDims,
    /// `dims` worked out once for testing points against its floor and ceiling.
    pub(super) shape: RoomShape,
    /// `dims.floor_blockers()`, for testing segments against its walls.
    pub(super) blockers: FloorBlockers,
    pub(super) walls: Vec<WallSegment>,
    pub(super) ceiling_planes: Vec<RoomPlane>,
    /// Vertical faces above bay openings and each bay's ceiling height ([`RoomDims::bay_headers`]).
    pub(super) headers: Vec<(WallSegment, f64)>,
    pub(super) obstacles: Vec<Obstacle>,
    /// Rugs: (x0, y0, x1, y1).
    pub(super) rugs: Vec<[f64; 4]>,
    /// The floor with its covering, and a rug lying on it.
    pub(super) floor: Material,
    pub(super) rug: Material,
    panels: Vec<Panel>,
    /// Names of the panel types in use, for the absorption list ([`Obstacle::type_name`]).
    type_names: Vec<String>,
    /// Equivalent absorption of what isn't drawn, m² per band.
    pub(super) furnishings: Bands,
    /// Energy attenuation per metre travelled by a ray: air + the furnishings spread through the
    /// volume (A / 4V), 1/m.
    pub(super) atten: Bands,
}

/// Valid room dimensions (non-finite or absurd values replaced).
pub(super) fn safe_room(r: RoomDims) -> RoomDims {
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
    base.with_shape_from(r).normalized()
}

pub(super) fn wall_from_side(side: SlopeWall) -> Wall {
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
        let mut type_names: Vec<String> = Vec::new();
        let mut type_ids: Vec<u32> = Vec::new();
        for (k, o) in layout.objects.iter().enumerate() {
            if o.disabled {
                continue;
            }
            let o = o.clamped(room);
            // A door or window in a wall: a patch of its doorway (closed, or an opening) or of its
            // glass with its drapes (`crate::openings`).
            if let Some(((lo, hi), mat)) =
                crate::openings::opening_box(room, &o).zip(crate::openings::opening_material(&o))
            {
                obstacles.push(Obstacle {
                    lo,
                    hi,
                    mat: *mat,
                    object: k,
                    type_name: None,
                    area_box: None,
                    ceiling: false,
                });
                // An open single door's leaf stands in the room.
                if let Some((lo, hi)) = crate::openings::door_leaf_box(room, &o) {
                    obstacles.push(Obstacle {
                        lo,
                        hi,
                        mat: DOOR,
                        object: k,
                        type_name: None,
                        area_box: None,
                        ceiling: false,
                    });
                }
                continue;
            }
            let Some(mat) = object_material_typed(&o, &layout.panel_types) else { continue };
            if o.kind == ObjectKind::Rug {
                rugs.push([o.x, o.y, o.x + o.w, o.y + o.d]);
                continue;
            }
            if o.kind.is_treatment() {
                // A panel with an air gap takes up the space from the wall to its front face
                // and absorbs as the gap makes it, over the area of the flush panel. Traced rays
                // meet one box of the panel's material, so the sides of the air space absorb as
                // the panel does there; only the area sums leave them out.
                let m = crate::mounting::mounting(room, &o);
                let (lo, hi) = m.solid;
                // A ceiling panel takes up the space from the ceiling down to its underside in
                // the same way, and its areas are those of the panel where it hangs.
                let gap_mat = || crate::mounting::material_gap(&o, &layout.panel_types, m.gap).unwrap_or(mat);
                let (mat, area_box) = if m.ceiling {
                    (gap_mat(), Some(m.panel))
                } else if m.gap > 0.0 {
                    (gap_mat(), Some(m.flush))
                } else {
                    (mat, None)
                };
                // Pieces of one panel type share a row of the absorption list.
                let type_name = layout.panel_type_of(&o).map(|t| {
                    type_ids.iter().position(|&id| id == t.id).unwrap_or_else(|| {
                        type_ids.push(t.id);
                        type_names.push(t.label());
                        type_ids.len() - 1
                    })
                });
                obstacles.push(Obstacle { lo, hi, mat, object: k, type_name, area_box, ceiling: m.ceiling });
                continue;
            }
            let (lo_z, hi_z) = match o.kind {
                ObjectKind::Tv => o.tv_z(room),
                ObjectKind::Wall => (0.0, o.wall_height(room)),
                ObjectKind::Desk => {
                    let max_h = room.min_ceiling_over_rect(o.x, o.y, o.x + o.w, o.y + o.d);
                    let h = o.height().min((max_h - 0.05).max(0.05));
                    ((h - DESK_TOP_M).max(0.0), h)
                }
                _ => {
                    let max_h = room.min_ceiling_over_rect(o.x, o.y, o.x + o.w, o.y + o.d);
                    let h = o.height().min((max_h - 0.05).max(0.05));
                    (0.0, h)
                }
            };
            obstacles.push(Obstacle {
                lo: [o.x, o.y, lo_z],
                hi: [o.x + o.w, o.y + o.d, hi_z],
                mat,
                object: k,
                type_name: None,
                area_box: None,
                ceiling: false,
            });
        }
        let per_m3 = furnishings_per_m3_for_rt60(layout.rt60_s);
        let furnishings = per_m3.map(|k| k * room.volume());
        let mut atten = [0.0; NB];
        for b in 0..NB {
            atten[b] = AIR_M[b] + per_m3[b] / 4.0;
        }
        let walls = room.wall_segments();
        let ceiling_planes = room.ceiling_planes();
        let headers = room.bay_headers();
        Self {
            dims: room,
            shape: RoomShape::new(room),
            blockers: room.floor_blockers(),
            walls,
            ceiling_planes,
            headers,
            obstacles,
            rugs,
            floor: *layout.floor_covering.material(),
            rug: layout.floor_covering.rug_material(),
            panels: layout.panels.clone(),
            type_names,
            furnishings,
            atten,
        }
    }

    pub fn volume(&self) -> f64 {
        self.dims.volume()
    }

    /// Lower any piece of furniture `p` would be inside (a speaker standing on it).
    pub(super) fn make_room_for(&mut self, p: V3) {
        for ob in &mut self.obstacles {
            if ob.contains(p) {
                ob.hi[2] = (p[2] - 0.05).max(ob.lo[2] + 0.01);
            }
        }
    }

    pub(super) fn on_rug(&self, x: f64, y: f64) -> bool {
        self.rugs.iter().any(|r| x >= r[0] && x <= r[2] && y >= r[1] && y <= r[3])
    }

    /// The material of the floor at `(x, y)`: a rug, or the floor with its covering.
    pub(super) fn floor_material(&self, x: f64, y: f64) -> &Material {
        if self.on_rug(x, y) {
            &self.rug
        } else {
            &self.floor
        }
    }

    /// The material of wall `seg` at `p`: an absorbing panel, a bay's glass, or plain wall. A
    /// panel on a bay pane covers the glass behind it, as in [`Self::bay_glass_area`].
    pub(super) fn wall_material(&self, seg: WallSegment, p: V3) -> &'static Material {
        if self.panel_at_seg(seg, p) {
            &PANELS
        } else if let Some(mat) = crate::openings::bay_glass_at(self.dims, seg, p) {
            mat
        } else {
            &WALLS
        }
    }

    /// Area of bay glass by material `(mat, area)` across all active bays, less panels covering it.
    fn bay_glass_areas(&self) -> Vec<(&'static Material, f64)> {
        let mut by_mat: Vec<(&'static Material, f64)> = Vec::new();
        for seg in self.walls.iter().filter(|s| s.bay) {
            let (mx, my) = (0.5 * (seg.x0 + seg.x1), 0.5 * (seg.y0 + seg.y1));
            let Some(b) = self.dims.bay_for_point(mx, my) else { continue };
            let Some((z0, z1)) = crate::openings::bay_glass_z(self.dims, mx, my) else { continue };
            let mut area = seg.len() * (z1 - z0);
            if seg.is_axis() {
                let (wall, coord) = (wall_from_side(seg.side), seg.coord());
                let pz1 = PANEL_Z_M.1.min(self.shape.ceiling_height_at(mx, my));
                let dz = (pz1.min(z1) - PANEL_Z_M.0.max(z0)).max(0.0);
                let (s0, s1) = if seg.is_constant_x() { (seg.y0, seg.y1) } else { (seg.x0, seg.x1) };
                let (s0, s1) = (s0.min(s1), s0.max(s1));
                for pn in &self.panels {
                    if pn.wall != wall || (pn.wall_coord(self.dims) - coord).abs() > 0.08 {
                        continue;
                    }
                    let half = 0.5 * pn.width.max(0.0);
                    let along = (s1.min(pn.at + half) - s0.max(pn.at - half)).max(0.0);
                    area -= along * dz;
                }
            }
            let area = area.max(0.0);
            if area <= 1e-9 {
                continue;
            }
            let mat = crate::openings::window_material(&b.glass);
            match by_mat.iter_mut().find(|(m, _)| m.name == mat.name) {
                Some((_, acc)) => *acc += area,
                None => by_mat.push((mat, area)),
            }
        }
        by_mat
    }

    fn panel_at_seg(&self, seg: WallSegment, p: V3) -> bool {
        if !seg.is_axis() {
            return false;
        }
        let h_here = self.shape.ceiling_height_at(p[0], p[1]);
        let (z0, z1) = (PANEL_Z_M.0, PANEL_Z_M.1.min(h_here));
        let wall = wall_from_side(seg.side);
        let coord = seg.coord();
        p[2] >= z0
            && p[2] <= z1
            && self.panels.iter().any(|pn| pn.covers_on_coord(wall, Some(coord), self.dims, p[0], p[1]))
    }

    /// Nearest surface along the ray `o + t·d` (`d` a unit vector): `(t, inward_unit_normal, material)`.
    /// Works accurately for both convex and non-convex (L/U-shaped) rooms and multi-facet ceilings.
    pub(super) fn hit(&self, o: V3, d: V3) -> (f64, V3, &Material) {
        let mut t_best = f64::INFINITY;
        let mut hit_nrm = [0.0, 0.0, 1.0];
        let mut hit_mat: &Material = &WALLS;

        // 1. Floor (z = 0).
        if d[2] < -1e-12 {
            let t = -o[2] / d[2];
            if t >= -1e-9 && t < t_best {
                let tc = t.max(0.0);
                let px = o[0] + tc * d[0];
                let py = o[1] + tc * d[1];
                if self.shape.contains_xy(px, py) {
                    t_best = tc;
                    hit_nrm = [0.0, 0.0, 1.0];
                    hit_mat = self.floor_material(px, py);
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
                    if self.shape.on_ceiling(&self.ceiling_planes, p) {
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
                    if seg.covers(p[0], p[1], 1e-5)
                        && p[2] >= -1e-5
                        && p[2] <= self.shape.ceiling_height_at(p[0], p[1]) + 1e-5
                    {
                        t_best = tc;
                        hit_nrm = [seg.normal[0], seg.normal[1], 0.0];
                        hit_mat = self.wall_material(seg, p);
                    }
                }
            }
        }

        // 3b. The faces above bay openings, between each bay's lower ceiling and the main room's.
        for &(seg, h) in &self.headers {
            let denom = seg.normal[0] * d[0] + seg.normal[1] * d[1];
            if denom < -1e-12 {
                let t = -seg.signed_dist(o[0], o[1]) / denom;
                if t >= -1e-9 && t < t_best {
                    let tc = t.max(0.0);
                    let p = [o[0] + tc * d[0], o[1] + tc * d[1], o[2] + tc * d[2]];
                    if seg.covers(p[0], p[1], 1e-5)
                        && p[2] >= h - 1e-5
                        && p[2] <= self.shape.ceiling_height_at(p[0], p[1]) + 1e-5
                    {
                        t_best = tc;
                        hit_nrm = [seg.normal[0], seg.normal[1], 0.0];
                        hit_mat = &CEILING;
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
                    hit_mat = &ob.mat;
                }
            }
        }

        (t_best, hit_nrm, hit_mat)
    }

    /// True if the open segment `a → b` passes outside a non-convex room cutout (blocked by an inner wall).
    pub(super) fn wall_blocked(&self, a: V3, b: V3) -> bool {
        self.blockers.segment_blocked_2d(a[0], a[1], b[0], b[1])
    }

    /// The first object (index into `Layout::objects`) the segment `a → b` passes through.
    pub(super) fn blocked(&self, a: V3, b: V3, skip: Option<usize>) -> Option<usize> {
        let d = sub(b, a);
        self.obstacles.iter().filter(|ob| Some(ob.object) != skip).find_map(|ob| {
            let (t0, _, t1) = ray_box(a, d, ob.lo, ob.hi)?;
            (t1.min(1.0) - t0.max(0.0) > 1e-6).then_some(ob.object)
        })
    }

    pub(super) fn obstacle_at(&self, idx: usize) -> Option<&Obstacle> {
        self.obstacles.get(idx)
    }

    /// The direct sound's loss to objects or inner room corners in the way per band (dB), and the
    /// indices into `self.obstacles` of those blocking boxes.
    pub(super) fn shadow(&self, s: V3, r: V3) -> (Bands, Vec<usize>) {
        let mut by = Vec::new();
        let total_delta = self.shadow_delta(s, r, wall_detour_m(self.dims, s, r), Some(&mut by));
        let loss = if total_delta > 0.0 {
            std::array::from_fn(|b| barrier_loss_db(total_delta, BANDS_HZ[b]))
        } else {
            [0.0; NB]
        };
        (loss, by)
    }

    /// The total detour, m, of the direct path `s → r` over the furniture in the way (obstacle
    /// indices listed in `by`) and round the walls (`wall`, from [`wall_detour_m`]).
    pub(super) fn shadow_delta(&self, s: V3, r: V3, wall: Option<f64>, mut by: Option<&mut Vec<usize>>) -> f64 {
        let mut total_delta = 0.0;
        for (obs_idx, ob) in self.obstacles.iter().enumerate() {
            if ob.mat.name == OPEN_DOORWAY.name {
                continue;
            }
            let Some(delta) = box_detour_m(s, r, ob.lo, ob.hi) else { continue };
            total_delta += delta;
            if let Some(by) = by.as_deref_mut() {
                by.push(obs_idx);
            }
        }
        // Re-entrant wall corner diffraction (L/U-shaped rooms when speaker and seat lack line of sight).
        if let Some(delta) = wall {
            total_delta += delta;
        }
        total_delta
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
        // The floor each floor-standing piece covers; for a panel with an air gap that of the
        // flush panel, as its other areas are.
        let floor_obs: Vec<([f64; 3], [f64; 3])> = self
            .obstacles
            .iter()
            .filter(|o| !o.ceiling)
            .map(|o| o.area_box.unwrap_or((o.lo, o.hi)))
            .filter(|(lo, _)| lo[2] < 0.01)
            .collect();
        let floor_rects: Vec<[f64; 4]> = floor_obs.iter().map(|(lo, hi)| [lo[0], lo[1], hi[0], hi[1]]).collect();
        let footprint: f64 = rect_union_area(&floor_rects).min(floor_total);
        // Union of rugs and floor-standing obstacles minus obstacle footprint conserves floor area
        // without double-counting overlapping rugs or overlapping furniture on a rug.
        let mut rug_and_obs: Vec<[f64; 4]> = Vec::with_capacity(self.rugs.len() + floor_rects.len());
        rug_and_obs.extend(self.rugs.iter().copied());
        rug_and_obs.extend(floor_rects.iter().copied());
        let rug_area: f64 = (rect_union_area(&rug_and_obs) - footprint).clamp(0.0, (floor_total - footprint).max(0.0));
        let panel_area: f64 = self
            .panels
            .iter()
            .map(|p| {
                let ((x0, y0), (x1, y1)) = p.ends(self.dims);
                let h_here = self.shape.ceiling_height_at(0.5 * (x0 + x1), 0.5 * (y0 + y1));
                let panel_h = (PANEL_Z_M.1.min(h_here) - PANEL_Z_M.0).max(0.0);
                p.width.max(0.0) * panel_h
            })
            .sum();
        let mut ob_areas: Vec<(f64, f64)> = Vec::with_capacity(self.obstacles.len());
        let mut wall_covered_by_obs = 0.0;
        // The ceiling that panels hung under it cover (unioned to avoid double-counting overlaps).
        let mut ceiling_rects: Vec<[f64; 4]> = Vec::new();
        for ob in &self.obstacles {
            let (lo, hi) = ob.area_box.unwrap_or((ob.lo, ob.hi));
            if ob.ceiling {
                let (exp, _cov, wall_cov) = crate::treatment::ceiling_panel_areas(self.dims, lo, hi);
                ob_areas.push((exp, wall_cov));
                ceiling_rects.push([lo[0], lo[1], hi[0], hi[1]]);
                wall_covered_by_obs += wall_cov;
                continue;
            }
            let (exp, cov) = crate::treatment::exposed_and_covered_areas(self.dims, lo, hi);
            ob_areas.push((exp, cov));
            wall_covered_by_obs += cov;
        }
        let ceiling_covered =
            rect_union_area_with(&ceiling_rects, |x0, y0, x1, y1| self.dims.ceiling_area_over_rect(x0, y0, x1, y1))
                .min(self.dims.ceiling_area());
        let mut surface = 0.0;
        let floor = (floor_total - footprint - rug_area).max(0.0);
        add(self.floor.name, floor, &self.floor.alpha);
        add(self.rug.name, rug_area, &self.rug.alpha);
        // Bay glass, with each bay's glazing and drapes, takes the place of that much wall.
        let bay_areas = self.bay_glass_areas();
        let glass: f64 = bay_areas.iter().map(|(_, a)| *a).sum();
        let walls = (self.dims.wall_area_total() - panel_area - wall_covered_by_obs - glass).max(0.0);
        add(WALLS.name, walls, &WALLS.alpha);
        add(PANELS.name, panel_area, &PANELS.alpha);
        for (mat, area) in bay_areas {
            add(&bay_glass_name(mat), area, &mat.alpha);
        }
        let ceil = (self.dims.ceiling_area() - ceiling_covered).max(0.0);
        add(CEILING.name, ceil, &CEILING.alpha);
        surface += floor + rug_area + walls + panel_area + glass + ceil;
        // One row per panel type, after the built-in rows so that a type named like one of them
        // gets a row of its own.
        let mut typed: Vec<Bands> = vec![[0.0; NB]; self.type_names.len()];
        for (ob, (exp, _)) in self.obstacles.iter().zip(ob_areas) {
            match ob.type_name {
                Some(t) => (0..NB).for_each(|b| typed[t][b] += ob.mat.alpha[b] * exp.max(0.0)),
                None => add(ob.mat.name, exp, &ob.mat.alpha),
            }
            surface += exp;
        }
        for (name, a) in self.type_names.iter().zip(typed) {
            let taken = |n: &str| n == "Air" || n == "Furnishings not drawn" || out.iter().any(|(o, _)| o == n);
            let name = if taken(name) { format!("{name} (panel type)") } else { name.clone() };
            out.push((name, a));
        }
        out.retain(|(_, a)| a.iter().any(|v| *v > 1e-9));
        out.push(("Furnishings not drawn".to_string(), self.furnishings));
        let v = self.volume();
        out.push(("Air".to_string(), AIR_M.map(|m| 4.0 * m * v)));
        (out, surface)
    }

    /// Eyring reverberation time per band with `extra` m² of equivalent surface absorption and
    /// `extra_surface` m² of net added surface area (e.g. a new piece of furniture).
    pub(super) fn eyring_with(&self, extra: Bands, extra_surface: f64) -> Bands {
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

/// Area of the union of axis-aligned 2D rectangles `[x0, y0, x1, y1]`, m².
fn rect_union_area(rects: &[[f64; 4]]) -> f64 {
    rect_union_area_with(rects, |x0, y0, x1, y1| (x1 - x0) * (y1 - y0))
}

/// Area of the union of axis-aligned 2D rectangles weighted by `area_fn(x0, y0, x1, y1)` (e.g.
/// flat projection for floors or sloped surface area for ceilings).
fn rect_union_area_with(rects: &[[f64; 4]], area_fn: impl Fn(f64, f64, f64, f64) -> f64) -> f64 {
    if rects.is_empty() {
        return 0.0;
    }
    let mut xs: Vec<f64> = Vec::with_capacity(rects.len() * 2);
    for r in rects {
        if r[0].is_finite() && r[2].is_finite() && r[2] > r[0] && r[1].is_finite() && r[3].is_finite() && r[3] > r[1] {
            xs.push(r[0]);
            xs.push(r[2]);
        }
    }
    if xs.len() < 2 {
        return 0.0;
    }
    xs.sort_by(f64::total_cmp);
    xs.dedup();
    let mut ys: Vec<(f64, f64)> = Vec::new();
    let mut total = 0.0;
    for pair in xs.windows(2) {
        let (x0, x1) = (pair[0], pair[1]);
        if x1 <= x0 {
            continue;
        }
        ys.clear();
        for r in rects {
            if r[0] <= x0 && r[2] >= x1 && r[1].is_finite() && r[3].is_finite() && r[3] > r[1] {
                ys.push((r[1], r[3]));
            }
        }
        if ys.is_empty() {
            continue;
        }
        ys.sort_by(|a, b| a.0.total_cmp(&b.0));
        let (mut cur0, mut cur1) = ys[0];
        for &(y0, y1) in &ys[1..] {
            if y0 <= cur1 {
                cur1 = cur1.max(y1);
            } else {
                total += area_fn(x0, cur0, x1, cur1);
                cur0 = y0;
                cur1 = y1;
            }
        }
        total += area_fn(x0, cur0, x1, cur1);
    }
    total
}
