//! 3D mesh builders for room contents: furniture, acoustic treatments, speakers, subwoofers, and seats.

use super::mesh::{
    point, rgb, Block, Mesh, MAT_ACOUSTIC, MAT_CABINET, MAT_FABRIC, MAT_FLAT, MAT_GLASS, MAT_METAL, MAT_RUG, MAT_WALL,
    MAT_WOOD,
};
use super::openings;
use glam::{vec3, Vec3};
use sph_core::mounting::mounting;
use sph_core::planner::{baffle_right, Layout, ObjectKind, PlannedSpeaker, RoomObject, Wall, SEAT_PITCH_M};

fn sofa(m: &mut Mesh, b: Block, count: usize, base: Vec3) {
    let dark = base * 0.72;
    let full = [0., 1.];
    for x in [0.06, 0.88] {
        for y in [0.06, 0.84] {
            m.block_mat(b.section([x, x + 0.06], [y, y + 0.09], [0., 0.18]), rgb(0x523d2c), MAT_WOOD);
        }
    }
    m.block_mat(b.section([0.002, 0.998], [0.003, 0.997], [0.15, 0.42]), dark, MAT_FABRIC);
    for x in [0., 0.92] {
        m.block_mat(b.section([x, x + 0.08], full, [0.26, 0.76]), base, MAT_FABRIC);
    }
    let w = 0.84 / count as f32;
    for i in 0..count {
        let start = 0.08 + i as f32 * w;
        let x = [start + 0.004, start + w - 0.004];
        m.block_mat(b.section(x, [0.16, 0.99], [0.41, 0.62]), base * 1.12, MAT_FABRIC);
        m.block_mat(b.section(x, [0.01, 0.22], [0.30, 1.]), base * 1.03, MAT_FABRIC);
    }
}

fn oriented_block(b: Block, facing: u8) -> Block {
    let center = b.at(0.5, 0.5, 0.);
    let u = b.width.normalize_or(Vec3::X);
    let v = b.depth.normalize_or(Vec3::Y);
    let w = b.width.length();
    let d = b.depth.length();
    let (width, depth) = match facing & 3 {
        1 => (v * d, -u * w),
        2 => (-u * w, -v * d),
        3 => (-v * d, u * w),
        _ => return b,
    };
    Block { base: center - (width + depth) * 0.5, width, depth, up: b.up }
}

fn object_block(o: &RoomObject, z0: f32, h: f32) -> Block {
    if o.is_rotated() {
        let (cx, cy) = o.centre();
        let (s, c) = (o.yaw_rad() as f32).sin_cos();
        Block::oriented(vec3(cx as f32, cy as f32, z0), vec3(-s, c, 0.), vec3(o.w as f32, o.d as f32, h))
    } else {
        Block::aligned(vec3(o.x as f32, o.y as f32, z0), vec3((o.x + o.w) as f32, (o.y + o.d) as f32, z0 + h))
    }
}

fn interior_wall(m: &mut Mesh, o: &RoomObject, color: Option<Vec3>) -> Block {
    let h = o.wall_height(m.room) as f32;
    let b = object_block(o, 0., h);
    let paint = color.unwrap_or_else(|| rgb(if m.dark { 0x748298 } else { 0xdde5ee }));
    let trim = color.unwrap_or_else(|| rgb(if m.dark { 0x9caec2 } else { 0xf6f7fa }));
    let outline = rgb(if m.dark { 0x99a9c2 } else { 0x7d8da5 });
    m.block_mat(b, paint, MAT_WALL);
    m.face(b.corners(1.), trim, MAT_FLAT);
    m.outline(b.corners(1.), outline, false);
    b
}

