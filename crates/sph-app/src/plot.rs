//! Turns reports into plot geometry (SVG path commands in a 1000 × 1000 view box) and images.

use crate::{AxisTick, Curve, LegendItem};
use slint::{Color, Image, Rgba8Pixel, SharedPixelBuffer};
use sph_core::assess::SystemView;
use sph_core::groupdelay::TimeFrequencyMap;
use sph_core::insights::MeasurementReport;
use sph_core::preference::TargetCurve;
use sph_core::room::{BassMap, Ceiling, Point3, RidgeAxis, RoomDims, SlopeWall};
use std::fmt::Write;

const PALETTE: [(u8, u8, u8); 8] = [
    (59, 130, 246), // blue
    (239, 68, 68),  // red
    (16, 185, 129), // green
    (245, 158, 11), // amber
    (139, 92, 246), // violet
    (236, 72, 153), // pink
    (20, 184, 166), // teal
    (132, 204, 22), // lime
];

pub fn channel_color(channel: usize) -> Color {
    let (r, g, b) = PALETTE[channel % PALETTE.len()];
    Color::from_rgb_u8(r, g, b)
}

const TARGET_LINE: Color = Color::from_argb_u8(230, 130, 130, 130);
const TARGET_BAND: Color = Color::from_argb_u8(46, 130, 130, 130);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum View {
    Full,
    Bass,
}

impl View {
    pub fn from_index(i: i32) -> Self {
        if i == 1 {
            View::Bass
        } else {
            View::Full
        }
    }

    pub fn range(self) -> (f64, f64) {
        match self {
            View::Full => (20.0, 20_000.0),
            View::Bass => (20.0, 500.0),
        }
    }

    fn ticks(self) -> &'static [(f64, &'static str)] {
        match self {
            View::Full => &[
                (20.0, "20"),
                (50.0, "50"),
                (100.0, "100"),
                (200.0, "200"),
                (500.0, "500"),
                (1_000.0, "1k"),
                (2_000.0, "2k"),
                (5_000.0, "5k"),
                (10_000.0, "10k"),
                (20_000.0, "20k"),
            ],
            View::Bass => &[
                (20.0, "20"),
                (30.0, "30"),
                (40.0, "40"),
                (50.0, "50"),
                (60.0, "60"),
                (80.0, "80"),
                (100.0, "100"),
                (150.0, "150"),
                (200.0, "200"),
                (300.0, "300"),
                (400.0, "400"),
                (500.0, "500"),
            ],
        }
    }
}

/// How the preferred target is drawn on the response plot.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TargetMode {
    Off,
    Curve,
    Range,
}

impl TargetMode {
    pub fn from_index(i: i32) -> Self {
        match i {
            1 => TargetMode::Curve,
            2 => TargetMode::Range,
            _ => TargetMode::Off,
        }
    }
}

pub struct PlotData {
    pub curves: Vec<Curve>,
    pub grid: String,
    pub x_ticks: Vec<AxisTick>,
    pub y_ticks: Vec<AxisTick>,
    pub legend: Vec<LegendItem>,
    pub log_f_min: f32,
    pub log_f_max: f32,
    pub y_top: f32,
    pub y_bottom: f32,
    pub y_unit: &'static str,
    pub heatmap: Option<Image>,
}

/// Log-frequency × linear-value axes in the 1000 × 1000 view box.
struct Axes {
    f0: f64,
    f1: f64,
    top: f64,
    bottom: f64,
}

impl Axes {
    fn x(&self, f: f64) -> f64 {
        (f.log10() - self.f0.log10()) / (self.f1.log10() - self.f0.log10()) * 1000.0
    }

    fn y(&self, v: f64) -> f64 {
        ((self.top - v) / (self.top - self.bottom) * 1000.0).clamp(-200.0, 1200.0)
    }

    /// Open polyline through the points inside the frequency range.
    fn path(&self, grid: &[f64], values: &[f64]) -> String {
        let mut s = String::with_capacity(values.len() * 16);
        let mut first = true;
        for (f, v) in grid.iter().zip(values) {
            if *f < self.f0 * 0.97 || *f > self.f1 * 1.03 || !v.is_finite() {
                continue;
            }
            let _ = write!(s, "{}{:.1} {:.1} ", if first { "M " } else { "L " }, self.x(*f), self.y(*v));
            first = false;
        }
        s
    }

    /// Closed band between `lo` and `hi`.
    fn band(&self, grid: &[f64], lo: &[f64], hi: &[f64]) -> String {
        let pts: Vec<usize> =
            (0..grid.len()).filter(|&i| grid[i] >= self.f0 * 0.97 && grid[i] <= self.f1 * 1.03).collect();
        let mut s = String::new();
        for (k, &i) in pts.iter().enumerate() {
            let _ = write!(s, "{}{:.1} {:.1} ", if k == 0 { "M " } else { "L " }, self.x(grid[i]), self.y(hi[i]));
        }
        for &i in pts.iter().rev() {
            let _ = write!(s, "L {:.1} {:.1} ", self.x(grid[i]), self.y(lo[i]));
        }
        s.push('Z');
        s
    }

