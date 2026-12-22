use glam::{vec2, vec3, Mat4, Vec2, Vec3};
use sph_core::floor_covering::FloorCovering;
use sph_core::planner::SideAxis;
use sph_core::room::{Point3, RoomDims, SlopeWall};
use std::f32::consts::FRAC_PI_2;

/// Convert `RoomView.side-wall` UI index (`0` Left, `1` Right, `2` Front, `3` Back) to the room wall shown.
pub fn side_wall_from_ui(i: i32) -> SlopeWall {
    match i {
        0 => SlopeWall::Left,
        2 => SlopeWall::Front,
        3 => SlopeWall::Back,
        _ => SlopeWall::Right,
    }
}

/// Which world coordinate is held constant for the vertical cross-section map when viewing `wall`.
pub fn side_axis(wall: SlopeWall) -> SideAxis {
    match wall {
        SlopeWall::Left | SlopeWall::Right => SideAxis::X,
        SlopeWall::Front | SlopeWall::Back => SideAxis::Y,
    }
}

pub type Vertex = [f32; 9];

pub const MAT_FLAT: f32 = 0.;
pub const MAT_FLOOR: f32 = 1.;
pub const MAT_WALL: f32 = 2.;
pub const MAT_SHADOW: f32 = 3.;
pub const MAT_OVERLAY: f32 = 4.;
pub const MAT_SIDE_SLICE: f32 = 6.;
pub const MAT_WOOD: f32 = 10.;
pub const MAT_FABRIC: f32 = 11.;
pub const MAT_RUG: f32 = 12.;
pub const MAT_ACOUSTIC: f32 = 13.;
pub const MAT_CABINET: f32 = 14.;
pub const MAT_GLASS: f32 = 15.;
pub const MAT_DRAPE: f32 = 16.;
pub const MAT_METAL: f32 = 17.;
/// A carpeted floor. Drawn like `MAT_FLOOR` (wall shading, map on the floor) but without planks.
pub const MAT_CARPET: f32 = 18.;

/// How deep a covering's pile is drawn: 0 for the hard floor, then 1 to 3 in the order of the
/// chooser, from the thin carpet to the carpet on underlay.
pub fn pile(covering: FloorCovering) -> f32 {
    covering.index() as f32
}

pub fn point(p: Point3) -> Vec3 {
    vec3(p.x as f32, p.y as f32, p.z as f32)
}

pub fn rgb(hex: u32) -> Vec3 {
    vec3((hex >> 16) as f32, (hex >> 8 & 255) as f32, (hex & 255) as f32) / 255.
}

#[derive(Clone, Copy, PartialEq)]
pub struct Camera {
    pub yaw: f32,
    pub tilt: f32,
    pub zoom: f32,
    pub pan: Vec2,
}

impl Default for Camera {
    fn default() -> Self {
        Self { yaw: -0.51, tilt: 0.53, zoom: 1., pan: Vec2::ZERO }
    }
}

#[derive(Clone, Copy)]
pub struct Projection {
    pub matrix: Mat4,
    pub size: Vec2,
    pub right: Vec3,
    pub up: Vec3,
    pub toward: Vec3,
    pub ppm: f32,
    pub side: bool,
    pub side_wall: SlopeWall,
}

impl Projection {
    pub fn new(room: RoomDims, size: Vec2, camera: Camera, side: bool) -> Self {
        Self::build(room, size, camera, side, SlopeWall::Right)
    }

    pub fn new_side(room: RoomDims, size: Vec2, camera: Camera, side_wall: SlopeWall) -> Self {
        Self::build(room, size, camera, true, side_wall)
    }

    fn build(room: RoomDims, size: Vec2, camera: Camera, side: bool, side_wall: SlopeWall) -> Self {
        let (s, c) = if side {
            match side_wall {
                SlopeWall::Left => (1., 0.),
                SlopeWall::Right => (-1., 0.),
                SlopeWall::Front => (0., 1.),
                SlopeWall::Back => (0., -1.),
            }
        } else {
            camera.yaw.sin_cos()
        };
        let (st, ct) = if side { (0., 1.) } else { camera.tilt.clamp(0.18, FRAC_PI_2 - 0.03).sin_cos() };
        let right = vec3(c, -s, 0.);
        let up = vec3(-s * st, -c * st, ct);
        let toward = vec3(s * ct, c * ct, st);
        let extent = vec3(room.width as f32, room.length as f32, room.max_height() as f32);
        let projected = vec2(right.abs().dot(extent), up.abs().dot(extent));
        let margin = vec2(56., 55.).min(size * 0.23);
        let ppm = ((size - margin) / projected).min_element() * camera.zoom;
        let x = right * (2. * ppm / size.x);
        let y = up * (2. * ppm / size.y);
        let z = -toward / (extent.length() * 2.6);
        let offset = camera.pan / size * vec2(2., -2.);
        let center = extent * 0.5;
        let matrix = Mat4::from_cols(
            x.extend(offset.x - x.dot(center)),
            y.extend(offset.y - y.dot(center)),
            z.extend(0.5 - z.dot(center)),
            glam::Vec4::W,
        )
        .transpose();
        Self { matrix, size, right, up, toward, ppm, side, side_wall }
    }

