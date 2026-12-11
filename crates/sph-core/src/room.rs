//! Room geometry and a low-frequency room model: predict where to move a speaker next.
//!
//! Below ~200 Hz a room is a resonator with a countable set of modes. For a rectangular room
//! with rigid-ish walls each mode is a product of cosines, and the pressure at a receiver from a
//! source is the modal sum (Kuttruff, *Room Acoustics*, ch. 3)
//!
//! ```text
//!   G(r, r₀, ω) = c²/V · Σₙ ψₙ(r) ψₙ(r₀) / (Λₙ (ωₙ² − ω² + 2jδω)),   ψₙ = Π cos(nᵢ π xᵢ / Lᵢ)
//! ```
//!
//! with Λₙ the mode's normalisation and δₙ its damping. The damping is not the same for every
//! mode ([`mode_damping_factor`]): a mode loses energy where its pressure meets an absorbing
//! surface, and an axial mode runs parallel to four of the six surfaces (grazing incidence), so
//! with the absorption on the boundaries it decays about 1.5× slower than an oblique mode, which
//! decays as Sabine's diffuse field does: δ = 6.91 / RT60 (Morse & Ingard 1968, §9.5; Kuttruff,
//! *Room Acoustics*, §3.5). Real rooms are not
//! perfect boxes, so the model is *calibrated* against what was measured: RT60 is fitted, and
//! each speaker gets a smooth (½-octave) correction for its own low-frequency response and the
//! model's broad errors. What the model is trusted for is the fine structure — where the
//! peaks and nulls go when a speaker moves — which is what decides placement.
//!
//! Coordinates: x from the left wall, y from the front wall (behind the speakers), z from the
//! floor, all in metres, "left" as seen from the seat facing the speakers.

use crate::response::log_grid;
use crate::score::{bass_roughness, EqPlan};
use crate::sum::{MemberCfg, Xover};
use crate::SPEED_OF_SOUND;
use rustfft::num_complex::Complex64;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::f64::consts::PI;

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize, Default)]
pub struct Point3 {
    pub x: f64,
    pub y: f64,
    pub z: f64,
}

impl Point3 {
    pub const fn new(x: f64, y: f64, z: f64) -> Self {
        Self { x, y, z }
    }

    pub fn dist(&self, o: &Point3) -> f64 {
        ((self.x - o.x).powi(2) + (self.y - o.y).powi(2) + (self.z - o.z).powi(2)).sqrt()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct RoomDims {
    /// Along x (left wall → right wall), m.
    pub width: f64,
    /// Along y (front wall → back wall), m.
    pub length: f64,
    pub height: f64,
}

impl RoomDims {
    pub fn volume(&self) -> f64 {
        self.width * self.length * self.height
    }

    pub fn surface(&self) -> f64 {
        2.0 * (self.width * self.length + self.width * self.height + self.length * self.height)
    }

    /// `p` moved inside the room, at least `margin` from every wall.
    pub fn clamp(&self, p: Point3, margin: f64) -> Point3 {
        let c = |v: f64, l: f64| v.clamp(margin.min(l / 2.0), (l - margin).max(l / 2.0));
        Point3 { x: c(p.x, self.width), y: c(p.y, self.length), z: c(p.z, self.height) }
    }

    pub fn is_valid(&self) -> bool {
        [self.width, self.length, self.height].iter().all(|v| v.is_finite() && *v >= 1.5 && *v <= 40.0)
    }
}

/// Where everything is.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Geometry {
    pub room: RoomDims,
    /// The main seat (mic point 0).
    pub listener: Point3,
    /// Speaker positions by output channel.
    pub speakers: BTreeMap<usize, Point3>,
}

impl Geometry {
    pub fn distance(&self, channel: usize) -> Option<f64> {
        self.speakers.get(&channel).map(|p| p.dist(&self.listener))
    }

    /// Angle the two speakers span at the seat (horizontal plane), degrees.
    pub fn stereo_angle_deg(&self, left: usize, right: usize) -> Option<f64> {
        let (l, r) = (self.speakers.get(&left)?, self.speakers.get(&right)?);
        let a = (l.x - self.listener.x).atan2(self.listener.y - l.y);
        let b = (r.x - self.listener.x).atan2(self.listener.y - r.y);
        Some((b - a).abs().to_degrees())
    }

