//! Heatmap dispatch, room/obstacle placement mask, and fast separable seat heatmaps.

use super::*;
use crate::room::{Point3, RoomDims, WallSegment};
use std::sync::atomic::{AtomicBool, Ordering};

/// Compute a heatmap at `cells_per_m` resolution (clamped so neither side exceeds 96 cells).
/// Returns `None` if `cancel` was set meanwhile.
pub fn heatmap(layout: &Layout, kind: MapKind, cells_per_m: f64, cancel: &AtomicBool) -> Option<Heatmap> {
    heatmap_at_z(layout, kind, None, cells_per_m, cancel)
}

/// Like [`heatmap`], but evaluates horizontal `Seat`, `Frequency`, and `Clarity` cutting planes
/// at an explicit `slice_z` height (m) without mutating the physical seat position or clamping
/// upper slices to the seat's eave ceiling height.
pub fn heatmap_at_z(
    layout: &Layout,
    kind: MapKind,
    slice_z: Option<f64>,
    cells_per_m: f64,
    cancel: &AtomicBool,
) -> Option<Heatmap> {
    if cancel.load(Ordering::Relaxed) {
        return None;
    }
    let room = safe_room(layout.room);
    let res = if cells_per_m.is_finite() && cells_per_m > 0.0 { cells_per_m } else { 4.0 };
    let nx = ((room.width * res).round() as usize).clamp(4, 96);
    let ny = ((room.length * res).round() as usize).clamp(4, 96);
    let xs: Vec<f64> = (0..nx).map(|i| (i as f64 + 0.5) * room.width / nx as f64).collect();
    let ys: Vec<f64> = (0..ny).map(|j| (j as f64 + 0.5) * room.length / ny as f64).collect();

    match kind {
        MapKind::Seat => heatmap_seat(layout, room, slice_z, &xs, &ys, cancel),
        MapKind::Speaker { index, mirror } => heatmap_speaker(layout, room, index, mirror, &xs, &ys, cancel),
        MapKind::Frequency { hz } => heatmap_frequency(layout, room, hz, slice_z, &xs, &ys, cancel),
        MapKind::Clarity => {
            let (values, at_seat) = crate::acoustics::clarity_map_at_z(layout, slice_z, &xs, &ys, cancel)?;
            Some(Heatmap { kind, nx, ny, values, phase: None, best: None, current: Some(at_seat) })
        }
    }
}

/// Where the seat (Seat map) or the speaker (Speaker map) can really go, in closed form: clear
/// of the walls, of the speakers / the seat, and for a mirrored pair off the centre line with
/// the partner inside the room. The map scores everywhere; this only keeps the "best spot" out
/// of places nobody can put it.
#[derive(Clone, Debug, PartialEq)]
pub struct MapMask {
    pub room: RoomDims,
    /// Allowed only this far from every wall, m.
    pub wall_gap_m: f64,
    /// Not allowed within `r` of `(x, y)`: (x, y, r), m.
    pub keep_out: Vec<(f64, f64, f64)>,
    /// Speaker maps with a mirrored partner: (seat, axis). The spot must be 30 cm off the axis
    /// and its mirror image must be in the room too.
    mirror: Option<(Point3, Dir)>,
    /// Blocking objects, kept this far from (`object_gap_m`).
    pub objects: Vec<RoomObject>,
    pub object_gap_m: f64,
    /// Height of the item being placed (to exclude spots where a sloped ceiling is too low), m.
    pub item_z: f64,
    /// Height of the mirrored partner (for speaker maps with `mirror: true`), m.
    pub mirror_z: f64,
    /// Placed speaker prototype (for exact cabinet wall/roof footprint), if this is a speaker map.
    speaker: Option<PlannedSpeaker>,
    /// Mirrored partner prototype (for speaker maps with `mirror: true`).
    mirror_speaker: Option<PlannedSpeaker>,
    /// What the speakers' directions are worked out from.
    frame: AimFrame,
    /// Seat position, used to orient main speaker cabinets away from the listener for roof clearance.
    seat_pos: Point3,
    pub kind: MapKind,
    /// `room.wall_segments()`, worked out once.
    walls: Vec<WallSegment>,
}

