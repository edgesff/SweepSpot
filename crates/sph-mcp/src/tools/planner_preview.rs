//! Self-contained SVG floor-plan preview renderer for the MCP server.

use crate::safety::round_f64;
use crate::state::ServerState;
use crate::tools::helpers::{opt_bool, opt_str, opt_usize};
use crate::tools::live_reload::ensure_desktop_layout_handover;
use crate::tools::planner_preview_shapes::{draw_object_shape, Palette, DARK, LIGHT};
use serde_json::{json, Value};
use sph_core::channels::Role;
use sph_core::planner::{
    analyze, blocked_by_objects, Layout, ObjectKind, Reflection, EARLY_REFLECTION_DB, SEAT_PITCH_M,
};
use sph_core::room::{Footprint, Point3, WallSegment};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

const MIN_WIDTH_PX: usize = 320;
const MAX_WIDTH_PX: usize = 2000;
const DEFAULT_WIDTH_PX: usize = 800;
const MAX_ROOM_DIM_M: f64 = 1000.0;
const MAX_GRID_LINES: f64 = 200.0;

/// Options controlling the rendered SVG floor plan.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PreviewOptions {
    pub include_reflections: bool,
    pub include_dimensions: bool,
    pub include_labels: bool,
    pub width_px: usize,
    pub dark_theme: bool,
}

impl Default for PreviewOptions {
    fn default() -> Self {
        Self {
            include_reflections: true,
            include_dimensions: true,
            include_labels: true,
            width_px: DEFAULT_WIDTH_PX,
            dark_theme: false,
        }
    }
}

struct Transform {
    room_w: f64,
    room_l: f64,
    pad_left: f64,
    pad_top: f64,
    scale: f64,
    width_px: usize,
    height_px: usize,
}

impl Transform {
    fn new(layout: &Layout, opts: &PreviewOptions) -> Self {
        let room_w = fin(layout.room.width, 4.5).clamp(0.5, MAX_ROOM_DIM_M);
        let room_l = fin(layout.room.length, 6.0).clamp(0.5, MAX_ROOM_DIM_M);
        let width_px = opts.width_px.clamp(MIN_WIDTH_PX, MAX_WIDTH_PX);
        let pad_left = if opts.include_dimensions { 56.0 } else { 28.0 };
        let pad_top = if opts.include_dimensions { 48.0 } else { 28.0 };
        let pad_bottom = if opts.include_labels { 34.0 } else { 24.0 };
        let avail_w = (width_px as f64 - pad_left - 28.0).max(120.0);
        let scale = avail_w / room_w;
        let height_px = (room_l * scale + pad_top + pad_bottom).round().clamp(240.0, 4000.0) as usize;
        Self { room_w, room_l, pad_left, pad_top, scale, width_px, height_px }
    }

    #[inline]
    fn px(&self, x: f64) -> f64 {
        self.pad_left + fin(x, 0.0) * self.scale
    }
    #[inline]
    fn py(&self, y: f64) -> f64 {
        self.pad_top + fin(y, 0.0) * self.scale
    }
    #[inline]
    fn len(&self, m: f64) -> f64 {
        fin(m, 0.0).max(0.0) * self.scale
    }
}

#[inline]
fn fin(v: f64, fallback: f64) -> f64 {
    if v.is_finite() {
        v
    } else {
        fallback
    }
}

fn xml_escape(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            _ => out.push(ch),
        }
    }
    out
}

fn floor_outline(layout: &Layout, tf: &Transform) -> Vec<[f64; 2]> {
    let valid_dims = layout.room.width.is_finite()
        && layout.room.length.is_finite()
        && layout.room.width > 0.0
        && layout.room.length > 0.0;
    if valid_dims {
        let poly = layout.room.floor_polygon();
        if poly.len() >= 3 && poly.iter().all(|p| p[0].is_finite() && p[1].is_finite()) {
            return poly;
        }
    }
    vec![[0.0, 0.0], [tf.room_w, 0.0], [tf.room_w, tf.room_l], [0.0, tf.room_l]]
}

fn points_attr(pts: &[[f64; 2]], tf: &Transform) -> String {
    let mut s = String::with_capacity(pts.len() * 14);
    for (i, &[x, y]) in pts.iter().enumerate() {
        if i > 0 {
            s.push(' ');
        }
        let _ = write!(s, "{:.2},{:.2}", tf.px(x), tf.py(y));
    }
    s
}

