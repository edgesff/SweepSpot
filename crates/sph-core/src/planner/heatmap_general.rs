//! Non-separable 2D-FEM/3D seat heatmaps and single-frequency pressure/phase heatmaps.

use super::*;
use crate::room::{Point3, RoomDims};
use std::sync::atomic::{AtomicBool, Ordering};

/// Precompute modal source spectra `(b_re, b_im, bs_re, bs_im)` for non-separable seat heatmaps
/// (with `z` collapsed onto `seat_z` when `use_f2d` is true).
#[allow(clippy::too_many_arguments)]
pub(super) fn build_seat_basis_spectra(
    layout: &Layout,
    room: RoomDims,
    kernel: &RoomKernel,
    grid: &BassGrid,
    b_roles: &[BassRole],
    n_mains: usize,
    n_subs: usize,
    seat_z: Option<f64>,
) -> (Vec<f64>, Vec<f64>, Vec<f64>, Vec<f64>, f64) {
    let n_modes = kernel.model.modes.len();
    let both_groups = n_mains > 0 && n_subs > 0;
    let f2d_count = if seat_z.is_some() { kernel.model.floor2d_count() } else { 0 };
    let use_f2d = f2d_count > 0;
    let n_basis = if use_f2d { f2d_count } else { n_modes };

    let mut b_re = vec![0.0; n_basis * FINE_POINTS];
    let mut b_im = vec![0.0; n_basis * FINE_POINTS];
    let mut bs_re = vec![0.0; if both_groups { n_basis * FINE_POINTS } else { 0 }];
    let mut bs_im = vec![0.0; if both_groups { n_basis * FINE_POINTS } else { 0 }];
    if n_mains == 0 && n_subs == 0 {
        return (b_re, b_im, bs_re, bs_im, layout.crossover_hz);
    }

    let axis = layout.mirror_axis();
    let walls = if room.is_rectangular() { Vec::new() } else { room.wall_segments() };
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
                kernel.model.shapes_into(&sp.bass_pos(), &mut shp);
                for (d, &s) in w_main.iter_mut().zip(&shp) {
                    *d += s;
                }
            }
            BassRole::Sub => {
                let mut s_vec = vec![0.0; n_modes];
                let pos = speaker_bass_pos_in(room, &walls, axis, sp);
                let gap = sub_driver_wall_gap_in(room, &walls, axis, sp).1;
                let tune = tunes[idx];
                kernel.model.shapes_into(&pos, &mut s_vec);
                let filt = std::array::from_fn(|fi| {
                    let f = grid.fine[fi];
                    g_sub_base[fi] * tune.factor(f) * sub_wall_loading_factor(f, sp.depth(), gap)
                });
                sub_entries.push((s_vec, filt));
            }
            BassRole::None => continue,
        }
    }
    let mut tz = vec![0.0; kernel.nz_count];
    if let Some(sz) = seat_z.filter(|_| use_f2d) {
        kernel.model.eval_z_into(sz, &mut tz);
    }
    for (mi, m) in kernel.model.modes.iter().enumerate() {
        let cz = if use_f2d { tz[m.n[2] as usize] } else { 1.0 };
        let wm = w_main[mi] * cz;
        let bi = if use_f2d { m.n[0] as usize } else { mi };
        if wm != 0.0 {
            let dr = &mut b_re[bi * FINE_POINTS..(bi + 1) * FINE_POINTS];
            let di = &mut b_im[bi * FINE_POINTS..(bi + 1) * FINE_POINTS];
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
            (&mut bs_re[bi * FINE_POINTS..(bi + 1) * FINE_POINTS], &mut bs_im[bi * FINE_POINTS..(bi + 1) * FINE_POINTS])
        } else {
            (&mut b_re[bi * FINE_POINTS..(bi + 1) * FINE_POINTS], &mut b_im[bi * FINE_POINTS..(bi + 1) * FINE_POINTS])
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
    (b_re, b_im, bs_re, bs_im, eff_xo)
}

/// Parallel Seat heatmap for non-separable 2D-FEM / 3D modal rooms (L/U footprints and DoubleGable).
#[allow(clippy::too_many_arguments)]
pub(super) fn heatmap_seat_general(
    layout: &Layout,
    room: RoomDims,
    _seat: Point3,
    eval_z: f64,
    clip_ceiling: bool,
    kernel: &RoomKernel,
    grid: &BassGrid,
    xs: &[f64],
    ys: &[f64],
    cancel: &AtomicBool,
) -> Option<Heatmap> {
    let nx = xs.len();
    let ny = ys.len();
    let n_modes = kernel.model.modes.len();
    let (b_roles, n_mains, n_subs) = bass_roles(&layout.speakers);
    let both_groups = n_mains > 0 && n_subs > 0;
    let has_speakers = n_mains > 0 || n_subs > 0;

    let f2d_count = kernel.model.floor2d_count();
    let use_f2d = f2d_count > 0;
    let n_basis = if use_f2d { f2d_count } else { n_modes };
    let (b_re, b_im, bs_re, bs_im, eff_xo) =
        build_seat_basis_spectra(layout, room, kernel, grid, &b_roles, n_mains, n_subs, Some(eval_z));

    let b_band = effective_boundary_band(layout, eff_xo);
    let rear_is_x = speakers_rear_is_x(&layout.speakers, |i| layout.speakers[i].pos);
    let boundary_pow = boundary_powers(room, &layout.speakers, layout.wall_construction, rear_is_x, b_band);
    let n_area = area_count(layout.area);
    let lr = find_lr(&layout.speakers).map(|(li, ri)| (layout.speakers[li].pos, layout.speakers[ri].pos));
    let obstacles = direct_obstacles(room, &layout.objects);
    let obstacles_ref = &obstacles;
    let refl = ReflectionCache::new(room, layout).with_speakers(&obstacles, &layout.speakers);
    let refl_ref = &refl;
    let has_sub = n_subs > 0;
    let eq = layout.eq;
    let target_db = grid.target_curve(layout.bass_shelf_db);
    let target_db_ref = &target_db;

    let n_threads = crate::threads::sim_worker_count(ny);
    let chunk_rows = ny.div_ceil(n_threads);
    let mut values = vec![f64::NAN; nx * ny];

    let b_re_ref = &b_re;
    let b_im_ref = &b_im;
    let bs_re_ref = &bs_re;
    let bs_im_ref = &bs_im;
    let model_ref = &kernel.model;
    let boundary_ref = &boundary_pow;

    std::thread::scope(|scope| {
        for (chunk_idx, chunk) in values.chunks_mut(chunk_rows * nx).enumerate() {
            let j_start = chunk_idx * chunk_rows;
            let rows_in_chunk = chunk.len() / nx;
            scope.spawn(move || {
                crate::threads::lower_current_thread_priority();
                let mut basis_buf = vec![0.0; n_basis];
                let mut m_re = [0.0; FINE_POINTS];
                let mut m_im = [0.0; FINE_POINTS];
                let mut s_re = [0.0; FINE_POINTS];
                let mut s_im = [0.0; FINE_POINTS];
                let mut pt_pw = [0.0; FINE_POINTS];
                let mut area_pw = [0.0; FINE_POINTS];
                let mut pt_curves = [[0.0; OUT_POINTS]; 5];
                let seat_w = crate::seat_weights::normalize(layout.seat_weights, n_area);

                for local_j in 0..rows_in_chunk {
                    if cancel.load(Ordering::Relaxed) {
                        return;
                    }
                    let y = ys[j_start + local_j];
                    let row = &mut chunk[local_j * nx..(local_j + 1) * nx];
                    for (i, &x) in xs.iter().enumerate() {
                        if !room.contains_xy(x, y) {
                            continue;
                        }
                        if clip_ceiling && !room.fits_under_ceiling(x, y, eval_z, 0.05) {
                            continue;
                        }
                        if !has_speakers {
                            row[i] = 0.0;
                            continue;
                        }
                        let cell = Point3::new(x, y, eval_z.min((room.ceiling_height_at(x, y) - 0.05).max(0.05)));
                        let (pts_arr, np) =
                            listening_points(room, cell, layout.area, snap8(listener_facing(cell, &layout.speakers)));
                        let align_dt = if both_groups && layout.sub_use_delay {
                            sub_align_dt(room, pts_arr[0], &layout.speakers)
                        } else {
                            0.0
                        };
                        area_pw.fill(0.0);
                        for (pi, &pt) in pts_arr.iter().take(np).enumerate() {
                            if use_f2d {
                                model_ref.eval_floor2d_into(pt.x, pt.y, &mut basis_buf);
                            } else {
                                model_ref.shapes_into(&pt, &mut basis_buf);
                            }
                            if both_groups {
                                eval_x_complex(b_re_ref, b_im_ref, n_basis, &basis_buf, &mut m_re, &mut m_im);
                                eval_x_complex(bs_re_ref, bs_im_ref, n_basis, &basis_buf, &mut s_re, &mut s_im);
                                combine_aligned_power(&m_re, &m_im, &s_re, &s_im, &grid.fine, align_dt, &mut pt_pw);
                            } else {
                                eval_x_power(b_re_ref, b_im_ref, n_basis, &basis_buf, None, None, &mut pt_pw);
                            }
                            let w_pt = seat_w[pi];
                            for f in 0..FINE_POINTS {
                                area_pw[f] += pt_pw[f] * w_pt;
                            }
                            if np > 1 {
                                pt_curves[pi] = smooth_sixth_oct(&pt_pw);
                            }
                        }
                        let (bass_01, _, consistency_01, _) = score_from_powers(
                            &area_pw,
                            &pt_curves[..np],
                            &seat_w[..np],
                            eq,
                            target_db_ref,
                            has_sub,
                            grid,
                        );
                        let image_01 = lr.map(|(lp, rp)| image_from_lr(room, cell, lp, rp, obstacles_ref).0);
                        let los_01 =
                            direct_los_factor(room, cell, &layout.speakers, |k| layout.speakers[k].pos, obstacles_ref);
                        let boundary_01 = eval_boundary_cached(boundary_ref, cell);
                        let reflections_01 = refl_ref.eval(layout, obstacles_ref, cell, |k| layout.speakers[k].pos);
                        row[i] =
                            combine_overall(bass_01, consistency_01, image_01, boundary_01, reflections_01, los_01)
                                / 100.0;
                    }
                }
            });
        }
    });

    if cancel.load(Ordering::Relaxed) {
        return None;
    }
    let mask = MapMask::new(layout, MapKind::Seat);
    let best = find_best_cell(&values, xs, ys, None, |x, y| mask.as_ref().is_none_or(|m| m.margin(x, y) >= 0.0));
    let current = Some(eval_overall_with_kernel_full(layout, kernel, grid) / 100.0);
    Some(Heatmap { kind: MapKind::Seat, nx, ny, values, phase: None, best, current })
}

pub(super) fn heatmap_frequency(
    layout: &Layout,
    room: RoomDims,
    hz: f64,
    slice_z: Option<f64>,
    xs: &[f64],
    ys: &[f64],
    cancel: &AtomicBool,
) -> Option<Heatmap> {
    let nx = xs.len();
    let ny = ys.len();
    let kind = MapKind::Frequency { hz };
    if !layout.speakers.iter().any(|s| !s.disabled) {
        return Some(Heatmap {
            kind,
            nx,
            ny,
            values: vec![0.0; nx * ny],
            phase: Some(vec![0.0; nx * ny]),
            best: None,
            current: None,
        });
    }

    let freq = if hz.is_finite() { hz.clamp(10.0, 500.0) } else { 60.0 };
    let f_max = MODAL_MAX_HZ.max(freq * 1.35).min(600.0);
    let rt60 = super::calibration::effective_rt60_s(layout);
    let mut model = ModalModel::new(room, f_max, rt60, SPEED_OF_SOUND);
    super::wall_construction::apply_wall_model(&mut model, layout.wall_construction);
    crate::treatment::apply_modal_damping_typed(&mut model, &layout.objects, &layout.panel_types);
    let seat = room.clamp(layout.seat, 0.05);
    let eval_z = slice_z.map(|z| z.clamp(0.05, (room.max_height() - 0.05).max(0.05))).unwrap_or(seat.z);
    let clip_ceiling = slice_z.is_some();

    if !model.is_separable_xy() {
        return heatmap_frequency_general(layout, room, seat, eval_z, clip_ceiling, &model, freq, xs, ys, cancel);
    }

    let nx_count = model.ix_count();
    let ny_count = model.iy_count();
    let nz_count = model.iz_count();

    let weights = standing_wave_mode_weights(layout, room, seat, &model, freq);
    let mut tz = vec![0.0; nz_count];
    model.eval_z_into(eval_z, &mut tz);
    let scale = 4.0 * PI * SPEED_OF_SOUND * SPEED_OF_SOUND / room.volume();
    let w = 2.0 * PI * freq;
    let w2 = w * w;

    let mut b_re = vec![0.0; nx_count * ny_count];
    let mut b_im = vec![0.0; nx_count * ny_count];
    for (mi, m) in model.modes.iter().enumerate() {
        let g = weights[mi] * tz[m.n[2] as usize];
        if g.re == 0.0 && g.im == 0.0 {
            continue;
        }
        let re_den = m.omega * m.omega - w2;
        let im_den = 2.0 * m.delta * w;
        let factor = scale / (m.lambda * (re_den * re_den + im_den * im_den));
        let kr = factor * re_den;
        let ki = -factor * im_den;
        let idx = m.n[0] as usize * ny_count + m.n[1] as usize;
        b_re[idx] += kr * g.re - ki * g.im;
        b_im[idx] += kr * g.im + ki * g.re;
    }

    let mut cos_x = vec![0.0; nx * nx_count];
    for (i, &x) in xs.iter().enumerate() {
        model.eval_x_into(x, eval_z, &mut cos_x[i * nx_count..(i + 1) * nx_count]);
    }

    let n_threads = crate::threads::sim_worker_count(ny);
    let chunk_rows = ny.div_ceil(n_threads);
    let mut values = vec![0.0; nx * ny];
    let mut phase = vec![0.0; nx * ny];

    let b_re_ref = &b_re;
    let b_im_ref = &b_im;
    let cos_x_ref = &cos_x;
    let model_ref = &model;

    std::thread::scope(|scope| {
        for (chunk_idx, (v_chunk, p_chunk)) in
            values.chunks_mut(chunk_rows * nx).zip(phase.chunks_mut(chunk_rows * nx)).enumerate()
        {
            let j_start = chunk_idx * chunk_rows;
            let rows_in_chunk = v_chunk.len() / nx;
            scope.spawn(move || {
                crate::threads::lower_current_thread_priority();
                let mut cos_y = vec![0.0; ny_count];
                let mut c_re = vec![0.0; nx_count];
                let mut c_im = vec![0.0; nx_count];
                for local_j in 0..rows_in_chunk {
                    if cancel.load(Ordering::Relaxed) {
                        return;
                    }
                    let y = ys[j_start + local_j];
                    model_ref.eval_y_into(y, eval_z, &mut cos_y);
                    for kx in 0..nx_count {
                        let (mut rr, mut ri) = (0.0, 0.0);
                        let off = kx * ny_count;
                        for ky in 0..ny_count {
                            let cy = cos_y[ky];
                            rr += cy * b_re_ref[off + ky];
                            ri += cy * b_im_ref[off + ky];
                        }
                        c_re[kx] = rr;
                        c_im[kx] = ri;
                    }
                    let v_row = &mut v_chunk[local_j * nx..(local_j + 1) * nx];
                    let p_row = &mut p_chunk[local_j * nx..(local_j + 1) * nx];
                    for (i, &x) in xs.iter().enumerate() {
                        if clip_ceiling && !room.fits_under_ceiling(x, y, eval_z, 0.02) {
                            v_row[i] = f64::NAN;
                            p_row[i] = f64::NAN;
                            continue;
                        }
                        let wx = &cos_x_ref[i * nx_count..(i + 1) * nx_count];
                        let (mut pr, mut pi) = (0.0, 0.0);
                        for kx in 0..nx_count {
                            pr += wx[kx] * c_re[kx];
                            pi += wx[kx] * c_im[kx];
                        }
                        v_row[i] = pr * pr + pi * pi;
                        p_row[i] = pi.atan2(pr);
                    }
                }
            });
        }
    });

    if cancel.load(Ordering::Relaxed) {
        return None;
    }

    let (pow_sum, cnt) = values.iter().filter(|v| v.is_finite()).fold((0.0, 0usize), |(s, n), &v| (s + v, n + 1));
    if cnt > 0 {
        let ref_db = 10.0 * (pow_sum / cnt as f64).max(1e-30).log10();
        for v in &mut values {
            if v.is_finite() {
                *v = 10.0 * v.max(1e-30).log10() - ref_db;
            }
        }
    }
    Some(Heatmap { kind, nx, ny, values, phase: Some(phase), best: None, current: None })
}

/// Parallel standing-wave Frequency heatmap for non-separable 2D-FEM / 3D modal rooms.
#[allow(clippy::too_many_arguments)]
pub(super) fn heatmap_frequency_general(
    layout: &Layout,
    room: RoomDims,
    seat: Point3,
    eval_z: f64,
    clip_ceiling: bool,
    model: &ModalModel,
    freq: f64,
    xs: &[f64],
    ys: &[f64],
    cancel: &AtomicBool,
) -> Option<Heatmap> {
    let nx = xs.len();
    let ny = ys.len();
    let kind = MapKind::Frequency { hz: freq };
    let n_modes = model.modes.len();
    let f2d_count = model.floor2d_count();
    let use_f2d = f2d_count > 0;
    let n_basis = if use_f2d { f2d_count } else { n_modes };

    let weights = standing_wave_mode_weights(layout, room, seat, model, freq);
    let mut tz = vec![0.0; model.iz_count()];
    model.eval_z_into(eval_z, &mut tz);
    let scale = 4.0 * PI * SPEED_OF_SOUND * SPEED_OF_SOUND / room.volume();
    let w = 2.0 * PI * freq;
    let w2 = w * w;

    let mut c_re = vec![0.0; n_basis];
    let mut c_im = vec![0.0; n_basis];
    for (mi, m) in model.modes.iter().enumerate() {
        let cz = if use_f2d { tz[m.n[2] as usize] } else { 1.0 };
        let g = weights[mi] * cz;
        if g.re == 0.0 && g.im == 0.0 {
            continue;
        }
        let re_den = m.omega * m.omega - w2;
        let im_den = 2.0 * m.delta * w;
        let factor = scale / (m.lambda * (re_den * re_den + im_den * im_den));
        let kr = factor * re_den;
        let ki = -factor * im_den;
        let bi = if use_f2d { m.n[0] as usize } else { mi };
        c_re[bi] += kr * g.re - ki * g.im;
        c_im[bi] += kr * g.im + ki * g.re;
    }

    let n_threads = crate::threads::sim_worker_count(ny);
    let chunk_rows = ny.div_ceil(n_threads);
    let mut values = vec![f64::NAN; nx * ny];
    let mut phase = vec![f64::NAN; nx * ny];
    let c_re_ref = &c_re;
    let c_im_ref = &c_im;

    std::thread::scope(|scope| {
        for (chunk_idx, (v_chunk, p_chunk)) in
            values.chunks_mut(chunk_rows * nx).zip(phase.chunks_mut(chunk_rows * nx)).enumerate()
        {
            let j_start = chunk_idx * chunk_rows;
            let rows_in_chunk = v_chunk.len() / nx;
            scope.spawn(move || {
                crate::threads::lower_current_thread_priority();
                let mut buf = vec![0.0; n_basis];
                for local_j in 0..rows_in_chunk {
                    if cancel.load(Ordering::Relaxed) {
                        return;
                    }
                    let y = ys[j_start + local_j];
                    let v_row = &mut v_chunk[local_j * nx..(local_j + 1) * nx];
                    let p_row = &mut p_chunk[local_j * nx..(local_j + 1) * nx];
                    for (i, &x) in xs.iter().enumerate() {
                        if !room.contains_xy(x, y) {
                            continue;
                        }
                        if clip_ceiling && !room.fits_under_ceiling(x, y, eval_z, 0.02) {
                            continue;
                        }
                        if use_f2d {
                            model.eval_floor2d_into(x, y, &mut buf);
                        } else {
                            let z = eval_z.min((room.ceiling_height_at(x, y) - 0.02).max(0.02));
                            model.shapes_into(&Point3::new(x, y, z), &mut buf);
                        }
                        let (mut pr, mut pi) = (0.0, 0.0);
                        for k in 0..n_basis {
                            pr += buf[k] * c_re_ref[k];
                            pi += buf[k] * c_im_ref[k];
                        }
                        v_row[i] = pr * pr + pi * pi;
                        p_row[i] = pi.atan2(pr);
                    }
                }
            });
        }
    });

    if cancel.load(Ordering::Relaxed) {
        return None;
    }
    let (pow_sum, cnt) = values.iter().filter(|v| v.is_finite()).fold((0.0, 0usize), |(s, n), &v| (s + v, n + 1));
    if cnt > 0 {
        let ref_db = 10.0 * (pow_sum / cnt as f64).max(1e-30).log10();
        for v in &mut values {
            if v.is_finite() {
                *v = 10.0 * v.max(1e-30).log10() - ref_db;
            }
        }
    }
    Some(Heatmap { kind, nx, ny, values, phase: Some(phase), best: None, current: None })
}

/// Best finite cell where `allowed`; on ties (mirror maps are symmetric) the one furthest along
/// `prefer`.
pub(super) fn find_best_cell(
    values: &[f64],
    xs: &[f64],
    ys: &[f64],
    prefer: Option<Dir>,
    allowed: impl Fn(f64, f64) -> bool,
) -> Option<(f64, f64)> {
    let nx = xs.len();
    let mut best_val = f64::NEG_INFINITY;
    let mut best_pos = None;
    for (j, &y) in ys.iter().enumerate() {
        for (i, &x) in xs.iter().enumerate() {
            let v = values[j * nx + i];
            if !v.is_finite() || !allowed(x, y) {
                continue;
            }
            let better = if let Some(u) = prefer {
                v >= best_val - 1e-12
                    && (v > best_val + 1e-12
                        || best_pos.is_none_or(|(bx, by): (f64, f64)| x * u.0 + y * u.1 > bx * u.0 + by * u.1 + 1e-12))
            } else {
                v > best_val + 1e-12
            };
            if better {
                best_val = v;
                best_pos = Some((x, y));
            }
        }
    }
    best_pos
}