impl MapMask {
    /// The mask for `heatmap(layout, kind, …)`; `None` for frequency maps (no best spot).
    pub fn new(layout: &Layout, kind: MapKind) -> Option<Self> {
        let room = safe_room(layout.room);
        let frame = layout.aim_frame();
        match kind {
            MapKind::Seat => Some(Self {
                room,
                wall_gap_m: 0.3,
                keep_out: layout
                    .speakers
                    .iter()
                    .filter(|sp| !sp.disabled)
                    .map(|sp| (sp.pos.x, sp.pos.y, 0.6))
                    .collect(),
                mirror: None,
                objects: layout
                    .objects
                    .iter()
                    .copied()
                    .filter(|o| o.blocks_seat_for_in(room, layout.seat.z, layout.seat_style))
                    .map(|o| crate::mounting::occupied(room, &o))
                    .collect(),
                object_gap_m: OBJECT_SEAT_GAP_M,
                item_z: layout.seat.z,
                mirror_z: layout.seat.z,
                speaker: None,
                mirror_speaker: None,
                frame,
                seat_pos: layout.seat,
                kind,
                walls: room.wall_segments(),
            }),
            MapKind::Speaker { index, mirror } => {
                let sp = *layout.speakers.get(index)?;
                let seat = room.clamp(layout.seat, 0.05);
                let partner = if mirror { layout.mirror_of(index) } else { None };
                let mirror_sp = partner.map(|p| layout.speakers[p]);
                let mirror_z = mirror_sp.map_or(sp.pos.z, |p| p.pos.z);
                let sup_z = sp.support_z().min(mirror_sp.map_or(sp.support_z(), |p| p.support_z()));
                Some(Self {
                    room,
                    wall_gap_m: 0.1,
                    keep_out: vec![(seat.x, seat.y, 0.7)],
                    mirror: partner.map(|_| (layout.seat, frame.listener)),
                    objects: layout
                        .objects
                        .iter()
                        .filter(|o| o.blocks_speaker_at_in(room, sup_z))
                        .map(|o| crate::mounting::occupied(room, o))
                        .collect(),
                    object_gap_m: OBJECT_SPEAKER_GAP_M,
                    item_z: sp.pos.z,
                    mirror_z,
                    speaker: Some(sp),
                    mirror_speaker: mirror_sp,
                    frame,
                    seat_pos: seat,
                    kind,
                    walls: room.wall_segments(),
                })
            }
            MapKind::Frequency { .. } | MapKind::Clarity => None,
        }
    }

    /// Signed distance, m, from `(x, y)` to the edge of the allowed region: ≥ 0 inside it.
    pub fn margin(&self, x: f64, y: f64) -> f64 {
        let g = self.wall_gap_m;
        let walls_and_roof = |x: f64, y: f64, z: f64, sp: Option<PlannedSpeaker>| {
            let mut m = self.room.signed_wall_distance_xy_in(&self.walls, x, y) - g;
            let top_z = z + sp.map_or(0.0, |s| s.top_clearance());
            if !self.room.is_flat() {
                m = m.min(self.room.ceiling_height_at(x, y) - 0.05 - top_z);
            }
            if let Some(mut probe) = sp {
                probe.pos = Point3::new(x, y, z);
                let dir = speaker_dir_xy(self.room, self.seat_pos, self.frame, &probe);
                for (cx, cy) in probe.cabinet_corners(dir) {
                    m = m.min(self.room.signed_wall_distance_xy_in(&self.walls, cx, cy) - 0.02);
                    if !self.room.is_flat() {
                        m = m.min(self.room.ceiling_height_at(cx, cy) - 0.05 - top_z);
                    }
                }
            }
            m
        };
        let objects = |x: f64, y: f64, z: f64, sp: Option<PlannedSpeaker>| {
            let point_gap =
                |px: f64, py: f64, r: f64| self.objects.iter().fold(f64::INFINITY, |m, o| m.min(o.gap(px, py) - r));
            let Some(mut probe) = sp else {
                return point_gap(x, y, self.object_gap_m);
            };
            if probe.role.is_sub() {
                return point_gap(x, y, (0.5 * probe.depth()).max(self.object_gap_m));
            }
            probe.pos = Point3::new(x, y, z);
            let dir = speaker_dir_xy(self.room, self.seat_pos, self.frame, &probe);
            let d = probe.depth();
            [0.0, 0.5, 1.0]
                .into_iter()
                .fold(f64::INFINITY, |m, t| m.min(point_gap(x - dir.0 * d * t, y - dir.1 * d * t, self.object_gap_m)))
        };
        let mut m = walls_and_roof(x, y, self.item_z, self.speaker).min(objects(x, y, self.item_z, self.speaker));
        for &(cx, cy, r) in &self.keep_out {
            m = m.min((x - cx).hypot(y - cy) - r);
        }
        if let Some((seat, axis)) = self.mirror {
            let lv = left_of(axis);
            m = m.min(((x - seat.x) * lv.0 + (y - seat.y) * lv.1).abs() - 0.3);
            let p = reflect(seat, axis, Point3::new(x, y, 0.0));
            m = m.min(walls_and_roof(p.x, p.y, self.mirror_z, self.mirror_speaker)).min(objects(
                p.x,
                p.y,
                self.mirror_z,
                self.mirror_speaker,
            ));
        }
        m
    }
}