    /// Frame, vertical lines at the view's ticks, horizontal lines every `step`.
    fn grid(&self, view: View, step: f64, fmt: impl Fn(f64) -> String) -> (String, Vec<AxisTick>, Vec<AxisTick>) {
        let mut grid = String::from("M 0 0 L 1000 0 L 1000 1000 L 0 1000 Z ");
        let mut x_ticks = Vec::new();
        for &(f, label) in view.ticks() {
            let x = self.x(f);
            let _ = write!(grid, "M {x:.1} 0 L {x:.1} 1000 ");
            x_ticks.push(AxisTick { pos: (x / 1000.0) as f32, label: label.into() });
        }
        let mut y_ticks = Vec::new();
        let mut v = (self.top / step).floor() * step;
        while v >= self.bottom - 1e-9 {
            let y = self.y(v);
            let _ = write!(grid, "M 0 {y:.1} L 1000 {y:.1} ");
            y_ticks.push(AxisTick { pos: (y / 1000.0) as f32, label: fmt(v).into() });
            v -= step;
        }
        (grid, x_ticks, y_ticks)
    }

    fn data(self, view: View, step: f64, unit: &'static str, fmt: impl Fn(f64) -> String) -> PlotData {
        let (grid, x_ticks, y_ticks) = self.grid(view, step, fmt);
        PlotData {
            curves: Vec::new(),
            grid,
            x_ticks,
            y_ticks,
            legend: Vec::new(),
            log_f_min: self.f0.log10() as f32,
            log_f_max: self.f1.log10() as f32,
            y_top: self.top as f32,
            y_bottom: self.bottom as f32,
            y_unit: unit,
            heatmap: None,
        }
    }
}

fn line(commands: String, color: Color, width: f32, faded: bool) -> Curve {
    Curve { commands: commands.into(), color, width, faded, fill: Color::from_argb_u8(0, 0, 0, 0) }
}

fn legend(label: impl Into<slint::SharedString>, color: Color, kind: i32) -> LegendItem {
    LegendItem { label: label.into(), color, kind, tip: Default::default() }
}

/// A legend entry with a short label and a longer hover text.
fn legend_tip(
    label: impl Into<slint::SharedString>,
    tip: impl Into<slint::SharedString>,
    color: Color,
    kind: i32,
) -> LegendItem {
    LegendItem { label: label.into(), color, kind, tip: tip.into() }
}

/// A "nice" grid step giving about `n` divisions over `span`.
fn nice_step(span: f64, n: f64) -> f64 {
    let raw = (span / n).max(1e-6);
    let mag = 10f64.powf(raw.log10().floor());
    for m in [1.0, 2.0, 5.0, 10.0] {
        if raw <= m * mag {
            return m * mag;
        }
    }
    10.0 * mag
}

/// Target level offset that best aligns the target with the main speakers of `report`.
pub fn target_offset(report: &MeasurementReport, target: &TargetCurve) -> f64 {
    let offs: Vec<f64> =
        report.speakers.iter().filter(|s| !s.is_sub).map(|s| target.alignment_db(&report.grid, &s.curve_db)).collect();
    if offs.is_empty() {
        0.0
    } else {
        offs.iter().sum::<f64>() / offs.len() as f64
    }
}

/// Frequency response of `report`, optionally with `compare` (another position) faded behind
/// it and the preferred target (curve or range) underneath.
pub fn build_response(
    report: &MeasurementReport,
    compare: Option<(&MeasurementReport, &str)>,
    view: View,
    target: Option<(TargetCurve, TargetMode)>,
) -> PlotData {
    let (f0, f1) = view.range();
    let mut max = f64::NEG_INFINITY;
    for s in &report.speakers {
        for (f, v) in report.grid.iter().zip(&s.curve_db) {
            if *f >= f0 && *f <= f1 && v.is_finite() {
                max = max.max(*v);
            }
        }
    }
    if !max.is_finite() {
        max = 0.0;
    }
    let (span, step) = match view {
        View::Full => (50.0, 10.0),
        View::Bass => (40.0, 5.0),
    };
    let top = ((max + 3.0) / step).ceil() * step;
    let axes = Axes { f0, f1, top, bottom: top - span };

    let mut curves = Vec::new();
    let mut leg = Vec::new();
    if let Some((t, mode)) = target.filter(|(_, m)| *m != TargetMode::Off) {
        let off = target_offset(report, &t);
        let grid = &report.grid;
        if mode == TargetMode::Range {
            let (lo, hi): (Vec<f64>, Vec<f64>) =
                grid.iter().map(|&f| t.range_at(f)).map(|(l, h)| (l + off, h + off)).unzip();
            curves.push(Curve {
                commands: axes.band(grid, &lo, &hi).into(),
                color: Color::from_argb_u8(0, 0, 0, 0),
                width: 0.0,
                faded: false,
                fill: TARGET_BAND,
            });
            leg.push(legend("preferred range", TARGET_BAND.with_alpha(0.5), 1));
        }
        let tc: Vec<f64> = grid.iter().map(|&f| t.db_at(f) + off).collect();
        curves.push(line(axes.path(grid, &tc), TARGET_LINE, if mode == TargetMode::Range { 1.2 } else { 2.5 }, false));
        leg.push(legend_tip(
            "target",
            format!("Preference curve: bass shelf +{:.0} dB", t.bass_shelf_db),
            TARGET_LINE,
            0,
        ));
    }
    if let Some((cmp, name)) = compare {
        for s in &cmp.speakers {
            curves.push(line(axes.path(&cmp.grid, &s.curve_db), channel_color(s.channel), 1.5, true));
        }
        leg.push(legend_tip(
            format!("{name} (faded)"),
            format!("{name}, drawn faded for comparison"),
            Color::from_rgb_u8(150, 150, 150),
            0,
        ));
    }
    for s in &report.speakers {
        curves.push(line(axes.path(&report.grid, &s.curve_db), channel_color(s.channel), 2.0, false));
        leg.push(legend_tip(crate::view::short_label(s), s.label.clone(), channel_color(s.channel), 0));
    }

    let mut data = axes.data(view, step, "dB", |v| format!("{v:.0}"));
    data.curves = curves;
    data.legend = leg;
    data
}