    /// Absolute position of a mic point offset (dx to the right, dy toward the back).
    pub fn offset(&self, dx: f64, dy: f64) -> Point3 {
        self.room.clamp(Point3 { x: self.listener.x + dx, y: self.listener.y + dy, z: self.listener.z }, 0.1)
    }
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct Mode {
    pub(crate) n: [u32; 3],
    pub(crate) omega: f64,
    pub(crate) lambda: f64,
    /// Damping constant δₙ, 1/s (the mode's amplitude decays as e^(−δₙ t)).
    pub(crate) delta: f64,
}

/// Share of a room's low-frequency absorption that sits on its boundaries (walls, floor and
/// ceiling flexing, windows, bass traps) rather than in what stands in the volume (upholstery).
/// Below ~150 Hz panel and membrane absorption of the construction dominates in homes; the rest
/// damps every mode alike. A modelling assumption, not a measured constant.
pub const BOUNDARY_ABSORPTION_SHARE: f64 = 0.7;

/// Damping of mode `n` relative to an oblique mode (which decays like the diffuse field, at the
/// room's RT60): 1 for oblique modes, ≈ 0.8–0.95 for tangential and ≈ 0.7–0.85 for axial ones in a living room.
///
/// For absorption spread evenly over the boundaries, first-order perturbation of the rigid-wall
/// modes gives δₙ = (c/2) Σᵢ εᵢ (βᵢ₀ + βᵢ₁) / Lᵢ with εᵢ = 2 if nᵢ > 0 and 1 if nᵢ = 0 (Morse &
/// Ingard, *Theoretical Acoustics*, §9.5): an axial mode only grazes four of the six surfaces.
/// Relative to an oblique mode that is κ = Σ εᵢ/Lᵢ / (2 Σ 1/Lᵢ); the share of the absorption not on
/// the boundaries ([`BOUNDARY_ABSORPTION_SHARE`]) damps every mode alike.
pub fn mode_damping_factor(room: RoomDims, n: [u32; 3]) -> f64 {
    let l = [room.width, room.length, room.height];
    let inv: f64 = l.iter().map(|li| 1.0 / li.max(1e-3)).sum();
    let eps: f64 = (0..3).map(|i| if n[i] > 0 { 2.0 } else { 1.0 } / l[i].max(1e-3)).sum();
    let kappa = eps / (2.0 * inv);
    1.0 - BOUNDARY_ABSORPTION_SHARE * (1.0 - kappa)
}

/// Modal model of a rectangular room.
#[derive(Clone, Debug)]
pub struct ModalModel {
    pub room: RoomDims,
    pub c: f64,
    /// Reverberation time of the diffuse field (and of the oblique modes), s.
    pub rt60_s: f64,
    pub(crate) modes: Vec<Mode>,
}

impl ModalModel {
    /// All modes up to `f_max`, damped for a diffuse-field reverberation time `rt60_s`.
    pub fn new(room: RoomDims, f_max: f64, rt60_s: f64, c: f64) -> Self {
        let delta0 = 6.91 / rt60_s.max(0.05);
        let l = [room.width, room.length, room.height];
        let nmax: Vec<u32> = l.iter().map(|li| (2.0 * f_max * li / c).floor() as u32).collect();
        let mut modes = Vec::new();
        for nx in 0..=nmax[0] {
            for ny in 0..=nmax[1] {
                for nz in 0..=nmax[2] {
                    let n = [nx, ny, nz];
                    let f = c / 2.0
                        * ((nx as f64 / l[0]).powi(2) + (ny as f64 / l[1]).powi(2) + (nz as f64 / l[2]).powi(2)).sqrt();
                    if f > f_max {
                        continue;
                    }
                    let lambda = n.iter().map(|&k| if k == 0 { 1.0 } else { 0.5 }).product();
                    let delta = delta0 * mode_damping_factor(room, n);
                    modes.push(Mode { n, omega: 2.0 * PI * f, lambda, delta });
                }
            }
        }
        Self { room, c, rt60_s, modes }
    }