/// Collapse `B[nx][ny][f]` over `ny` at height `y` into `C[nx][f]`.
#[inline]
pub(super) fn collapse_y(
    b_re: &[f64],
    b_im: &[f64],
    nx_count: usize,
    ny_count: usize,
    cos_y: &[f64],
    c_re: &mut [f64],
    c_im: &mut [f64],
) {
    c_re.fill(0.0);
    c_im.fill(0.0);
    for nx in 0..nx_count {
        let dst_re = &mut c_re[nx * FINE_POINTS..(nx + 1) * FINE_POINTS];
        let dst_im = &mut c_im[nx * FINE_POINTS..(nx + 1) * FINE_POINTS];
        for (ny, &cy) in cos_y[..ny_count].iter().enumerate() {
            let src_off = (nx * ny_count + ny) * FINE_POINTS;
            let src_re = &b_re[src_off..src_off + FINE_POINTS];
            let src_im = &b_im[src_off..src_off + FINE_POINTS];
            for f in 0..FINE_POINTS {
                dst_re[f] += cy * src_re[f];
                dst_im[f] += cy * src_im[f];
            }
        }
    }
}

/// Evaluate `Σ_k w[k] · C[k][f]` into `(p_re, p_im)`.
#[inline]
pub(super) fn eval_x_complex(
    c_re: &[f64],
    c_im: &[f64],
    nx_count: usize,
    w_x: &[f64],
    p_re: &mut [f64; FINE_POINTS],
    p_im: &mut [f64; FINE_POINTS],
) {
    p_re.fill(0.0);
    p_im.fill(0.0);
    for nx in 0..nx_count {
        let wx = w_x[nx];
        let sr = &c_re[nx * FINE_POINTS..(nx + 1) * FINE_POINTS];
        let si = &c_im[nx * FINE_POINTS..(nx + 1) * FINE_POINTS];
        for f in 0..FINE_POINTS {
            p_re[f] += wx * sr[f];
            p_im[f] += wx * si[f];
        }
    }
}

/// Combine unaligned main and sub complex pressures with relative sub phase shift `-2π f dt`:
/// `|p_main + p_sub · e^{-j 2π f dt}|^2` (identical in power to causal main/sub delay in
/// [`source_factors_at`] for both signs of `dt`).
#[inline]
pub(super) fn combine_aligned_power(
    m_re: &[f64; FINE_POINTS],
    m_im: &[f64; FINE_POINTS],
    s_re: &[f64; FINE_POINTS],
    s_im: &[f64; FINE_POINTS],
    fine_hz: &[f64; FINE_POINTS],
    align_dt: f64,
    power: &mut [f64; FINE_POINTS],
) {
    let k = -2.0 * PI * align_dt;
    for f in 0..FINE_POINTS {
        let (sin_p, cos_p) = (k * fine_hz[f]).sin_cos();
        let re = m_re[f] + s_re[f] * cos_p - s_im[f] * sin_p;
        let im = m_im[f] + s_re[f] * sin_p + s_im[f] * cos_p;
        power[f] = re * re + im * im;
    }
}