/// Perceptual colormap (dark purple → orange → pale yellow), t in 0..1.
fn colormap(t: f64) -> (u8, u8, u8) {
    const STOPS: [(f64, [f64; 3]); 6] = [
        (0.0, [8.0, 6.0, 28.0]),
        (0.2, [60.0, 15.0, 110.0]),
        (0.45, [150.0, 40.0, 120.0]),
        (0.65, [222.0, 75.0, 85.0]),
        (0.85, [250.0, 160.0, 70.0]),
        (1.0, [252.0, 250.0, 190.0]),
    ];
    let t = t.clamp(0.0, 1.0);
    for w in STOPS.windows(2) {
        let ((t0, c0), (t1, c1)) = (w[0], w[1]);
        if t <= t1 {
            let u = (t - t0) / (t1 - t0);
            let c = |k: usize| (c0[k] + (c1[k] - c0[k]) * u).round() as u8;
            return (c(0), c(1), c(2));
        }
    }
    (252, 250, 190)
}

/// Dynamic range shown by the time–frequency map, dB.
pub const TF_RANGE_DB: f64 = 40.0;

/// Time–frequency map as a heatmap (x = log frequency, y = time upward), with an optional
/// group delay line (`gd` = grid and ms) over it.
pub fn build_time_frequency(
    map: &TimeFrequencyMap,
    normalize: bool,
    gd: Option<(&[f64], &[f64])>,
    view: View,
) -> PlotData {
    let (f0, f1) = view.range();
    let nf = map.freqs.len();
    let nt = map.times_ms.len();
    let t_start = *map.times_ms.first().unwrap_or(&0.0);
    let t_end = *map.times_ms.last().unwrap_or(&1.0);
    let mut buf = SharedPixelBuffer::<Rgba8Pixel>::new(nf.max(1) as u32, nt.max(1) as u32);
    {
        let px = buf.make_mut_slice();
        let col_max: Vec<f64> =
            (0..nf).map(|fi| (0..nt).map(|ti| map.at(ti, fi)).fold(f64::NEG_INFINITY, f64::max)).collect();
        for ti in 0..nt {
            let row = nt - 1 - ti; // time increases upward
            for fi in 0..nf {
                let v = map.at(ti, fi) - if normalize { col_max[fi] } else { 0.0 };
                let (r, g, b) = colormap(1.0 + v / TF_RANGE_DB);
                px[row * nf + fi] = Rgba8Pixel { r, g, b, a: 255 };
            }
        }
    }
    let span = t_end - t_start;
    let step = nice_step(span, 6.0);
    let axes = Axes { f0, f1, top: t_end, bottom: t_start };
    let mut curves = Vec::new();
    let mut leg = Vec::new();
    let zero = axes.y(0.0);
    curves.push(line(format!("M 0 {zero:.1} L 1000 {zero:.1}"), Color::from_argb_u8(140, 255, 255, 255), 1.0, false));
    if let Some((grid, ms)) = gd {
        curves.push(line(axes.path(grid, ms), Color::from_argb_u8(235, 255, 255, 255), 1.8, false));
        leg.push(legend("arrival", Color::from_rgb_u8(255, 255, 255), 0));
    }
    let (hr, hg, hb) = colormap(1.0);
    leg.push(legend(if normalize { "peak per frequency" } else { "peak" }, Color::from_rgb_u8(hr, hg, hb), 1));
    let (lr, lg, lb) = colormap(0.35);
    leg.push(legend(format!("−{:.0} dB", TF_RANGE_DB * 0.65), Color::from_rgb_u8(lr, lg, lb), 1));
    let mut data = axes.data(view, step, "ms", |v| format!("{v:.0}"));
    data.curves = curves;
    data.legend = leg;
    data.heatmap = Some(Image::from_rgba8(buf));
    data
}

const SYSTEM_COLOR: Color = Color::from_rgb_u8(99, 102, 241);
const POWER_SUM_COLOR: Color = Color::from_argb_u8(200, 160, 160, 160);
const SPREAD_BAND: Color = Color::from_argb_u8(56, 99, 102, 241);
const CROSSOVER_COLOR: Color = Color::from_argb_u8(190, 20, 184, 166);

