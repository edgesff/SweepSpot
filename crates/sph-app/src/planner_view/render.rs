//! Heatmap image rendering for the Room planner: bilinear interpolation with soft NaN edges,
//! stretched quality maps with topographic contour lines, static standing-wave dB maps, and a
//! precomputed complex field for fast (< 10 ms) 30 fps standing-wave animation.

use slint::{Color, Image, Rgba8Pixel, SharedPixelBuffer};
use sph_core::planner::{Heatmap, MapKind};
use std::f64::consts::PI;

/// Quality colour ramp stops: red → amber → green.
pub const QUALITY_LO: (u8, u8, u8) = (239, 68, 68); // #ef4444
pub const QUALITY_MID: (u8, u8, u8) = (245, 158, 11); // #f59e0b
pub const QUALITY_HI: (u8, u8, u8) = (34, 197, 94); // #22c55e

/// Frequency diverging colour stops: blue (quiet) → transparent (0 dB) → red (loud).
pub const FREQ_LO: (u8, u8, u8) = (59, 130, 246); // #3b82f6
pub const FREQ_HI: (u8, u8, u8) = (239, 68, 68); // #ef4444

/// Contour levels in the stretched 0..1 quality range (dividing the map into 5 bands).
const CONTOUR_LEVELS: [f32; 4] = [0.20, 0.40, 0.60, 0.80];

/// Period of one visual standing-wave cycle, seconds.
pub const WAVE_CYCLE_S: f64 = 1.2;

/// Maximum pixel dimension for quality maps (about the size it is drawn at, so the contour
/// lines stay crisp instead of being stretched).
const QUALITY_MAX_SIDE: usize = 960;
/// Pixels per heatmap cell for quality maps (before the `QUALITY_MAX_SIDE` cap).
const QUALITY_PX_PER_CELL: f64 = 14.0;
/// Maximum pixel dimension for standing-wave maps (keeps 30 fps wave frames well under 10 ms).
const FREQ_MAX_SIDE: usize = 420;

/// Colour ramp endpoints and percentile bounds produced alongside a rendered map.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RampInfo {
    /// 5th percentile of quality values (0..1) for Seat/Speaker, or -12.0 for Frequency.
    pub lo: f64,
    /// 95th percentile of quality values (0..1) for Seat/Speaker, or +12.0 for Frequency.
    pub hi: f64,
    pub has_data: bool,
}

/// Precomputed bilinearly interpolated complex pressure field for animating a standing wave
/// at 30 fps without per-pixel trigonometry or re-sampling.
#[derive(Clone, Debug)]
pub struct WaveField {
    pub width: usize,
    pub height: usize,
    pub re: Vec<f32>,
    pub im: Vec<f32>,
    pub cov: Vec<f32>,
}

/// Everything rendered on a worker thread (all `Send`), ready to turn into a Slint `Image` on
/// the UI thread with zero heavy work left.
#[derive(Clone)]
pub struct RenderedHeatmap {
    pub buffer: SharedPixelBuffer<Rgba8Pixel>,
    pub ramp: RampInfo,
    pub wave: Option<WaveField>,
}

pub fn color_rgb((r, g, b): (u8, u8, u8)) -> Color {
    Color::from_rgb_u8(r, g, b)
}

/// Transparent 1 × 1 image used when the heatmap is off or empty.
pub fn empty_buffer() -> SharedPixelBuffer<Rgba8Pixel> {
    let mut buf = SharedPixelBuffer::<Rgba8Pixel>::new(1, 1);
    buf.make_mut_slice()[0] = Rgba8Pixel { r: 0, g: 0, b: 0, a: 0 };
    buf
}

pub fn empty_image() -> Image {
    Image::from_rgba8(empty_buffer())
}

/// Output image dimensions: ~7 px per cell, clamped so neither side exceeds `max_side`.
pub fn image_size(nx: usize, ny: usize, max_side: usize) -> (usize, usize) {
    image_size_at(nx, ny, max_side, 7.0)
}

fn image_size_at(nx: usize, ny: usize, max_side: usize, px_per_cell: f64) -> (usize, usize) {
    let nx = nx.max(1);
    let ny = ny.max(1);
    let max_side = max_side.max(1);
    let scale = px_per_cell.min(max_side as f64 / nx.max(ny) as f64).max(1.0);
    let w = ((nx as f64 * scale).round() as usize).clamp(1, max_side);
    let h = ((ny as f64 * scale).round() as usize).clamp(1, max_side);
    (w, h)
}

