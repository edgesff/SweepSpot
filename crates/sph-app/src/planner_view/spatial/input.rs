use super::*;

pub(super) struct Drag {
    at: Vec2,
    projection: Projection,
    camera: Camera,
    action: i32,
    item: Option<(usize, Point3)>,
    moved: bool,
}

fn position(layout: &Layout, idx: usize) -> Option<Point3> {
    if idx == 0 {
        return Some(layout.seat);
    }
    if let Some(sp) = layout.speakers.get(idx - 1) {
        return Some(sp.pos);
    }
    let o = &layout.objects[object_index(layout, idx)?];
    let (x, y) = o.centre();
    Some(Point3::new(x, y, o.h))
}

fn target(c: &mut Controller, idx: usize, start: Point3, delta: Vec3) -> (f32, f32) {
    let step = if units::imperial() { 0.0127 } else { 0.01 };
    let snap = |base: f64, d: f32, locked: bool| {
        if locked || d == 0. {
            base
        } else {
            ((base + d as f64) / step).round() * step
        }
    };
    let (lx, ly) = item_locks(&c.axis_locks, idx);
    let x = snap(start.x, delta.x, lx);
    let y = snap(start.y, delta.y, ly);
    if idx <= c.layout.speakers.len() {
        let (cx, cy) = if idx == 0 {
            clamp_xy(c.layout.room, x, y)
        } else {
            let frame = c.layout.aim_frame();
            let mut probe = c.layout.speakers[idx - 1];
            probe.pos.x = x;
            probe.pos.y = y;
            let p = sph_core::planner::clamp_speaker_pos(c.layout.room, c.layout.seat, frame, &probe, 0.0);
            (p.x, p.y)
        };
        let mut ceil = c.layout.room.ceiling_height_at(cx, cy);
        let partner = if idx > 0 && c.mirror_lock { c.layout.mirror_of(idx - 1) } else { None };
        if let Some(p_idx) = partner {
            let at = c.layout.mirror_point(Point3::new(cx, cy, start.z));
            let frame = c.layout.aim_frame();
            let mut probe = c.layout.speakers[p_idx];
            probe.pos.x = at.x;
            probe.pos.y = at.y;
            let mp = sph_core::planner::clamp_speaker_pos(c.layout.room, c.layout.seat, frame, &probe, 0.0);
            ceil = ceil.min(c.layout.room.ceiling_height_at(mp.x, mp.y));
        }
        let mut low = WALL_MARGIN_M;
        let mut high = (ceil - WALL_MARGIN_M).max(low);
        if delta.z != 0. {
            for i in idx.checked_sub(1).into_iter().chain(partner) {
                let (below, above) = interior::driver_clearances(&c.layout.speakers[i]);
                low = low.max(below.min(start.z));
                high = high.min((ceil - above).max(start.z));
            }
        }
        let z = snap(start.z, delta.z, false).clamp(low.min(high), high);
        if idx == 0 {
            c.layout.seat.z = z;
        } else {
            let set_sp_z = |sp: &mut sph_core::planner::PlannedSpeaker, nz: f64| {
                let dz = nz - sp.pos.z;
                sp.pos.z = nz;
                if sp.is_tower() && sp.woofer_z.is_finite() && sp.woofer_z > 0.0 && dz.abs() > 1e-9 {
                    sp.woofer_z = (sp.woofer_z + dz).clamp(0.05, sp.pos.z.max(0.05));
                }
            };
            set_sp_z(&mut c.layout.speakers[idx - 1], z);
            if let Some(i) = partner {
                if delta.z.abs() > 1e-6 {
                    set_sp_z(&mut c.layout.speakers[i], z);
                } else {
                    let mpos = c.layout.speakers[i].pos;
                    let mhigh = (c.layout.room.ceiling_height_at(mpos.x, mpos.y) - WALL_MARGIN_M).max(WALL_MARGIN_M);
                    set_sp_z(&mut c.layout.speakers[i], mpos.z.clamp(WALL_MARGIN_M, mhigh));
                }
            }
        }
    }
    (x as f32, y as f32)
}