/// The bass system as heard: the coherent sum (area average) with the seat-to-seat spread,
/// the power sum of the members (no interference) for reference, the response before the
/// subwoofer alignment, optionally another position's sum, the target, and an optional
/// vertical marker at the active crossover frequency.
pub fn build_system(
    sv: &SystemView,
    compare: Option<(&SystemView, &str)>,
    target: Option<(TargetCurve, TargetMode)>,
    crossover_hz: Option<f64>,
) -> PlotData {
    let view = View::Bass;
    let (f0, f1) = view.range();
    let max = sv
        .grid
        .iter()
        .zip(&sv.curve_db)
        .filter(|(f, v)| **f >= f0 && v.is_finite())
        .map(|(_, v)| *v)
        .fold(f64::NEG_INFINITY, f64::max);
    let max = if max.is_finite() { max } else { 0.0 };
    let step = 5.0;
    let top = ((max + 4.0) / step).ceil() * step;
    let axes = Axes { f0, f1, top, bottom: top - 40.0 };
    let mut curves = Vec::new();
    let mut leg = Vec::new();
    if let Some((t, mode)) = target.filter(|(_, m)| *m != TargetMode::Off) {
        // Anchor the target on the sum's level above the crossover region (150–400 Hz).
        let pts: Vec<f64> = sv
            .grid
            .iter()
            .zip(&sv.curve_db)
            .filter(|(f, _)| **f >= 150.0 && **f <= 400.0)
            .map(|(f, v)| v - t.db_at(*f))
            .collect();
        let off = if pts.is_empty() { 0.0 } else { pts.iter().sum::<f64>() / pts.len() as f64 };
        if mode == TargetMode::Range {
            let (lo, hi): (Vec<f64>, Vec<f64>) =
                sv.grid.iter().map(|&f| t.range_at(f)).map(|(l, h)| (l + off, h + off)).unzip();
            curves.push(Curve {
                commands: axes.band(&sv.grid, &lo, &hi).into(),
                color: Color::from_argb_u8(0, 0, 0, 0),
                width: 0.0,
                faded: false,
                fill: TARGET_BAND,
            });
        }
        let tc: Vec<f64> = sv.grid.iter().map(|&f| t.db_at(f) + off).collect();
        curves.push(line(axes.path(&sv.grid, &tc), TARGET_LINE, 1.6, false));
        leg.push(legend_tip(
            "target",
            format!("Preference curve: bass shelf +{:.0} dB", t.bass_shelf_db),
            TARGET_LINE,
            0,
        ));
    }
    if let Some((lo, hi)) = &sv.spread_db {
        curves.push(Curve {
            commands: axes.band(&sv.grid, lo, hi).into(),
            color: Color::from_argb_u8(0, 0, 0, 0),
            width: 0.0,
            faded: false,
            fill: SPREAD_BAND,
        });
        leg.push(legend("seat-to-seat range", SPREAD_BAND.with_alpha(0.6), 1));
    }
    if let Some((cmp, name)) = compare {
        curves.push(line(axes.path(&cmp.grid, &cmp.curve_db), SYSTEM_COLOR, 1.6, true));
        leg.push(legend_tip(
            format!("{name} (faded)"),
            format!("{name}, drawn faded for comparison"),
            Color::from_rgb_u8(150, 150, 150),
            0,
        ));
    }
    curves.push(line(axes.path(&sv.grid, &sv.power_sum_db), POWER_SUM_COLOR, 1.2, false));
    leg.push(legend("if they did not interfere", POWER_SUM_COLOR, 0));
    if let Some(before) = &sv.curve_as_measured_db {
        curves.push(line(axes.path(&sv.grid, before), Color::from_rgb_u8(245, 158, 11), 1.4, true));
        leg.push(legend("sub as measured", Color::from_rgb_u8(245, 158, 11), 0));
    }
    if let Some(fc) = crossover_hz.filter(|f| *f >= f0 && *f <= f1) {
        let x = axes.x(fc);
        // Dashed vertical marker from below the top bass-band strip to the bottom of the plot.
        let mut cmd = String::new();
        let mut y = 24.0_f64;
        while y < 1000.0 {
            let y2 = (y + 22.0).min(1000.0);
            let _ = write!(cmd, "M {x:.1} {y:.1} L {x:.1} {y2:.1} ");
            y += 42.0;
        }
        curves.push(line(cmd, CROSSOVER_COLOR, 1.5, false));
        leg.push(legend_tip(
            format!("crossover {fc:.0} Hz"),
            format!("Active 4th-order (LR24) crossover between mains and subwoofer ({fc:.0} Hz)"),
            CROSSOVER_COLOR,
            0,
        ));
    }
    curves.push(line(axes.path(&sv.grid, &sv.curve_db), SYSTEM_COLOR, 2.6, false));
    leg.push(legend(sv.label.clone(), SYSTEM_COLOR, 0));
    // The band the bass score uses.
    let (a, b) = (axes.x(sv.band.0.max(f0)), axes.x(sv.band.1.min(f1)));
    curves.push(Curve {
        commands: format!("M {a:.1} 0 L {b:.1} 0 L {b:.1} 14 L {a:.1} 14 Z").into(),
        color: Color::from_argb_u8(0, 0, 0, 0),
        width: 0.0,
        faded: false,
        fill: SYSTEM_COLOR.with_alpha(0.35),
    });
    let mut data = axes.data(view, step, "dB", |v| format!("{v:.0}"));
    data.curves = curves;
    data.legend = leg;
    data
}