/// Linearly interpolated percentile `p` (0..=1) of an already-sorted non-empty slice.
pub fn percentile_sorted(sorted: &[f64], p: f64) -> f64 {
    debug_assert!(!sorted.is_empty());
    if sorted.len() == 1 {
        return sorted[0];
    }
    let idx = p.clamp(0.0, 1.0) * (sorted.len() - 1) as f64;
    let lo = idx.floor() as usize;
    let hi = (lo + 1).min(sorted.len() - 1);
    let frac = idx - lo as f64;
    sorted[lo] + (sorted[hi] - sorted[lo]) * frac
}

/// 5th–95th percentile range of finite values in `values`.
pub fn percentile_range(values: &[f64]) -> Option<(f64, f64)> {
    let mut finite: Vec<f64> = values.iter().copied().filter(|v| v.is_finite()).collect();
    if finite.is_empty() {
        return None;
    }
    finite.sort_by(f64::total_cmp);
    Some((percentile_sorted(&finite, 0.05), percentile_sorted(&finite, 0.95)))
}

/// Smooth red → amber → green colour ramp for quality `t` in `0..=1`.
pub fn quality_color(t: f64) -> (u8, u8, u8) {
    let t = t.clamp(0.0, 1.0);
    let (a, b, u) =
        if t <= 0.5 { (QUALITY_LO, QUALITY_MID, t * 2.0) } else { (QUALITY_MID, QUALITY_HI, (t - 0.5) * 2.0) };
    let lerp = |x: u8, y: u8| (x as f64 + (y as f64 - x as f64) * u).round().clamp(0.0, 255.0) as u8;
    (lerp(a.0, b.0), lerp(a.1, b.1), lerp(a.2, b.2))
}

/// Diverging blue (negative) → transparent (0) → red (positive) colour + alpha for `s` in `-1..=1`.
pub fn diverging_pixel(s: f64, base_alpha: f64, coverage: f64) -> Rgba8Pixel {
    if !s.is_finite() || coverage <= 1e-6 {
        return Rgba8Pixel { r: 0, g: 0, b: 0, a: 0 };
    }
    let s = s.clamp(-1.0, 1.0);
    let mag = s.abs();
    // Slight curve boosts moderate ±3..±6 dB variations while keeping 0 completely transparent.
    let shaped = (mag * (1.25 - 0.25 * mag)).clamp(0.0, 1.0);
    let a = (shaped * base_alpha * coverage * 255.0).round().clamp(0.0, 255.0) as u8;
    if a == 0 {
        return Rgba8Pixel { r: 0, g: 0, b: 0, a: 0 };
    }
    let (r, g, b) = if s >= 0.0 { FREQ_HI } else { FREQ_LO };
    Rgba8Pixel { r, g, b, a }
}

/// Bilinear sample of a row-major `nx × ny` scalar grid at fractional cell-centre coordinates
/// `(fx, fy)` where `(0.0, 0.0)` is the centre of cell `(0, 0)`.
///
/// NaN / non-finite cells contribute zero weight: returns `Some((value, coverage))` where
/// `coverage` is the total weight of finite neighbours (`0..=1`, producing soft anti-aliased
/// edges next to disallowed regions), or `None` if all four neighbours are non-finite.
pub fn sample_bilinear(values: &[f64], nx: usize, ny: usize, fx: f64, fy: f64) -> Option<(f64, f64)> {
    if nx == 0 || ny == 0 || values.len() < nx * ny {
        return None;
    }
    let i0 = fx.floor() as isize;
    let j0 = fy.floor() as isize;
    let tx = fx - i0 as f64;
    let ty = fy - j0 as f64;
    let clamp_i = |i: isize| i.clamp(0, nx as isize - 1) as usize;
    let clamp_j = |j: isize| j.clamp(0, ny as isize - 1) as usize;

    let corners = [
        ((1.0 - tx) * (1.0 - ty), values[clamp_j(j0) * nx + clamp_i(i0)]),
        (tx * (1.0 - ty), values[clamp_j(j0) * nx + clamp_i(i0 + 1)]),
        ((1.0 - tx) * ty, values[clamp_j(j0 + 1) * nx + clamp_i(i0)]),
        (tx * ty, values[clamp_j(j0 + 1) * nx + clamp_i(i0 + 1)]),
    ];
    let mut v_sum = 0.0;
    let mut w_sum = 0.0;
    for (w, v) in corners {
        if v.is_finite() {
            v_sum += w * v;
            w_sum += w;
        }
    }
    if w_sum <= 1e-6 {
        None
    } else {
        Some((v_sum / w_sum, w_sum.clamp(0.0, 1.0)))
    }
}