/// Evaluate `|Σ_nx w_x[nx] * C[nx][f]|^2` into `power`.
#[inline]
pub(super) fn eval_x_power(
    c_re: &[f64],
    c_im: &[f64],
    nx_count: usize,
    w_x: &[f64],
    base_re: Option<&[f64; FINE_POINTS]>,
    base_im: Option<&[f64; FINE_POINTS]>,
    power: &mut [f64; FINE_POINTS],
) {
    let mut p_re = base_re.copied().unwrap_or([0.0; FINE_POINTS]);
    let mut p_im = base_im.copied().unwrap_or([0.0; FINE_POINTS]);
    for nx in 0..nx_count {
        let wx = w_x[nx];
        let sr = &c_re[nx * FINE_POINTS..(nx + 1) * FINE_POINTS];
        let si = &c_im[nx * FINE_POINTS..(nx + 1) * FINE_POINTS];
        for f in 0..FINE_POINTS {
            p_re[f] += wx * sr[f];
            p_im[f] += wx * si[f];
        }
    }
    for f in 0..FINE_POINTS {
        power[f] = p_re[f] * p_re[f] + p_im[f] * p_im[f];
    }
}

struct SeatModalSpectra {
    b_re: Vec<f64>,
    b_im: Vec<f64>,
    bs_re: Vec<f64>,
    bs_im: Vec<f64>,
}

/// Precompute `B[nx][ny][f] = Σ_nz cos(nz π seat_z / H) * A[nx, ny, nz][f]`, keeping mains and
/// subs separate when both exist so each seat cell applies its own acoustic time-of-flight delay.
fn build_seat_modal_spectra(
    layout: &Layout,
    kernel: &RoomKernel,
    grid: &BassGrid,
    seat_z: f64,
    b_roles: &[BassRole],
    n_mains: usize,
    n_subs: usize,
) -> (SeatModalSpectra, f64) {
    let both_groups = n_mains > 0 && n_subs > 0;
    let nx_count = kernel.nx_count;
    let ny_count = kernel.ny_count;
    let n_modes = kernel.model.modes.len();
    let mut b_re = vec![0.0; nx_count * ny_count * FINE_POINTS];
    let mut b_im = vec![0.0; nx_count * ny_count * FINE_POINTS];
    let mut bs_re = vec![0.0; if both_groups { nx_count * ny_count * FINE_POINTS } else { 0 }];
    let mut bs_im = vec![0.0; if both_groups { nx_count * ny_count * FINE_POINTS } else { 0 }];

    if n_mains == 0 && n_subs == 0 {
        return (SeatModalSpectra { b_re, b_im, bs_re, bs_im }, layout.crossover_hz);
    }

    let room = kernel.model.room;
    let axis = layout.mirror_axis();
    let walls = if room.is_rectangular() { Vec::new() } else { room.wall_segments() };
    let mut tx = vec![0.0; nx_count];
    let mut ty = vec![0.0; ny_count];
    let mut tz = vec![0.0; kernel.nz_count];
    let mut shp = vec![0.0; n_modes];
    let mut w_main = vec![0.0; n_modes];
    let mut sub_entries: Vec<(Vec<f64>, [Complex64; FINE_POINTS])> = Vec::with_capacity(n_subs);

    let (eff_xo, tunes) = resolved_sub_state_with_kernel(room, layout, kernel, grid);
    let mut g_main = [Complex64::new(0.0, 0.0); FINE_POINTS];
    let mut g_sub_base = [Complex64::new(0.0, 0.0); FINE_POINTS];
    for (fi, &f) in grid.fine.iter().enumerate() {
        let (gm, gs) = super::calibration::source_factors_for_cal(
            layout.calibration.as_ref(),
            f,
            n_mains,
            n_subs,
            eff_xo,
            layout.crossover_mode,
            0.0,
        );
        g_main[fi] = gm;
        g_sub_base[fi] = gs;
    }

    for (idx, (sp, &br)) in layout.speakers.iter().zip(b_roles).enumerate() {
        match br {
            BassRole::Main => {
                kernel.shapes_into(sp.bass_pos(), &mut shp, &mut tx, &mut ty, &mut tz);
                for (d, &s) in w_main.iter_mut().zip(&shp) {
                    *d += s;
                }
            }
            BassRole::Sub => {
                let mut s_vec = vec![0.0; n_modes];
                let pos = speaker_bass_pos_in(room, &walls, axis, sp);
                let gap = sub_driver_wall_gap_in(room, &walls, axis, sp).1;
                let tune = tunes[idx];
                kernel.shapes_into(pos, &mut s_vec, &mut tx, &mut ty, &mut tz);
                let filt = std::array::from_fn(|fi| {
                    let f = grid.fine[fi];
                    g_sub_base[fi] * tune.factor(f) * sub_wall_loading_factor(f, sp.depth(), gap)
                });
                sub_entries.push((s_vec, filt));
            }
            BassRole::None => continue,
        }
    }

    kernel.model.eval_z_into(seat_z, &mut tz);

    for (mi, m) in kernel.model.modes.iter().enumerate() {
        let cz = tz[m.n[2] as usize];
        let wm = w_main[mi] * cz;
        let off = (m.n[0] as usize * ny_count + m.n[1] as usize) * FINE_POINTS;
        if wm != 0.0 {
            let dr = &mut b_re[off..off + FINE_POINTS];
            let di = &mut b_im[off..off + FINE_POINTS];
            for fi in 0..FINE_POINTS {
                let kr = kernel.k_re[fi * n_modes + mi];
                let ki = kernel.k_im[fi * n_modes + mi];
                let gm_re = wm * g_main[fi].re;
                let gm_im = wm * g_main[fi].im;
                dr[fi] += kr * gm_re - ki * gm_im;
                di[fi] += kr * gm_im + ki * gm_re;
            }
        }
        let (dsr, dsi) = if both_groups {
            (&mut bs_re[off..off + FINE_POINTS], &mut bs_im[off..off + FINE_POINTS])
        } else {
            (&mut b_re[off..off + FINE_POINTS], &mut b_im[off..off + FINE_POINTS])
        };
        for (ws_vec, g_sub) in &sub_entries {
            let ws = ws_vec[mi] * cz;
            if ws == 0.0 {
                continue;
            }
            for fi in 0..FINE_POINTS {
                let kr = kernel.k_re[fi * n_modes + mi];
                let ki = kernel.k_im[fi * n_modes + mi];
                let gs_re = ws * g_sub[fi].re;
                let gs_im = ws * g_sub[fi].im;
                dsr[fi] += kr * gs_re - ki * gs_im;
                dsi[fi] += kr * gs_im + ki * gs_re;
            }
        }
    }

    (SeatModalSpectra { b_re, b_im, bs_re, bs_im }, eff_xo)
}