    pub fn mode_count(&self) -> usize {
        self.modes.len()
    }

    /// Lowest non-zero mode frequencies (Hz), sorted.
    pub fn lowest_modes(&self, n: usize) -> Vec<(f64, [u32; 3])> {
        let mut v: Vec<(f64, [u32; 3])> =
            self.modes.iter().filter(|m| m.omega > 0.0).map(|m| (m.omega / (2.0 * PI), m.n)).collect();
        v.sort_by(|a, b| a.0.total_cmp(&b.0));
        v.truncate(n);
        v
    }

    /// Time mode `n` takes to decay by 60 dB once excited, s (6.91 / δₙ).
    pub fn mode_t60(&self, n: [u32; 3]) -> f64 {
        6.91 / (6.91 / self.rt60_s.max(0.05) * mode_damping_factor(self.room, n))
    }

    /// Mode shapes at `p` (one value per mode).
    pub fn shapes(&self, p: &Point3) -> Vec<f64> {
        let l = [self.room.width, self.room.length, self.room.height];
        let x = [p.x, p.y, p.z];
        // Separable: tabulate cos(k π xᵢ / Lᵢ) per axis.
        let tab: Vec<Vec<f64>> = (0..3)
            .map(|i| {
                let kmax = self.modes.iter().map(|m| m.n[i]).max().unwrap_or(0);
                (0..=kmax).map(|k| (k as f64 * PI * x[i] / l[i]).cos()).collect()
            })
            .collect();
        self.modes.iter().map(|m| tab[0][m.n[0] as usize] * tab[1][m.n[1] as usize] * tab[2][m.n[2] as usize]).collect()
    }