fn object(m: &mut Mesh, o: &RoomObject, color: Option<Vec3>, is_diffuser: bool) -> Block {
    let o = o.clamped(m.room);
    if o.kind == ObjectKind::Wall {
        return interior_wall(m, &o, color);
    }
    let (w, d) = (o.w as f32, o.d as f32);
    let top = (o.min_ceiling_in(m.room) - 0.05).max(0.05);
    let h = o.height().min(top) as f32;
    let b = object_block(&o, 0., h);
    let full = [0., 1.];
    // A ceiling panel, ceiling soffit, or wall opening stands on nothing; a TV hangs on the wall.
    if !matches!(o.kind, ObjectKind::Rug | ObjectKind::Door | ObjectKind::Window | ObjectKind::Opening | ObjectKind::Tv)
        && !o.is_overhead()
    {
        m.shadow(b);
    }
    match o.kind {
        ObjectKind::Sofa => {
            let facing = if !o.is_rotated() && o.facing == 0 && w < d { 3 } else { o.facing_steps() };
            let seat = oriented_block(b, facing);
            sofa(m, seat, ((seat.width.length() / 0.6).round() as usize).clamp(1, 6), color.unwrap_or(rgb(0x88839c)));
        }
        ObjectKind::Desk => {
            let wood = color.unwrap_or(rgb(0xb88962));
            m.block_mat(b.section(full, full, [0.91, 1.]), wood, MAT_WOOD);
            m.block_mat(b.section([0.04, 0.96], [0.06, 0.92], [0.83, 0.91]), wood * 0.84, MAT_WOOD);
            for u in [0.04, 0.91] {
                for v in [0.06, 0.86] {
                    m.block_mat(b.section([u, u + 0.045], [v, v + 0.075], [0., 0.89]), rgb(0x4b5566), MAT_METAL);
                }
            }
        }
        ObjectKind::Bed => {
            let bed = oriented_block(b, o.facing_steps());
            let frame = rgb(0x8c6449);
            let duvet = color.unwrap_or(rgb(0xaab8c7));
            m.block_mat(bed.section(full, full, [0., 0.44]), frame, MAT_WOOD);
            m.block_mat(bed.section(full, [0.0, 0.06], [0.35, 1.48]), frame * 1.06, MAT_WOOD);
            m.block_mat(bed.section([0.02, 0.98], [0.05, 0.98], [0.44, 0.88]), rgb(0xe7eaef), MAT_FABRIC);
            m.block_mat(bed.section([0.015, 0.985], [0.27, 0.99], [0.48, 0.95]), duvet, MAT_FABRIC);
            m.block_mat(bed.section([0.015, 0.985], [0.25, 0.34], [0.86, 0.97]), duvet * 1.12, MAT_FABRIC);
            for u in [0.07, 0.53] {
                m.block_mat(bed.section([u, u + 0.40], [0.07, 0.25], [0.86, 1.04]), rgb(0xf1f3f6), MAT_FABRIC);
            }
        }
        ObjectKind::Cabinet => {
            let cab = oriented_block(b, o.facing_steps());
            let c = color.unwrap_or(rgb(0xab805c));
            m.block_mat(cab, c, MAT_WOOD);
            let doors = (cab.width.length() / 0.55).ceil().clamp(1., 8.) as usize;
            for k in 0..doors {
                let u = 1. / doors as f32;
                let x0 = k as f32 * u + 0.008;
                let x1 = (k + 1) as f32 * u - 0.008;
                m.block_mat(cab.section([x0, x1], [1., 1.015], [0.07, 0.95]), c * 1.08, MAT_WOOD);
                let hx = if k % 2 == 0 { x1 - 0.055 * u } else { x0 + 0.03 * u };
                m.block_mat(cab.section([hx, hx + 0.025 * u], [1.015, 1.035], [0.42, 0.62]), rgb(0xc4ccd6), MAT_METAL);
            }
        }
        ObjectKind::TvConsole => {
            let tc = oriented_block(b, o.facing_steps());
            let c = color.unwrap_or(rgb(0x735641));
            for u in [0.04, 0.91] {
                for v in [0.10, 0.80] {
                    m.block_mat(tc.section([u, u + 0.045], [v, v + 0.10], [0., 0.18]), rgb(0x3a414d), MAT_METAL);
                }
            }
            m.block_mat(tc.section(full, full, [0.16, 1.]), c, MAT_WOOD);
            // Center open media bay with middle shelf + two side doors.
            m.block_mat(tc.section([0.32, 0.68], [0.86, 1.015], [0.24, 0.88]), rgb(0x2a313c), MAT_CABINET);
            m.block_mat(tc.section([0.32, 0.68], [0.88, 1.02], [0.54, 0.59]), c * 0.92, MAT_WOOD);
            for (x0, x1, hx) in [(0.02, 0.29, 0.255), (0.71, 0.98, 0.725)] {
                m.block_mat(tc.section([x0, x1], [1., 1.018], [0.23, 0.90]), c * 1.08, MAT_WOOD);
                m.block_mat(tc.section([hx, hx + 0.02], [1.018, 1.035], [0.50, 0.66]), rgb(0xc4ccd6), MAT_METAL);
            }
        }
        ObjectKind::Tv => {
            let (lo_z, hi_z) = o.tv_z(m.room);
            let tv_box = object_block(&o, lo_z as f32, (hi_z - lo_z) as f32);
            let tv = oriented_block(tv_box, o.facing_steps());
            let bezel = color.unwrap_or(rgb(0x1f2733));
            m.block_mat(tv, bezel, MAT_CABINET);
            // Glossy front screen panel (catches glass reflection shader).
            let screen_col = color.unwrap_or(rgb(0x101826));
            m.block_mat(tv.section([0.02, 0.98], [0.92, 1.06], [0.03, 0.97]), screen_col, MAT_GLASS);
            // Slim metallic rear mount/housing plate.
            m.block_mat(tv.section([0.28, 0.72], [-0.18, 0.05], [0.30, 0.70]), rgb(0x3a4454), MAT_METAL);
            return tv_box;
        }
        ObjectKind::Rug => {
            let mat = Block { up: Vec3::Z * 0.014, ..b };
            m.block_mat(mat, color.unwrap_or(rgb(0xb8a69d)), MAT_RUG);
            return mat;
        }
        ObjectKind::DiningTable => {
            let wood = color.unwrap_or(rgb(0xa3754e));
            m.block_mat(b.section(full, full, [0.91, 1.]), wood, MAT_WOOD);
            m.block_mat(b.section([0.06, 0.94], [0.08, 0.92], [0.82, 0.91]), wood * 0.84, MAT_WOOD);
            for u in [0.06, 0.89] {
                for v in [0.08, 0.84] {
                    m.block_mat(b.section([u, u + 0.05], [v, v + 0.08], [0., 0.89]), wood * 0.78, MAT_WOOD);
                }
            }
        }
        ObjectKind::Chair => {
            let ch = oriented_block(b, o.facing_steps());
            let fabric = color.unwrap_or(rgb(0x6d7c91));
            let leg = rgb(0x5b4432);
            for u in [0.06, 0.84] {
                for v in [0.06, 0.84] {
                    m.block_mat(ch.section([u, u + 0.10], [v, v + 0.10], [0., 0.46]), leg, MAT_WOOD);
                }
            }
            m.block_mat(ch.section([0.02, 0.98], [0.04, 0.98], [0.44, 0.56]), fabric, MAT_FABRIC);
            m.block_mat(ch.section([0.04, 0.96], [0.02, 0.16], [0.54, 1.]), fabric * 0.94, MAT_FABRIC);
        }
        ObjectKind::Bookshelf => {
            let bs = oriented_block(b, o.facing_steps());
            let wood = color.unwrap_or(rgb(0x8e6644));
            let shelves = ((bs.up.length() / 0.36).round() as usize).clamp(2, 7);
            // Outer shell & solid back panel.
            m.block_mat(bs.section(full, [0., 0.12], full), wood * 0.78, MAT_WOOD);
            for u in [[0., 0.06], [0.94, 1.]] {
                m.block_mat(bs.section(u, full, full), wood, MAT_WOOD);
            }
            let palette = [0x4c6f9c, 0x9c4e4e, 0x568265, 0xc2984e, 0x6f5a87, 0x8591a3];
            for k in 0..=shelves {
                let z0 = (k as f32 / shelves as f32) * 0.96;
                m.block_mat(bs.section(full, full, [z0, (z0 + 0.038).min(1.)]), wood * 1.04, MAT_WOOD);
                if k < shelves {
                    let bz0 = z0 + 0.038;
                    let bz1 = ((k + 1) as f32 / shelves as f32) * 0.96 - 0.015;
                    if bz1 > bz0 + 0.02 {
                        for j in 0..5 {
                            let u0 = 0.08 + j as f32 * 0.165;
                            let u1 = u0 + 0.135;
                            let top_f = bz0 + (bz1 - bz0) * (0.72 + ((k + j) % 3) as f32 * 0.12);
                            let col = color.unwrap_or(rgb(palette[(k * 3 + j) % palette.len()]));
                            m.block_mat(bs.section([u0, u1], [0.18, 0.88], [bz0, top_f]), col, MAT_FABRIC);
                        }
                    }
                }
            }
        }
        ObjectKind::Opening => return opening_frame(m, &o, color),
        ObjectKind::Door => return openings::door(m, &o, b, color),
        ObjectKind::Window => return openings::window(m, &o, color),
        _ => return treatment_panel(m, &o, color, is_diffuser),
    }
    b
}