/// Render `layout` to a self-contained SVG floor plan string.
pub fn render_room_svg_string(layout: &Layout, opts: &PreviewOptions) -> String {
    let tf = Transform::new(layout, opts);
    let pal = if opts.dark_theme { &DARK } else { &LIGHT };
    let floor_pts = floor_outline(layout, &tf);
    let floor_attr = points_attr(&floor_pts, &tf);
    let valid_dims = layout.room.width.is_finite()
        && layout.room.length.is_finite()
        && layout.room.height.is_finite()
        && layout.room.width > 0.0
        && layout.room.length > 0.0
        && layout.room.height > 0.0;
    let walls = if valid_dims { layout.room.wall_segments() } else { Vec::new() };
    let mut svg = String::with_capacity(4096);
    let _ = writeln!(
        svg,
        "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 {} {}\" width=\"{}\" height=\"{}\" font-family=\"system-ui,-apple-system,Segoe UI,sans-serif\">",
        tf.width_px, tf.height_px, tf.width_px, tf.height_px
    );
    let _ = writeln!(svg, "<defs><clipPath id=\"floor-clip\"><polygon points=\"{floor_attr}\"/></clipPath></defs>");
    let _ = writeln!(
        svg,
        "<rect x=\"0\" y=\"0\" width=\"{}\" height=\"{}\" fill=\"{}\"/>",
        tf.width_px, tf.height_px, pal.bg
    );
    write_floor_and_grid(&mut svg, &floor_attr, &tf, pal);
    write_objects(&mut svg, layout, &tf, pal, opts.include_labels);
    write_walls(&mut svg, &walls, &tf, pal);
    if opts.include_reflections && valid_dims {
        let an = analyze(layout);
        write_reflections(&mut svg, layout, &an.reflections, &tf, pal);
    }
    write_speakers(&mut svg, layout, &tf, pal, opts.include_labels);
    write_seat(&mut svg, layout, &tf, pal, opts.include_labels);
    if opts.include_dimensions {
        write_dimensions(&mut svg, &tf, pal);
    }
    if opts.include_labels {
        let _ = writeln!(
            svg,
            "<text x=\"{:.1}\" y=\"{:.1}\" fill=\"{}\" font-size=\"10\">(0,0) front-left</text>",
            tf.px(0.0) + 4.0,
            tf.py(0.0) - 5.0,
            pal.muted
        );
    }
    svg.push_str("</svg>\n");
    svg
}

fn write_floor_and_grid(svg: &mut String, floor_attr: &str, tf: &Transform, pal: &Palette) {
    let _ = writeln!(svg, "<polygon points=\"{floor_attr}\" fill=\"{}\"/>", pal.floor);
    let _ =
        writeln!(svg, "<g clip-path=\"url(#floor-clip)\" stroke=\"{}\" stroke-width=\"1\" opacity=\"0.7\">", pal.grid);
    let step_x = (tf.room_w / MAX_GRID_LINES).ceil().max(1.0) as i32;
    let mut gx = step_x;
    while (gx as f64) < tf.room_w {
        let px = tf.px(gx as f64);
        let _ = writeln!(
            svg,
            "<line x1=\"{px:.2}\" y1=\"{:.2}\" x2=\"{px:.2}\" y2=\"{:.2}\"/>",
            tf.py(0.0),
            tf.py(tf.room_l)
        );
        gx += step_x;
    }
    let step_y = (tf.room_l / MAX_GRID_LINES).ceil().max(1.0) as i32;
    let mut gy = step_y;
    while (gy as f64) < tf.room_l {
        let py = tf.py(gy as f64);
        let _ = writeln!(
            svg,
            "<line x1=\"{:.2}\" y1=\"{py:.2}\" x2=\"{:.2}\" y2=\"{py:.2}\"/>",
            tf.px(0.0),
            tf.px(tf.room_w)
        );
        gy += step_y;
    }
    svg.push_str("</g>\n");
}

