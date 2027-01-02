#[path = "planner_side_speaker.rs"]
mod speaker;

use super::*;
use speaker::side_heatmap_speaker;

/// Which world axis is held fixed for a vertical cross-section heatmap.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub enum SideAxis {
    /// Fixed `x`, plotting `(Y, Z)` — Left / Right wall views and 3D X cutting plane.
    #[default]
    X,
    /// Fixed `y`, plotting `(X, Z)` — Front / Back wall views.
    Y,
}

impl SideAxis {
    #[inline]
    pub(crate) fn xy(self, slice: f64, u: f64) -> (f64, f64) {
        match self {
            SideAxis::X => (slice, u),
            SideAxis::Y => (u, slice),
        }
    }
}

/// Fixed coordinate (m) along `axis` of the vertical cross-section shown for `kind` in Side view.
pub fn side_slice_pos(layout: &Layout, kind: MapKind, axis: SideAxis) -> f64 {
    let room = safe_room(layout.room);
    let p = match kind {
        MapKind::Speaker { index, .. } => {
            layout.speakers.get(index).map_or_else(|| room.clamp(layout.seat, 0.05), |sp| room.clamp(sp.pos, 0.05))
        }
        MapKind::Seat | MapKind::Frequency { .. } | MapKind::Clarity => room.clamp(layout.seat, 0.05),
    };
    match axis {
        SideAxis::X => p.x,
        SideAxis::Y => p.y,
    }
}

/// X coordinate (m) of the vertical `(Y, Z)` slice shown for `kind` in Side view.
pub fn side_slice_x(layout: &Layout, kind: MapKind) -> f64 {
    side_slice_pos(layout, kind, SideAxis::X)
}

/// Compute a vertical `(Y, Z)` cross-section heatmap at [`side_slice_x`].
///
/// Columns (`nx`) run along `Y` from front wall (`0`) to back wall (`room.length`);
/// rows (`ny`) run along `Z` from top (`room.max_height()`) down to floor (`0`).
/// Cells outside the room cross-section (cutouts or above a sloped ceiling) are `NaN`.
pub fn side_heatmap(layout: &Layout, kind: MapKind, cells_per_m: f64, cancel: &AtomicBool) -> Option<Heatmap> {
    side_heatmap_at(layout, kind, side_slice_x(layout, kind), cells_per_m, cancel)
}

/// Compute a vertical `(Y, Z)` cross-section heatmap at an arbitrary `x_slice` (m), clamped inside
/// the room's width.
pub fn side_heatmap_at(
    layout: &Layout,
    kind: MapKind,
    x_slice: f64,
    cells_per_m: f64,
    cancel: &AtomicBool,
) -> Option<Heatmap> {
    side_heatmap_on_axis(layout, kind, SideAxis::X, x_slice, cells_per_m, cancel)
}