fn treatment_panel(m: &mut Mesh, o: &RoomObject, color: Option<Vec3>, is_diffuser: bool) -> Block {
    let (lo, hi) = mounting(m.room, o).panel;
    let panel = if o.is_rotated() {
        let (cx, cy) = (0.5 * (lo[0] + hi[0]) as f32, 0.5 * (lo[1] + hi[1]) as f32);
        let (s, c) = (o.yaw_rad() as f32).sin_cos();
        let dims = vec3((hi[0] - lo[0]) as f32, (hi[1] - lo[1]) as f32, (hi[2] - lo[2]) as f32);
        Block::oriented(vec3(cx, cy, lo[2] as f32), vec3(-s, c, 0.), dims)
    } else {
        Block::aligned(Vec3::from_array(lo.map(|x| x as f32)), Vec3::from_array(hi.map(|x| x as f32)))
    };
    let base = color.unwrap_or_else(|| rgb(if is_diffuser { 0x7c63b8 } else { 0x3f9686 }));
    m.block_mat(panel, base, MAT_ACOUSTIC);
    if is_diffuser {
        let wide_u = panel.width.length() >= panel.depth.length();
        for k in 0..5 {
            let a0 = 0.08 + k as f32 * 0.175;
            let a1 = a0 + 0.095;
            let rib = if k % 2 == 0 { base * 0.72 } else { base * 1.14 };
            let box_part = if o.is_ceiling_panel() {
                if wide_u {
                    panel.section([a0, a1], [0.05, 0.95], [-0.08, 0.05])
                } else {
                    panel.section([0.05, 0.95], [a0, a1], [-0.08, 0.05])
                }
            } else if wide_u {
                panel.section([a0, a1], [-0.06, 1.06], [0.04, 0.96])
            } else {
                panel.section([-0.06, 1.06], [a0, a1], [0.04, 0.96])
            };
            m.block_mat(box_part, rib, MAT_ACOUSTIC);
        }
    }
    panel
}

