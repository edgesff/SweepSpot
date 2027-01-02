//! PNG rendering, base64 encoding, and MCP image content-block helpers.
//!
//! Uses `resvg` (`default-features = false`) for headless cross-platform SVG rasterization and
//! direct `tiny_skia` pixel drawing with a built-in 5x7 ASCII bitmap font ([`image_font`]) so
//! labels remain crisp without system fonts.

#[path = "image_font.rs"]
mod image_font;

use resvg::tiny_skia::{Color, FillRule, LineCap, LineJoin, Mask, Paint, PathBuilder, Pixmap, Stroke, Transform};
use resvg::usvg;
use serde_json::{json, Value};
use sph_core::planner::Layout;

/// Internal payload key carrying base64 PNG blocks before protocol serialization strips it.
pub const MCP_IMAGES_KEY: &str = "_mcp_images";

const MIN_IMG_PX: u32 = 64;
const MAX_IMG_PX: u32 = 2400;
const B64_ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
const LOG_FREQ_TICKS: [f64; 11] = [20.0, 30.0, 50.0, 100.0, 200.0, 500.0, 1000.0, 2000.0, 5000.0, 10000.0, 20000.0];

/// Specification for rendering a scalar grid heatmap to PNG.
pub struct HeatmapPngSpec<'a> {
    pub title: &'a str,
    pub x_label: &'a str,
    pub y_label: &'a str,
    pub nx: usize,
    pub ny: usize,
    pub values: &'a [f64],
    /// Optional marker in normalized grid coordinates `(0..1, 0..1)` with `(0, 0)` at left/top.
    pub best_norm_xy: Option<(f64, f64)>,
    pub width_px: u32,
    pub dark: bool,
    pub unit_label: &'a str,
}

/// One frequency-response trace for [`render_fr_chart_png`].
pub struct FrSeries<'a> {
    pub label: &'a str,
    pub rgb: [u8; 3],
    /// Sample points as `(freq_hz, db)`. Non-finite points break the polyline cleanly.
    pub points: &'a [(f64, f64)],
}

#[derive(Clone, Copy)]
struct Theme {
    bg: [u8; 4],
    panel: [u8; 4],
    grid: [u8; 4],
    border: [u8; 4],
    text: [u8; 4],
    muted: [u8; 4],
    nan_cell: [u8; 4],
    pill_bg: [u8; 4],
}

fn theme(dark: bool) -> Theme {
    if dark {
        Theme {
            bg: [15, 23, 42, 255],
            panel: [30, 41, 59, 255],
            grid: [51, 65, 85, 255],
            border: [100, 116, 139, 255],
            text: [241, 245, 249, 255],
            muted: [148, 163, 184, 255],
            nan_cell: [38, 50, 68, 255],
            pill_bg: [15, 23, 42, 210],
        }
    } else {
        Theme {
            bg: [248, 250, 252, 255],
            panel: [255, 255, 255, 255],
            grid: [226, 232, 240, 255],
            border: [148, 163, 184, 255],
            text: [15, 23, 42, 255],
            muted: [71, 85, 105, 255],
            nan_cell: [203, 213, 225, 255],
            pill_bg: [248, 250, 252, 220],
        }
    }
}

/// Encode a raw straight-RGBA pixel buffer (`width * height * 4` bytes) as PNG.
pub fn encode_rgba_png(width: u32, height: u32, rgba: &[u8]) -> Result<Vec<u8>, String> {
    let expected = (width as usize)
        .checked_mul(height as usize)
        .and_then(|n| n.checked_mul(4))
        .ok_or("image dimensions overflow")?;
    if rgba.len() != expected {
        return Err(format!("RGBA buffer length {} does not match {width}x{height}x4 ({expected})", rgba.len()));
    }
    let size = resvg::tiny_skia::IntSize::from_wh(width, height).ok_or("invalid PNG dimensions")?;
    let mut buf = rgba.to_vec();
    for px in buf.as_chunks_mut::<4>().0 {
        let a = px[3];
        if a < 255 {
            let af = a as f32 / 255.0;
            px[0] = (px[0] as f32 * af).round() as u8;
            px[1] = (px[1] as f32 * af).round() as u8;
            px[2] = (px[2] as f32 * af).round() as u8;
        }
    }
    let pixmap = Pixmap::from_vec(buf, size).ok_or("failed to construct Pixmap from RGBA buffer")?;
    pixmap.encode_png().map_err(|e| format!("PNG encode failed: {e}"))
}