fn build_seat_cos_x(kernel: &RoomKernel, room: RoomDims, xs: &[f64], seat_z: f64, n_offs: usize) -> Vec<Vec<f64>> {
    let nx = xs.len();
    let nx_count = kernel.nx_count;
    let margin_x = 0.05_f64.min(room.width * 0.5);
    let mut cos_xo = vec![vec![0.0; nx * nx_count]; n_offs];
    for (k, table) in cos_xo.iter_mut().enumerate() {
        for (i, &x) in xs.iter().enumerate() {
            let xo = (x + AREA_OFFS[k]).clamp(margin_x, room.width - margin_x);
            kernel.model.eval_x_into(xo, seat_z, &mut table[i * nx_count..(i + 1) * nx_count]);
        }
    }
    cos_xo
}

struct SeatChunkCtx<'a> {
    layout: &'a Layout,
    room: RoomDims,
    seat_z: f64,
    clip_ceiling: bool,
    xs: &'a [f64],
    ys: &'a [f64],
    nx_count: usize,
    ny_count: usize,
    n_area: usize,
    n_offs: usize,
    margin_y: f64,
    both_groups: bool,
    has_speakers: bool,
    has_sub: bool,
    eq: EqPlan,
    lr: Option<(Point3, Point3)>,
    spectra: &'a SeatModalSpectra,
    cos_xo: &'a [Vec<f64>],
    boundary_pow: &'a [(f64, Point3, f64, f64)],
    obstacles: &'a [DirectObstacle],
    refl: &'a ReflectionCache,
    target_db: &'a [f64; OUT_POINTS],
    grid: &'a BassGrid,
    kernel: &'a RoomKernel,
}