fn begin(ui: &AppWindow, state: &mut State, pos: Vec2, action: i32, c: &Rc<RefCell<Controller>>) -> bool {
    let Some(mesh) = &state.mesh else { return false };
    let v = ui.global::<RoomView>();
    let p = ui.global::<Planner>();
    let hit = state
        .tags
        .iter()
        .rev()
        .find(|t| t.item >= 0 && (t.x - pos.x).abs() < 17. && (t.y - pos.y).abs() < 10.)
        .map(|t| t.item as usize)
        .or_else(|| {
            let seat = mesh.projection.screen(point(c.borrow().layout.seat)).truncate();
            (mesh.projection.side && seat.distance(pos) <= 8.).then_some(0)
        })
        .or_else(|| mesh.pick(pos));
    let mut item = None;
    if let Some(i) = hit.filter(|_| action != 1) {
        v.set_path_row(-1);
        if action == 2 {
            p.invoke_item_toggle_select(i as i32);
            return true;
        }
        p.invoke_item_pressed(i as i32);
        item = position(&c.borrow().layout, i).map(|p| (i, p));
    }
    state.drag = Some(Drag {
        at: pos,
        projection: mesh.projection,
        camera: state.cameras[usize::from(mesh.projection.side)],
        action,
        item,
        moved: false,
    });
    true
}

fn motion(ui: &AppWindow, state: &mut State, pos: Vec2, c: &Rc<RefCell<Controller>>) -> bool {
    let Some(drag) = &mut state.drag else { return false };
    let pixels = pos - drag.at;
    if !drag.moved && pixels.length() < 3. {
        return false;
    }
    drag.moved = true;
    let projection = drag.projection;
    if let Some((idx, start)) = drag.item {
        if idx >= item_count(&c.borrow().layout) {
            return false;
        }
        let delta = projection.delta(pixels, drag.action == 3);
        let (x, y) = target(&mut c.borrow_mut(), idx, start, delta);
        ui.global::<Planner>().invoke_item_moved(idx as i32, x, y);
        if let Some(at) = position(&c.borrow().layout, idx) {
            ui.global::<RoomView>().set_coordinates(coords(at).into());
        }
    } else {
        let camera = &mut state.cameras[usize::from(projection.side)];
        if projection.side || drag.action == 1 {
            camera.pan = drag.camera.pan + pixels;
        } else {
            camera.yaw = drag.camera.yaw - pixels.x * 0.009;
            camera.tilt = (drag.camera.tilt + pixels.y * 0.007).clamp(0.18, 1.42);
        }
    }
    true
}

fn end(ui: &AppWindow, state: &mut State) -> bool {
    let Some(drag) = state.drag.take() else { return false };
    let p = ui.global::<Planner>();
    let v = ui.global::<RoomView>();
    v.set_coordinates("".into());
    if let Some((idx, _)) = drag.item {
        p.invoke_item_released(idx as i32, f32::NAN, f32::NAN);
    } else if drag.action == 0 && !drag.moved {
        v.set_path_row(-1);
        p.invoke_background_clicked();
    }
    true
}

pub(super) fn connect(ui: &AppWindow, state: Rc<RefCell<State>>) {
    let v = ui.global::<RoomView>();
    let weak = ui.as_weak();
    let shared = state.clone();
    v.on_pointer(move |kind, x, y, action| {
        let Some(ui) = weak.upgrade() else { return };
        let pos = vec2(x, y);
        let mut state = shared.borrow_mut();
        let mut changed = false;
        with_active(|c| {
            changed = match kind {
                0 => begin(&ui, &mut state, pos, action, &c),
                1 => motion(&ui, &mut state, pos, &c),
                _ => end(&ui, &mut state),
            };
        });
        if changed {
            ui.window().request_redraw();
        }
    });
    let weak = ui.as_weak();
    let shared = state.clone();
    v.on_view_changed(move || {
        if let Some(ui) = weak.upgrade() {
            end(&ui, &mut shared.borrow_mut());
            ui.window().request_redraw();
        }
    });
    let weak = ui.as_weak();
    v.on_camera(move |factor| {
        let Some(ui) = weak.upgrade() else { return };
        let mut s = state.borrow_mut();
        let mode = ui.global::<RoomView>().get_mode();
        let camera = &mut s.cameras[usize::from(mode == 2)];
        if factor == 0. {
            *camera = Camera::default();
        } else {
            camera.zoom = (camera.zoom * factor).clamp(0.45, 5.);
        }
        ui.window().request_redraw();
    });
}