/// Compute a vertical cross-section heatmap holding `axis` fixed at `slice_pos` (m):
/// - [`SideAxis::X`]: columns run along `Y` (`0..room.length`), rows top-to-bottom along `Z`.
/// - [`SideAxis::Y`]: columns run along `X` (`0..room.width`), rows top-to-bottom along `Z`.
///
/// Cells outside the room cross-section (cutouts or above a sloped ceiling) are `NaN`.
pub fn side_heatmap_on_axis(
    layout: &Layout,
    kind: MapKind,
    axis: SideAxis,
    slice_pos: f64,
    cells_per_m: f64,
    cancel: &AtomicBool,
) -> Option<Heatmap> {
    if cancel.load(Ordering::Relaxed) {
        return None;
    }
    let room = safe_room(layout.room);
    let res = if cells_per_m.is_finite() && cells_per_m > 0.0 { cells_per_m } else { 4.0 };
    let (span, fixed_max) = match axis {
        SideAxis::X => (room.length, room.width),
        SideAxis::Y => (room.width, room.length),
    };
    let max_h = room.max_height();
    let nx = ((span * res).round() as usize).clamp(4, 96);
    let ny = ((max_h * res).round() as usize).clamp(4, 96);
    let us: Vec<f64> = (0..nx).map(|i| (i as f64 + 0.5) * span / nx as f64).collect();
    let zs: Vec<f64> = (0..ny).map(|j| max_h - (j as f64 + 0.5) * max_h / ny as f64).collect();
    let slice = if slice_pos.is_finite() {
        slice_pos.clamp(0.02, (fixed_max - 0.02).max(0.02))
    } else {
        side_slice_pos(layout, kind, axis)
    };

    match kind {
        MapKind::Seat => side_heatmap_seat(layout, room, axis, slice, &us, &zs, cancel),
        MapKind::Speaker { index, mirror } => {
            side_heatmap_speaker(layout, room, axis, slice, index, mirror, &us, &zs, cancel)
        }
        MapKind::Frequency { hz } => side_heatmap_frequency(layout, room, axis, slice, hz, &us, &zs, cancel),
        MapKind::Clarity => {
            let (values, at_seat) = match axis {
                SideAxis::X => crate::acoustics::clarity_side_map(layout, slice, &us, &zs, cancel)?,
                SideAxis::Y => crate::acoustics::clarity_side_map_y(layout, slice, &us, &zs, cancel)?,
            };
            Some(Heatmap { kind, nx, ny, values, phase: None, best: None, current: Some(at_seat) })
        }
    }
}

fn in_side_slice(room: RoomDims, x: f64, y: f64, z: f64) -> bool {
    room.contains_xy(x, y) && z > 0.0 && z <= room.ceiling_height_at(x, y)
}