    pub fn screen(&self, p: Vec3) -> Vec3 {
        let v = self.matrix.transform_point3(p);
        ((Vec2::ONE + v.truncate() * vec2(1., -1.)) * self.size * 0.5).extend(v.z)
    }

    pub fn delta(&self, pixels: Vec2, vertical: bool) -> Vec3 {
        if self.side {
            return (self.right * pixels.x - Vec3::Z * pixels.y) / self.ppm;
        }
        if vertical {
            return -Vec3::Z * pixels.y / (self.ppm * self.up.z.max(0.15));
        }
        let across = self.right * pixels.x;
        let forward = vec3(-self.right.y, self.right.x, 0.) * (pixels.y / self.toward.z);
        (across + forward) / self.ppm
    }
}

#[derive(Clone, Copy)]
pub struct Block {
    pub base: Vec3,
    pub width: Vec3,
    pub depth: Vec3,
    pub up: Vec3,
}

impl Block {
    pub fn aligned(lo: Vec3, hi: Vec3) -> Self {
        let d = hi - lo;
        Self { base: lo, width: Vec3::X * d.x, depth: Vec3::Y * d.y, up: Vec3::Z * d.z }
    }

    pub fn oriented(center: Vec3, forward: Vec3, size: Vec3) -> Self {
        let width = vec3(forward.y, -forward.x, 0.) * size.x;
        let depth = forward * size.y;
        Self { base: center - (width + depth) * 0.5, width, depth, up: Vec3::Z * size.z }
    }

    pub fn tilted(base_center: Vec3, forward_xy: Vec3, tilt_rad: f32, size: Vec3) -> Self {
        let f = forward_xy.with_z(0.).normalize_or(Vec3::Y);
        let side = vec3(f.y, -f.x, 0.);
        let (st, ct) = tilt_rad.sin_cos();
        let fwd = f * ct + Vec3::Z * st;
        let up_dir = -f * st + Vec3::Z * ct;
        let width = side * size.x;
        let depth = fwd * size.y;
        Self { base: base_center - (width + depth) * 0.5, width, depth, up: up_dir * size.z }
    }

    pub fn at(self, x: f32, y: f32, z: f32) -> Vec3 {
        self.base + self.width * x + self.depth * y + self.up * z
    }

    pub fn section(self, x: [f32; 2], y: [f32; 2], z: [f32; 2]) -> Self {
        Self {
            base: self.at(x[0], y[0], z[0]),
            width: self.width * (x[1] - x[0]),
            depth: self.depth * (y[1] - y[0]),
            up: self.up * (z[1] - z[0]),
        }
    }

    pub fn corners(self, z: f32) -> [Vec3; 4] {
        [self.at(0., 0., z), self.at(1., 0., z), self.at(1., 1., z), self.at(0., 1., z)]
    }
}

pub struct Mesh {
    pub projection: Projection,
    pub room: RoomDims,
    /// What covers the room's floor; a hard floor unless set.
    pub covering: FloorCovering,
    /// Whether the UI theme is dark (used to match interior wall paint to the room shell).
    pub dark: bool,
    pub vertices: Vec<Vertex>,
    pub slices: Vec<Vertex>,
    pub item: Option<usize>,
    ids: Vec<Option<usize>>,
}

impl Mesh {
    pub fn new(room: RoomDims, projection: Projection) -> Self {
        Self {
            room,
            covering: FloorCovering::Hard,
            dark: false,
            projection,
            vertices: Vec::new(),
            slices: Vec::new(),
            item: None,
            ids: Vec::new(),
        }
    }

    #[cfg(test)]
    pub(super) fn item_ids(&self) -> &[Option<usize>] {
        &self.ids
    }

    pub fn pick(&self, cursor: Vec2) -> Option<usize> {
        let mut nearest = 1.;
        let mut hit = None;
        for (tri, id) in self.vertices.as_chunks::<3>().0.iter().zip(&self.ids) {
            if tri[0][8] == MAT_OVERLAY || tri[0][8] == MAT_SHADOW {
                continue;
            }
            let project = |v: Vertex| self.projection.screen(vec3(v[0], v[1], v[2]));
            let a = project(tri[0]);
            let ab = project(tri[1]) - a;
            let ac = project(tri[2]) - a;
            let ap = cursor - a.truncate();
            let det = ab.truncate().perp_dot(ac.truncate());
            if det.abs() < 1e-5 {
                continue;
            }
            let u = ap.perp_dot(ac.truncate()) / det;
            let v = ab.truncate().perp_dot(ap) / det;
            let z = a.z + u * ab.z + v * ac.z;
            if u >= 0. && v >= 0. && u + v <= 1. && z <= nearest {
                hit = *id;
                nearest = z;
            }
        }
        hit
    }

    pub fn face(&mut self, p: [Vec3; 4], tint: Vec3, material: f32) {
        self.face_coords(p, tint, [[-1., -1.], [1., -1.], [1., 1.], [-1., 1.]], material);
    }