/// Draw a subtle wooden/painted doorway casing (left & right jambs, top lintel, and floor threshold)
/// for [`ObjectKind::Opening`] so pass-through openings are crisp and selectable in 3D/Side view.
fn opening_frame(m: &mut Mesh, o: &RoomObject, color: Option<Vec3>) -> Block {
    let top = sph_core::openings::opening_top(m.room, o).max(0.5) as f32;
    let b = object_block(o, 0.0, top);
    let col = color.unwrap_or(rgb(0x8f6b48));
    let span = b.width.length().max(b.depth.length()).max(0.2);
    let jamb_f = (0.045 / span).clamp(0.02, 0.14);
    let lintel_f = (0.055 / top).clamp(0.02, 0.12);
    let full = [0.0, 1.0];
    if b.width.length() >= b.depth.length() {
        m.block_mat(b.section([0.0, jamb_f], full, full), col, MAT_WOOD);
        m.block_mat(b.section([1.0 - jamb_f, 1.0], full, full), col, MAT_WOOD);
    } else {
        m.block_mat(b.section(full, [0.0, jamb_f], full), col, MAT_WOOD);
        m.block_mat(b.section(full, [1.0 - jamb_f, 1.0], full), col, MAT_WOOD);
    }
    m.block_mat(b.section(full, full, [1.0 - lintel_f, 1.0]), col, MAT_WOOD);
    m.block_mat(b.section(full, full, [0.0, 0.012]), col * 0.85, MAT_WOOD);
    b
}

pub(super) fn driver_clearances(sp: &PlannedSpeaker) -> (f64, f64) {
    (sp.below_driver(), sp.top_clearance())
}