/// Encode `bytes` as RFC 4648 standard base64 with `=` padding.
pub fn encode_base64(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b0 = chunk[0] as usize;
        let b1 = chunk.get(1).copied().unwrap_or(0) as usize;
        let b2 = chunk.get(2).copied().unwrap_or(0) as usize;
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(B64_ALPHABET[(n >> 18) & 0x3F] as char);
        out.push(B64_ALPHABET[(n >> 12) & 0x3F] as char);
        out.push(if chunk.len() > 1 { B64_ALPHABET[(n >> 6) & 0x3F] as char } else { '=' });
        out.push(if chunk.len() > 2 { B64_ALPHABET[n & 0x3F] as char } else { '=' });
    }
    out
}

/// Append a base64-encoded PNG entry into `payload[MCP_IMAGES_KEY]` when `payload` is an object.
pub fn attach_png_block(payload: &mut Value, png_bytes: &[u8]) {
    let Some(obj) = payload.as_object_mut() else { return };
    let entry = json!({ "mimeType": "image/png", "data": encode_base64(png_bytes) });
    if let Some(arr) = obj.get_mut(MCP_IMAGES_KEY).and_then(Value::as_array_mut) {
        arr.push(entry);
    } else {
        obj.insert(MCP_IMAGES_KEY.to_string(), Value::Array(vec![entry]));
    }
}

/// Remove `MCP_IMAGES_KEY` from `payload` and return MCP `content` image blocks.
pub fn extract_image_blocks(payload: &mut Value) -> Vec<Value> {
    let Some(raw) = payload.as_object_mut().and_then(|o| o.remove(MCP_IMAGES_KEY)) else {
        return Vec::new();
    };
    let Some(items) = raw.as_array() else { return Vec::new() };
    items
        .iter()
        .filter_map(|item| {
            let data = item.get("data").and_then(Value::as_str)?;
            let mime = item.get("mimeType").and_then(Value::as_str)?;
            Some(json!({ "type": "image", "data": data, "mimeType": mime }))
        })
        .collect()
}

fn rasterize_svg_to_pixmap(svg: &str, width_px: u32, bg_rgba: [u8; 4]) -> Result<(Pixmap, f32, f32, f32, f32), String> {
    let tree = usvg::Tree::from_str(svg, &usvg::Options::default()).map_err(|e| format!("invalid SVG: {e}"))?;
    let size = tree.size();
    let (tw, th) = (size.width(), size.height());
    if !(tw.is_finite() && th.is_finite() && tw > 0.0 && th > 0.0) {
        return Err("SVG has degenerate dimensions".into());
    }
    let w = width_px.clamp(MIN_IMG_PX, MAX_IMG_PX);
    let h = ((w as f64) * (th as f64) / (tw as f64)).round().clamp(MIN_IMG_PX as f64, MAX_IMG_PX as f64) as u32;
    let mut pixmap = Pixmap::new(w, h).ok_or_else(|| format!("failed to allocate {w}x{h} pixmap"))?;
    pixmap.fill(Color::from_rgba8(bg_rgba[0], bg_rgba[1], bg_rgba[2], bg_rgba[3]));
    let sx = w as f32 / tw;
    let sy = h as f32 / th;
    resvg::render(&tree, Transform::from_scale(sx, sy), &mut pixmap.as_mut());
    Ok((pixmap, sx, sy, tw, th))
}

/// Rasterize an SVG document to PNG bytes with solid background `bg_rgba`.
pub fn rasterize_svg_to_png(svg: &str, width_px: u32, bg_rgba: [u8; 4]) -> Result<Vec<u8>, String> {
    let (pixmap, ..) = rasterize_svg_to_pixmap(svg, width_px, bg_rgba)?;
    pixmap.encode_png().map_err(|e| format!("PNG encode failed: {e}"))
}

