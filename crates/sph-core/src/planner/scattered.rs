//! Sound that diffusers scatter to the seat, for the Early reflections score.
//!
//! A first reflection loses the share its surface scatters. For a treatment piece whose panel
//! type sets scattering in any band of the score (1–4 kHz), that share is counted here: every
//! exposed face of the piece is divided into patches, and each patch sends its part to the seat
//! after Lambert's cosine law (H. Kuttruff, *Room Acoustics*, 5th ed., 2009, eqn 4.22), at the
//! delay of its own path. The piece scatters wherever it hangs, not only where a first reflection
//! meets it.
//!
//! The law sends sound into the whole half space, the same all around the normal and less towards
//! grazing angles. A diffuser that scatters in one plane only does not, and the error matters most
//! for early reflections (T. J. Cox, P. D'Antonio, *Acoustic Absorbers and Diffusers*, 2nd ed.,
//! 2009, pp. 414-416); they give no correction.
//!
//! The small scattered share of everything else (0.05 to 0.10 for walls, floors and built-in
//! panels) is left out, as before.

use super::early_score::header_blocks_segment;
use super::reflections::{direct_obstacles, objects_blocking_segment, taker_material, DirectObstacle};
use super::{Layout, EARLY_REFLECTION_MS, SPEED_OF_SOUND};
use crate::acoustics::{Material, AIR_M, BANDS_HZ};
use crate::room::{FloorBlockers, Point3, RoomDims, WallSegment};
use std::f64::consts::PI;

/// The bands of the Early reflections score: 1, 2 and 4 kHz.
pub(super) const SCORE_BANDS: [usize; 3] = [3, 4, 5];
/// Longest side of a patch, m, as long as a face needs no more than [`MAX_PATCHES`] of them. Our
/// choice: patches of 10 cm give the same score to about 0.1 of 100.
const PATCH_M: f64 = 0.30;
/// Most patches along one side of a face.
const MAX_PATCHES: usize = 10;
/// Width of a time step, ms.
const STEP_MS: f64 = 0.25;
/// Time steps in the window of the score.
const STEPS: usize = (EARLY_REFLECTION_MS / STEP_MS) as usize;
/// Time steps added up as one arrival: 1 ms. Our choice, not a limit of hearing. Many small
/// reflections a few milliseconds apart act much like one of the same total energy (Kuttruff,
/// p. 218), and ray tracing adds up 5 to 10 ms (p. 320), which is too long here, where the early
/// part of the window ends at 5 ms.
const ARRIVAL: usize = 4;
/// First time step of the later part of the window: from 5 ms on.
const LATE: usize = 20;

/// A piece of a diffuser's face.
struct Patch {
    at: Point3,
    normal: [f64; 3],
    area: f64,
}

/// A treatment piece whose panel type sets scattering in the score bands.
struct Diffuser {
    object: usize,
    material: Material,
    patches: Vec<Patch>,
    patch_base: usize,
}

/// The diffusers of a layout, and the walls their sound cannot pass.
#[derive(Default)]
pub(super) struct Diffusers {
    pieces: Vec<Diffuser>,
    walls: Option<FloorBlockers>,
    /// The wall above the opening of a bay with a lower ceiling.
    headers: Vec<(WallSegment, f64)>,
    /// Optional per-speaker visibility cache `(speaker_pos, patch_visible)` for fixed-speaker heatmaps.
    speaker_vis: Vec<(Point3, Vec<bool>)>,
}

impl Diffusers {
    pub(super) fn new(room: RoomDims, layout: &Layout) -> Self {
        let scatters =
            |o| layout.panel_type_of(o).is_some_and(|t| SCORE_BANDS.iter().any(|&b| t.scattering[b].is_some()));
        if !layout.objects.iter().any(|o| !o.disabled && scatters(o)) {
            return Self::default();
        }
        let obstacles = direct_obstacles(room, &layout.objects);
        let found = layout.objects.iter().enumerate().filter(|(_, o)| !o.disabled && scatters(o));
        let mut patch_base = 0usize;
        let pieces = found
            .map(|(object, o)| {
                // The piece itself: an air gap behind it has no faces.
                let (lo, hi) = crate::mounting::mounting(room, o).panel;
                let mut patches = patches(lo, hi, o.yaw_rad());
                // What lies inside another object is covered by it.
                patches.retain(|p| {
                    let at = [p.at.x, p.at.y, p.at.z];
                    !obstacles
                        .iter()
                        .any(|ob| ob.object != object && crate::acoustics::obb_contains(at, ob.lo, ob.hi, ob.yaw_rad))
                });
                let base = patch_base;
                patch_base += patches.len();
                Diffuser { object, material: taker_material(room, o, &layout.panel_types), patches, patch_base: base }
            })
            .collect();
        Self { pieces, walls: Some(room.floor_blockers()), headers: room.bay_headers(), speaker_vis: Vec::new() }
    }