fn speaker(m: &mut Mesh, sp: &PlannedSpeaker, dir_xy: (f64, f64), tilt_deg: f64, color: Option<Vec3>) -> Block {
    let p = point(sp.pos);
    let f = vec3(dir_xy.0 as f32, dir_xy.1 as f32, 0.).normalize_or(Vec3::Y);
    let right_xy = baffle_right((f.x as f64, f.y as f64));
    let side = vec3(right_xy.0 as f32, right_xy.1 as f32, 0.);
    let sub = sp.role.is_sub();
    let tilt_rad = if sub { 0. } else { tilt_deg.to_radians() as f32 };
    let (st, ct) = tilt_rad.sin_cos();
    let fwd = f * ct + Vec3::Z * st;
    let up_dir = -f * st + Vec3::Z * ct;
    let d = sp.depth() as f32;
    let w = sp.width() as f32;
    let ax = sp.axis_x() as f32;
    let (below, above) = driver_clearances(sp);
    let height = (below + above) as f32;
    let ceiling = m.room.ceiling_height_at(sp.pos.x, sp.pos.y) as f32;
    let bottom = (p.z - below as f32).clamp(0., (ceiling - height).max(0.));
    let tweeter_z = bottom + below as f32;
    let cab_pos = p - side * ax;
    let base_center =
        if sub { cab_pos.with_z(bottom) } else { cab_pos.with_z(tweeter_z) - fwd * (d * 0.5) - up_dir * below as f32 };
    let support_z = (sp.support_z() as f32).clamp(0., (ceiling - height).max(0.));
    let min_floor = if sp.has_stand() { 0. } else { support_z.min(bottom) };
    let mut b = Block::tilted(base_center, f, tilt_rad, vec3(w, d, height));
    let min_z = b.corners(0.).into_iter().chain(b.corners(1.)).map(|v| v.z).fold(f32::INFINITY, f32::min);
    let max_z = b.corners(0.).into_iter().chain(b.corners(1.)).map(|v| v.z).fold(f32::NEG_INFINITY, f32::max);
    if min_z < min_floor {
        b.base.z += min_floor - min_z;
    } else if max_z > ceiling {
        b.base.z -= (max_z - ceiling).min((min_z - min_floor).max(0.));
    }
    m.shadow_at(b, support_z);
    let bot = b.at(0.5, 0.5, 0.);
    if !sub && sp.is_tower() && !m.projection.side {
        // Subtle spikes under the lifted edge when a tower is raked on the floor or a raised surface.
        let min_bot_z = b.corners(0.).into_iter().map(|v| v.z).fold(f32::INFINITY, f32::min);
        if (min_bot_z - support_z).abs() <= 0.015 {
            for c in b.section([0.12, 0.88], [0.12, 0.88], [0., 0.]).corners(0.) {
                let spike_h = c.z - min_bot_z;
                if spike_h > 0.004 && spike_h < 0.12 {
                    m.block_mat(
                        Block::oriented(c.with_z(min_bot_z), f, vec3(0.018, 0.018, spike_h)),
                        rgb(0x4b5566),
                        MAT_METAL,
                    );
                }
            }
        }
    } else if m.projection.side {
        if bot.z > 0.005 {
            let item = m.item.take();
            let stand_h = (sp.stand_height() as f32).min(bot.z);
            if stand_h > 0.005 {
                let stand_base = bot.with_z((bot.z - stand_h).max(0.));
                m.dashed(stand_base, bot, 1.4, rgb(0x7d8da5), false);
                if stand_base.z > 0.01 {
                    m.dashed(bot.with_z(0.), stand_base, 1.0, rgb(0x9aa8bc), false);
                }
            } else {
                m.dashed(bot.with_z(0.), bot, 1.0, rgb(0x9aa8bc), false);
            }
            m.item = item;
        }
    } else if !sub && sp.has_stand() {
        let stand_h = (sp.stand_height() as f32).min(bot.z);
        if stand_h > 0.005 {
            let stand_base_z = (bot.z - stand_h).max(0.);
            let base = bot.with_z(stand_base_z);
            let desktop = stand_h < 0.35;
            let plate_w = if desktop { w * 1.06 } else { w * 1.2 };
            let plate_d = if desktop { d * 0.94 } else { d };
            let plate_h = if desktop { (stand_h * 0.16).clamp(0.010, 0.022) } else { stand_h.min(0.045) };
            let col_w = if desktop { 0.046 } else { 0.068 };
            m.block_mat(Block::oriented(base, f, vec3(plate_w, plate_d, plate_h)), rgb(0x3f4754), MAT_METAL);
            m.block_mat(Block::oriented(base, f, vec3(col_w, col_w, stand_h)), rgb(0x5a6575), MAT_METAL);
            if desktop && stand_h > 0.04 {
                let top_h = (stand_h * 0.10).clamp(0.008, 0.014);
                let top_base = bot.with_z((bot.z - top_h).max(stand_base_z));
                m.block_mat(Block::oriented(top_base, f, vec3(w * 0.96, d * 0.88, top_h)), rgb(0x454f5e), MAT_METAL);
            }
        }
    }
    let c = color.unwrap_or(rgb(0x323b4a));
    m.block_mat(b, c, MAT_CABINET);
    let mut driver = |u: f32, t: f32, radius: f32| {
        let center = b.at(u, 1., t);
        for (i, (r, shade)) in
            [(1., 0x99a5b1), (0.90, 0x151d27), (0.68, 0x424c5c), (0.35, 0x1c2737)].into_iter().enumerate()
        {
            m.disc(
                center + fwd * (0.002 + i as f32 * 0.002),
                side * r * radius,
                up_dir * r * radius,
                rgb(shade),
                false,
            );
        }
    };
    let u_axis = (0.5 + if w > 1e-4 { ax / w } else { 0. }).clamp(0.08, 0.92);
    if sub {
        let t_sub = (below as f32 / height).clamp(0.10, 0.90);
        driver(u_axis, t_sub, w.min(height) * 0.39);
    } else {
        let t_tw = (below as f32 / height).clamp(0.05, 0.95);
        driver(u_axis, t_tw, 0.042_f32.min(w * 0.32));
        let woofer = if sp.is_tower() {
            (sp.bass_z() as f32).clamp(bottom + 0.06, (tweeter_z - 0.12).max(bottom + 0.06))
        } else {
            (tweeter_z - 0.15).max(bottom + 0.06)
        };
        let t_wf = ((woofer - bottom) / height).clamp(0.05, 0.95);
        driver(u_axis, t_wf, 0.088_f32.min(w * 0.40));
    }
    b
}