/// Rasterize a room-plan SVG produced by `planner_preview` and overlay crisp bitmap-font labels.
pub fn render_room_plan_png(layout: &Layout, svg: &str, width_px: u32, dark: bool) -> Result<Vec<u8>, String> {
    let th = theme(dark);
    let (mut pixmap, sx, sy, tw, _th_svg) = rasterize_svg_to_pixmap(svg, width_px, th.bg)?;
    let room_w = if layout.room.width.is_finite() { layout.room.width.clamp(0.5, 1000.0) } else { 4.5 };
    let room_l = if layout.room.length.is_finite() { layout.room.length.clamp(0.5, 1000.0) } else { 6.0 };
    let room_h = if layout.room.mean_height().is_finite() { layout.room.mean_height().max(0.0) } else { 2.6 };

    // Matches `Transform::new` default framing in `tools/planner_preview.rs`.
    let pad_left = 56.0_f64;
    let pad_top = 48.0_f64;
    let avail_w = (tw as f64 - pad_left - 28.0).max(120.0);
    let room_scale = avail_w / room_w;
    let to_px =
        |x: f64| ((pad_left + finite_or(x, 0.0) * room_scale) * sx as f64).clamp(-100_000.0, 100_000.0).round() as i32;
    let to_py =
        |y: f64| ((pad_top + finite_or(y, 0.0) * room_scale) * sy as f64).clamp(-100_000.0, 100_000.0).round() as i32;

    let label_scale = if pixmap.width() >= 960 { 2 } else { 1 };
    let title = format!("{room_w:.2} x {room_l:.2} x {room_h:.2} m");
    image_font::draw_text_pill(
        &mut pixmap,
        image_font::text_width(label_scale, &title) / 2 + 8,
        5,
        label_scale,
        th.text,
        th.pill_bg,
        &title,
    );

    let (x0, x1, y0, y1) = (to_px(0.0), to_px(room_w), to_py(0.0), to_py(room_l));
    image_font::draw_text_centered(
        &mut pixmap,
        x0.saturating_add(x1) / 2,
        y0.saturating_sub(30).max(16),
        1,
        th.muted,
        &format!("{room_w:.2}m"),
    );
    image_font::draw_text_vertical(
        &mut pixmap,
        x0.saturating_sub(36).max(2),
        y0.saturating_add(y1) / 2,
        1,
        th.muted,
        &format!("{room_l:.2}m"),
    );
    image_font::draw_text_pill(
        &mut pixmap,
        x0.saturating_add(20),
        y0.saturating_sub(11),
        1,
        th.muted,
        th.pill_bg,
        "(0,0)",
    );

    for (i, sp) in layout.speakers.iter().enumerate() {
        let lbl = truncate_chars(&layout.speaker_short_label(i), 10);
        if !lbl.is_empty() {
            let (dx, dy) = layout.speaker_dir_xy(i);
            let dl = dx.hypot(dy);
            let dir = if dl > 1e-6 { (dx / dl, dy / dl) } else { (0.0, 1.0) };
            let arrow_y = sp.pos.y + dir.1 * if sp.role.is_sub() { 0.30 } else { 0.36 };
            let min_y = sp.cabinet_corners(dir).iter().map(|p| p.1).fold(sp.pos.y.min(arrow_y), f64::min);
            image_font::draw_text_pill(
                &mut pixmap,
                to_px(sp.pos.x),
                to_py(min_y).saturating_sub(14).max(4),
                1,
                th.text,
                th.pill_bg,
                &lbl,
            );
        }
    }
    let seat_lbl = truncate_chars(&layout.seat_display_name(), 14);
    if !seat_lbl.is_empty() {
        let sx_p = to_px(finite_or(layout.seat.x, room_w * 0.5));
        let sy_p = to_py(finite_or(layout.seat.y, room_l * 0.62));
        image_font::draw_text_pill(&mut pixmap, sx_p, sy_p.saturating_add(12), 1, th.text, th.pill_bg, &seat_lbl);
    }
    pixmap.encode_png().map_err(|e| format!("PNG encode failed: {e}"))
}