    /// Transfer function at `freqs`, normalised so a free-field source would give 1/r.
    pub fn transfer(&self, src: &[f64], rcv: &[f64], freqs: &[f64]) -> Vec<Complex64> {
        let v = self.room.volume();
        let scale = 4.0 * PI * self.c * self.c / v;
        let weights: Vec<f64> =
            self.modes.iter().zip(src.iter().zip(rcv)).map(|(m, (s, r))| s * r / m.lambda).collect();
        freqs
            .iter()
            .map(|&f| {
                let w = 2.0 * PI * f;
                let mut acc = Complex64::new(0.0, 0.0);
                for (m, &g) in self.modes.iter().zip(&weights) {
                    if g == 0.0 {
                        continue;
                    }
                    acc += g / Complex64::new(m.omega * m.omega - w * w, 2.0 * m.delta * w);
                }
                acc * scale
            })
            .collect()
    }
}

/// Fine grid the model is evaluated on before smoothing (1/48 octave).
fn fine_grid() -> Vec<f64> {
    let n = (48.0 * (330.0f64 / 18.0).log2()).ceil() as usize + 1;
    log_grid(18.0, 330.0, n)
}

/// Smooth a power curve on the log-spaced `fine` grid to 1/`frac` octave on `grid`, dB.
fn smooth_log(fine: &[f64], power: &[f64], grid: &[f64], frac: f64) -> Vec<f64> {
    let k = 2f64.powf(1.0 / (2.0 * frac));
    grid.iter()
        .map(|&f| {
            let (mut s, mut n) = (0.0, 0usize);
            for (ff, p) in fine.iter().zip(power) {
                if *ff >= f / k && *ff <= f * k {
                    s += p;
                    n += 1;
                }
            }
            10.0 * (s / n.max(1) as f64).max(1e-30).log10()
        })
        .collect()
}

/// Local linear regression in log frequency over a window `octaves` wide (for the smooth source
/// corrections). Unlike a moving average it follows slopes without bias, also at the band edges
/// — a speaker's 24 dB/octave roll-off must not leak into the room's fine structure.
fn smooth_db(grid: &[f64], y: &[f64], octaves: f64) -> Vec<f64> {
    grid.iter()
        .map(|&f| {
            let pts: Vec<(f64, f64)> = grid
                .iter()
                .zip(y)
                .map(|(g, v)| ((g / f).log2(), *v))
                .filter(|(x, _)| x.abs() <= octaves / 2.0)
                .collect();
            let n = pts.len().max(1) as f64;
            let mx = pts.iter().map(|p| p.0).sum::<f64>() / n;
            let my = pts.iter().map(|p| p.1).sum::<f64>() / n;
            let sxx: f64 = pts.iter().map(|p| (p.0 - mx).powi(2)).sum();
            let sxy: f64 = pts.iter().map(|p| (p.0 - mx) * (p.1 - my)).sum();
            let b = if sxx > 1e-12 { sxy / sxx } else { 0.0 };
            my - b * mx
        })
        .collect()
}

/// Band of the fit and of the predictions, Hz.
pub const FIT_BAND: (f64, f64) = (25.0, 250.0);

/// The model calibrated to one measurement.
#[derive(Clone, Debug)]
pub struct RoomFit {
    pub geometry: Geometry,
    pub model: ModalModel,
    /// Grid the corrections live on ([`crate::insights::bass_grid`] within [`FIT_BAND`]).
    pub grid: Vec<f64>,
    /// Smooth correction per channel, dB.
    pub corrections: BTreeMap<usize, Vec<f64>>,
    /// RMS of measured − calibrated prediction across channels, dB (how far to trust it).
    pub residual_db: f64,
}

/// Fit RT60 and per-speaker corrections. `measured` holds each channel's 1/6-octave bass curve
/// on `bass_grid` at the main seat.
pub fn fit(geometry: &Geometry, bass_grid: &[f64], measured: &BTreeMap<usize, Vec<f64>>, c: f64) -> Option<RoomFit> {
    if !geometry.room.is_valid() {
        return None;
    }
    let sel: Vec<usize> =
        (0..bass_grid.len()).filter(|&i| bass_grid[i] >= FIT_BAND.0 && bass_grid[i] <= FIT_BAND.1).collect();
    let grid: Vec<f64> = sel.iter().map(|&i| bass_grid[i]).collect();
    let chans: Vec<usize> = measured.keys().copied().filter(|ch| geometry.speakers.contains_key(ch)).collect();
    if chans.is_empty() || grid.len() < 8 {
        return None;
    }
    let fine = fine_grid();
    let mut best: Option<(f64, RoomFit)> = None;
    for rt in [0.2, 0.25, 0.3, 0.35, 0.4, 0.5, 0.6, 0.7, 0.85, 1.0, 1.2] {
        let model = ModalModel::new(geometry.room, 450.0, rt, c);
        let rcv = model.shapes(&geometry.listener);
        let mut corrections = BTreeMap::new();
        let mut err = 0.0;
        let mut count = 0usize;
        for &ch in &chans {
            let src = model.shapes(&geometry.speakers[&ch]);
            let h = model.transfer(&src, &rcv, &fine);
            let pred = smooth_log(&fine, &h.iter().map(|v| v.norm_sqr()).collect::<Vec<_>>(), &grid, 6.0);
            let meas: Vec<f64> = sel.iter().map(|&i| measured[&ch][i]).collect();
            let diff: Vec<f64> = meas.iter().zip(&pred).map(|(m, p)| m - p).collect();
            let corr = smooth_db(&grid, &diff, 0.5);
            for (d, k) in diff.iter().zip(&corr) {
                err += (d - k).powi(2);
                count += 1;
            }
            corrections.insert(ch, corr);
        }
        let rms = (err / count.max(1) as f64).sqrt();
        if best.as_ref().is_none_or(|(e, _)| rms < *e) {
            best = Some((
                rms,
                RoomFit { geometry: geometry.clone(), model, grid: grid.clone(), corrections, residual_db: rms },
            ));
        }
    }
    best.map(|(_, f)| f)
}

/// A member of a predicted sum: which channel (for its correction), where it is, how it plays.
#[derive(Clone, Copy, Debug)]
pub struct PredictMember {
    pub channel: usize,
    pub pos: Point3,
    pub cfg: MemberCfg,
}

impl RoomFit {
    fn correction_lin(&self, ch: usize, f: f64) -> f64 {
        let Some(c) = self.corrections.get(&ch) else { return 1.0 };
        // Linear interpolation in log f, held at the ends.
        let g = &self.grid;
        let db = if f <= g[0] {
            c[0]
        } else if f >= g[g.len() - 1] {
            c[c.len() - 1]
        } else {
            let i = g.partition_point(|x| *x < f).max(1);
            let t = (f / g[i - 1]).ln() / (g[i] / g[i - 1]).ln();
            c[i - 1] + t * (c[i] - c[i - 1])
        };
        crate::db_to_lin(db)
    }