fn write_walls(svg: &mut String, walls: &[WallSegment], tf: &Transform, pal: &Palette) {
    svg.push_str("<g stroke-linecap=\"round\" stroke-linejoin=\"round\">\n");
    for s in walls {
        if !(s.x0.is_finite() && s.y0.is_finite() && s.x1.is_finite() && s.y1.is_finite()) {
            continue;
        }
        let (stroke, width) = if s.bay { (pal.bay, 3.5) } else { (pal.wall, 4.5) };
        let _ = writeln!(
            svg,
            "<line x1=\"{:.2}\" y1=\"{:.2}\" x2=\"{:.2}\" y2=\"{:.2}\" stroke=\"{stroke}\" stroke-width=\"{width}\"/>",
            tf.px(s.x0),
            tf.py(s.y0),
            tf.px(s.x1),
            tf.py(s.y1)
        );
    }
    svg.push_str("</g>\n");
}

fn object_layer(kind: ObjectKind) -> u8 {
    match kind {
        ObjectKind::Rug => 0,
        ObjectKind::Door | ObjectKind::Window | ObjectKind::Opening => 2,
        _ => 1,
    }
}

fn write_objects(svg: &mut String, layout: &Layout, tf: &Transform, pal: &Palette, include_labels: bool) {
    let mut order: Vec<usize> = (0..layout.objects.len()).collect();
    order.sort_by_key(|&i| (object_layer(layout.objects[i].kind), i));
    for idx in order {
        let obj = &layout.objects[idx];
        let (rx, ry) = (tf.px(fin(obj.x, 0.0)), tf.py(fin(obj.y, 0.0)));
        let (rw, rd) = (tf.len(fin(obj.w, 0.4).max(0.02)), tf.len(fin(obj.d, 0.4).max(0.02)));
        let (cx, cy, angle) = (rx + 0.5 * rw, ry + 0.5 * rd, fin(obj.angle_deg, 0.0));
        let mut attrs = String::new();
        if obj.disabled {
            attrs.push_str(" opacity=\"0.4\"");
        }
        if angle.abs() > 1e-4 {
            let _ = write!(attrs, " transform=\"rotate({angle:.2} {cx:.2} {cy:.2})\"");
        }
        let _ = writeln!(svg, "<g{attrs}>");
        let dash = if obj.disabled { " stroke-dasharray=\"5,3\"" } else { "" };
        let is_diffuser = layout.panel_type_of(obj).is_some_and(|t| t.is_diffuser());
        draw_object_shape(svg, obj, [rx, ry, rw, rd], dash, pal, is_diffuser);
        if include_labels && rw.max(rd) >= 20.0 {
            let label = xml_escape(&layout.object_short_label_in(idx, false));
            if !label.is_empty() {
                let _ = writeln!(svg, "<text x=\"{cx:.2}\" y=\"{:.2}\" text-anchor=\"middle\" font-size=\"9.5\" fill=\"{}\">{label}</text>", cy + 3.0, pal.text);
            }
        }
        svg.push_str("</g>\n");
    }
}

fn write_reflections(svg: &mut String, layout: &Layout, reflections: &[Reflection], tf: &Transform, pal: &Palette) {
    if !(layout.seat.x.is_finite() && layout.seat.y.is_finite()) {
        return;
    }
    let (sx, sy) = (tf.px(layout.seat.x), tf.py(layout.seat.y));
    svg.push_str("<g fill=\"none\">\n");
    for r in reflections {
        let Some(sp) = layout.speakers.get(r.speaker) else { continue };
        if sp.disabled || !(r.x.is_finite() && r.y.is_finite() && sp.pos.x.is_finite() && sp.pos.y.is_finite()) {
            continue;
        }
        let (color, opacity, sw) = if r.treated {
            (pal.r_ok, 0.72, 1.5)
        } else if r.level_db > -6.0 {
            (pal.r_hot, 0.85, 1.7)
        } else if r.level_db > EARLY_REFLECTION_DB {
            (pal.r_warn, 0.78, 1.5)
        } else {
            (pal.r_dim, 0.35, 1.0)
        };
        let (bx, by, px, py) = (tf.px(r.x), tf.py(r.y), tf.px(sp.pos.x), tf.py(sp.pos.y));
        let _ = writeln!(svg, "<polyline points=\"{px:.2},{py:.2} {bx:.2},{by:.2} {sx:.2},{sy:.2}\" stroke=\"{color}\" stroke-width=\"{sw}\" stroke-dasharray=\"4,3\" opacity=\"{opacity}\"/>");
        let _ =
            writeln!(svg, "<circle cx=\"{bx:.2}\" cy=\"{by:.2}\" r=\"3.8\" fill=\"{color}\" opacity=\"{opacity}\"/>");
    }
    svg.push_str("</g>\n");
}