/// Render a 2D scalar heatmap with turbo-inspired colormap, colorbar, crosshair, and bitmap labels.
pub fn render_heatmap_png(spec: &HeatmapPngSpec<'_>) -> Result<Vec<u8>, String> {
    let needed = spec.nx.checked_mul(spec.ny).ok_or_else(|| "heatmap dimensions overflow".to_string())?;
    if spec.nx == 0 || spec.ny == 0 || spec.values.len() < needed {
        return Err(format!("invalid heatmap dimensions {}x{} for {} values", spec.nx, spec.ny, spec.values.len()));
    }
    let th = theme(spec.dark);
    let w = spec.width_px.clamp(MIN_IMG_PX, MAX_IMG_PX);
    let (pad_l, pad_r, pad_t, pad_b) = (44u32.min(w / 4), 76u32.min(w / 3), 34u32, 34u32);
    let plot_w = w.saturating_sub(pad_l + pad_r).max(16);
    let plot_h = ((plot_w as f64) * (spec.ny as f64) / (spec.nx as f64))
        .round()
        .clamp(48.0, (MAX_IMG_PX - pad_t - pad_b) as f64) as u32;
    let h = (pad_t + plot_h + pad_b).clamp(MIN_IMG_PX, MAX_IMG_PX);
    let mut pixmap = Pixmap::new(w, h).ok_or_else(|| format!("failed to allocate {w}x{h} pixmap"))?;
    pixmap.fill(Color::from_rgba8(th.bg[0], th.bg[1], th.bg[2], th.bg[3]));

    let range = finite_range(&spec.values[..needed]);
    draw_heatmap_cells(
        &mut pixmap,
        spec,
        (pad_l as i32, pad_t as i32, plot_w as i32, plot_h as i32),
        range,
        th.nan_cell,
    );
    image_font::draw_rect_outline(&mut pixmap, pad_l as i32, pad_t as i32, plot_w as i32, plot_h as i32, th.border);

    let cb_x = (pad_l + plot_w + 12) as i32;
    let cb_w = 14i32.min((w as i32 - cb_x - 36).max(6));
    draw_colorbar(&mut pixmap, (cb_x, pad_t as i32, cb_w, plot_h as i32), range, spec.unit_label, &th);

    if let Some((nx, ny)) = spec.best_norm_xy.filter(|(x, y)| x.is_finite() && y.is_finite()) {
        let cx = pad_l as i32 + (nx.clamp(0.0, 1.0) * (plot_w.saturating_sub(1)) as f64).round() as i32;
        let cy = pad_t as i32 + (ny.clamp(0.0, 1.0) * (plot_h.saturating_sub(1)) as f64).round() as i32;
        draw_crosshair(&mut pixmap, cx, cy, (pad_l as i32, pad_t as i32, plot_w as i32, plot_h as i32));
    }
    if range.is_none() {
        let s = if plot_w >= 200 { 2 } else { 1 };
        image_font::draw_text_pill(
            &mut pixmap,
            (pad_l + plot_w / 2) as i32,
            (pad_t + plot_h / 2) as i32 - 4,
            s,
            th.text,
            th.pill_bg,
            "NO DATA",
        );
    }
    let ts = if w >= 640 { 2 } else { 1 };
    image_font::draw_text_centered(
        &mut pixmap,
        (pad_l + plot_w / 2) as i32,
        if ts == 2 { 8 } else { 12 },
        ts,
        th.text,
        spec.title,
    );
    image_font::draw_text_centered(
        &mut pixmap,
        (pad_l + plot_w / 2) as i32,
        (pad_t + plot_h + 12) as i32,
        1,
        th.muted,
        spec.x_label,
    );
    image_font::draw_text_vertical(&mut pixmap, 10, (pad_t + plot_h / 2) as i32, 1, th.muted, spec.y_label);
    pixmap.encode_png().map_err(|e| format!("PNG encode failed: {e}"))
}

fn draw_heatmap_cells(
    pixmap: &mut Pixmap,
    spec: &HeatmapPngSpec<'_>,
    rect: (i32, i32, i32, i32),
    range: Option<(f64, f64)>,
    nan_rgba: [u8; 4],
) {
    let (ox, oy, pw, ph) = rect;
    let span = range.map(|(lo, hi)| hi - lo).unwrap_or(0.0);
    for py in 0..ph {
        let iy = ((py as usize) * spec.ny / (ph.max(1) as usize)).min(spec.ny - 1);
        for px in 0..pw {
            let ix = ((px as usize) * spec.nx / (pw.max(1) as usize)).min(spec.nx - 1);
            let v = spec.values[iy * spec.nx + ix];
            let rgba = match (range, v.is_finite()) {
                (Some((lo, _)), true) => {
                    let [r, g, b] = turbo_rgb(if span > 1e-12 { (v - lo) / span } else { 0.5 });
                    [r, g, b, 255]
                }
                _ => nan_rgba,
            };
            image_font::fill_pixel_block(pixmap, ox + px, oy + py, 1, 1, rgba);
        }
    }
}

fn draw_colorbar(pixmap: &mut Pixmap, rect: (i32, i32, i32, i32), range: Option<(f64, f64)>, unit: &str, th: &Theme) {
    let (x, y, w, h) = rect;
    if w <= 0 || h <= 0 {
        return;
    }
    for row in 0..h {
        let t = 1.0 - (row as f64) / ((h - 1).max(1) as f64);
        let rgba = if range.is_some() {
            let [r, g, b] = turbo_rgb(t);
            [r, g, b, 255]
        } else {
            th.nan_cell
        };
        image_font::fill_pixel_block(pixmap, x, y + row, w, 1, rgba);
    }
    image_font::draw_rect_outline(pixmap, x, y, w, h, th.border);
    if let Some((lo, hi)) = range {
        let (lx, dec) = (x + w + 5, if hi - lo < 2.0 { 2 } else { 1 });
        image_font::draw_text(pixmap, lx, y, 1, th.muted, &format!("{hi:.dec$}"));
        image_font::draw_text(pixmap, lx, y + h / 2 - 3, 1, th.muted, &format!("{:.dec$}", 0.5 * (lo + hi)));
        image_font::draw_text(pixmap, lx, y + h - 7, 1, th.muted, &format!("{lo:.dec$}"));
        if !unit.is_empty() {
            image_font::draw_text_centered(pixmap, x + w / 2, y + h + 10, 1, th.muted, unit);
        }
    }
}