    /// One face of the room's floor: planks for a hard floor, carpet otherwise. A carpet face
    /// carries the pile depth (1 to 3) in place of the face coordinates, which a floor does not use.
    pub fn floor_face(&mut self, p: [Vec3; 4], tint: Vec3) {
        if self.covering.is_hard() {
            self.face(p, tint, MAT_FLOOR);
        } else {
            self.face_coords(p, tint, [[pile(self.covering), 0.]; 4], MAT_CARPET);
        }
    }

    fn face_coords(&mut self, p: [Vec3; 4], tint: Vec3, coords: [[f32; 2]; 4], material: f32) {
        for i in [0, 1, 2, 0, 2, 3] {
            let v = p[i];
            self.vertices.push([v.x, v.y, v.z, tint.x, tint.y, tint.z, coords[i][0], coords[i][1], material]);
        }
        self.ids.extend([self.item; 2]);
    }

    pub fn slice_tri(&mut self, p: [Vec3; 3], tint: Vec3, material: f32) {
        for v in p {
            self.slices.push([v.x, v.y, v.z, tint.x, tint.y, tint.z, 0., 0., material]);
        }
    }

    pub fn slice_stroke(&mut self, a: Vec3, b: Vec3, width: f32, color: Vec3, alpha: f32) {
        let d = (b - a).cross(self.projection.toward).normalize_or_zero() * width * 0.5 / self.projection.ppm;
        let pts = [a - d, b - d, b + d, a + d];
        for i in [0, 1, 2, 0, 2, 3] {
            let v = pts[i];
            self.slices.push([v.x, v.y, v.z, color.x, color.y, color.z, alpha, 0., 9.]);
        }
    }

    pub fn block_mat(&mut self, b: Block, color: Vec3, kind: f32) {
        let bottom = b.corners(0.);
        let top = b.corners(1.);
        let up_n = b.up.normalize_or_zero();
        if up_n.dot(self.projection.toward) >= -1e-4 {
            self.face(top, color * 1.08, kind);
        }
        if (-up_n).dot(self.projection.toward) > 1e-4 {
            self.face([bottom[0], bottom[3], bottom[2], bottom[1]], color * 0.72, kind);
        }
        for i in 0..4 {
            let j = (i + 1) % 4;
            let normal = (bottom[j] - bottom[i]).cross(b.up).normalize_or_zero();
            if normal.dot(self.projection.toward) > 0. {
                let light = 0.82 + normal.dot(vec3(-0.15, 0.07, 0.12));
                self.face([bottom[i], bottom[j], top[j], top[i]], color * light, kind);
            }
        }
    }

    pub fn shadow(&mut self, b: Block) {
        self.shadow_at(b, 0.0);
    }

    pub fn shadow_at(&mut self, b: Block, surface_z: f32) {
        let mut corners = b.section([-0.14, 1.14], [-0.14, 1.14], [0., 0.]).corners(0.);
        for p in &mut corners {
            p.z = surface_z + 0.004;
        }
        if corners.iter().all(|p| self.room.contains_xy(p.x as f64, p.y as f64)) {
            self.face(corners, rgb(0x142232), MAT_SHADOW);
        }
    }

    pub fn stroke(&mut self, a: Vec3, b: Vec3, width: f32, color: Vec3, overlay: bool) {
        let d = (b - a).cross(self.projection.toward).normalize_or_zero() * width * 0.5 / self.projection.ppm;
        self.face([a - d, b - d, b + d, a + d], color, if overlay { MAT_OVERLAY } else { MAT_FLAT });
    }

    pub fn dashed(&mut self, a: Vec3, b: Vec3, width: f32, color: Vec3, overlay: bool) {
        let n = (self.projection.screen(a).distance(self.projection.screen(b)) / 10.).ceil().clamp(1., 256.);
        for i in 0..n as usize {
            self.stroke(a.lerp(b, i as f32 / n), a.lerp(b, (i as f32 + 0.56) / n), width, color, overlay);
        }
    }

    pub fn outline(&mut self, corners: [Vec3; 4], color: Vec3, dashed: bool) {
        for i in 0..4 {
            let (a, b) = (corners[i], corners[(i + 1) % 4]);
            if dashed {
                self.dashed(a, b, 1.8, color, true);
            } else {
                self.stroke(a, b, 2., color, true);
            }
        }
    }

    pub fn disc(&mut self, center: Vec3, right: Vec3, up: Vec3, tint: Vec3, overlay: bool) {
        let edge = |i: usize| {
            let (s, c) = (std::f32::consts::TAU * i as f32 / 24.).sin_cos();
            center + right * c + up * s
        };
        for i in (0..24).step_by(2) {
            self.face([center, edge(i), edge(i + 1), edge(i + 2)], tint, if overlay { MAT_OVERLAY } else { MAT_FLAT });
        }
    }

    pub fn dot(&mut self, p: Vec3, radius: f32, color: Vec3) {
        for (r, tint) in [(radius + 1.6, Vec3::ONE), (radius, color)] {
            let size = r / self.projection.ppm;
            self.disc(p, self.projection.right * size, self.projection.up * size, tint, true);
        }
    }
}