fn speaker_color(role: Role, pal: &Palette) -> &'static str {
    match role {
        Role::Left | Role::Right | Role::Center => pal.s_main,
        Role::Sub => pal.s_sub,
        Role::SurroundLeft | Role::SurroundRight | Role::RearLeft | Role::RearRight => pal.s_sur,
        Role::Other => pal.s_oth,
    }
}

fn write_speakers(svg: &mut String, layout: &Layout, tf: &Transform, pal: &Palette, include_labels: bool) {
    for (i, sp) in layout.speakers.iter().enumerate() {
        let dr = layout.speaker_dir_xy(i);
        let (dx, dy) = (fin(dr.0, 0.0), fin(dr.1, 1.0));
        let dl = dx.hypot(dy);
        let dir = if dl > 1e-6 { (dx / dl, dy / dl) } else { (0.0, 1.0) };
        let c = sp.cabinet_corners(dir);
        let poly = [[c[0].0, c[0].1], [c[1].0, c[1].1], [c[3].0, c[3].1], [c[2].0, c[2].1]];
        let color = speaker_color(sp.role, pal);
        let (op, dash) = if sp.disabled { (" opacity=\"0.42\"", " stroke-dasharray=\"4,2\"") } else { ("", "") };
        let _ = writeln!(svg, "<g{op}><polygon points=\"{}\" fill=\"{color}\" fill-opacity=\"0.28\" stroke=\"{color}\" stroke-width=\"2\"{dash}/>", points_attr(&poly, tf));
        let _ = writeln!(
            svg,
            "<line x1=\"{:.2}\" y1=\"{:.2}\" x2=\"{:.2}\" y2=\"{:.2}\" stroke=\"{color}\" stroke-width=\"3.2\"/>",
            tf.px(c[0].0),
            tf.py(c[0].1),
            tf.px(c[1].0),
            tf.py(c[1].1)
        );
        let (spx, spy) = (fin(sp.pos.x, 0.0), fin(sp.pos.y, 0.0));
        let arrow_m = if sp.role.is_sub() { 0.30 } else { 0.36 };
        let (ax0, ay0, ax1, ay1) = (tf.px(spx), tf.py(spy), tf.px(spx + dir.0 * arrow_m), tf.py(spy + dir.1 * arrow_m));
        let _ = writeln!(svg, "<line x1=\"{ax0:.2}\" y1=\"{ay0:.2}\" x2=\"{ax1:.2}\" y2=\"{ay1:.2}\" stroke=\"{color}\" stroke-width=\"1.8\"/>");
        let _ = writeln!(svg, "<circle cx=\"{ax1:.2}\" cy=\"{ay1:.2}\" r=\"2.5\" fill=\"{color}\"/>");
        if include_labels {
            let label = xml_escape(&layout.speaker_short_label(i));
            if !label.is_empty() {
                let min_y = poly.iter().map(|p| p[1]).fold(spy.min(spy + dir.1 * arrow_m), f64::min);
                let _ = writeln!(svg, "<text x=\"{ax0:.2}\" y=\"{:.2}\" text-anchor=\"middle\" font-size=\"10.5\" font-weight=\"600\" fill=\"{}\">{label}</text>", tf.py(min_y) - 6.0, pal.text);
            }
        }
        svg.push_str("</g>\n");
    }
}