fn eval_seat_chunk(ctx: &SeatChunkCtx<'_>, j_start: usize, chunk: &mut [f64], cancel: &AtomicBool) {
    crate::threads::lower_current_thread_priority();
    let nx = ctx.xs.len();
    let rows_in_chunk = chunk.len() / nx;
    let mut cos_y = vec![0.0; ctx.ny_count];
    let mut c_re = vec![vec![0.0; ctx.nx_count * FINE_POINTS]; ctx.n_offs];
    let mut c_im = vec![vec![0.0; ctx.nx_count * FINE_POINTS]; ctx.n_offs];
    let mut cs_re = vec![vec![0.0; if ctx.both_groups { ctx.nx_count * FINE_POINTS } else { 0 }]; ctx.n_offs];
    let mut cs_im = vec![vec![0.0; if ctx.both_groups { ctx.nx_count * FINE_POINTS } else { 0 }]; ctx.n_offs];

    let mut m_re = [0.0; FINE_POINTS];
    let mut m_im = [0.0; FINE_POINTS];
    let mut s_re = [0.0; FINE_POINTS];
    let mut s_im = [0.0; FINE_POINTS];
    let mut pt_pw = [0.0; FINE_POINTS];
    let mut area_pw = [0.0; FINE_POINTS];
    let mut pt_curves = [[0.0; OUT_POINTS]; 5];
    let seat_w = crate::seat_weights::normalize(ctx.layout.seat_weights, ctx.n_area);

    for local_j in 0..rows_in_chunk {
        if cancel.load(Ordering::Relaxed) {
            return;
        }
        let y = ctx.ys[j_start + local_j];
        let row = &mut chunk[local_j * nx..(local_j + 1) * nx];

        if ctx.has_speakers {
            for k in 0..ctx.n_offs {
                let yo = (y + AREA_OFFS[k]).clamp(ctx.margin_y, ctx.room.length - ctx.margin_y);
                ctx.kernel.model.eval_y_into(yo, ctx.seat_z, &mut cos_y);
                collapse_y(
                    &ctx.spectra.b_re,
                    &ctx.spectra.b_im,
                    ctx.nx_count,
                    ctx.ny_count,
                    &cos_y,
                    &mut c_re[k],
                    &mut c_im[k],
                );
                if ctx.both_groups {
                    collapse_y(
                        &ctx.spectra.bs_re,
                        &ctx.spectra.bs_im,
                        ctx.nx_count,
                        ctx.ny_count,
                        &cos_y,
                        &mut cs_re[k],
                        &mut cs_im[k],
                    );
                }
            }
        }

        for (i, &x) in ctx.xs.iter().enumerate() {
            if ctx.clip_ceiling && !ctx.room.fits_under_ceiling(x, y, ctx.seat_z, 0.05) {
                continue;
            }
            if !ctx.has_speakers {
                row[i] = 0.0;
                continue;
            }
            let cell = Point3::new(x, y, ctx.seat_z);
            let align_dt = if ctx.both_groups && ctx.layout.sub_use_delay {
                sub_align_dt(ctx.room, ctx.room.clamp(cell, 0.05), &ctx.layout.speakers)
            } else {
                0.0
            };
            let offsets = area_offsets(snap8(listener_facing(cell, &ctx.layout.speakers)));
            area_pw.fill(0.0);
            for (pi, off) in offsets.iter().take(ctx.n_area).enumerate() {
                let (xi, yi) = (area_off_index(off.0), area_off_index(off.1));
                let wx = &ctx.cos_xo[xi][i * ctx.nx_count..(i + 1) * ctx.nx_count];
                if ctx.both_groups {
                    eval_x_complex(&c_re[yi], &c_im[yi], ctx.nx_count, wx, &mut m_re, &mut m_im);
                    eval_x_complex(&cs_re[yi], &cs_im[yi], ctx.nx_count, wx, &mut s_re, &mut s_im);
                    combine_aligned_power(&m_re, &m_im, &s_re, &s_im, &ctx.grid.fine, align_dt, &mut pt_pw);
                } else {
                    eval_x_power(&c_re[yi], &c_im[yi], ctx.nx_count, wx, None, None, &mut pt_pw);
                }
                let w_pt = seat_w[pi];
                for f in 0..FINE_POINTS {
                    area_pw[f] += pt_pw[f] * w_pt;
                }
                if ctx.n_area > 1 {
                    pt_curves[pi] = smooth_sixth_oct(&pt_pw);
                }
            }

            let (bass_01, _, consistency_01, _) = score_from_powers(
                &area_pw,
                &pt_curves[..ctx.n_area],
                &seat_w[..ctx.n_area],
                ctx.eq,
                ctx.target_db,
                ctx.has_sub,
                ctx.grid,
            );
            let image_01 = ctx.lr.map(|(lp, rp)| image_from_lr(ctx.room, cell, lp, rp, ctx.obstacles).0);
            let los_01 =
                direct_los_factor(ctx.room, cell, &ctx.layout.speakers, |k| ctx.layout.speakers[k].pos, ctx.obstacles);
            let boundary_01 = eval_boundary_cached(ctx.boundary_pow, cell);
            let reflections_01 = ctx.refl.eval(ctx.layout, ctx.obstacles, cell, |k| ctx.layout.speakers[k].pos);
            row[i] = combine_overall(bass_01, consistency_01, image_01, boundary_01, reflections_01, los_01) / 100.0;
        }
    }
}