    /// Predicted 1/6-octave curve (dB, on `self.grid`) of the coherent sum of `members`,
    /// power-averaged over `points`.
    pub fn predict(&self, members: &[PredictMember], points: &[Point3]) -> Vec<f64> {
        let fine = fine_grid();
        let srcs: Vec<(Vec<f64>, &PredictMember)> = members.iter().map(|m| (self.model.shapes(&m.pos), m)).collect();
        let mut power = vec![0.0; fine.len()];
        for p in points {
            let rcv = self.model.shapes(p);
            let mut sum = vec![Complex64::new(0.0, 0.0); fine.len()];
            for (src, m) in &srcs {
                let h = self.model.transfer(src, &rcv, &fine);
                for ((acc, v), f) in sum.iter_mut().zip(h).zip(&fine) {
                    *acc += v * self.correction_lin(m.channel, *f) * cfg_factor(&m.cfg, *f);
                }
            }
            for (pw, v) in power.iter_mut().zip(&sum) {
                *pw += v.norm_sqr() / points.len() as f64;
            }
        }
        smooth_log(&fine, &power, &self.grid, 6.0)
    }

    /// Predicted bass roughness (dB) of a sum, over `band`.
    pub fn roughness(&self, members: &[PredictMember], points: &[Point3], plan: EqPlan, band: (f64, f64)) -> f64 {
        let y = self.predict(members, points);
        let (g, v): (Vec<f64>, Vec<f64>) =
            self.grid.iter().zip(&y).filter(|(f, _)| **f >= band.0 && **f <= band.1).map(|(f, v)| (*f, *v)).unzip();
        bass_roughness(&g, &v, plan)
    }
}

fn cfg_factor(cfg: &MemberCfg, f: f64) -> Complex64 {
    let g = crate::db_to_lin(cfg.gain_db) * if cfg.invert { -1.0 } else { 1.0 };
    let x = match cfg.xover {
        Xover::None => Complex64::new(1.0, 0.0),
        x => x.response(f),
    };
    x * Complex64::from_polar(g, -2.0 * PI * f * cfg.delay_ms * 1e-3)
}

/// A predicted map of bass roughness for moving one speaker (and, optionally, its mirror
/// partner symmetrically about the seat) around the room.
#[derive(Clone, Debug)]
pub struct BassMap {
    pub nx: usize,
    pub ny: usize,
    /// Cell centres, m.
    pub xs: Vec<f64>,
    pub ys: Vec<f64>,
    /// Predicted roughness per cell (row-major, y rows), dB; NaN where not allowed.
    pub rough_db: Vec<f64>,
    pub channel: usize,
    pub mirror: Option<usize>,
    pub current: Point3,
    pub current_db: f64,
    /// Best cell near the current position (within `NEAR_M`).
    pub suggestion: Option<Suggestion>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Suggestion {
    pub to: Point3,
    pub predicted_db: f64,
    /// Movement toward the right wall (+) / left wall (−), m.
    pub dx_m: f64,
    /// Movement toward the back (+) / front wall (−), m.
    pub dy_m: f64,
}

/// Radius of a "next move" suggestion, m.
pub const NEAR_M: f64 = 0.6;

/// Request for [`bass_map`].
#[derive(Clone, Debug)]
pub struct MapRequest<'a> {
    /// All members of the bass sum with their current positions and settings.
    pub members: &'a [PredictMember],
    /// Index into `members` of the speaker to move.
    pub moving: usize,
    /// Index into `members` of its mirror partner, moved symmetrically about the seat.
    pub mirror: Option<usize>,
    /// Mic points (listening area).
    pub points: &'a [Point3],
    pub plan: EqPlan,
    pub band: (f64, f64),
    /// Cells per metre.
    pub resolution: f64,
    /// Main speakers stay in front of the seat (y ≤ seat − 0.8 m).
    pub front_only: bool,
}

/// Predict the bass roughness for every cell of the room.
pub fn bass_map(fit: &RoomFit, req: &MapRequest) -> BassMap {
    let room = fit.geometry.room;
    let seat = fit.geometry.listener;
    let nx = ((room.width * req.resolution).round() as usize).clamp(8, 80);
    let ny = ((room.length * req.resolution).round() as usize).clamp(8, 80);
    let xs: Vec<f64> = (0..nx).map(|i| (i as f64 + 0.5) * room.width / nx as f64).collect();
    let ys: Vec<f64> = (0..ny).map(|j| (j as f64 + 0.5) * room.length / ny as f64).collect();
    let current = req.members[req.moving].pos;
    let mirror_pos = |p: Point3| Point3 { x: 2.0 * seat.x - p.x, ..p };
    let eval = |p: Point3| -> f64 {
        let mut m = req.members.to_vec();
        m[req.moving].pos = p;
        if let Some(k) = req.mirror {
            m[k].pos = room.clamp(mirror_pos(p), 0.1);
        }
        fit.roughness(&m, req.points, req.plan, req.band)
    };
    let current_db = fit.roughness(req.members, req.points, req.plan, req.band);
    let mut rough_db = Vec::with_capacity(nx * ny);
    for &y in &ys {
        for &x in &xs {
            let p = Point3 { x, y, z: current.z };
            let allowed = p.dist(&Point3 { z: current.z, ..seat }) > 0.7
                && (!req.front_only || y <= seat.y - 0.8)
                && req.mirror.is_none_or(|_| (x - seat.x).abs() > 0.3)
                && x > 0.1
                && y > 0.1;
            rough_db.push(if allowed { eval(p) } else { f64::NAN });
        }
    }
    let mut suggestion: Option<Suggestion> = None;
    for (j, &y) in ys.iter().enumerate() {
        for (i, &x) in xs.iter().enumerate() {
            let v = rough_db[j * nx + i];
            let d = ((x - current.x).powi(2) + (y - current.y).powi(2)).sqrt();
            if v.is_finite() && d <= NEAR_M && suggestion.is_none_or(|s| v < s.predicted_db) {
                suggestion = Some(Suggestion {
                    to: Point3 { x, y, z: current.z },
                    predicted_db: v,
                    dx_m: x - current.x,
                    dy_m: y - current.y,
                });
            }
        }
    }
    let suggestion = suggestion.filter(|s| s.predicted_db < current_db - 0.4);
    BassMap {
        nx,
        ny,
        xs,
        ys,
        rough_db,
        channel: req.members[req.moving].channel,
        mirror: req.mirror.map(|k| req.members[k].channel),
        current,
        current_db,
        suggestion,
    }
}

/// "30 cm toward the front wall and 10 cm toward the left wall".
pub fn describe_move(dx_m: f64, dy_m: f64) -> String {
    let mut parts = Vec::new();
    let cm = |v: f64| (v.abs() * 100.0 / 5.0).round() * 5.0;
    if cm(dy_m) >= 5.0 {
        parts.push(format!(
            "{:.0} cm {}",
            cm(dy_m),
            if dy_m < 0.0 { "toward the front wall" } else { "away from the front wall" }
        ));
    }
    if cm(dx_m) >= 5.0 {
        parts.push(format!(
            "{:.0} cm {}",
            cm(dx_m),
            if dx_m < 0.0 { "toward the left wall" } else { "toward the right wall" }
        ));
    }
    if parts.is_empty() {
        "stay where it is".to_string()
    } else {
        parts.join(" and ")
    }
}

/// Speed of sound in air at `celsius`, m/s (331.3·√(1 + T/273.15)).
pub fn speed_of_sound(celsius: f64) -> f64 {
    if !celsius.is_finite() {
        return SPEED_OF_SOUND;
    }
    331.3 * (1.0 + celsius.clamp(-20.0, 50.0) / 273.15).sqrt()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn room() -> RoomDims {
        RoomDims { width: 4.0, length: 5.0, height: 2.5 }
    }

    #[test]
    fn modes_of_a_box() {
        let m = ModalModel::new(room(), 120.0, 0.4, 343.0);
        let low = m.lowest_modes(3);
        // Axial length, width, (length 2nd) modes: c/2L.
        assert!((low[0].0 - 343.0 / 10.0).abs() < 1e-9 && low[0].1 == [0, 1, 0]);
        assert!((low[1].0 - 343.0 / 8.0).abs() < 1e-9 && low[1].1 == [1, 0, 0]);
    }

    #[test]
    fn axial_modes_ring_longer_than_oblique_ones() {
        // A cube with all its absorption on the walls: κ = 4/6 (axial), 5/6 (tangential), 1.
        let cube = RoomDims { width: 4.0, length: 4.0, height: 4.0 };
        let k = |n| 1.0 - (1.0 - mode_damping_factor(cube, n)) / BOUNDARY_ABSORPTION_SHARE;
        assert!((k([1, 0, 0]) - 4.0 / 6.0).abs() < 1e-12);
        assert!((k([1, 1, 0]) - 5.0 / 6.0).abs() < 1e-12);
        assert!((k([1, 2, 1]) - 1.0).abs() < 1e-12);
        let m = ModalModel::new(room(), 120.0, 0.4, 343.0);
        assert!((m.mode_t60([1, 1, 1]) - 0.4).abs() < 1e-9);
        let axial = m.mode_t60([0, 1, 0]);
        assert!(axial > 0.5 && axial < 0.6, "{axial}");
        assert!(m.mode_t60([1, 1, 0]) > 0.4 && m.mode_t60([1, 1, 0]) < axial);
        // The model uses those decays: the length mode's peak is sharper than with uniform damping.
        let f0 = 343.0 / 10.0;
        let freqs: Vec<f64> = (0..400).map(|i| f0 * (0.85 + 0.3 * i as f64 / 399.0)).collect();
        let (s, r) = (Point3::new(0.3, 0.3, 0.3), Point3::new(3.7, 4.7, 2.2));
        let h = m.transfer(&m.shapes(&s), &m.shapes(&r), &freqs);
        let peak = h.iter().map(|v| v.norm()).fold(0.0, f64::max);
        let uniform = {
            let mut u = m.clone();
            u.modes.iter_mut().for_each(|md| md.delta = 6.91 / 0.4);
            u.transfer(&u.shapes(&s), &u.shapes(&r), &freqs).iter().map(|v| v.norm()).fold(0.0, f64::max)
        };
        assert!(peak > uniform * 1.15, "{peak} vs {uniform}");
    }

    #[test]
    fn symmetric_pair_cancels_odd_width_modes() {
        // Two speakers mirrored about the room's centre line, mic on the centre line: the first
        // width mode (1,0,0) is antisymmetric, so their sum has no peak there; one alone does.
        let r = room();
        let m = ModalModel::new(r, 300.0, 0.6, 343.0);
        let seat = Point3::new(2.0, 3.5, 1.1);
        let l = Point3::new(1.0, 1.0, 1.0);
        let rr = Point3::new(3.0, 1.0, 1.0);
        let f = [343.0 / 8.0];
        let rcv = m.shapes(&seat);
        let one = m.transfer(&m.shapes(&l), &rcv, &f)[0];
        let two = m.transfer(&m.shapes(&rr), &rcv, &f)[0];
        // On the centre line the (1,0,0) shape is 0 at the mic already; move the mic off-centre.
        let seat2 = Point3::new(1.3, 3.5, 1.1);
        let rcv2 = m.shapes(&seat2);
        let a = m.transfer(&m.shapes(&l), &rcv2, &f)[0];
        let b = m.transfer(&m.shapes(&rr), &rcv2, &f)[0];
        // The antisymmetric mode's contributions are equal and opposite.
        let mode_only = |p: &Point3, q: &Point3| (PI * p.x / r.width).cos() * (PI * q.x / r.width).cos();
        assert!((mode_only(&l, &seat2) + mode_only(&rr, &seat2)).abs() < 1e-12);
        assert!((a + b).norm() < a.norm().max(b.norm()), "{a} {b}");
        assert!(one.norm().is_finite() && two.norm().is_finite());
    }

    #[test]
    fn far_field_level_is_near_one_over_r_above_the_modes() {
        // Well damped, at ~200 Hz the modal sum's power averaged over a band should be within a
        // few dB of the direct sound plus the diffuse field, not wildly off: a scale check.
        let r = RoomDims { width: 5.0, length: 6.0, height: 2.6 };
        let m = ModalModel::new(r, 700.0, 0.4, 343.0);
        let src = Point3::new(1.5, 1.0, 1.0);
        let rcv = Point3::new(2.5, 3.5, 1.1);
        let freqs = log_grid(150.0, 250.0, 200);
        let h = m.transfer(&m.shapes(&src), &m.shapes(&rcv), &freqs);
        let p = h.iter().map(|v| v.norm_sqr()).sum::<f64>() / h.len() as f64;
        let direct = 1.0 / src.dist(&rcv).powi(2);
        // Reverberant field (omni, Sabine): 16π / (S·α / (1 − α)) on this normalisation.
        let alpha = 0.161 * r.volume() / (r.surface() * 0.4);
        let rev = 16.0 * PI * (1.0 - alpha) / (r.surface() * alpha);
        // One source/receiver pair varies by a few dB around the statistical mean (and the
        // truncated sum runs ~3 dB low on average), so this only guards the scale.
        let ratio_db = 10.0 * (p / (direct + rev)).log10();
        assert!(ratio_db.abs() < 7.0, "{ratio_db}");
    }

    #[test]
    fn fit_recovers_its_own_model_and_maps() {
        let r = RoomDims { width: 4.2, length: 5.5, height: 2.5 };
        let mut speakers = BTreeMap::new();
        speakers.insert(0, Point3::new(1.1, 1.0, 1.0));
        speakers.insert(1, Point3::new(3.1, 1.0, 1.0));
        let geom = Geometry { room: r, listener: Point3::new(2.1, 3.4, 1.1), speakers };
        let truth = ModalModel::new(r, 450.0, 0.5, 343.0);
        let bg = crate::insights::bass_grid();
        let fine = fine_grid();
        let rcv = truth.shapes(&geom.listener);
        let measured: BTreeMap<usize, Vec<f64>> = geom
            .speakers
            .iter()
            .map(|(ch, p)| {
                let h = truth.transfer(&truth.shapes(p), &rcv, &fine);
                // A sealed speaker roll-off as the "source" part the fit must absorb.
                let pw: Vec<f64> =
                    h.iter().zip(&fine).map(|(v, f)| v.norm_sqr() / (1.0 + (45.0 / f).powi(4))).collect();
                (*ch, smooth_log(&fine, &pw, &bg, 6.0))
            })
            .collect();
        let fit = fit(&geom, &bg, &measured, 343.0).unwrap();
        assert!((fit.model.rt60_s - 0.5).abs() < 0.11, "{}", fit.model.rt60_s);
        assert!(fit.residual_db < 1.0, "{}", fit.residual_db);
        let members: Vec<PredictMember> = geom
            .speakers
            .iter()
            .map(|(ch, p)| PredictMember { channel: *ch, pos: *p, cfg: MemberCfg::default() })
            .collect();
        let points = [geom.listener];
        let req = MapRequest {
            members: &members,
            moving: 0,
            mirror: Some(1),
            points: &points,
            plan: EqPlan::None,
            band: (35.0, 200.0),
            resolution: 4.0,
            front_only: true,
        };
        let map = bass_map(&fit, &req);
        assert_eq!(map.rough_db.len(), map.nx * map.ny);
        assert!(map.rough_db.iter().any(|v| v.is_finite()));
        assert!(map.rough_db.iter().any(|v| v.is_nan()));
        if let Some(s) = map.suggestion {
            assert!(s.predicted_db < map.current_db);
            assert!((s.dx_m.powi(2) + s.dy_m.powi(2)).sqrt() <= NEAR_M + 1e-9);
        }
        assert_eq!(geom.stereo_angle_deg(0, 1).map(|a| a.round()), Some(45.0));
        assert_eq!(describe_move(-0.3, 0.1), "10 cm away from the front wall and 30 cm toward the left wall");
        assert!((speed_of_sound(20.0) - 343.2).abs() < 0.2);
    }
}