fn write_seat(svg: &mut String, layout: &Layout, tf: &Transform, pal: &Palette, include_labels: bool) {
    let fr = layout.facing();
    let (fx0, fy0) = (fin(fr.0, 0.0), fin(fr.1, -1.0));
    let fl = fx0.hypot(fy0);
    let (fx, fy) = if fl > 1e-6 { (fx0 / fl, fy0 / fl) } else { (0.0, -1.0) };
    let (sx, sy) = (fin(layout.seat.x, tf.room_w * 0.5), fin(layout.seat.y, tf.room_l * 0.62));
    if layout.area > 0 {
        let axis = layout.mirror_axis();
        let (lx, ly) = (fin(axis.1, 1.0), -fin(axis.0, 0.0));
        let n_side: i32 = if layout.area >= 2 { 2 } else { 1 };
        let valid_dims = layout.room.width.is_finite()
            && layout.room.length.is_finite()
            && layout.room.height.is_finite()
            && layout.room.width > 0.1
            && layout.room.length > 0.1;
        for k in (-n_side..=n_side).filter(|&k| k != 0) {
            let raw = Point3::new(
                sx + k as f64 * SEAT_PITCH_M * lx,
                sy + k as f64 * SEAT_PITCH_M * ly,
                fin(layout.seat.z, 1.0),
            );
            let p = if valid_dims { layout.room.clamp(raw, 0.05) } else { raw };
            let _ = writeln!(svg, "<circle cx=\"{:.2}\" cy=\"{:.2}\" r=\"5.5\" fill=\"none\" stroke=\"{}\" stroke-width=\"1.6\" opacity=\"0.7\"/>", tf.px(p.x), tf.py(p.y), pal.seat_f);
        }
    }
    let (px, py, ax, ay) = (tf.px(sx), tf.py(sy), tf.px(sx + fx * 0.42), tf.py(sy + fy * 0.42));
    let _ = writeln!(
        svg,
        "<line x1=\"{px:.2}\" y1=\"{py:.2}\" x2=\"{ax:.2}\" y2=\"{ay:.2}\" stroke=\"{}\" stroke-width=\"2\"/>",
        pal.seat_f
    );
    let _ = writeln!(svg, "<circle cx=\"{ax:.2}\" cy=\"{ay:.2}\" r=\"2.8\" fill=\"{}\"/>", pal.seat_f);
    let _ = writeln!(
        svg,
        "<circle cx=\"{px:.2}\" cy=\"{py:.2}\" r=\"8.5\" fill=\"{}\" stroke=\"{}\" stroke-width=\"2\"/>",
        pal.seat_f, pal.seat_s
    );
    if include_labels {
        let label = xml_escape(&layout.seat_display_name());
        let _ = writeln!(svg, "<text x=\"{px:.2}\" y=\"{:.2}\" text-anchor=\"middle\" font-size=\"10.5\" font-weight=\"600\" fill=\"{}\">{label}</text>", py + 20.0, pal.text);
    }
}

fn write_dimensions(svg: &mut String, tf: &Transform, pal: &Palette) {
    let (x0, x1, y0, y1) = (tf.px(0.0), tf.px(tf.room_w), tf.py(0.0), tf.py(tf.room_l));
    let (top_y, left_x, mid_y) = (y0 - 22.0, x0 - 24.0, 0.5 * (y0 + y1));
    let _ = writeln!(svg, "<g stroke=\"{}\" stroke-width=\"1.2\" fill=\"{}\" font-size=\"11\">", pal.dim, pal.dim);
    let _ = writeln!(svg, "<line x1=\"{x0:.2}\" y1=\"{top_y:.2}\" x2=\"{x1:.2}\" y2=\"{top_y:.2}\"/><line x1=\"{x0:.2}\" y1=\"{:.2}\" x2=\"{x0:.2}\" y2=\"{:.2}\"/><line x1=\"{x1:.2}\" y1=\"{:.2}\" x2=\"{x1:.2}\" y2=\"{:.2}\"/>", top_y - 4.0, top_y + 4.0, top_y - 4.0, top_y + 4.0);
    let _ = writeln!(
        svg,
        "<text x=\"{:.2}\" y=\"{:.2}\" text-anchor=\"middle\" stroke=\"none\">{:.2} m</text>",
        0.5 * (x0 + x1),
        top_y - 5.0,
        tf.room_w
    );
    let _ = writeln!(svg, "<line x1=\"{left_x:.2}\" y1=\"{y0:.2}\" x2=\"{left_x:.2}\" y2=\"{y1:.2}\"/><line x1=\"{:.2}\" y1=\"{y0:.2}\" x2=\"{:.2}\" y2=\"{y0:.2}\"/><line x1=\"{:.2}\" y1=\"{y1:.2}\" x2=\"{:.2}\" y2=\"{y1:.2}\"/>", left_x - 4.0, left_x + 4.0, left_x - 4.0, left_x + 4.0);
    let _ = writeln!(svg, "<text x=\"{left_x:.2}\" y=\"{mid_y:.2}\" text-anchor=\"middle\" stroke=\"none\" transform=\"rotate(-90 {left_x:.2} {mid_y:.2})\" dy=\"-5\">{:.2} m</text></g>", tf.room_l);
}