pub(super) fn heatmap_seat(
    layout: &Layout,
    room: RoomDims,
    slice_z: Option<f64>,
    xs: &[f64],
    ys: &[f64],
    cancel: &AtomicBool,
) -> Option<Heatmap> {
    let nx = xs.len();
    let ny = ys.len();
    let seat = room.clamp(layout.seat, 0.05);
    let eval_z = slice_z.map(|z| z.clamp(0.05, (room.max_height() - 0.05).max(0.05))).unwrap_or(seat.z);
    let clip_ceiling = slice_z.is_some();
    let grid = BassGrid::for_limits(layout.rating_limits);
    let kernel = RoomKernel::for_layout(room, layout, &grid);

    if cancel.load(Ordering::Relaxed) {
        return None;
    }
    if !kernel.model.is_separable_xy() {
        return heatmap_seat_general(layout, room, seat, eval_z, clip_ceiling, &kernel, &grid, xs, ys, cancel);
    }

    let (b_roles, n_mains, n_subs) = bass_roles(&layout.speakers);
    let (spectra, eff_xo) = build_seat_modal_spectra(layout, &kernel, &grid, eval_z, &b_roles, n_mains, n_subs);

    let b_band = effective_boundary_band(layout, eff_xo);
    let rear_is_x = speakers_rear_is_x(&layout.speakers, |i| layout.speakers[i].pos);
    let boundary_pow = boundary_powers(room, &layout.speakers, layout.wall_construction, rear_is_x, b_band);
    let n_area = area_count(layout.area);
    let n_offs = area_offs_needed(n_area);
    let cos_xo = build_seat_cos_x(&kernel, room, xs, eval_z, n_offs);
    let lr = find_lr(&layout.speakers).map(|(li, ri)| (layout.speakers[li].pos, layout.speakers[ri].pos));
    let obstacles = direct_obstacles(room, &layout.objects);
    let refl = ReflectionCache::new(room, layout).with_speakers(&obstacles, &layout.speakers);
    let target_db = grid.target_curve(layout.bass_shelf_db);

    let ctx = SeatChunkCtx {
        layout,
        room,
        seat_z: eval_z,
        clip_ceiling,
        xs,
        ys,
        nx_count: kernel.nx_count,
        ny_count: kernel.ny_count,
        n_area,
        n_offs,
        margin_y: 0.05_f64.min(room.length * 0.5),
        both_groups: n_mains > 0 && n_subs > 0,
        has_speakers: n_mains > 0 || n_subs > 0,
        has_sub: n_subs > 0,
        eq: layout.eq,
        lr,
        spectra: &spectra,
        cos_xo: &cos_xo,
        boundary_pow: &boundary_pow,
        obstacles: &obstacles,
        refl: &refl,
        target_db: &target_db,
        grid: &grid,
        kernel: &kernel,
    };

    let n_threads = crate::threads::sim_worker_count(ny);
    let chunk_rows = ny.div_ceil(n_threads);
    let mut values = vec![f64::NAN; nx * ny];
    let ctx_ref = &ctx;

    std::thread::scope(|scope| {
        for (chunk_idx, chunk) in values.chunks_mut(chunk_rows * nx).enumerate() {
            let j_start = chunk_idx * chunk_rows;
            scope.spawn(move || eval_seat_chunk(ctx_ref, j_start, chunk, cancel));
        }
    });

    if cancel.load(Ordering::Relaxed) {
        return None;
    }

    let mask = MapMask::new(layout, MapKind::Seat);
    let best = find_best_cell(&values, xs, ys, None, |x, y| mask.as_ref().is_none_or(|m| m.margin(x, y) >= 0.0));
    let current = Some(eval_overall_with_kernel_full(layout, &kernel, &grid) / 100.0);
    Some(Heatmap { kind: MapKind::Seat, nx, ny, values, phase: None, best, current })
}
