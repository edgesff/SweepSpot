//! SVG color palettes and room-object shape drawing helpers for `planner_preview`.

use sph_core::planner::{Drapes, ObjectKind, RoomObject};
use std::fmt::Write as _;

pub struct Palette {
    pub bg: &'static str,
    pub floor: &'static str,
    pub grid: &'static str,
    pub wall: &'static str,
    pub bay: &'static str,
    pub text: &'static str,
    pub muted: &'static str,
    pub dim: &'static str,
    pub rug_f: &'static str,
    pub rug_s: &'static str,
    pub soft_f: &'static str,
    pub soft_s: &'static str,
    pub hard_f: &'static str,
    pub hard_s: &'static str,
    pub pan_f: &'static str,
    pub pan_s: &'static str,
    pub dif_f: &'static str,
    pub dif_s: &'static str,
    pub open_f: &'static str,
    pub door_s: &'static str,
    pub glass: &'static str,
    pub drape: &'static str,
    pub tv_f: &'static str,
    pub pwall: &'static str,
    pub seat_f: &'static str,
    pub seat_s: &'static str,
    pub r_ok: &'static str,
    pub r_hot: &'static str,
    pub r_warn: &'static str,
    pub r_dim: &'static str,
    pub s_main: &'static str,
    pub s_sub: &'static str,
    pub s_sur: &'static str,
    pub s_oth: &'static str,
}

pub const LIGHT: Palette = Palette {
    bg: "#f8fafc",
    floor: "#ffffff",
    grid: "#e2e8f0",
    wall: "#1e293b",
    bay: "#0284c7",
    text: "#0f172a",
    muted: "#475569",
    dim: "#64748b",
    rug_f: "#eef2ff",
    rug_s: "#a5b4fc",
    soft_f: "#e2e8f0",
    soft_s: "#94a3b8",
    hard_f: "#f5ebe0",
    hard_s: "#b08968",
    pan_f: "#dcfce7",
    pan_s: "#16a34a",
    dif_f: "#ede9fe",
    dif_s: "#7c3aed",
    open_f: "#f8fafc",
    door_s: "#b45309",
    glass: "#0284c7",
    drape: "#7e22ce",
    tv_f: "#0f172a",
    pwall: "#334155",
    seat_f: "#0f172a",
    seat_s: "#ffffff",
    r_ok: "#16a34a",
    r_hot: "#dc2626",
    r_warn: "#d97706",
    r_dim: "#94a3b8",
    s_main: "#2563eb",
    s_sub: "#7c3aed",
    s_sur: "#0d9488",
    s_oth: "#475569",
};

pub const DARK: Palette = Palette {
    bg: "#0f172a",
    floor: "#1e293b",
    grid: "#334155",
    wall: "#cbd5e1",
    bay: "#38bdf8",
    text: "#f1f5f9",
    muted: "#94a3b8",
    dim: "#64748b",
    rug_f: "#312e45",
    rug_s: "#6366f1",
    soft_f: "#334155",
    soft_s: "#64748b",
    hard_f: "#3b2f2f",
    hard_s: "#a1887f",
    pan_f: "#14532d",
    pan_s: "#4ade80",
    dif_f: "#2e1065",
    dif_s: "#a78bfa",
    open_f: "#1e293b",
    door_s: "#fbbf24",
    glass: "#38bdf8",
    drape: "#c084fc",
    tv_f: "#020617",
    pwall: "#94a3b8",
    seat_f: "#e2e8f0",
    seat_s: "#0f172a",
    r_ok: "#4ade80",
    r_hot: "#f87171",
    r_warn: "#fbbf24",
    r_dim: "#64748b",
    s_main: "#60a5fa",
    s_sub: "#a78bfa",
    s_sur: "#2dd4bf",
    s_oth: "#94a3b8",
};

pub fn write_rect(svg: &mut String, [x, y, w, h]: [f64; 4], r: f64, fill: &str, stroke: &str, sw: f64, dash: &str) {
    let _ = writeln!(svg, "<rect x=\"{x:.2}\" y=\"{y:.2}\" width=\"{w:.2}\" height=\"{h:.2}\" rx=\"{r}\" fill=\"{fill}\" stroke=\"{stroke}\" stroke-width=\"{sw}\"{dash}/>");
}

