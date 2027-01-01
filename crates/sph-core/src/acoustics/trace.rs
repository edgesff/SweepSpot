//! Image-source first reflections, stochastic ray tracing, and per-speaker acoustic simulation.

use super::report::tips;
use super::scene::{safe_room, wall_from_side};
use super::*;
use crate::planner::{speaker_axis_3d, AimFrame, Layout, PlannedSpeaker};
use crate::rng::Rng;
use crate::sim::directivity;
use std::f64::consts::PI;
use std::sync::atomic::{AtomicBool, Ordering};

/// Directivity power gain per band at `theta` off axis.
pub(super) fn dir_power(theta: f64) -> Bands {
    BANDS_HZ.map(|f| directivity(f, theta).powi(2))
}

/// Fibonacci-sphere directions, rotated about z by `phase` (even coverage, no clumps).
pub(super) fn sphere_dirs(n: usize, phase: f64) -> Vec<V3> {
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
pub(super) fn dir_mean() -> Bands {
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

/// Least-squares slope of `ys` against `xs`.
fn slope_min(xs: &[f64], ys: &[f64], min_pts: usize) -> Option<f64> {
    let n = xs.len() as f64;
    if xs.len() < min_pts {
        return None;
    }
    let (mx, my) = (xs.iter().sum::<f64>() / n, ys.iter().sum::<f64>() / n);
    let sxx: f64 = xs.iter().map(|x| (x - mx).powi(2)).sum();
    let sxy: f64 = xs.iter().zip(ys).map(|(x, y)| (x - mx) * (y - my)).sum();
    (sxx > 1e-15).then_some(sxy / sxx)
}

/// Bin-width-invariant Early Decay Time from the linearly interpolated −10 dB Schroeder crossing.
/// Smoothly blends near-field extreme DRR (> +9.55 dB) instead of collapsing discontinuously to 0.01 s.
fn edt_from_schroeder(sch_db: &[f64]) -> Option<f64> {
    if sch_db.len() < 2 {
        return None;
    }
    let idx = sch_db.iter().enumerate().skip(1).find(|(_, &v)| v <= -10.0).map(|(i, _)| i)?;
    if idx == 1 {
        // Direct energy exceeds 90% of total (DRR >= +9.55 dB): map excess smoothly down to 0.02 s
        // using a 1-octave (~3 ms) physical direct-pulse width so EDT stays continuous and bin-invariant.
        let frac = (-10.0 / sch_db[1].min(-10.0001)).clamp(0.0, 1.0);
        return Some((6.0 * 0.003 * frac).max(0.01));
    }
    let (y0, y1) = (sch_db[idx - 1], sch_db[idx]);
    let frac = if (y1 - y0).abs() > 1e-9 { ((-10.0 - y0) / (y1 - y0)).clamp(0.0, 1.0) } else { 0.0 };
    Some(6.0 * ((idx - 1) as f64 + frac) * BIN_S)
}

/// Decay time from the Schroeder curve `sch_db` (0 dB at index 0, 1 ms bins), fitted between
/// `top` and `bottom` dB and extrapolated to −60 dB, s.
fn decay_time_min(sch_db: &[f64], top: f64, bottom: f64, min_pts: usize) -> Option<f64> {
    let start = sch_db.iter().position(|&v| v <= top)?;
    let end = sch_db.iter().position(|&v| v <= bottom)?;
    if end <= start {
        return None;
    }
    let (xs, ys): (Vec<f64>, Vec<f64>) =
        (start..=end).map(|i| (i as f64 * BIN_S, sch_db[i])).filter(|(_, y)| y.is_finite()).unzip();
    let s = slope_min(&xs, &ys, min_pts)?;
    (s < -1e-6).then_some(-60.0 / s)
}

pub(super) fn db(v: f64) -> f64 {
    10.0 * v.max(1e-30).log10()
}

#[cfg(test)]
thread_local! {
    /// Rays [`trace`] stopped on this thread because they met no surface (for tests).
    pub(super) static RAYS_LOST: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// Where each ray [`trace`] followed on this thread ended: its number of reflections and
    /// the distance it travelled, m (for tests).
    pub(super) static RAY_ENDS: std::cell::RefCell<Vec<(u32, f64)>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// One path per ray for all the bands, although each band scatters a share of its own.
///
/// `0` holds, per band, how much more often a ray whose scattering followed that band's values
/// alone would have taken the path so far than this ray would: what the band's energy counts by.
/// The mean over the bands is 1 along the whole path, so no band ever counts more than [`NB`]
/// times. (Weights from a chance that did not look at the path so far would multiply from
/// bounce to bounce without a limit, and the late decay would get noisy.)
///
/// That a random number decides between a mirrored and a scattered direction is a known method
/// (T. J. Cox, P. D'Antonio, *Acoustic Absorbers and Diffusers*, 2nd ed., 2009, p. 409). The weights are our own, not from
/// the literature: on average each band keeps exactly the share its value says.
#[derive(Clone, Copy, Debug)]
pub(super) struct PathWeights(pub(super) Bands);

impl PathWeights {
    pub(super) fn new() -> Self {
        Self(flat(1.0))
    }

    /// The chance that the ray is scattered at a surface with `scattering`: the mean of the
    /// bands' values, each counted by its weight. A surface with one value for every band has
    /// exactly that chance.
    pub(super) fn chance(&self, scattering: &Bands) -> f64 {
        if scattering.iter().all(|&s| s == scattering[0]) {
            return scattering[0];
        }
        let (sum, total) = scattering.iter().zip(&self.0).fold((0.0, 0.0), |(s, t), (&v, &w)| (s + v * w, t + w));
        sum / total
    }

    /// The ray was scattered (or not) at that surface, where the chance of it was `p`: the factor
    /// for each band's energy, exactly 1 where every band has the same value.
    pub(super) fn step(&mut self, scattering: &Bands, p: f64, scattered: bool) -> Bands {
        let factor = scattering.map(|s| if scattered { s / p } else { (1.0 - s) / (1.0 - p) });
        for (w, f) in self.0.iter_mut().zip(&factor) {
            *w *= f;
        }
        factor
    }
}

/// Ray-trace one source: the reflected energy reaching the receiver, per 1 ms bin and band, in
/// intensity per unit source power (so the direct sound is g/(4πd²)).
///
/// Each ray draws from a random stream of its own ([`Rng::stream`]): a ray whose path changes,
/// because a surface it meets scatters more or less, leaves every other ray as it was. With one
/// stream for all rays, the first changed decision moved every later ray, and results changed
/// by as much as with another seed even in bands whose absorption was the same.
#[allow(clippy::too_many_arguments)]
pub(super) fn trace(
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
    let air_frac = super::obb::receiver_air_fraction(&scene.shape, &scene.obstacles, rcv, RECEIVER_R);
    let v_rcv = 4.0 / 3.0 * PI * RECEIVER_R.powi(3) * air_frac;
    let r2 = RECEIVER_R * RECEIVER_R;
    let dirs = sphere_dirs(rays, Rng::new(seed).range(0.0, 2.0 * PI));
    for (i, &d0) in dirs.iter().enumerate() {
        let mut rng = Rng::stream(seed, i as u64);
        if i % 256 == 0 && cancel.load(Ordering::Relaxed) {
            return None;
        }
        let g = dir_power(dot(d0, axis).clamp(-1.0, 1.0).acos());
        let mut e = [0.0; NB];
        for b in 0..NB {
            e[b] = g[b] / norm_g[b] / rays as f64;
        }
        const MAX_BOUNCE_ORDER: u32 = 2_000;
        let e0 = e;
        let (mut pos, mut dir, mut travelled, mut order) = (src, d0, 0.0, 0u32);
        let mut weights = PathWeights::new();
        loop {
            if order >= MAX_BOUNCE_ORDER {
                break;
            }
            if (order & 63) == 63 && cancel.load(Ordering::Relaxed) {
                return None;
            }
            let (t, normal, mat) = scene.hit(pos, dir);
            if !t.is_finite() || t <= 0.0 {
                #[cfg(test)]
                RAYS_LOST.with(|n| n.set(n.get() + 1));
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
            let p = weights.chance(&mat.scattering);
            let scattered = rng.uniform() < p;
            for (e, f) in e.iter_mut().zip(weights.step(&mat.scattering, p, scattered)) {
                *e *= f;
            }
            if scattered {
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
        #[cfg(test)]
        RAY_ENDS.with(|ends| ends.borrow_mut().push((order, travelled)));
    }
    Some(hist)
}

/// Image-source reflections of order one off every surface, visible from both ends.
#[allow(clippy::too_many_arguments)]
pub(super) fn first_reflections(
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
    let emit = |surface: Surface, mat: &Material, image: V3, p: V3| {
        let skip = match surface {
            Surface::Object { index, .. } => Some(index),
            _ => None,
        };
        if scene.blocked(s, p, skip).is_some()
            || scene.blocked(p, r, skip).is_some()
            || scene.wall_blocked(s, p)
            || scene.wall_blocked(p, r)
            || scene.header_blocked(s, p)
            || scene.header_blocked(p, r)
        {
            return None;
        }
        let path = dist(image, r);
        let g = dir_power(dot(unit3(sub(p, s)), axis).clamp(-1.0, 1.0).acos());
        let mut level = [0.0; NB];
        for b in 0..NB {
            let i = g[b] / norm_g[b] / (4.0 * PI * path * path)
                * (1.0 - mat.alpha[b])
                * (1.0 - mat.scattering[b])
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
        if scene.shape.contains_xy(p[0], p[1]) {
            let mat = scene.floor_material(p[0], p[1]);
            if let Some(refl) = emit(Surface::Floor, mat, image, p) {
                out.push(refl);
            }
        }
    }
    // 2. Ceiling facets (flat, slanted, gable slopes, or 5-plane double gable).
    for &pl in &scene.ceiling_planes {
        if pl.signed_dist(s) <= 1e-6 || pl.signed_dist(r) <= 1e-6 {
            continue;
        }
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
        if !scene.shape.on_ceiling(&scene.ceiling_planes, p) {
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
        if !seg.covers(p[0], p[1], 1e-5) || p[2] < -1e-5 || p[2] > scene.shape.ceiling_height_at(p[0], p[1]) + 1e-5 {
            continue;
        }
        let surface = if seg.bay { Surface::Bay } else { Surface::Wall(wall_from_side(seg.side)) };
        let mat = scene.wall_material(seg, p);
        if let Some(refl) = emit(surface, mat, image, p) {
            out.push(refl);
        }
    }
    // The faces above bay openings (part of the ceiling).
    for &(seg, h) in &scene.headers {
        if seg.signed_dist(s[0], s[1]) > 1e-6 && seg.signed_dist(r[0], r[1]) > 1e-6 {
            let pl = seg.to_plane();
            let image = pl.reflect_point(s);
            let denom = dot(pl.normal, sub(r, image));
            if denom.abs() >= 1e-9 {
                let t = -pl.signed_dist(image) / denom;
                let p = lerp3(image, r, t);
                if (0.0..=1.0).contains(&t)
                    && seg.covers(p[0], p[1], 1e-5)
                    && p[2] >= h - 1e-5
                    && p[2] <= scene.shape.ceiling_height_at(p[0], p[1]) + 1e-5
                {
                    if let Some(refl) = emit(Surface::Ceiling, &CEILING, image, p) {
                        out.push(refl);
                    }
                }
            }
        }
    }
    // Every outer face of every piece of furniture.
    for ob in &scene.obstacles {
        // An open doorway reflects nothing.
        if ob.mat.name == OPEN_DOORWAY.name {
            continue;
        }
        for ax in 0..3 {
            for high in [false, true] {
                if ax == 2 && !high && ob.lo[2] < 0.01 {
                    continue; // standing on the floor
                }
                let Some((image, p)) = obb::obb_face_bounce(s, r, ob.lo, ob.hi, ob.yaw_rad, ax, high) else { continue };
                let surface = Surface::Object { index: ob.object, top: ax == 2 && high };
                if let Some(refl) = emit(surface, &ob.mat, image, p) {
                    out.push(refl);
                }
            }
        }
    }
    out.sort_by(|a, b| a.delay_ms.total_cmp(&b.delay_ms));
    out
}

/// Energy of the direct sound per band after `d_arr` m, at the angle `theta` off the speaker's axis.
fn direct_sound(theta: f64, d_arr: f64, shadow_db: &Bands, norm_g: &Bands) -> Bands {
    let g = dir_power(theta);
    std::array::from_fn(|b| {
        g[b] / norm_g[b] / (4.0 * PI * d_arr * d_arr) * (-AIR_M[b] * d_arr).exp() * 10f64.powf(-shadow_db[b] / 10.0)
    })
}

/// The first reflections of every main speaker at each of `points`, as [`simulate`] finds them
/// for the seat, without tracing any rays. Disabled speakers do not play.
pub(crate) fn first_reflections_at(layout: &Layout, points: &[Point3]) -> Vec<Vec<EarlyReflection>> {
    static NORM_G: std::sync::OnceLock<Bands> = std::sync::OnceLock::new();
    let norm_g = NORM_G.get_or_init(dir_mean);
    let scene = Scene::new(layout);
    let room = scene.dims;
    let frame = layout.aim_frame();
    let mains: Vec<(usize, PlannedSpeaker)> = (layout.speakers.iter().enumerate())
        .filter(|(_, sp)| !sp.role.is_sub() && !sp.disabled)
        .map(|(i, sp)| (i, PlannedSpeaker { pos: room.clamp(sp.pos, 0.02), ..*sp }))
        .collect();
    let at = |point: &Point3| {
        let seat = p3(room.clamp(*point, 0.05));
        let of_speaker = |&(idx, ref sp): &(usize, PlannedSpeaker)| {
            let s = p3(sp.pos);
            let mut scene = scene.clone();
            scene.make_room_for(s);
            scene.make_room_for(seat);
            // Every main speaker aims as it does at the seat of the layout.
            let ax = speaker_axis_3d(room, room.clamp(layout.seat, 0.05), frame, sp);
            let axis = [ax.0, ax.1, ax.2];
            let theta = dot(unit3(sub(seat, s)), axis).clamp(-1.0, 1.0).acos();
            let d_arr = dist(s, seat).max(0.05) + wall_detour_m(room, s, seat).unwrap_or(0.0);
            let (shadow_db, _) = scene.shadow(s, seat);
            let direct = direct_sound(theta, d_arr, &shadow_db, norm_g);
            first_reflections(&scene, idx, s, axis, seat, d_arr, &direct, norm_g)
        };
        mains.iter().flat_map(of_speaker).collect()
    };
    points.iter().map(at).collect()
}

/// One speaker at the seat.
#[allow(clippy::too_many_arguments)]
fn simulate_speaker(
    scene: &Scene,
    idx: usize,
    sp: &PlannedSpeaker,
    seat: V3,
    frame: AimFrame,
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
    let ax = speaker_axis_3d(scene.dims, to_point(seat), frame, sp);
    let axis = [ax.0, ax.1, ax.2];
    let to_seat = unit3(sub(seat, s));
    let direct_theta = dot(to_seat, axis).clamp(-1.0, 1.0).acos();
    let wall_detour = wall_detour_m(scene.dims, s, seat);
    let wall_blocked = wall_detour.is_some();
    // Physical arrival distance (around an inner corner when wall-blocked, never through the wall).
    let d_arr = d + wall_detour.unwrap_or(0.0);
    let (shadow_db, blocked_obs) = scene.shadow(s, seat);
    let direct = direct_sound(direct_theta, d_arr, &shadow_db, norm_g);
    let mut blocked_by: Vec<usize> = Vec::with_capacity(blocked_obs.len());
    let mut clear_below_m: Vec<f64> = Vec::with_capacity(blocked_obs.len());
    for &obs_idx in &blocked_obs {
        if let Some(ob) = scene.obstacle_at(obs_idx) {
            let clr = obb::clip_2d_obb(s, seat, ob.lo, ob.hi, ob.yaw_rad)
                .map(|(u0, u1)| lerp3(s, seat, u0)[2].min(lerp3(s, seat, u1)[2]))
                .unwrap_or(0.0)
                - 0.05;
            if let Some(pos) = blocked_by.iter().position(|&k| k == ob.object) {
                clear_below_m[pos] = clear_below_m[pos].min(clr);
            } else {
                blocked_by.push(ob.object);
                clear_below_m.push(clr);
            }
        }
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
        let tot_e: f64 = total.iter().sum();
        let tail_w = (total.len() / 10).max(1);
        let late_e: f64 = total[total.len() - tail_w..].iter().sum();
        if total.len() > 20 && late_e > 1e-4 * tot_e {
            let quarter = (total.len() / 4).max(4);
            let e_early: f64 = total[total.len() - 2 * quarter..total.len() - quarter].iter().sum();
            let e_late: f64 = total[total.len() - quarter..].iter().sum();
            if e_late > 0.0 && e_early > e_late * 1.05 {
                let dt = quarter as f64 * BIN_S;
                let tau = (dt / (e_early / e_late).ln()).clamp(0.02, 5.0);
                acc = (e_late / quarter as f64) * (tau / BIN_S);
            }
        }
        for i in (0..total.len()).rev() {
            acc += total[i];
            sch[i] = acc;
        }
        let sch_db: Vec<f64> = sch.iter().map(|v| db(v / sch[0].max(1e-30))).collect();
        rt60[b] = decay_time_min(&sch_db, -5.0, -25.0, 4).unwrap_or(fallback_rt[b]).clamp(0.05, 10.0);
        // ISO 3382-1 EDT from linearly interpolated -10 dB crossing (bin-width invariant).
        edt[b] = edt_from_schroeder(&sch_db).unwrap_or(rt60[b]).clamp(0.01, 10.0);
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
    let t_max = (2.5 * eyring.iter().copied().fold(0.0, f64::max)).clamp(0.5, 12.0);
    let norm_g = dir_mean();
    let frame = layout.aim_frame();
    let mains: Vec<(usize, PlannedSpeaker)> = layout
        .speakers
        .iter()
        .enumerate()
        .filter(|(_, sp)| sp.is_active_main())
        .map(|(i, sp)| (i, PlannedSpeaker { pos: room.clamp(sp.pos, 0.02), ..*sp }))
        .collect();
    let threads = crate::threads::sim_worker_count(mains.len().min(8));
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
                    crate::threads::lower_current_thread_priority();
                    chunk
                        .iter()
                        .map(|(i, sp)| {
                            simulate_speaker(scene, *i, sp, seat, frame, opts, t_max, norm_g, eyring, cancel)
                        })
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