fn footprint_name(fp: &Footprint) -> &'static str {
    match fp {
        Footprint::Rectangle => "Rectangle",
        Footprint::LShape { .. } => "LShape",
        Footprint::UShape { .. } => "UShape",
        Footprint::Polygon(_) => "Polygon",
    }
}

fn write_svg_atomic(path_str: &str, svg: &str) -> Result<PathBuf, String> {
    let path = PathBuf::from(path_str);
    if !path.extension().is_some_and(|e| e.eq_ignore_ascii_case("svg")) {
        return Err(format!("output_path '{path_str}' must end with '.svg'"));
    }
    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        std::fs::create_dir_all(parent).map_err(|e| format!("failed to create '{}': {e}", parent.display()))?;
    }
    let nanos = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_nanos());
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("room.svg");
    let tmp = match path.parent().filter(|p| !p.as_os_str().is_empty()) {
        Some(dir) => dir.join(format!(".{name}.{}.{nanos}.tmp", std::process::id())),
        None => Path::new(&format!(".{name}.{}.{nanos}.tmp", std::process::id())).to_path_buf(),
    };
    std::fs::write(&tmp, svg.as_bytes()).map_err(|e| format!("failed to write temp SVG '{}': {e}", tmp.display()))?;
    if let Err(e) = std::fs::rename(&tmp, &path) {
        let _ = std::fs::remove_file(&tmp);
        return Err(format!("failed to rename temp SVG to '{}': {e}", path.display()));
    }
    Ok(path)
}