pub fn draw_object_shape(
    svg: &mut String,
    obj: &RoomObject,
    rect: [f64; 4],
    dash: &str,
    pal: &Palette,
    is_diffuser: bool,
) {
    match obj.kind {
        ObjectKind::Rug => write_rect(svg, rect, 2.0, pal.rug_f, pal.rug_s, 1.2, dash),
        ObjectKind::Sofa | ObjectKind::Chair | ObjectKind::Bed => {
            write_rect(svg, rect, 4.0, pal.soft_f, pal.soft_s, 1.5, dash)
        }
        ObjectKind::Desk
        | ObjectKind::DiningTable
        | ObjectKind::Cabinet
        | ObjectKind::Bookshelf
        | ObjectKind::TvConsole => {
            write_rect(svg, rect, 2.0, pal.hard_f, pal.hard_s, 1.4, dash);
        }
        ObjectKind::Panel5 | ObjectKind::Panel10 | ObjectKind::Panel15 | ObjectKind::Soffit => {
            let extra = if obj.is_overhead() { " stroke-dasharray=\"4,2\"" } else { dash };
            let (fill, stroke) = if is_diffuser { (pal.dif_f, pal.dif_s) } else { (pal.pan_f, pal.pan_s) };
            write_rect(svg, rect, 1.0, fill, stroke, 1.6, extra);
            if is_diffuser {
                draw_diffuser_ribs(svg, rect, stroke);
            }
        }
        ObjectKind::Tv => write_rect(svg, rect, 1.0, pal.tv_f, pal.wall, 1.2, dash),
        ObjectKind::Wall => write_rect(svg, rect, 0.0, pal.pwall, pal.wall, 1.2, dash),
        ObjectKind::Opening => write_rect(svg, rect, 0.0, pal.open_f, pal.muted, 1.2, " stroke-dasharray=\"4,3\""),
        ObjectKind::Door => draw_door(svg, obj, rect, dash, pal),
        ObjectKind::Window => draw_window(svg, obj, rect, dash, pal),
    }
}

fn draw_diffuser_ribs(svg: &mut String, [rx, ry, rw, rd]: [f64; 4], stroke: &str) {
    if rw.max(rd) < 16.0 {
        return;
    }
    for f in [0.22, 0.41, 0.60, 0.79] {
        let (x1, y1, x2, y2) = if rw >= rd {
            let x = rx + rw * f;
            (x, ry + 1.5, x, (ry + rd - 1.5).max(ry + 1.5))
        } else {
            let y = ry + rd * f;
            (rx + 1.5, y, (rx + rw - 1.5).max(rx + 1.5), y)
        };
        let _ = writeln!(
            svg,
            "<line x1=\"{x1:.2}\" y1=\"{y1:.2}\" x2=\"{x2:.2}\" y2=\"{y2:.2}\" stroke=\"{stroke}\" stroke-width=\"1\" opacity=\"0.65\"/>"
        );
    }
}