fn side_heatmap_seat(
    layout: &Layout,
    room: RoomDims,
    axis: SideAxis,
    slice: f64,
    us: &[f64],
    zs: &[f64],
    cancel: &AtomicBool,
) -> Option<Heatmap> {
    let nx = us.len();
    let ny = zs.len();
    let grid = BassGrid::for_limits(layout.rating_limits);
    let kernel = RoomKernel::for_layout(room, layout, &grid);
    if cancel.load(Ordering::Relaxed) {
        return None;
    }

    let n_modes = kernel.model.modes.len();
    let (b_roles, n_mains, n_subs) = bass_roles(&layout.speakers);
    let both_groups = n_mains > 0 && n_subs > 0;
    let has_speakers = n_mains > 0 || n_subs > 0;
    let (b_re, b_im, bs_re, bs_im, eff_xo) =
        heatmap_general::build_seat_basis_spectra(layout, room, &kernel, &grid, &b_roles, n_mains, n_subs, None);

    let b_band = effective_boundary_band(layout, eff_xo);
    let rear_is_x = speakers_rear_is_x(&layout.speakers, |i| layout.speakers[i].pos);
    let boundary_pow = boundary_powers(room, &layout.speakers, layout.wall_construction, rear_is_x, b_band);
    let lr = find_lr(&layout.speakers).map(|(li, ri)| (layout.speakers[li].pos, layout.speakers[ri].pos));
    let obstacles = direct_obstacles(room, &layout.objects);
    let has_sub = n_subs > 0;
    let eq = layout.eq;
    let target_db = grid.target_curve(layout.bass_shelf_db);

    let n_threads = crate::threads::sim_worker_count(ny);
    let chunk_rows = ny.div_ceil(n_threads);
    let mut values = vec![f64::NAN; nx * ny];

    let b_re_ref = &b_re;
    let b_im_ref = &b_im;
    let bs_re_ref = &bs_re;
    let bs_im_ref = &bs_im;
    let model_ref = &kernel.model;
    let boundary_ref = &boundary_pow;
    let obstacles_ref = &obstacles;
    let refl = ReflectionCache::new(room, layout).with_speakers(&obstacles, &layout.speakers);
    let refl_ref = &refl;
    let target_db_ref = &target_db;
    let grid_ref = &grid;

    std::thread::scope(|scope| {
        for (chunk_idx, chunk) in values.chunks_mut(chunk_rows * nx).enumerate() {
            let j_start = chunk_idx * chunk_rows;
            let rows_in_chunk = chunk.len() / nx;
            scope.spawn(move || {
                crate::threads::lower_current_thread_priority();
                let mut shp = vec![0.0; n_modes];
                let mut m_re = [0.0; FINE_POINTS];
                let mut m_im = [0.0; FINE_POINTS];
                let mut s_re = [0.0; FINE_POINTS];
                let mut s_im = [0.0; FINE_POINTS];
                let mut pt_pw = [0.0; FINE_POINTS];
                let mut area_pw = [0.0; FINE_POINTS];
                let mut pt_curves = [[0.0; OUT_POINTS]; 5];
                let n_area = area_count(layout.area);
                let seat_w = crate::seat_weights::normalize(layout.seat_weights, n_area);

                for local_j in 0..rows_in_chunk {
                    if cancel.load(Ordering::Relaxed) {
                        return;
                    }
                    let z = zs[j_start + local_j];
                    let row = &mut chunk[local_j * nx..(local_j + 1) * nx];
                    for (i, &u) in us.iter().enumerate() {
                        let (x, y) = axis.xy(slice, u);
                        if !in_side_slice(room, x, y, z) {
                            continue;
                        }
                        if !has_speakers {
                            row[i] = 0.0;
                            continue;
                        }
                        let ceil = room.ceiling_height_at(x, y);
                        let cell = Point3::new(x, y, z.clamp(0.02, (ceil - 0.02).max(0.02)));
                        let (pts_arr, np) =
                            listening_points(room, cell, layout.area, snap8(listener_facing(cell, &layout.speakers)));
                        let align_dt = if both_groups && layout.sub_use_delay {
                            sub_align_dt(room, pts_arr[0], &layout.speakers)
                        } else {
                            0.0
                        };
                        area_pw.fill(0.0);
                        for (pi, &pt) in pts_arr.iter().take(np).enumerate() {
                            model_ref.shapes_into(&pt, &mut shp);
                            if both_groups {
                                eval_x_complex(b_re_ref, b_im_ref, n_modes, &shp, &mut m_re, &mut m_im);
                                eval_x_complex(bs_re_ref, bs_im_ref, n_modes, &shp, &mut s_re, &mut s_im);
                                combine_aligned_power(&m_re, &m_im, &s_re, &s_im, &grid_ref.fine, align_dt, &mut pt_pw);
                            } else {
                                eval_x_power(b_re_ref, b_im_ref, n_modes, &shp, None, None, &mut pt_pw);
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
                            grid_ref,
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
    let current = Some(eval_overall_with_kernel_full(layout, &kernel, &grid) / 100.0);
    Some(Heatmap { kind: MapKind::Seat, nx, ny, values, phase: None, best: None, current })
}

#[allow(clippy::too_many_arguments)]
fn side_heatmap_frequency(
    layout: &Layout,
    room: RoomDims,
    axis: SideAxis,
    slice: f64,
    hz: f64,
    us: &[f64],
    zs: &[f64],
    cancel: &AtomicBool,
) -> Option<Heatmap> {
    let nx = us.len();
    let ny = zs.len();
    let kind = MapKind::Frequency { hz };
    if layout.speakers.is_empty() {
        let mut values = vec![f64::NAN; nx * ny];
        let mut phase = vec![f64::NAN; nx * ny];
        for (j, &z) in zs.iter().enumerate() {
            for (i, &u) in us.iter().enumerate() {
                let (x, y) = axis.xy(slice, u);
                if in_side_slice(room, x, y, z) {
                    values[j * nx + i] = 0.0;
                    phase[j * nx + i] = 0.0;
                }
            }
        }
        return Some(Heatmap { kind, nx, ny, values, phase: Some(phase), best: None, current: None });
    }

    let freq = if hz.is_finite() { hz.clamp(10.0, 500.0) } else { 60.0 };
    let f_max = MODAL_MAX_HZ.max(freq * 1.35).min(600.0);
    let rt60 = super::calibration::effective_rt60_s(layout);
    let mut model = ModalModel::new(room, f_max, rt60, SPEED_OF_SOUND);
    super::wall_construction::apply_wall_model(&mut model, layout.wall_construction);
    crate::treatment::apply_modal_damping_typed(&mut model, &layout.objects, &layout.panel_types);
    if cancel.load(Ordering::Relaxed) {
        return None;
    }

    let seat = room.clamp(layout.seat, 0.05);
    let n_modes = model.modes.len();
    let weights = standing_wave_mode_weights(layout, room, seat, &model, freq);

    let scale = 4.0 * PI * SPEED_OF_SOUND * SPEED_OF_SOUND / room.volume();
    let w = 2.0 * PI * freq;
    let w2 = w * w;
    let mut c_re = vec![0.0; n_modes];
    let mut c_im = vec![0.0; n_modes];
    for (mi, m) in model.modes.iter().enumerate() {
        let g = weights[mi];
        if g.re == 0.0 && g.im == 0.0 {
            continue;
        }
        let re_den = m.omega * m.omega - w2;
        let im_den = 2.0 * m.delta * w;
        let factor = scale / (m.lambda * (re_den * re_den + im_den * im_den));
        let kr = factor * re_den;
        let ki = -factor * im_den;
        c_re[mi] = kr * g.re - ki * g.im;
        c_im[mi] = kr * g.im + ki * g.re;
    }

    let n_threads = crate::threads::sim_worker_count(ny);
    let chunk_rows = ny.div_ceil(n_threads);
    let mut values = vec![f64::NAN; nx * ny];
    let mut phase = vec![f64::NAN; nx * ny];
    let c_re_ref = &c_re;
    let c_im_ref = &c_im;
    let model_ref = &model;

    std::thread::scope(|scope| {
        for (chunk_idx, (v_chunk, p_chunk)) in
            values.chunks_mut(chunk_rows * nx).zip(phase.chunks_mut(chunk_rows * nx)).enumerate()
        {
            let j_start = chunk_idx * chunk_rows;
            let rows_in_chunk = v_chunk.len() / nx;
            scope.spawn(move || {
                crate::threads::lower_current_thread_priority();
                let mut buf = vec![0.0; n_modes];
                for local_j in 0..rows_in_chunk {
                    if cancel.load(Ordering::Relaxed) {
                        return;
                    }
                    let z = zs[j_start + local_j];
                    let v_row = &mut v_chunk[local_j * nx..(local_j + 1) * nx];
                    let p_row = &mut p_chunk[local_j * nx..(local_j + 1) * nx];
                    for (i, &u) in us.iter().enumerate() {
                        let (x, y) = axis.xy(slice, u);
                        if !in_side_slice(room, x, y, z) {
                            continue;
                        }
                        let ceil = room.ceiling_height_at(x, y);
                        let zc = z.clamp(0.01, (ceil - 0.01).max(0.01));
                        model_ref.shapes_into(&Point3::new(x, y, zc), &mut buf);
                        let (mut pr, mut pi) = (0.0, 0.0);
                        for k in 0..n_modes {
                            pr += buf[k] * c_re_ref[k];
                            pi += buf[k] * c_im_ref[k];
                        }
                        v_row[i] = lin_to_db(pr.hypot(pi));
                        p_row[i] = pi.atan2(pr);
                    }
                }
            });
        }
    });

    if cancel.load(Ordering::Relaxed) {
        return None;
    }
    let (sum, cnt) = values.iter().filter(|v| v.is_finite()).fold((0.0, 0usize), |(s, n), &v| (s + v, n + 1));
    if cnt > 0 {
        let mean = sum / cnt as f64;
        for v in &mut values {
            if v.is_finite() {
                *v -= mean;
            }
        }
    }
    Some(Heatmap { kind, nx, ny, values, phase: Some(phase), best: None, current: None })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::room::{CutoutCorner, Footprint};

    #[test]
    fn side_heatmap_matches_floor_heatmap_along_shared_line() {
        let room = RoomDims::new(4.5, 6.0, 2.6);
        let mut layout = Layout::preset(room, LayoutPreset::StereoSub);
        // Align seat.x, L.x, and seat.z to exact grid cell centres at 2 cells/m:
        // nx_floor = 9 (dx = 0.5, cell 4 = 2.25), ny_floor = 12 (dy = 0.5),
        // nz_side = 5 (dz = 0.52, row 2 = 2.6 - 2.5*0.52 = 1.30).
        layout.seat = Point3::new(2.25, 3.75, 1.30);
        layout.speakers[0].pos = Point3::new(1.25, 0.75, 1.30);
        layout.speakers[1].pos = Point3::new(3.25, 0.75, 1.30);
        let cancel = AtomicBool::new(false);

        for kind in [MapKind::Seat, MapKind::Speaker { index: 0, mirror: true }, MapKind::Clarity] {
            let floor = heatmap(&layout, kind, 2.0, &cancel).unwrap();
            let side = side_heatmap(&layout, kind, 2.0, &cancel).unwrap();
            assert_eq!(side.nx, floor.ny);
            let x_col = match kind {
                MapKind::Speaker { .. } => 2, // (2 + 0.5) * 0.5 = 1.25
                _ => 4,                       // (4 + 0.5) * 0.5 = 2.25
            };
            let z_row = 2; // 2.6 - (2 + 0.5) * 0.52 = 1.30
            for yi in 0..side.nx {
                let fv = floor.values[yi * floor.nx + x_col];
                let sv = side.values[z_row * side.nx + yi];
                assert!((fv - sv).abs() < 1e-6, "kind={kind:?} yi={yi}: floor={fv} vs side={sv}");
            }
        }
    }

    #[test]
    fn side_heatmap_frequency_shows_vertical_mode_variation_and_masks_sloped_and_l_rooms() {
        let flat = RoomDims::new(4.5, 6.0, 2.6);
        let layout = Layout::preset(flat, LayoutPreset::StereoSub);
        let cancel = AtomicBool::new(false);
        // First vertical axial mode c / (2 * 2.6) ≈ 66 Hz.
        let hm = side_heatmap(&layout, MapKind::Frequency { hz: 66.0 }, 4.0, &cancel).unwrap();
        let top = hm.values[hm.nx / 2];
        let mid = hm.values[(hm.ny / 2) * hm.nx + hm.nx / 2];
        let bot = hm.values[(hm.ny - 1) * hm.nx + hm.nx / 2];
        assert!(top.is_finite() && mid.is_finite() && bot.is_finite());
        // Pressure antinodes at floor/ceiling vs nodal dip near mid-height.
        assert!(top > mid + 3.0 && bot > mid + 3.0, "top={top} mid={mid} bot={bot}");

        // Sloped + L-shaped room masks cells above the roof and inside the cutout.
        let shaped = RoomDims {
            footprint: Footprint::LShape { corner: CutoutCorner::BackRight, cut_width: 2.0, cut_length: 2.0 },
            ..RoomDims::slanted(5.0, 6.0, 2.0, 3.4, SlopeWall::Back)
        };
        let mut l = Layout::preset(shaped, LayoutPreset::Stereo);
        l.seat = Point3::new(4.0, 2.0, 1.1); // x=4.0 is inside front wing, outside BackRight cutout (y > 4)
        let s = side_heatmap(&l, MapKind::Seat, 4.0, &cancel).unwrap();
        // Top-left cell (near front wall y≈0, z≈3.4) is above the 2.0 m front ceiling -> NaN.
        assert!(s.values[0].is_nan());
        // Back-bottom cell (near y≈6, z≈0) at x=4.0 is in the BackRight cutout -> NaN.
        assert!(s.values[(s.ny - 1) * s.nx + (s.nx - 1)].is_nan());
        // Front-bottom cell (y≈1.5, z≈0.5) is inside the room -> finite.
        let mid_y = s.nx / 4;
        let low_z = s.ny - 2;
        assert!(s.values[low_z * s.nx + mid_y].is_finite());
    }

    #[test]
    fn side_heatmap_y_axis_matches_floor_heatmap_along_shared_line() {
        let room = RoomDims::new(4.5, 6.0, 2.6);
        let mut layout = Layout::preset(room, LayoutPreset::StereoSub);
        // Align seat.y, L.y, and seat.z to exact grid cell centres at 2 cells/m:
        // nx_floor = 9 (dx = 0.5), ny_floor = 12 (dy = 0.5, row 7 = 3.75, row 1 = 0.75),
        // nz_side = 5 (dz = 0.52, row 2 = 1.30).
        layout.seat = Point3::new(2.25, 3.75, 1.30);
        layout.speakers[0].pos = Point3::new(1.25, 0.75, 1.30);
        layout.speakers[1].pos = Point3::new(3.25, 0.75, 1.30);
        let cancel = AtomicBool::new(false);

        for kind in [MapKind::Seat, MapKind::Speaker { index: 0, mirror: true }, MapKind::Clarity] {
            let floor = heatmap(&layout, kind, 2.0, &cancel).unwrap();
            let y_slice = side_slice_pos(&layout, kind, SideAxis::Y);
            let side = side_heatmap_on_axis(&layout, kind, SideAxis::Y, y_slice, 2.0, &cancel).unwrap();
            assert_eq!(side.nx, floor.nx);
            let y_row = match kind {
                MapKind::Speaker { .. } => 1, // (1 + 0.5) * 0.5 = 0.75
                _ => 7,                       // (7 + 0.5) * 0.5 = 3.75
            };
            let z_row = 2;
            for xi in 0..side.nx {
                let fv = floor.values[y_row * floor.nx + xi];
                let sv = side.values[z_row * side.nx + xi];
                assert!((fv - sv).abs() < 1e-6, "kind={kind:?} xi={xi}: floor={fv} vs side_y={sv}");
            }
        }
    }

    #[test]
    fn side_heatmap_y_axis_shows_vertical_mode_variation_and_masks_sloped_and_cutout_rooms() {
        let flat = RoomDims::new(4.5, 6.0, 2.6);
        let layout = Layout::preset(flat, LayoutPreset::StereoSub);
        let cancel = AtomicBool::new(false);
        let y_slice = side_slice_pos(&layout, MapKind::Frequency { hz: 66.0 }, SideAxis::Y);
        let hm =
            side_heatmap_on_axis(&layout, MapKind::Frequency { hz: 66.0 }, SideAxis::Y, y_slice, 4.0, &cancel).unwrap();
        let top = hm.values[hm.nx / 2];
        let mid = hm.values[(hm.ny / 2) * hm.nx + hm.nx / 2];
        let bot = hm.values[(hm.ny - 1) * hm.nx + hm.nx / 2];
        assert!(top.is_finite() && mid.is_finite() && bot.is_finite());
        assert!(top > mid + 3.0 && bot > mid + 3.0, "top={top} mid={mid} bot={bot}");

        let shaped = RoomDims {
            footprint: Footprint::LShape { corner: CutoutCorner::BackRight, cut_width: 2.0, cut_length: 2.0 },
            ..RoomDims::slanted(5.0, 6.0, 2.0, 3.4, SlopeWall::Right)
        };
        let mut l = Layout::preset(shaped, LayoutPreset::Stereo);
        l.seat = Point3::new(2.0, 4.5, 1.1); // y = 4.5 cuts into BackRight cutout (x > 3)
        let s = side_heatmap_on_axis(&l, MapKind::Seat, SideAxis::Y, l.seat.y, 4.0, &cancel).unwrap();
        // Top-left cell (x≈0, z≈3.4) is above the 2.0 m left ceiling -> NaN.
        assert!(s.values[0].is_nan());
        // Right-bottom cell (x≈5, z≈0) at y=4.5 is in the BackRight cutout -> NaN.
        assert!(s.values[(s.ny - 1) * s.nx + (s.nx - 1)].is_nan());
        // Left-bottom cell (x≈1.25, z≈0.5) is inside the room -> finite.
        assert!(s.values[(s.ny - 2) * s.nx + (s.nx / 4)].is_finite());
    }
}