fn seat_block(l: &Layout) -> Block {
    let (dx, dy) = l.facing();
    let forward = vec3(dx as f32, dy as f32, 0.).normalize_or(Vec3::NEG_Y);
    let n = 1 + 2 * l.area.min(2) as usize;
    let w = n as f32 * SEAT_PITCH_M as f32;
    let p = point(l.seat);
    if l.seat_style.is_head() {
        return Block::oriented(p - Vec3::Z * 0.10, forward, vec3(w - 0.30, 0.24, 0.23));
    }
    Block::oriented(p.with_z(0.) + forward * 0.175, forward, vec3(w + 0.2, 0.85, 0.9))
}

pub fn populate(m: &mut Mesh, layout: &Layout, selected: &[usize]) {
    let accent = rgb(0x3181ed);
    let tint = |idx, disabled| {
        if disabled {
            Some(rgb(0x9ca4ad))
        } else if selected.contains(&idx) {
            Some(accent)
        } else {
            None
        }
    };
    for (i, o) in layout.objects.iter().enumerate() {
        let idx = super::super::object_item(layout, i);
        m.item = Some(idx);
        let is_diffuser = layout.panel_type_of(o).is_some_and(sph_core::panel_type::PanelType::is_diffuser);
        let b = object(m, o, tint(idx, o.disabled), is_diffuser);
        if selected.contains(&idx) {
            m.outline(b.corners(1.), accent, false);
        }
    }
    m.item = None;
    for panel in &layout.panels {
        let at = panel.at as f32;
        let coord = panel.wall_coord(layout.room) as f32;
        let width = panel.width as f32;
        let (p, n) = match panel.wall {
            Wall::Left => (vec3(coord, at, 0.5), Vec3::X),
            Wall::Right => (vec3(coord, at, 0.5), Vec3::NEG_X),
            Wall::Front => (vec3(at, coord, 0.5), Vec3::Y),
            Wall::Back => (vec3(at, coord, 0.5), Vec3::NEG_Y),
        };
        m.block_mat(Block::oriented(p + n * 0.032, n, vec3(width, 0.06, 1.2)), rgb(0x459a87), MAT_ACOUSTIC);
    }
    let seat = point(layout.seat);
    for (i, sp) in layout.speakers.iter().enumerate() {
        m.item = Some(i + 1);
        let b = speaker(m, sp, layout.speaker_dir_xy(i), layout.speaker_tilt_deg(i), tint(i + 1, sp.disabled));
        if selected.contains(&(i + 1)) {
            m.outline(b.corners(1.), accent, false);
        }
    }
    m.item = Some(0);
    let b = seat_block(layout);
    let n = 1 + 2 * layout.area.min(2) as usize;
    if layout.seat_style.is_head() {
        let right = b.width.normalize_or(Vec3::X);
        for i in 0..n {
            let at = seat + right * (i as f32 - (n / 2) as f32) * SEAT_PITCH_M as f32;
            m.disc(at, m.projection.right * 0.115, m.projection.up * 0.12, rgb(0x457193), false);
        }
    } else {
        m.shadow(b);
        sofa(m, b, n, tint(0, false).unwrap_or(rgb(0x527fa5)));
    }
    if selected.contains(&0) {
        m.outline(b.corners(0.), accent, false);
    }
    m.item = None;
}