    pub(super) fn has(&self, object: usize) -> bool {
        self.pieces.iter().any(|d| d.object == object)
    }

    /// Precompute speaker-to-patch line of sight for fixed speakers (seat heatmaps).
    pub(super) fn precompute_speakers(&mut self, obstacles: &[DirectObstacle], speakers: &[super::PlannedSpeaker]) {
        if self.pieces.is_empty() {
            return;
        }
        let total: usize = self.pieces.iter().map(|d| d.patches.len()).sum();
        self.speaker_vis = speakers
            .iter()
            .filter(|sp| sp.is_active_main())
            .map(|sp| {
                let s = sp.pos;
                let mut vis = vec![false; total];
                for d in &self.pieces {
                    for (pi, p) in d.patches.iter().enumerate() {
                        let h1 =
                            p.normal[0] * (s.x - p.at.x) + p.normal[1] * (s.y - p.at.y) + p.normal[2] * (s.z - p.at.z);
                        vis[d.patch_base + pi] = h1 > 1e-4
                            && !self.walled_off(s, p.at)
                            && objects_blocking_segment(s, p.at, obstacles, Some(d.object)).next().is_none();
                    }
                }
                (s, vis)
            })
            .collect();
    }

    fn speaker_vis_for(&self, s: Point3) -> Option<&[bool]> {
        self.speaker_vis.iter().find(|(pos, _)| pos.x == s.x && pos.y == s.y && pos.z == s.z).map(|(_, v)| v.as_slice())
    }

    /// Whether a wall of the room stands between `a` and `b`.
    fn walled_off(&self, a: Point3, b: Point3) -> bool {
        self.walls.as_ref().is_some_and(|w| w.segment_blocked_2d(a.x, a.y, b.x, b.y))
            || header_blocks_segment(&self.headers, a, b)
    }
}

/// The six faces of the box `[lo, hi]`, turned by `yaw` about its middle, in patches.
fn patches(lo: [f64; 3], hi: [f64; 3], yaw: f64) -> Vec<Patch> {
    let (sin, cos) = yaw.sin_cos();
    let mid = [0.5 * (lo[0] + hi[0]), 0.5 * (lo[1] + hi[1])];
    let turned = |x: f64, y: f64| (x * cos - y * sin, x * sin + y * cos);
    let parts = |k: usize| (((hi[k] - lo[k]) / PATCH_M - 1e-9).ceil() as usize).clamp(1, MAX_PATCHES);
    let mut out = Vec::new();
    for axis in 0..3 {
        let (u, v) = ((axis + 1) % 3, (axis + 2) % 3);
        let (nu, nv) = (parts(u), parts(v));
        let (du, dv) = ((hi[u] - lo[u]) / nu as f64, (hi[v] - lo[v]) / nv as f64);
        for (side, sign) in [(lo[axis], -1.0), (hi[axis], 1.0)] {
            let mut n = [0.0; 3];
            n[axis] = sign;
            let (nx, ny) = turned(n[0], n[1]);
            for i in 0..nu * nv {
                let mut p = [0.0; 3];
                p[axis] = side;
                p[u] = lo[u] + ((i % nu) as f64 + 0.5) * du;
                p[v] = lo[v] + ((i / nu) as f64 + 0.5) * dv;
                let (x, y) = turned(p[0] - mid[0], p[1] - mid[1]);
                let at = Point3::new(mid[0] + x, mid[1] + y, p[2]);
                out.push(Patch { at, normal: [nx, ny, n[2]], area: du * dv });
            }
        }
    }
    out
}

/// The scattered energy that reaches the seat in each time step, relative to the direct sound.
pub(super) struct Scattered {
    steps: [f64; STEPS],
}

/// The time step of a sound that arrives `delay_ms` after the direct sound, in the window of the
/// score.
pub(super) fn step_of(delay_ms: f64) -> Option<usize> {
    (delay_ms > 0.0 && delay_ms <= EARLY_REFLECTION_MS).then(|| ((delay_ms / STEP_MS) as usize).min(STEPS - 1))
}