fn draw_door(svg: &mut String, obj: &RoomObject, rect: [f64; 4], dash: &str, pal: &Palette) {
    let [rx, ry, rw, rd] = rect;
    write_rect(svg, rect, 0.0, pal.open_f, pal.door_s, 1.0, " fill-opacity=\"0.35\" stroke-dasharray=\"3,3\"");
    let r = rw.min(rd).max(6.0);
    let (hx, sign) = if obj.hinge_flip { (rx + rw, -1.0) } else { (rx, 1.0) };
    if obj.double_door {
        let hr = 0.5 * rw.max(8.0);
        let _ = writeln!(svg, "<line x1=\"{rx:.2}\" y1=\"{ry:.2}\" x2=\"{rx:.2}\" y2=\"{:.2}\" stroke=\"{}\" stroke-width=\"2.2\"{dash}/>", ry + hr, pal.door_s);
        let _ = writeln!(
            svg,
            "<line x1=\"{:.2}\" y1=\"{ry:.2}\" x2=\"{:.2}\" y2=\"{:.2}\" stroke=\"{}\" stroke-width=\"2.2\"{dash}/>",
            rx + rw,
            rx + rw,
            ry + hr,
            pal.door_s
        );
        let _ = writeln!(svg, "<path d=\"M {rx:.2} {:.2} A {hr:.2} {hr:.2} 0 0 0 {:.2} {ry:.2}\" fill=\"none\" stroke=\"{}\" stroke-width=\"1.1\" opacity=\"0.8\"/>", ry + hr, rx + hr, pal.door_s);
        let _ = writeln!(svg, "<path d=\"M {:.2} {:.2} A {hr:.2} {hr:.2} 0 0 1 {:.2} {ry:.2}\" fill=\"none\" stroke=\"{}\" stroke-width=\"1.1\" opacity=\"0.8\"/>", rx + rw, ry + hr, rx + hr, pal.door_s);
    } else if obj.open {
        let sweep = if obj.hinge_flip { 1 } else { 0 };
        let _ = writeln!(svg, "<line x1=\"{hx:.2}\" y1=\"{ry:.2}\" x2=\"{hx:.2}\" y2=\"{:.2}\" stroke=\"{}\" stroke-width=\"2.4\"{dash}/>", ry + r, pal.door_s);
        let _ = writeln!(svg, "<path d=\"M {hx:.2} {:.2} A {r:.2} {r:.2} 0 0 {sweep} {:.2} {ry:.2}\" fill=\"none\" stroke=\"{}\" stroke-width=\"1.1\" opacity=\"0.85\"/>", ry + r, hx + sign * r, pal.door_s);
    } else {
        let sweep = if obj.hinge_flip { 0 } else { 1 };
        let _ = writeln!(svg, "<line x1=\"{hx:.2}\" y1=\"{ry:.2}\" x2=\"{:.2}\" y2=\"{ry:.2}\" stroke=\"{}\" stroke-width=\"2.6\"{dash}/>", hx + sign * rw, pal.door_s);
        let _ = writeln!(svg, "<path d=\"M {:.2} {ry:.2} A {r:.2} {r:.2} 0 0 {sweep} {hx:.2} {:.2}\" fill=\"none\" stroke=\"{}\" stroke-width=\"1\" stroke-dasharray=\"3,2\" opacity=\"0.6\"/>", hx + sign * r, ry + r, pal.door_s);
    }
}

fn draw_window(svg: &mut String, obj: &RoomObject, rect: [f64; 4], dash: &str, pal: &Palette) {
    let [rx, ry, rw, rd] = rect;
    write_rect(svg, rect, 0.0, pal.open_f, pal.glass, 1.4, dash);
    let has_drapes = obj.window.drapes != Drapes::None;
    let closed = obj.window.drapes_closed;
    if rw >= rd {
        let cy = ry + 0.5 * rd;
        let _ = writeln!(
            svg,
            "<line x1=\"{rx:.2}\" y1=\"{cy:.2}\" x2=\"{:.2}\" y2=\"{cy:.2}\" stroke=\"{}\" stroke-width=\"2\"/>",
            rx + rw,
            pal.glass
        );
        if has_drapes {
            let sw = if closed { rw } else { (rw * 0.22).max(5.0) };
            let _ = writeln!(
                svg,
                "<rect x=\"{rx:.2}\" y=\"{ry:.2}\" width=\"{sw:.2}\" height=\"{rd:.2}\" fill=\"{}\" opacity=\"0.38\"/>",
                pal.drape
            );
            if !closed {
                let _ = writeln!(svg, "<rect x=\"{:.2}\" y=\"{ry:.2}\" width=\"{sw:.2}\" height=\"{rd:.2}\" fill=\"{}\" opacity=\"0.38\"/>", rx + rw - sw, pal.drape);
            }
        }
    } else {
        let cx = rx + 0.5 * rw;
        let _ = writeln!(
            svg,
            "<line x1=\"{cx:.2}\" y1=\"{ry:.2}\" x2=\"{cx:.2}\" y2=\"{:.2}\" stroke=\"{}\" stroke-width=\"2\"/>",
            ry + rd,
            pal.glass
        );
        if has_drapes {
            let sh = if closed { rd } else { (rd * 0.22).max(5.0) };
            let _ = writeln!(
                svg,
                "<rect x=\"{rx:.2}\" y=\"{ry:.2}\" width=\"{rw:.2}\" height=\"{sh:.2}\" fill=\"{}\" opacity=\"0.38\"/>",
                pal.drape
            );
            if !closed {
                let _ = writeln!(svg, "<rect x=\"{rx:.2}\" y=\"{:.2}\" width=\"{rw:.2}\" height=\"{sh:.2}\" fill=\"{}\" opacity=\"0.38\"/>", ry + rd - sh, pal.drape);
            }
        }
    }
}