/// Bilinear sample of a heatmap at physical room coordinates `(x, y)` in metres.
pub fn sample_heatmap_at_m(hm: &Heatmap, room_w: f64, room_l: f64, x: f64, y: f64) -> Option<f64> {
    if room_w <= 0.0 || room_l <= 0.0 || hm.nx == 0 || hm.ny == 0 {
        return None;
    }
    let fx = x / room_w * hm.nx as f64 - 0.5;
    let fy = y / room_l * hm.ny as f64 - 0.5;
    sample_bilinear(&hm.values, hm.nx, hm.ny, fx, fy).map(|(v, _)| v)
}

#[inline]
fn smoothstep01(x: f64) -> f64 {
    let t = x.clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// Base opacity for the heatmap overlay (slightly richer in dark theme).
pub fn base_alpha(dark: bool) -> f64 {
    if dark {
        0.64
    } else {
        0.58
    }
}

/// Render a `Heatmap` into a `SharedPixelBuffer<Rgba8Pixel>` (plus legend bounds and, for
/// frequency maps, the precomputed `WaveField`). Safe to run on a background thread.
pub fn render_heatmap(hm: &Heatmap, dark: bool) -> RenderedHeatmap {
    if hm.nx == 0 || hm.ny == 0 || hm.values.len() < hm.nx * hm.ny {
        return RenderedHeatmap {
            buffer: empty_buffer(),
            ramp: RampInfo { lo: 0.0, hi: 1.0, has_data: false },
            wave: None,
        };
    }
    match hm.kind {
        MapKind::Seat | MapKind::Speaker { .. } => render_quality_map(hm, dark),
        MapKind::Frequency { .. } => render_frequency_map(hm, dark),
        // Clarity in dB onto the quality scale (red blurred → green clear); the ramp's ends go
        // back to dB with `clarity_db`.
        MapKind::Clarity => {
            let q = Heatmap { values: hm.values.iter().map(|&db| clarity_q(db)).collect(), ..hm.clone() };
            render_quality_map(&q, dark)
        }
    }
}

/// Clarity C50 (dB) that maps to quality 0 and 1 on a clarity map.
pub const CLARITY_DB_RANGE: (f64, f64) = (-6.0, 6.0);

/// Clarity C50 (dB) on the 0..1 quality scale (not clamped: the map stretches its own range).
pub fn clarity_q(db: f64) -> f64 {
    (db - CLARITY_DB_RANGE.0) / (CLARITY_DB_RANGE.1 - CLARITY_DB_RANGE.0)
}

/// Inverse of [`clarity_q`].
pub fn clarity_db(q: f64) -> f64 {
    CLARITY_DB_RANGE.0 + q * (CLARITY_DB_RANGE.1 - CLARITY_DB_RANGE.0)
}

/// `values` with every non-finite cell replaced by the average of its finite neighbours,
/// growing inward ring by ring, so smooth interpolation never fades or steps at a gap.
/// `None` if nothing is finite.
pub fn fill_gaps(values: &[f64], nx: usize, ny: usize) -> Option<Vec<f64>> {
    let mut out = values.to_vec();
    if !out.iter().any(|v| v.is_finite()) {
        return None;
    }
    loop {
        let mut next = out.clone();
        let mut missing = false;
        for j in 0..ny {
            for i in 0..nx {
                if out[j * nx + i].is_finite() {
                    continue;
                }
                let (mut sum, mut n) = (0.0, 0.0);
                for (dj, di) in [(-1, 0), (1, 0), (0, -1), (0, 1), (-1, -1), (-1, 1), (1, -1), (1, 1)] {
                    let (jj, ii) = (j as isize + dj, i as isize + di);
                    if jj < 0 || ii < 0 || jj >= ny as isize || ii >= nx as isize {
                        continue;
                    }
                    let v = out[jj as usize * nx + ii as usize];
                    if v.is_finite() {
                        let w = if dj != 0 && di != 0 { 0.7 } else { 1.0 };
                        sum += w * v;
                        n += w;
                    }
                }
                if n > 0.0 {
                    next[j * nx + i] = sum / n;
                } else {
                    missing = true;
                }
            }
        }
        out = next;
        if !missing {
            return Some(out);
        }
    }
}

/// Catmull-Rom weights for fractional offset `t` (0..1) between the 2nd and 3rd of 4 samples.
#[inline]
fn catmull_rom(t: f64) -> [f64; 4] {
    let t2 = t * t;
    let t3 = t2 * t;
    [0.5 * (-t3 + 2.0 * t2 - t), 0.5 * (3.0 * t3 - 5.0 * t2 + 2.0), 0.5 * (-3.0 * t3 + 4.0 * t2 + t), 0.5 * (t3 - t2)]
}

/// Bicubic (Catmull-Rom) sample of a gap-free row-major grid at cell-centre coordinates.
pub fn sample_bicubic(values: &[f64], nx: usize, ny: usize, fx: f64, fy: f64) -> f64 {
    let i0 = fx.floor();
    let j0 = fy.floor();
    let wx = catmull_rom(fx - i0);
    let wy = catmull_rom(fy - j0);
    let (i0, j0) = (i0 as isize, j0 as isize);
    let mut acc = 0.0;
    for (b, wyb) in wy.iter().enumerate() {
        let j = (j0 - 1 + b as isize).clamp(0, ny as isize - 1) as usize;
        let row = &values[j * nx..(j + 1) * nx];
        let mut r = 0.0;
        for (a, wxa) in wx.iter().enumerate() {
            let i = (i0 - 1 + a as isize).clamp(0, nx as isize - 1) as usize;
            r += wxa * row[i];
        }
        acc += wyb * r;
    }
    acc
}

/// Coverage of pixel `(x, y)` (image `w × h` over the room): from which neighbouring cells have
/// values (every cell does on a quality map; kept for robustness).
fn coverage_at(hm: &Heatmap, x: usize, y: usize, w: usize, h: usize) -> f64 {
    let fx = (x as f64 + 0.5) / w as f64 * hm.nx as f64 - 0.5;
    let fy = (y as f64 + 0.5) / h as f64 * hm.ny as f64 - 0.5;
    sample_bilinear(&hm.values, hm.nx, hm.ny, fx, fy).map_or(0.0, |(_, c)| smoothstep01(c))
}

fn render_quality_map(hm: &Heatmap, dark: bool) -> RenderedHeatmap {
    let empty =
        || RenderedHeatmap { buffer: empty_buffer(), ramp: RampInfo { lo: 0.0, hi: 1.0, has_data: false }, wave: None };
    let Some((p05, p95)) = percentile_range(&hm.values) else {
        return empty();
    };
    let Some(filled) = fill_gaps(&hm.values, hm.nx, hm.ny) else {
        return empty();
    };
    let (scale_lo, scale_hi) = if (p95 - p05).abs() < 1e-4 {
        let mid = 0.5 * (p05 + p95);
        ((mid - 0.05).max(0.0), (mid + 0.05).min(1.0))
    } else {
        (p05, p95)
    };
    let inv_span = 1.0 / (scale_hi - scale_lo).max(1e-6);

    let (w, h) = image_size_at(hm.nx, hm.ny, QUALITY_MAX_SIDE, QUALITY_PX_PER_CELL);
    let n = w * h;
    let mut grid_t = vec![0.0_f32; n];
    let mut grid_cov = vec![0.0_f32; n];

    // Pass 1: smooth (bicubic) stretched 0..1 quality + coverage.
    let nx_f = hm.nx as f64;
    let ny_f = hm.ny as f64;
    let inv_w = 1.0 / w as f64;
    let inv_h = 1.0 / h as f64;
    for y in 0..h {
        let fy = (y as f64 + 0.5) * inv_h * ny_f - 0.5;
        let row = y * w;
        for x in 0..w {
            let fx = (x as f64 + 0.5) * inv_w * nx_f - 0.5;
            let v = sample_bicubic(&filled, hm.nx, hm.ny, fx, fy);
            grid_t[row + x] = ((v - scale_lo) * inv_span).clamp(0.0, 1.0) as f32;
            grid_cov[row + x] = coverage_at(hm, x, y, w, h) as f32;
        }
    }

    // Pass 2: colour ramp + thin anti-aliased contour lines.
    let alpha_base = base_alpha(dark);
    let contour_ink = if dark { (12.0_f64, 15.0_f64, 22.0_f64) } else { (24.0_f64, 28.0_f64, 38.0_f64) };
    let mut buf = SharedPixelBuffer::<Rgba8Pixel>::new(w as u32, h as u32);
    let px = buf.make_mut_slice();

    for y in 0..h {
        let row = y * w;
        let row_up = if y > 0 { (y - 1) * w } else { row };
        let row_dn = if y + 1 < h { (y + 1) * w } else { row };
        for x in 0..w {
            let idx = row + x;
            let cov = grid_cov[idx] as f64;
            if cov <= 1e-4 {
                px[idx] = Rgba8Pixel { r: 0, g: 0, b: 0, a: 0 };
                continue;
            }
            let t = grid_t[idx];
            let (mut r, mut g, mut b) = {
                let (cr, cg, cb) = quality_color(t as f64);
                (cr as f64, cg as f64, cb as f64)
            };
            let mut alpha = alpha_base;

            // Gradient-normalized contour lines (the field is smooth, so they are too).
            let xl = if x > 0 { x - 1 } else { x };
            let xr = if x + 1 < w { x + 1 } else { x };
            let gx = (grid_t[row + xr] - grid_t[row + xl]) * 0.5;
            let gy = (grid_t[row_dn + x] - grid_t[row_up + x]) * 0.5;
            let grad = (gx * gx + gy * gy).sqrt();
            if grad > 1e-5 {
                let mut line = 0.0_f64;
                for level in CONTOUR_LEVELS {
                    let px_dist = (t - level).abs() / grad;
                    if px_dist < 1.3 {
                        line = line.max(((1.3 - px_dist) / 0.9).clamp(0.0, 1.0) as f64);
                    }
                }
                if line > 0.0 {
                    let darken = line * 0.40;
                    r += (contour_ink.0 - r) * darken;
                    g += (contour_ink.1 - g) * darken;
                    b += (contour_ink.2 - b) * darken;
                    alpha = (alpha + (1.0 - alpha) * line * 0.16).clamp(0.0, 1.0);
                }
            }

            let a = alpha * cov;
            px[idx] = Rgba8Pixel {
                r: r.round().clamp(0.0, 255.0) as u8,
                g: g.round().clamp(0.0, 255.0) as u8,
                b: b.round().clamp(0.0, 255.0) as u8,
                a: (a * 255.0).round().clamp(0.0, 255.0) as u8,
            };
        }
    }

    RenderedHeatmap { buffer: buf, ramp: RampInfo { lo: p05, hi: p95, has_data: true }, wave: None }
}

fn render_frequency_map(hm: &Heatmap, dark: bool) -> RenderedHeatmap {
    let (w, h) = image_size(hm.nx, hm.ny, FREQ_MAX_SIDE);
    let alpha_base = if dark { 0.68 } else { 0.62 };
    let mut buf = SharedPixelBuffer::<Rgba8Pixel>::new(w as u32, h as u32);
    let px = buf.make_mut_slice();

    let nx_f = hm.nx as f64;
    let ny_f = hm.ny as f64;
    let inv_w = 1.0 / w as f64;
    let inv_h = 1.0 / h as f64;
    let mut any_finite = false;

    for y in 0..h {
        let fy = (y as f64 + 0.5) * inv_h * ny_f - 0.5;
        let row = y * w;
        for x in 0..w {
            let fx = (x as f64 + 0.5) * inv_w * nx_f - 0.5;
            if let Some((db, cov)) = sample_bilinear(&hm.values, hm.nx, hm.ny, fx, fy) {
                any_finite = true;
                px[row + x] = diverging_pixel(db / 12.0, alpha_base, smoothstep01(cov));
            } else {
                px[row + x] = Rgba8Pixel { r: 0, g: 0, b: 0, a: 0 };
            }
        }
    }

    let wave = build_wave_field(hm, w, h);
    RenderedHeatmap { buffer: buf, ramp: RampInfo { lo: -12.0, hi: 12.0, has_data: any_finite }, wave }
}

/// Precompute the bilinearly interpolated complex field `(re, im) = |p| · (cos φ, sin φ)` at
/// pixel resolution so each wave animation frame is a single multiply-add per pixel with zero
/// phase-wrap seam artifacts.
pub fn build_wave_field(hm: &Heatmap, w: usize, h: usize) -> Option<WaveField> {
    let n_cells = hm.nx * hm.ny;
    if n_cells == 0 || hm.values.len() < n_cells || w == 0 || h == 0 {
        return None;
    }
    let phases = hm.phase.as_deref();
    let mut amps = Vec::with_capacity(n_cells);
    let mut finite_amps = Vec::with_capacity(n_cells);
    for (i, &db) in hm.values[..n_cells].iter().enumerate() {
        let ph = phases.and_then(|p| p.get(i).copied()).unwrap_or(0.0);
        if db.is_finite() && ph.is_finite() {
            let lin = 10.0_f64.powf(db.clamp(-40.0, 24.0) / 20.0);
            amps.push((lin, ph));
            finite_amps.push(lin);
        } else {
            amps.push((f64::NAN, f64::NAN));
        }
    }
    if finite_amps.is_empty() {
        return None;
    }
    finite_amps.sort_by(f64::total_cmp);
    // Normalize so the 95th-percentile antinode reaches ~1.0 (full colour saturation).
    let scale = percentile_sorted(&finite_amps, 0.95).max(1.0);
    let inv_scale = 1.0 / scale;

    let mut cell_re = Vec::with_capacity(n_cells);
    let mut cell_im = Vec::with_capacity(n_cells);
    for (lin, ph) in amps {
        if lin.is_finite() {
            let a = (lin * inv_scale).min(1.5);
            cell_re.push(a * ph.cos());
            cell_im.push(a * ph.sin());
        } else {
            cell_re.push(f64::NAN);
            cell_im.push(f64::NAN);
        }
    }

    let n_px = w * h;
    let mut re = vec![0.0_f32; n_px];
    let mut im = vec![0.0_f32; n_px];
    let mut cov = vec![0.0_f32; n_px];
    let nx_f = hm.nx as f64;
    let ny_f = hm.ny as f64;
    let inv_w = 1.0 / w as f64;
    let inv_h = 1.0 / h as f64;

    for y in 0..h {
        let fy = (y as f64 + 0.5) * inv_h * ny_f - 0.5;
        let row = y * w;
        for x in 0..w {
            let fx = (x as f64 + 0.5) * inv_w * nx_f - 0.5;
            if let (Some((r, c1)), Some((i, _))) =
                (sample_bilinear(&cell_re, hm.nx, hm.ny, fx, fy), sample_bilinear(&cell_im, hm.nx, hm.ny, fx, fy))
            {
                re[row + x] = r as f32;
                im[row + x] = i as f32;
                cov[row + x] = smoothstep01(c1) as f32;
            }
        }
    }

    Some(WaveField { width: w, height: h, re, im, cov })
}

/// Render one standing-wave animation frame at time `t_secs`:
/// `value = Re{P · e^{+j ω_vis t}} = |p| · cos(phase + ω_vis · t) = re · cos(θ) − im · sin(θ)`.
pub fn render_wave_frame(field: &WaveField, t_secs: f64, dark: bool) -> SharedPixelBuffer<Rgba8Pixel> {
    let theta = (t_secs / WAVE_CYCLE_S) * 2.0 * PI;
    let cos_t = theta.cos() as f32;
    let sin_t = theta.sin() as f32;
    let base_a = if dark { 0.68_f32 } else { 0.62_f32 } * 255.0;

    let mut buf = SharedPixelBuffer::<Rgba8Pixel>::new(field.width as u32, field.height as u32);
    let px = buf.make_mut_slice();

    for (((dst, &r), &i), &c) in px.iter_mut().zip(&field.re).zip(&field.im).zip(&field.cov) {
        if c <= 1e-4 {
            *dst = Rgba8Pixel { r: 0, g: 0, b: 0, a: 0 };
            continue;
        }
        let v = (r * cos_t - i * sin_t).clamp(-1.0, 1.0);
        let mag = v.abs();
        let shaped = (mag * (1.25 - 0.25 * mag)).min(1.0);
        let a = (shaped * base_a * c).round() as u8;
        if a == 0 {
            *dst = Rgba8Pixel { r: 0, g: 0, b: 0, a: 0 };
        } else if v >= 0.0 {
            *dst = Rgba8Pixel { r: FREQ_HI.0, g: FREQ_HI.1, b: FREQ_HI.2, a };
        } else {
            *dst = Rgba8Pixel { r: FREQ_LO.0, g: FREQ_LO.1, b: FREQ_LO.2, a };
        }
    }
    buf
}