/// Loudest specular reflection in each time step, as energy relative to the direct sound.
pub(super) type Mirrored = [f64; STEPS];
pub(super) const NONE_MIRRORED: Mirrored = [0.0; STEPS];

impl Scattered {
    /// What `diffusers` scatter from a speaker at `s` that points along `axis` to `seat`; `None`
    /// if nothing of it arrives in the window.
    pub(super) fn to_seat(
        diffusers: &Diffusers,
        obstacles: &[DirectObstacle],
        s: Point3,
        axis: (f64, f64, f64),
        seat: Point3,
    ) -> Option<Self> {
        if diffusers.pieces.is_empty() {
            return None;
        }
        let angle = |p: Point3| {
            let d = s.dist(&p).max(1e-9);
            let along = axis.0 * (p.x - s.x) + axis.1 * (p.y - s.y) + axis.2 * (p.z - s.z);
            (along / d).clamp(-1.0, 1.0).acos()
        };
        let raw_direct = s.dist(&seat);
        let direct = raw_direct.max(0.05);
        let to_seat = angle(seat);
        let direct_power: f64 = SCORE_BANDS
            .iter()
            .map(|&b| {
                crate::sim::directivity(BANDS_HZ[b], to_seat).powi(2) / (direct * direct) * (-AIR_M[b] * direct).exp()
            })
            .sum();
        let src_vis = diffusers.speaker_vis_for(s);
        let mut steps = [0.0; STEPS];
        for d in &diffusers.pieces {
            let share = SCORE_BANDS.map(|b| (1.0 - d.material.alpha[b]) * d.material.scattering[b]);
            for (pi, p) in d.patches.iter().enumerate() {
                if src_vis.is_some_and(|v| !v[d.patch_base + pi]) {
                    continue;
                }
                let height = |q: Point3| {
                    p.normal[0] * (q.x - p.at.x) + p.normal[1] * (q.y - p.at.y) + p.normal[2] * (q.z - p.at.z)
                };
                let (h1, h2) = (height(s), height(seat));
                if h1 <= 1e-4 || h2 <= 1e-4 {
                    continue;
                }
                let (r1, r2) = (s.dist(&p.at), p.at.dist(&seat));
                let Some(step) = step_of((r1 + r2 - raw_direct) / SPEED_OF_SOUND * 1000.0) else { continue };
                if (src_vis.is_none()
                    && (diffusers.walled_off(s, p.at)
                        || objects_blocking_segment(s, p.at, obstacles, Some(d.object)).next().is_some()))
                    || diffusers.walled_off(p.at, seat)
                    || objects_blocking_segment(p.at, seat, obstacles, Some(d.object)).next().is_some()
                {
                    continue;
                }
                // Right at the face the middle of the patch no longer stands for all of it.
                let near = 0.5 * p.area.sqrt();
                let (n1, n2) = (r1.max(near), r2.max(near));
                let spread = (h1 / r1) * (h2 / r2) * p.area / (PI * n1 * n1 * n2 * n2);
                let out = angle(p.at);
                let sent: f64 = SCORE_BANDS
                    .iter()
                    .zip(share)
                    .map(|(&b, share)| {
                        crate::sim::directivity(BANDS_HZ[b], out).powi(2) * share * (-AIR_M[b] * (r1 + r2)).exp()
                    })
                    .sum();
                steps[step] += spread * sent / direct_power.max(1e-30);
            }
        }
        steps.iter().any(|&e| e > 0.0).then_some(Self { steps })
    }

    /// All the scattered energy in the window.
    pub(super) fn energy(&self) -> f64 {
        self.steps.iter().sum()
    }

    /// The loudest arrival before 5 ms and the loudest from 5 ms on, each `(energy, delay in ms)`:
    /// what is scattered within 1 ms, together with the loudest mirrored reflection of that time.
    /// Zero where nothing scattered arrives.
    pub(super) fn arrivals(&self, mirrored: &Mirrored) -> [(f64, f64); 2] {
        [0..LATE, LATE..STEPS].map(|part| {
            let mut best = (0.0, 0.0);
            for from in part.start..=part.end - ARRIVAL {
                let time = from..from + ARRIVAL;
                let scattered: f64 = self.steps[time.clone()].iter().sum();
                if scattered > 0.0 {
                    let energy = scattered + mirrored[time].iter().copied().fold(0.0, f64::max);
                    if energy > best.0 {
                        best = (energy, (from as f64 + 0.5 * ARRIVAL as f64) * STEP_MS);
                    }
                }
            }
            best
        })
    }
}

#[cfg(test)]
#[path = "scattered_tests.rs"]
mod tests;