/// A speaker drawn on the room view.
pub struct RoomMarker {
    pub pos: Point3,
    pub color: Color,
    /// Highlight ring (the speaker the map is about).
    pub ring: bool,
}

/// Pixels per metre of the room view.
const ROOM_PX_PER_M: f64 = 80.0;

fn blend(dst: &mut Rgba8Pixel, (r, g, b): (u8, u8, u8), a: f64) {
    let mix = |d: u8, s: u8| (d as f64 * (1.0 - a) + s as f64 * a).round() as u8;
    dst.r = mix(dst.r, r);
    dst.g = mix(dst.g, g);
    dst.b = mix(dst.b, b);
}

/// Top view of the room (front wall at the top): the predicted-bass map (green = smoother
/// than now, red = rougher), the seat, the mic points, the speakers and the suggested move.
pub fn room_image(
    room: &RoomDims,
    seat: &Point3,
    mic_points: &[Point3],
    speakers: &[RoomMarker],
    map: Option<&BassMap>,
    dark: bool,
    show_ceiling: bool,
) -> Image {
    let w = (room.width * ROOM_PX_PER_M).round().clamp(80.0, 1600.0) as usize;
    let h = (room.length * ROOM_PX_PER_M).round().clamp(80.0, 1600.0) as usize;
    let mut buf = SharedPixelBuffer::<Rgba8Pixel>::new(w as u32, h as u32);
    let px = buf.make_mut_slice();
    let floor = if dark { (38u8, 41u8, 48u8) } else { (241u8, 243u8, 246u8) };
    for p in px.iter_mut() {
        *p = Rgba8Pixel { r: floor.0, g: floor.1, b: floor.2, a: 255 };
    }
    let to_px = |p: &Point3| (p.x / room.width * w as f64, p.y / room.length * h as f64);
    // Map cells, bilinear between cell centres.
    if let Some(m) = map {
        let cell = |i: isize, j: isize| -> f64 {
            let i = i.clamp(0, m.nx as isize - 1) as usize;
            let j = j.clamp(0, m.ny as isize - 1) as usize;
            m.rough_db[j * m.nx + i]
        };
        for y in 0..h {
            for x in 0..w {
                let fx = (x as f64 + 0.5) / w as f64 * m.nx as f64 - 0.5;
                let fy = (y as f64 + 0.5) / h as f64 * m.ny as f64 - 0.5;
                let (i0, j0) = (fx.floor() as isize, fy.floor() as isize);
                let (tx, ty) = (fx - i0 as f64, fy - j0 as f64);
                let c = [cell(i0, j0), cell(i0 + 1, j0), cell(i0, j0 + 1), cell(i0 + 1, j0 + 1)];
                if c.iter().any(|v| !v.is_finite()) {
                    // Not allowed here: leave the floor, hatched lightly.
                    if (x + y) % 9 == 0 {
                        blend(&mut px[y * w + x], (128, 128, 128), 0.25);
                    }
                    continue;
                }
                let v = (c[0] * (1.0 - tx) + c[1] * tx) * (1.0 - ty) + (c[2] * (1.0 - tx) + c[3] * tx) * ty;
                // Better than now → green, worse → red; ±3 dB of roughness is the full scale.
                let d = ((m.current_db - v) / 3.0).clamp(-1.0, 1.0);
                let (col, a) =
                    if d >= 0.0 { ((16, 185, 129), 0.15 + 0.6 * d) } else { ((239, 68, 68), 0.15 + 0.6 * -d) };
                blend(&mut px[y * w + x], col, a);
            }
        }
    }
    let mut disc = |cx: f64, cy: f64, r: f64, col: (u8, u8, u8), a: f64, ring_only: bool| {
        let (x0, x1) = ((cx - r - 1.0).floor().max(0.0) as usize, ((cx + r + 1.0).ceil() as usize).min(w));
        let (y0, y1) = ((cy - r - 1.0).floor().max(0.0) as usize, ((cy + r + 1.0).ceil() as usize).min(h));
        for y in y0..y1 {
            for x in x0..x1 {
                let d = ((x as f64 + 0.5 - cx).powi(2) + (y as f64 + 0.5 - cy).powi(2)).sqrt();
                let cover = (r + 0.5 - d).clamp(0.0, 1.0);
                let cover = if ring_only { cover * (d - (r - 2.2)).clamp(0.0, 1.0) } else { cover };
                if cover > 0.0 {
                    blend(&mut px[y * w + x], col, a * cover);
                }
            }
        }
    };
    let ink = if dark { (230, 232, 236) } else { (30, 34, 42) };
    // Suggested move: a dotted trail and a ring at the target.
    if let Some(s) = map.and_then(|m| m.suggestion) {
        let (ax, ay) = to_px(&map.map_or(s.to, |m| m.current));
        let (bx, by) = to_px(&s.to);
        let n = (((bx - ax).powi(2) + (by - ay).powi(2)).sqrt() / 6.0).ceil().max(1.0) as usize;
        for k in 0..=n {
            let t = k as f64 / n as f64;
            disc(ax + (bx - ax) * t, ay + (by - ay) * t, 1.6, ink, 0.8, false);
        }
        disc(bx, by, 9.0, ink, 0.95, true);
    }
    for p in mic_points {
        let (x, y) = to_px(p);
        disc(x, y, 2.6, ink, 0.55, false);
    }
    let (sx, sy) = to_px(seat);
    disc(sx, sy, 8.0, ink, 0.95, false);
    disc(sx, sy, 4.5, (255, 255, 255), 1.0, false);
    for s in speakers {
        let (x, y) = to_px(&s.pos);
        let c = (s.color.red(), s.color.green(), s.color.blue());
        disc(x, y, 8.5, (255, 255, 255), 0.9, false);
        disc(x, y, 7.0, c, 1.0, false);
        if s.ring {
            disc(x, y, 12.5, c, 0.9, true);
        }
    }
    // Architectural ceiling slope / gable overlay when enabled.
    if show_ceiling && !room.is_flat() {
        let r = room.normalized();
        let lo = r.min_height();
        let hi = r.max_height();
        let dh = (hi - lo).max(1e-6);
        let shade_col = if dark { (0, 0, 0) } else { (30, 41, 59) };
        let amber = (245, 158, 11);
        let accent = if dark { (106, 168, 255) } else { (37, 99, 235) };
        let contour_col = if dark { (226, 232, 240) } else { (30, 41, 59) };
        let shade_max = if map.is_some() { 0.14 } else { 0.22 };

        // Full-room elevation shading + < 2.0 m headroom tint.
        for y in 0..h {
            let fy = y as f64 / h.max(1) as f64;
            for x in 0..w {
                let fx = x as f64 / w.max(1) as f64;
                // Normalized height 0 (low) .. 1 (high).
                let t = match r.ceiling {
                    Ceiling::Flat => 1.0,
                    Ceiling::Slanted { high_wall, .. } => match high_wall {
                        SlopeWall::Back => fy,
                        SlopeWall::Front => 1.0 - fy,
                        SlopeWall::Right => fx,
                        SlopeWall::Left => 1.0 - fx,
                    },
                    Ceiling::Gable { ridge, .. } => {
                        let u = match ridge {
                            RidgeAxis::FrontToBack => fx,
                            RidgeAxis::LeftToRight => fy,
                        };
                        1.0 - (2.0 * u - 1.0).abs()
                    }
                    Ceiling::DoubleGable { .. } => {
                        ((r.ceiling_height_at(fx * r.width, fy * r.length) - lo) / dh).clamp(0.0, 1.0)
                    }
                };
                blend(&mut px[y * w + x], shade_col, (1.0 - t) * shade_max);
                let h_here = lo + dh * t;
                if h_here < 2.0 {
                    blend(&mut px[y * w + x], amber, if map.is_some() { 0.08 } else { 0.13 });
                }
            }
        }

        // Iso-height dashed contour lines.
        let step = if dh <= 0.9 {
            0.25
        } else if dh <= 2.8 {
            0.5
        } else {
            1.0
        };
        let first_k = (lo / step).floor() as i64 + 1;
        let last_k = (hi / step).ceil() as i64 - 1;
        let draw_h_line = |px: &mut [Rgba8Pixel], yy: usize, col: (u8, u8, u8), alpha: f64| {
            if yy < h {
                for x in 0..w {
                    if (x / 5) % 2 == 0 {
                        blend(&mut px[yy * w + x], col, alpha);
                    }
                }
            }
        };
        let draw_v_line = |px: &mut [Rgba8Pixel], xx: usize, col: (u8, u8, u8), alpha: f64| {
            if xx < w {
                for y in 0..h {
                    if (y / 5) % 2 == 0 {
                        blend(&mut px[y * w + xx], col, alpha);
                    }
                }
            }
        };
        for k in first_k..=last_k {
            let hc = k as f64 * step;
            let t = (hc - lo) / dh;
            if !(0.08..=0.92).contains(&t) {
                continue;
            }
            let is_hr = (hc - 2.0).abs() < 0.04;
            let col = if is_hr { amber } else { contour_col };
            let alpha = if is_hr { 0.80 } else { 0.36 };
            match r.ceiling {
                Ceiling::Flat => {}
                Ceiling::Slanted { high_wall, .. } => match high_wall {
                    SlopeWall::Back => draw_h_line(px, (t * h as f64).round() as usize, col, alpha),
                    SlopeWall::Front => draw_h_line(px, ((1.0 - t) * h as f64).round() as usize, col, alpha),
                    SlopeWall::Right => draw_v_line(px, (t * w as f64).round() as usize, col, alpha),
                    SlopeWall::Left => draw_v_line(px, ((1.0 - t) * w as f64).round() as usize, col, alpha),
                },
                Ceiling::Gable { ridge, .. } => match ridge {
                    RidgeAxis::FrontToBack => {
                        draw_v_line(px, (0.5 * t * w as f64).round() as usize, col, alpha);
                        draw_v_line(px, ((1.0 - 0.5 * t) * w as f64).round() as usize, col, alpha);
                    }
                    RidgeAxis::LeftToRight => {
                        draw_h_line(px, (0.5 * t * h as f64).round() as usize, col, alpha);
                        draw_h_line(px, ((1.0 - 0.5 * t) * h as f64).round() as usize, col, alpha);
                    }
                },
                Ceiling::DoubleGable { slope_run, .. } => {
                    let d = t * slope_run.min(0.5 * r.width.min(r.length));
                    let x0 = ((d / r.width) * w as f64).round() as usize;
                    let x1 = (((r.width - d) / r.width) * w as f64).round() as usize;
                    let y0 = ((d / r.length) * h as f64).round() as usize;
                    let y1 = (((r.length - d) / r.length) * h as f64).round() as usize;
                    let (x0, x1) = (x0.min(w - 1), x1.min(w - 1));
                    let (y0, y1) = (y0.min(h - 1), y1.min(h - 1));
                    for x in x0..=x1 {
                        if (x / 5) % 2 == 0 {
                            blend(&mut px[y0 * w + x], col, alpha);
                            blend(&mut px[y1 * w + x], col, alpha);
                        }
                    }
                    for y in y0..=y1 {
                        if (y / 5) % 2 == 0 {
                            blend(&mut px[y * w + x0], col, alpha);
                            blend(&mut px[y * w + x1], col, alpha);
                        }
                    }
                }
            }
        }

        // Color-coded edge bars (amber = low/eave wall, blue = high wall / gable ridge).
        match r.ceiling {
            Ceiling::Flat => {}
            Ceiling::Slanted { high_wall, .. } => {
                let bar_h = |px: &mut [Rgba8Pixel], y0: usize, col: (u8, u8, u8)| {
                    for dy in 0..3 {
                        let y = (y0 + dy).min(h - 1);
                        for x in 0..w {
                            blend(&mut px[y * w + x], col, 0.85);
                        }
                    }
                };
                let bar_v = |px: &mut [Rgba8Pixel], x0: usize, col: (u8, u8, u8)| {
                    for dx in 0..3 {
                        let x = (x0 + dx).min(w - 1);
                        for y in 0..h {
                            blend(&mut px[y * w + x], col, 0.85);
                        }
                    }
                };
                match high_wall {
                    SlopeWall::Back => {
                        bar_h(px, 3, amber);
                        bar_h(px, h.saturating_sub(6), accent);
                    }
                    SlopeWall::Front => {
                        bar_h(px, 3, accent);
                        bar_h(px, h.saturating_sub(6), amber);
                    }
                    SlopeWall::Right => {
                        bar_v(px, 2, amber);
                        bar_v(px, w.saturating_sub(5), accent);
                    }
                    SlopeWall::Left => {
                        bar_v(px, 2, accent);
                        bar_v(px, w.saturating_sub(5), amber);
                    }
                }
            }
            Ceiling::Gable { ridge, .. } => match ridge {
                RidgeAxis::FrontToBack => {
                    let cx = w / 2;
                    for y in 0..h {
                        if (y / 7) % 2 == 0 {
                            blend(&mut px[y * w + cx], accent, 0.85);
                            if cx + 1 < w {
                                blend(&mut px[y * w + cx + 1], accent, 0.85);
                            }
                        }
                        for dx in 0..3 {
                            blend(&mut px[y * w + (2 + dx).min(w - 1)], amber, 0.78);
                            blend(&mut px[y * w + w.saturating_sub(5 - dx)], amber, 0.78);
                        }
                    }
                }
                RidgeAxis::LeftToRight => {
                    let cy = h / 2;
                    for x in 0..w {
                        if (x / 7) % 2 == 0 {
                            blend(&mut px[cy * w + x], accent, 0.85);
                            if cy + 1 < h {
                                blend(&mut px[(cy + 1) * w + x], accent, 0.85);
                            }
                        }
                        for dy in 0..3 {
                            blend(&mut px[(3 + dy).min(h - 1) * w + x], amber, 0.78);
                            blend(&mut px[h.saturating_sub(6 - dy) * w + x], amber, 0.78);
                        }
                    }
                }
            },
            Ceiling::DoubleGable { slope_run, .. } => {
                // Amber eave frame on all four outer walls.
                for x in 0..w {
                    for dy in 0..3 {
                        blend(&mut px[(3 + dy).min(h - 1) * w + x], amber, 0.75);
                        blend(&mut px[h.saturating_sub(6 - dy) * w + x], amber, 0.75);
                    }
                }
                for y in 0..h {
                    for dx in 0..3 {
                        blend(&mut px[y * w + (2 + dx).min(w - 1)], amber, 0.75);
                        blend(&mut px[y * w + w.saturating_sub(5 - dx)], amber, 0.75);
                    }
                }
                // Dashed central flat roof deck + 4 diagonal hip ridges.
                let run = slope_run.min(0.5 * r.width.min(r.length));
                let x0 = ((run / r.width) * w as f64).round() as usize;
                let x1 = (((r.width - run) / r.width) * w as f64).round() as usize;
                let y0 = ((run / r.length) * h as f64).round() as usize;
                let y1 = (((r.length - run) / r.length) * h as f64).round() as usize;
                let (x0, x1) = (x0.min(w - 1), x1.min(w - 1));
                let (y0, y1) = (y0.min(h - 1), y1.min(h - 1));
                for x in x0..=x1 {
                    if (x / 6) % 2 == 0 {
                        blend(&mut px[y0 * w + x], accent, 0.85);
                        blend(&mut px[y1 * w + x], accent, 0.85);
                    }
                }
                for y in y0..=y1 {
                    if (y / 6) % 2 == 0 {
                        blend(&mut px[y * w + x0], accent, 0.85);
                        blend(&mut px[y * w + x1], accent, 0.85);
                    }
                }
                let draw_diag = |px: &mut [Rgba8Pixel], ax: usize, ay: usize, bx: usize, by: usize| {
                    let steps = ax.abs_diff(bx).max(ay.abs_diff(by)).max(1);
                    for s in 0..=steps {
                        let t = s as f64 / steps as f64;
                        let xx = (ax as f64 + (bx as f64 - ax as f64) * t).round() as usize;
                        let yy = (ay as f64 + (by as f64 - ay as f64) * t).round() as usize;
                        if xx < w && yy < h {
                            blend(&mut px[yy * w + xx], accent, 0.65);
                        }
                    }
                };
                draw_diag(px, 0, 0, x0, y0);
                draw_diag(px, w - 1, 0, x1, y0);
                draw_diag(px, 0, h - 1, x0, y1);
                draw_diag(px, w - 1, h - 1, x1, y1);
            }
        }
    }
    // Outer walls.
    for x in 0..w {
        for t in 0..3 {
            blend(&mut px[t * w + x], ink, 0.85);
            blend(&mut px[(h - 1 - t) * w + x], ink, 0.5);
        }
    }
    for y in 0..h {
        for t in 0..2 {
            blend(&mut px[y * w + t], ink, 0.5);
            blend(&mut px[y * w + w - 1 - t], ink, 0.5);
        }
    }
    // Non-rectangular (L-shape / U-shape) cutout void + architectural inner walls.
    if let Some([cx0, cy0, cx1, cy1]) = room.cutout_rect() {
        let void_bg = if dark { (22u8, 25u8, 30u8) } else { (248u8, 250u8, 252u8) };
        let px0 = ((cx0 / room.width) * w as f64).round().clamp(0.0, w as f64) as usize;
        let py0 = ((cy0 / room.length) * h as f64).round().clamp(0.0, h as f64) as usize;
        let px1 = ((cx1 / room.width) * w as f64).round().clamp(0.0, w as f64) as usize;
        let py1 = ((cy1 / room.length) * h as f64).round().clamp(0.0, h as f64) as usize;
        for y in py0..py1.min(h) {
            for x in px0..px1.min(w) {
                px[y * w + x] = Rgba8Pixel { r: void_bg.0, g: void_bg.1, b: void_bg.2, a: 255 };
            }
        }
        // Subtle dashed outer bounding hint along open edges of the cutout.
        if py0 == 0 {
            for (x, pixel) in px.iter_mut().enumerate().take(px1.min(w)).skip(px0) {
                if (x / 5) % 2 == 0 {
                    blend(pixel, ink, 0.22);
                }
            }
        }
        if py1 >= h {
            for x in px0..px1.min(w) {
                if (x / 5) % 2 == 0 {
                    blend(&mut px[(h - 1) * w + x], ink, 0.22);
                }
            }
        }
        if px0 == 0 {
            for y in py0..py1.min(h) {
                if (y / 5) % 2 == 0 {
                    blend(&mut px[y * w], ink, 0.22);
                }
            }
        }
        if px1 >= w {
            for y in py0..py1.min(h) {
                if (y / 5) % 2 == 0 {
                    blend(&mut px[y * w + w - 1], ink, 0.22);
                }
            }
        }
        // Solid inner walls along edges interior to the bounding box.
        if px0 > 0 {
            for y in py0..py1.min(h) {
                for t in 0..3 {
                    let x = px0.saturating_sub(t);
                    blend(&mut px[y * w + x], ink, 0.78);
                }
            }
        }
        if px1 < w {
            for y in py0..py1.min(h) {
                for t in 0..3 {
                    let x = (px1 + t).min(w - 1);
                    blend(&mut px[y * w + x], ink, 0.78);
                }
            }
        }
        if py0 > 0 {
            for x in px0..px1.min(w) {
                for t in 0..3 {
                    let y = py0.saturating_sub(t);
                    blend(&mut px[y * w + x], ink, 0.78);
                }
            }
        }
        if py1 < h {
            for x in px0..px1.min(w) {
                for t in 0..3 {
                    let y = (py1 + t).min(h - 1);
                    blend(&mut px[y * w + x], ink, 0.78);
                }
            }
        }
    }
    Image::from_rgba8(buf)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nice_steps() {
        assert_eq!(nice_step(10.0, 5.0), 2.0);
        assert_eq!(nice_step(300.0, 6.0), 50.0);
        assert_eq!(nice_step(4.4, 6.0), 1.0);
    }

    #[test]
    fn colormap_ends() {
        assert_eq!(colormap(0.0), (8, 6, 28));
        assert_eq!(colormap(2.0), (252, 250, 190));
    }
}