fn draw_crosshair(pixmap: &mut Pixmap, cx: i32, cy: i32, bounds: (i32, i32, i32, i32)) {
    let (bx, by, bw, bh) = bounds;
    let arm = 9;
    let x0 = (cx - arm).max(bx);
    let x1 = (cx + arm).min(bx + bw - 1);
    let y0 = (cy - arm).max(by);
    let y1 = (cy + arm).min(by + bh - 1);
    image_font::fill_pixel_block(pixmap, x0, cy - 1, (x1 - x0 + 1).max(0), 3, [0, 0, 0, 220]);
    image_font::fill_pixel_block(pixmap, cx - 1, y0, 3, (y1 - y0 + 1).max(0), [0, 0, 0, 220]);
    image_font::fill_pixel_block(pixmap, x0, cy, (x1 - x0 + 1).max(0), 1, [255, 255, 255, 255]);
    image_font::fill_pixel_block(pixmap, cx, y0, 1, (y1 - y0 + 1).max(0), [255, 255, 255, 255]);
}

/// Render one or more frequency-response traces on a log-frequency / dB grid as PNG bytes.
pub fn render_fr_chart_png(
    title: &str,
    series: &[FrSeries<'_>],
    f_lo: f64,
    f_hi: f64,
    width_px: u32,
    dark: bool,
) -> Result<Vec<u8>, String> {
    if !(f_lo.is_finite() && f_hi.is_finite() && f_lo > 0.0 && f_hi > f_lo) {
        return Err(format!("invalid frequency range [{f_lo}, {f_hi}]"));
    }
    let th = theme(dark);
    let w = width_px.clamp(MIN_IMG_PX, MAX_IMG_PX);
    let h = ((w as f64) * 0.54).round().clamp(MIN_IMG_PX as f64, MAX_IMG_PX as f64) as u32;
    let legend_rows = legend_row_count(series, w as i32 - 64);
    let pad_l = 48i32.min((w / 4) as i32);
    let pad_r = 20i32;
    let pad_t = 34 + legend_rows * 12;
    let pad_b = 36i32;
    let plot_w = (w as i32 - pad_l - pad_r).max(20);
    let plot_h = (h as i32 - pad_t - pad_b).max(20);

    let mut pixmap = Pixmap::new(w, h).ok_or_else(|| format!("failed to allocate {w}x{h} pixmap"))?;
    pixmap.fill(Color::from_rgba8(th.bg[0], th.bg[1], th.bg[2], th.bg[3]));
    image_font::fill_pixel_block(&mut pixmap, pad_l, pad_t, plot_w, plot_h, th.panel);

    let (db_min, db_max, has_data) = auto_db_range(series, f_lo, f_hi);
    let log_lo = f_lo.ln();
    let log_span = f_hi.ln() - log_lo;
    let db_span = db_max - db_min;
    let fx_to_px = |f: f64| pad_l as f32 + ((f.ln() - log_lo) / log_span) as f32 * plot_w as f32;
    let db_to_py = |db: f64| pad_t as f32 + ((db_max - db) / db_span) as f32 * plot_h as f32;

    draw_fr_grid(&mut pixmap, (pad_l, pad_t, plot_w, plot_h), (f_lo, f_hi), (db_min, db_max), &th);
    if has_data {
        let clip = make_rect_mask(w, h, pad_l as f32, pad_t as f32, plot_w as f32, plot_h as f32);
        for s in series {
            draw_fr_series(&mut pixmap, s, fx_to_px, db_to_py, clip.as_ref());
        }
    } else {
        image_font::draw_text_pill(
            &mut pixmap,
            pad_l + plot_w / 2,
            pad_t + plot_h / 2 - 4,
            1,
            th.text,
            th.pill_bg,
            "NO DATA",
        );
    }
    image_font::draw_rect_outline(&mut pixmap, pad_l, pad_t, plot_w, plot_h, th.border);

    let title_scale = if w >= 640 { 2 } else { 1 };
    image_font::draw_text_centered(
        &mut pixmap,
        pad_l + plot_w / 2,
        if title_scale == 2 { 7 } else { 10 },
        title_scale,
        th.text,
        title,
    );
    draw_legend(&mut pixmap, pad_l, 26, plot_w, series, &th);
    image_font::draw_text_centered(&mut pixmap, pad_l + plot_w / 2, pad_t + plot_h + 22, 1, th.muted, "Frequency (Hz)");
    image_font::draw_text_vertical(&mut pixmap, 8, pad_t + plot_h / 2, 1, th.muted, "dB");
    pixmap.encode_png().map_err(|e| format!("PNG encode failed: {e}"))
}

fn draw_fr_grid(
    pixmap: &mut Pixmap,
    rect: (i32, i32, i32, i32),
    f_range: (f64, f64),
    db_range: (f64, f64),
    th: &Theme,
) {
    let (ox, oy, pw, ph) = rect;
    let (f_lo, f_hi) = f_range;
    let (db_min, db_max) = db_range;
    let log_lo = f_lo.ln();
    let log_span = f_hi.ln() - log_lo;
    for &f in &LOG_FREQ_TICKS {
        if f >= f_lo && f <= f_hi {
            let x = ox + (((f.ln() - log_lo) / log_span) * pw as f64).round() as i32;
            image_font::fill_pixel_block(pixmap, x, oy, 1, ph, th.grid);
            image_font::draw_text_centered(pixmap, x, oy + ph + 5, 1, th.muted, &format_hz(f));
        }
    }
    let span = db_max - db_min;
    let step = if span <= 30.0 {
        5.0
    } else if span <= 60.0 {
        10.0
    } else if span <= 120.0 {
        20.0
    } else {
        25.0
    };
    let mut db = (db_min / step).ceil() * step;
    while db <= db_max + 1e-6 {
        let y = oy + (((db_max - db) / span) * ph as f64).round() as i32;
        let line_col = if db.abs() < 1e-6 { th.border } else { th.grid };
        image_font::fill_pixel_block(pixmap, ox, y, pw, 1, line_col);
        image_font::draw_text_right(pixmap, ox - 5, y - 3, 1, th.muted, &format!("{db:.0}"));
        db += step;
    }
}

fn draw_fr_series(
    pixmap: &mut Pixmap,
    series: &FrSeries<'_>,
    fx_to_px: impl Fn(f64) -> f32,
    db_to_py: impl Fn(f64) -> f32,
    clip: Option<&Mask>,
) {
    let mut paint = Paint::default();
    paint.set_color_rgba8(series.rgb[0], series.rgb[1], series.rgb[2], 255);
    paint.anti_alias = true;
    let stroke = Stroke { width: 2.0, line_cap: LineCap::Round, line_join: LineJoin::Round, ..Stroke::default() };

    let mut pb = PathBuilder::new();
    let mut pen_down = false;
    let mut seg_count = 0usize;
    for &(f, db) in series.points {
        if f.is_finite() && db.is_finite() && f > 0.0 {
            let (x, y) = (fx_to_px(f), db_to_py(db));
            if x.is_finite() && y.is_finite() {
                if pen_down {
                    pb.line_to(x, y);
                } else {
                    pb.move_to(x, y);
                    pen_down = true;
                }
                seg_count += 1;
                continue;
            }
        }
        pen_down = false;
    }
    if seg_count >= 2 {
        if let Some(path) = pb.finish() {
            pixmap.stroke_path(&path, &paint, &stroke, Transform::identity(), clip);
        }
    }
}

fn legend_row_count(series: &[FrSeries<'_>], max_w: i32) -> i32 {
    if series.is_empty() {
        return 0;
    }
    let cap = max_w.max(80);
    let mut rows = 1;
    let mut x = 0;
    for s in series {
        let item_w = 18 + image_font::text_width(1, s.label) + 12;
        if x > 0 && x + item_w > cap {
            rows += 1;
            x = 0;
        }
        x += item_w;
    }
    rows
}

fn draw_legend(pixmap: &mut Pixmap, ox: i32, oy: i32, max_w: i32, series: &[FrSeries<'_>], th: &Theme) {
    let mut x = ox;
    let mut y = oy;
    for s in series {
        let item_w = 18 + image_font::text_width(1, s.label) + 12;
        if x > ox && x + item_w > ox + max_w {
            x = ox;
            y += 12;
        }
        image_font::fill_pixel_block(pixmap, x, y + 2, 12, 3, [s.rgb[0], s.rgb[1], s.rgb[2], 255]);
        image_font::draw_text(pixmap, x + 16, y, 1, th.text, s.label);
        x += item_w;
    }
}

fn make_rect_mask(w: u32, h: u32, x: f32, y: f32, rw: f32, rh: f32) -> Option<Mask> {
    let mut mask = Mask::new(w, h)?;
    let mut pb = PathBuilder::new();
    pb.move_to(x, y);
    pb.line_to(x + rw, y);
    pb.line_to(x + rw, y + rh);
    pb.line_to(x, y + rh);
    pb.close();
    mask.fill_path(&pb.finish()?, FillRule::Winding, false, Transform::identity());
    Some(mask)
}

fn auto_db_range(series: &[FrSeries<'_>], f_lo: f64, f_hi: f64) -> (f64, f64, bool) {
    let scan = |in_band: bool| {
        series
            .iter()
            .flat_map(|s| s.points.iter())
            .filter(|&&(f, db)| f.is_finite() && db.is_finite() && f > 0.0 && (!in_band || (f >= f_lo && f <= f_hi)))
            .fold((f64::INFINITY, f64::NEG_INFINITY), |(lo, hi), &(_, db)| (lo.min(db), hi.max(db)))
    };
    let (mut lo, mut hi) = scan(true);
    if !(lo.is_finite() && hi.is_finite()) {
        (lo, hi) = scan(false);
    }
    if !(lo.is_finite() && hi.is_finite()) {
        return (-15.0, 15.0, false);
    }
    let mut db_min = (((lo - 1.5) / 5.0).floor() * 5.0).clamp(-120.0, 100.0);
    let mut db_max = (((hi + 1.5) / 5.0).ceil() * 5.0).clamp(-100.0, 120.0);
    if db_max - db_min < 20.0 {
        let mid = ((db_min + db_max) * 0.5 / 5.0).round() * 5.0;
        db_min = (mid - 10.0).max(-120.0);
        db_max = db_min + 20.0;
    }
    (db_min, db_max, true)
}

fn finite_range(values: &[f64]) -> Option<(f64, f64)> {
    let (lo, hi) = values
        .iter()
        .copied()
        .filter(|v| v.is_finite())
        .fold((f64::INFINITY, f64::NEG_INFINITY), |(lo, hi), v| (lo.min(v), hi.max(v)));
    (lo.is_finite() && hi.is_finite()).then_some((lo, hi))
}

fn turbo_rgb(t: f64) -> [u8; 3] {
    let t = t.clamp(0.0, 1.0);
    const STOPS: [(f64, [f64; 3]); 5] = [
        (0.00, [48.0, 18.0, 59.0]),
        (0.25, [33.0, 145.0, 196.0]),
        (0.50, [56.0, 214.0, 118.0]),
        (0.75, [250.0, 215.0, 46.0]),
        (1.00, [196.0, 32.0, 24.0]),
    ];
    let pair = STOPS.windows(2).find(|w| t <= w[1].0).unwrap_or(&STOPS[3..5]);
    let ((t0, c0), (t1, c1)) = (pair[0], pair[1]);
    let u = (t - t0) / (t1 - t0);
    [0, 1, 2].map(|i| (c0[i] + (c1[i] - c0[i]) * u).round().clamp(0.0, 255.0) as u8)
}

fn format_hz(f: f64) -> String {
    if f >= 1000.0 {
        format!("{:.0}k", f / 1000.0)
    } else {
        format!("{f:.0}")
    }
}

fn finite_or(v: f64, fallback: f64) -> f64 {
    if v.is_finite() {
        v
    } else {
        fallback
    }
}

fn truncate_chars(s: &str, max_chars: usize) -> String {
    s.chars().take(max_chars).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tools::planner_preview::{render_room_svg_string, PreviewOptions};
    use sph_core::planner::Layout;

    const PNG_MAGIC: [u8; 8] = [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];

    fn assert_png(bytes: &[u8]) {
        assert!(bytes.len() > 24, "PNG unexpectedly short: {} bytes", bytes.len());
        assert_eq!(&bytes[..8], &PNG_MAGIC);
    }

    #[test]
    fn base64_matches_rfc4648_vectors() {
        let cases = [
            ("", ""),
            ("f", "Zg=="),
            ("fo", "Zm8="),
            ("foo", "Zm9v"),
            ("foob", "Zm9vYg=="),
            ("fooba", "Zm9vYmE="),
            ("foobar", "Zm9vYmFy"),
        ];
        for (input, expected) in cases {
            assert_eq!(encode_base64(input.as_bytes()), expected, "input={input:?}");
        }
    }

    #[test]
    fn attach_and_extract_image_blocks_roundtrip() {
        let mut payload = json!({ "ok": true });
        attach_png_block(&mut payload, b"abc");
        attach_png_block(&mut payload, b"defg");
        assert!(payload.get(MCP_IMAGES_KEY).is_some());

        let blocks = extract_image_blocks(&mut payload);
        assert!(payload.get(MCP_IMAGES_KEY).is_none());
        assert_eq!(blocks.len(), 2);
        assert_eq!(blocks[0], json!({ "type": "image", "data": encode_base64(b"abc"), "mimeType": "image/png" }));
        assert_eq!(blocks[1], json!({ "type": "image", "data": encode_base64(b"defg"), "mimeType": "image/png" }));
        assert!(extract_image_blocks(&mut payload).is_empty());

        let mut scalar = json!(42);
        attach_png_block(&mut scalar, b"x");
        assert!(extract_image_blocks(&mut scalar).is_empty());
    }

    #[test]
    fn rasterizes_svg_and_room_plan_png() {
        let simple_svg = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 100 60"><rect width="100" height="60" fill="#2563eb"/></svg>"##;
        assert_png(&rasterize_svg_to_png(simple_svg, 240, [255, 255, 255, 255]).unwrap());
        assert!(rasterize_svg_to_png("<not-svg", 240, [255, 255, 255, 255]).is_err());

        let layout = Layout::default();
        let svg_light = render_room_svg_string(&layout, &PreviewOptions::default());
        assert_png(&render_room_plan_png(&layout, &svg_light, 800, false).unwrap());
        let svg_dark = render_room_svg_string(&layout, &PreviewOptions { dark_theme: true, ..Default::default() });
        assert_png(&render_room_plan_png(&layout, &svg_dark, 640, true).unwrap());
    }

    #[test]
    fn render_room_plan_png_handles_extreme_finite_coords() {
        let mut layout = Layout::default();
        if let Some(sp) = layout.speakers.get_mut(0) {
            sp.pos.x = -1e20;
            sp.pos.y = 1e20;
        }
        if let Some(sp) = layout.speakers.get_mut(1) {
            sp.pos.x = 1e20;
            sp.pos.y = -1e20;
        }
        layout.seat.x = 1e20;
        layout.seat.y = -1e20;
        let svg = render_room_svg_string(&layout, &PreviewOptions::default());
        assert_png(&render_room_plan_png(&layout, &svg, 640, false).unwrap());
    }

    #[test]
    fn renders_heatmap_normal_all_nan_and_guards_dims() {
        let vals: Vec<f64> = (0..64).map(|i| if i == 5 { f64::NAN } else { i as f64 * 0.5 }).collect();
        let png = render_heatmap_png(&HeatmapPngSpec {
            title: "Seat Roughness",
            x_label: "Width (m)",
            y_label: "Length (m)",
            nx: 8,
            ny: 8,
            values: &vals,
            best_norm_xy: Some((0.25, 0.75)),
            width_px: 480,
            dark: true,
            unit_label: "dB",
        })
        .unwrap();
        assert_png(&png);

        let nans = vec![f64::NAN; 16];
        let nan_png = render_heatmap_png(&HeatmapPngSpec {
            title: "Empty Map",
            x_label: "X",
            y_label: "Y",
            nx: 4,
            ny: 4,
            values: &nans,
            best_norm_xy: None,
            width_px: 320,
            dark: false,
            unit_label: "dB",
        })
        .unwrap();
        assert_png(&nan_png);

        assert!(render_heatmap_png(&HeatmapPngSpec {
            title: "Bad",
            x_label: "",
            y_label: "",
            nx: 0,
            ny: 4,
            values: &[],
            best_norm_xy: None,
            width_px: 200,
            dark: false,
            unit_label: "",
        })
        .is_err());

        assert!(render_heatmap_png(&HeatmapPngSpec {
            title: "Short",
            x_label: "",
            y_label: "",
            nx: 4,
            ny: 4,
            values: &[1.0; 10],
            best_norm_xy: None,
            width_px: 200,
            dark: false,
            unit_label: "",
        })
        .is_err());
    }

    #[test]
    fn renders_fr_chart_normal_empty_and_with_nan_breaks() {
        let trace_a =
            [(20.0, -4.0), (40.0, 2.5), (63.0, f64::NAN), (80.0, -6.0), (160.0, 1.0), (500.0, 0.0), (10000.0, -2.0)];
        let trace_b = [(20.0, 0.0), (100.0, 0.0), (1000.0, 0.0), (20000.0, -3.0)];
        let png = render_fr_chart_png(
            "In-Room Response",
            &[
                FrSeries { label: "Left", rgb: [37, 99, 235], points: &trace_a },
                FrSeries { label: "Target", rgb: [22, 163, 74], points: &trace_b },
            ],
            20.0,
            20000.0,
            640,
            false,
        )
        .unwrap();
        assert_png(&png);

        assert_png(&render_fr_chart_png("Empty", &[], 20.0, 200.0, 360, true).unwrap());
        assert!(render_fr_chart_png("Bad Range", &[], 200.0, 20.0, 360, true).is_err());
        assert!(render_fr_chart_png("Zero Freq", &[], 0.0, 200.0, 360, true).is_err());
    }
}