/// MCP handler for rendering the active room layout as an SVG floor plan.
pub fn render_room_plan(state: &mut ServerState, args: &Value) -> Result<Value, String> {
    ensure_desktop_layout_handover(state, args);
    let dark_theme = match opt_str(args, "theme").unwrap_or("light").to_ascii_lowercase().as_str() {
        "light" => false,
        "dark" => true,
        other => return Err(format!("unknown theme '{other}' (expected 'light' or 'dark')")),
    };
    let format = match opt_str(args, "format").unwrap_or("svg").to_ascii_lowercase().as_str() {
        "svg" => "svg",
        "png" => "png",
        "both" => "both",
        other => return Err(format!("unknown format '{other}' (expected 'svg', 'png', or 'both')")),
    };
    let include_png = opt_bool(args, "include_png", false) || matches!(format, "png" | "both");
    let opts = PreviewOptions {
        include_reflections: opt_bool(args, "include_reflections", true),
        include_dimensions: opt_bool(args, "include_dimensions", true),
        include_labels: opt_bool(args, "include_labels", true),
        width_px: opt_usize(args, "width_px").unwrap_or(DEFAULT_WIDTH_PX).clamp(MIN_WIDTH_PX, MAX_WIDTH_PX),
        dark_theme,
    };
    let tf = Transform::new(&state.layout, &opts);
    let svg = render_room_svg_string(&state.layout, &opts);
    let output_path = opt_str(args, "output_path").map(|p| write_svg_atomic(p, &svg)).transpose()?;
    let include_svg = if format == "png" {
        args.get("include_svg").and_then(Value::as_bool) == Some(true)
    } else {
        opt_bool(args, "include_svg", true)
    };
    let facing = state.layout.facing();
    let speakers: Vec<Value> = state
        .layout
        .speakers
        .iter()
        .enumerate()
        .map(|(i, sp)| {
            let d = state.layout.speaker_dir_xy(i);
            json!({
                "index": i, "role": sp.role.short(), "name": state.layout.speaker_short_label(i),
                "x": round_f64(sp.pos.x, 3), "y": round_f64(sp.pos.y, 3), "z": round_f64(sp.pos.z, 3),
                "disabled": sp.disabled, "dir": [round_f64(d.0, 3), round_f64(d.1, 3)],
            })
        })
        .collect();
    let mut out = json!({
        "width_px": tf.width_px, "height_px": tf.height_px,
        "output_path": output_path.map(|p| p.display().to_string()),
        "geometry_summary": {
            "width_m": round_f64(state.layout.room.width, 3), "length_m": round_f64(state.layout.room.length, 3),
            "height_m": round_f64(state.layout.room.mean_height(), 3), "volume_m3": round_f64(state.layout.room.volume(), 2),
            "footprint": footprint_name(&state.layout.room.footprint),
            "wall_segment_count": state.layout.room.wall_segments().len(),
            "speaker_count": state.layout.speakers.len(), "object_count": state.layout.objects.len(),
            "blocked_by_objects": blocked_by_objects(&state.layout), "speakers": speakers,
            "seat": {
                "x": round_f64(state.layout.seat.x, 3), "y": round_f64(state.layout.seat.y, 3),
                "z": round_f64(state.layout.seat.z, 3), "name": state.layout.seat_display_name(),
                "facing": [round_f64(facing.0, 3), round_f64(facing.1, 3)],
            },
        },
    });
    if include_svg {
        out.as_object_mut().unwrap().insert("svg".into(), Value::String(svg.clone()));
    }
    if include_png {
        let png_opts = PreviewOptions { include_dimensions: true, ..opts };
        let tmp_svg = (!opts.include_dimensions).then(|| render_room_svg_string(&state.layout, &png_opts));
        let png_svg = tmp_svg.as_deref().unwrap_or(&svg);
        let png =
            crate::image_blocks::render_room_plan_png(&state.layout, png_svg, opts.width_px as u32, opts.dark_theme)?;
        crate::image_blocks::attach_png_block(&mut out, &png);
        let obj = out.as_object_mut().unwrap();
        obj.insert("png_bytes".into(), json!(png.len()));
        let png_height_px = Transform::new(&state.layout, &png_opts).height_px;
        if format == "png" {
            obj.insert("height_px".into(), json!(png_height_px));
        } else if png_height_px != tf.height_px {
            obj.insert("png_height_px".into(), json!(png_height_px));
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::ServerConfig;
    use sph_core::planner::{LayoutPreset, RoomObject};
    use sph_core::room::{Bay, CutoutCorner, RoomDims, RoomPolygon, SlopeWall};

    fn assert_basic_svg(svg: &str) {
        assert!(svg.starts_with("<svg xmlns=\"http://www.w3.org/2000/svg\""));
        assert!(svg.trim_end().ends_with("</svg>"));
        assert!(!svg.contains("NaN") && !svg.contains("inf"));
    }

    #[test]
    fn renders_rectangular_l_bay_and_polygon_rooms() {
        let rect = Layout::preset(RoomDims::new(4.5, 6.0, 2.6), LayoutPreset::StereoSub);
        assert_basic_svg(&render_room_svg_string(&rect, &PreviewOptions::default()));

        let l_room = RoomDims::new(5.0, 6.0, 2.6).with_footprint(Footprint::LShape {
            corner: CutoutCorner::BackRight,
            cut_width: 1.8,
            cut_length: 2.0,
        });
        let l_svg = render_room_svg_string(
            &Layout::preset(l_room, LayoutPreset::StereoSub),
            &PreviewOptions { include_reflections: false, ..Default::default() },
        );
        assert_basic_svg(&l_svg);
        assert!(l_svg.contains("<polygon points="));

        let bay_room = RoomDims::new(4.8, 6.2, 2.6).with_bay(Some(Bay::new(SlopeWall::Front)));
        let bay_svg =
            render_room_svg_string(&Layout::preset(bay_room, LayoutPreset::StereoSub), &PreviewOptions::default());
        assert_basic_svg(&bay_svg);
        assert!(bay_svg.contains("#0284c7"));

        let poly = RoomPolygon::from_slice(&[[0.0, 0.0], [4.5, 0.0], [4.5, 4.5], [3.0, 6.0], [0.0, 6.0]]).unwrap();
        let poly_room = RoomDims::new(4.5, 6.0, 2.6).with_footprint(Footprint::Polygon(poly));
        let poly_svg = render_room_svg_string(
            &Layout::preset(poly_room, LayoutPreset::Stereo),
            &PreviewOptions { include_reflections: false, dark_theme: true, ..Default::default() },
        );
        assert_basic_svg(&poly_svg);
        assert!(poly_svg.contains("#0f172a"));
    }

    #[test]
    fn escapes_xml_and_handles_rotated_disabled_objects_and_reflections() {
        let mut layout = Layout::default();
        layout.set_seat_name("<Seat & \"1\">");
        layout.set_speaker_name(0, "<L & R'1>");
        let mut wall = RoomObject::new(ObjectKind::Wall, 2.0, 3.0);
        wall.angle_deg = 45.0;
        let mut sofa = RoomObject::new(ObjectKind::Sofa, 2.2, 4.0);
        sofa.disabled = true;
        layout.objects.extend([wall, sofa]);
        layout.set_object_name(0, "<Wall & \"A\">");
        let svg = render_room_svg_string(&layout, &PreviewOptions::default());
        assert_basic_svg(&svg);
        assert!(svg.contains("&lt;Seat &amp; &quot;1&quot;&gt;"));
        assert!(svg.contains("&lt;L &amp; R&apos;1&gt;"));
        assert!(svg.contains("&lt;Wall &amp; &quot;A&quot;&gt;"));
        assert!(svg.contains("transform=\"rotate(45.00 ") && svg.contains("opacity=\"0.4\""));
        assert!(svg.contains("<polyline points="));
    }

    #[test]
    fn guards_degenerate_room_and_writes_output_atomically() {
        let mut bad = Layout::default();
        bad.room.width = 0.0;
        bad.room.length = f64::NAN;
        assert_basic_svg(&render_room_svg_string(
            &bad,
            &PreviewOptions { include_reflections: true, ..Default::default() },
        ));

        let mut huge = Layout::default();
        huge.room.width = 1e6;
        huge.room.length = 1e6;
        let huge_svg =
            render_room_svg_string(&huge, &PreviewOptions { include_reflections: false, ..Default::default() });
        assert_basic_svg(&huge_svg);
        assert!(huge_svg.matches("<line ").count() < 450);

        let nanos = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_nanos());
        let dir = std::env::temp_dir().join(format!("sph_preview_test_{}_{nanos}", std::process::id()));
        let out_file = dir.join("nested").join("plan.svg");
        let mut state = ServerState::new(ServerConfig::default()).unwrap();
        let res = render_room_plan(&mut state, &json!({ "output_path": out_file.display().to_string(), "include_svg": false, "sync_desktop": false, "width_px": 100, "theme": "dark" })).unwrap();
        assert_eq!(res["width_px"], MIN_WIDTH_PX);
        assert!(res.get("svg").is_none());
        assert_basic_svg(&std::fs::read_to_string(&out_file).unwrap());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn reports_actual_png_height_when_dimensions_disabled() {
        let mut state = ServerState::new(ServerConfig::default()).unwrap();
        let expected_png_h = Transform::new(
            &state.layout,
            &PreviewOptions { include_dimensions: true, width_px: 640, ..Default::default() },
        )
        .height_px;
        let expected_svg_h = Transform::new(
            &state.layout,
            &PreviewOptions { include_dimensions: false, width_px: 640, ..Default::default() },
        )
        .height_px;
        assert_ne!(expected_png_h, expected_svg_h);

        let png_only = render_room_plan(
            &mut state,
            &json!({ "format": "png", "include_dimensions": false, "width_px": 640, "sync_desktop": false }),
        )
        .unwrap();
        assert_eq!(png_only["height_px"], expected_png_h);

        let both = render_room_plan(
            &mut state,
            &json!({ "format": "both", "include_dimensions": false, "width_px": 640, "sync_desktop": false }),
        )
        .unwrap();
        assert_eq!(both["height_px"], expected_svg_h);
        assert_eq!(both["png_height_px"], expected_png_h);
    }

    #[test]
    fn renders_diffuser_distinctly_from_absorber() {
        let mut layout = Layout::preset(RoomDims::new(4.5, 6.0, 2.6), LayoutPreset::Stereo);
        let diff_id = layout.add_basic_diffuser();
        let mut diff_panel = RoomObject::sized(ObjectKind::Panel10, 1.65, 5.9, 1.2, 0.1);
        diff_panel.panel_type = Some(diff_id);
        let abs_panel = RoomObject::sized(ObjectKind::Panel10, 0.0, 2.0, 0.1, 1.2);
        layout.objects.extend([diff_panel, abs_panel]);
        let svg = render_room_svg_string(&layout, &PreviewOptions::default());
        assert!(svg.contains(LIGHT.dif_f) && svg.contains(LIGHT.dif_s), "missing diffuser palette");
        assert!(svg.contains(LIGHT.pan_f) && svg.contains(LIGHT.pan_s), "missing absorber palette");
        assert_eq!(svg.matches(&format!("stroke=\"{}\" stroke-width=\"1\" opacity=\"0.65\"", LIGHT.dif_s)).count(), 4);
    }
}
