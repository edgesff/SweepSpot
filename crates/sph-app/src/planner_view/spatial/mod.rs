mod gpu;
mod horiz_map;
mod input;
pub(super) mod interior;
pub(super) mod items;
pub(super) mod mesh;
mod openings;
mod openings_angled;
mod side_map;
mod side_slice;
mod wave_vol;

use super::*;
use crate::{RoomView, SceneTag};
use glam::{vec2, Vec2, Vec3};
use mesh::{point, rgb, Camera, Mesh, Projection};
use slint::{GraphicsAPI, RenderingState};
use sph_core::planner::{side_slice_x, SideAxis};
use sph_core::room::SlopeWall;

thread_local! {
    static ACTIVE_STATE: RefCell<std::rc::Weak<RefCell<State>>> = const { RefCell::new(std::rc::Weak::new()) };
}

fn with_state(f: impl FnOnce(&Rc<RefCell<State>>)) {
    let state = ACTIVE_STATE.with(|slot| slot.borrow().upgrade());
    if let Some(state) = state {
        f(&state);
    }
}

/// Pure check for whether `Planner.heatmap` is displayed in the current 2D/3D/Side view state.
pub(super) fn uses_planner_heatmap_for_state(
    view_mode: i32,
    layer: i32,
    map_layer: i32,
    map_3d_style: i32,
    raw_slice_z: f64,
    layout: &Layout,
    kind: MapKind,
) -> bool {
    match view_mode {
        0 => true,
        1 if layer == map_layer => match map_3d_style {
            0 => true,
            1 => {
                if raw_slice_z < 0.0 {
                    return true;
                }
                let z_max = (layout.room.max_height() - 0.05).max(0.10);
                let eff_z = raw_slice_z.clamp(0.05, z_max);
                (eff_z - horiz_map::default_slice_z(layout, kind)).abs() < 0.008
            }
            _ => false,
        },
        _ => false,
    }
}

/// True when `Planner.heatmap` is displayed on screen (2D Plan view, 3D Floor map, or 3D Slices
/// whose horizontal plane matches the default planner slice height).
pub(super) fn uses_planner_heatmap(ui: &AppWindow, layout: &Layout, kind: MapKind) -> bool {
    let v = ui.global::<RoomView>();
    uses_planner_heatmap_for_state(
        v.get_mode(),
        v.get_layer(),
        v.get_map_layer(),
        v.get_map_3d_style(),
        v.get_slice_z() as f64,
        layout,
        kind,
    )
}

/// Immediately pause all 3D/side spatial map & standing-wave timers/workers when leaving Planner.
pub(super) fn pause() {
    with_state(|state_rc| {
        if let Ok(mut s) = state_rc.try_borrow_mut() {
            s.side_map.deactivate();
            s.horiz_map.deactivate();
            s.wave_vol.deactivate();
        }
    });
}

#[derive(Default)]
struct State {
    cameras: [Camera; 2],
    mesh: Option<Mesh>,
    tags: Vec<SceneTag>,
    drag: Option<input::Drag>,
    side_map: side_map::SideMap,
    horiz_map: horiz_map::HorizMap,
    wave_vol: wave_vol::WaveVol,
    slice_scrubbing: bool,
    slice_refine_timer: Timer,
}

#[derive(PartialEq)]
struct Scene {
    layout: Layout,
    selected: Vec<usize>,
    dark: bool,
    imperial: bool,
    mode: i32,
    side_wall: SlopeWall,
    layer: i32,
    size: Vec2,
    dpi: f32,
    camera: Camera,
    horiz_map: Image,
    vert_map: Image,
    surface_map_mode: f32,
    side_slice: Option<f64>,
    slice_z: Option<f64>,
    slice_x: Option<f64>,
    volume: Option<wave_vol::VolumeData>,
    volume_phase_bits: u32,
    ray: Option<acoustics::EarlyReflection>,
    blocked: bool,
    pending: bool,
}

/// The 3D and side views' layer a reflection belongs to. A reflection off a ceiling panel is the
/// ceiling reflection of that speaker (the panel stands in the way of the one off the ceiling
/// itself), so it goes with the ceiling and not with the furniture. In the same way a reflection
/// off a panel mounted on a wall goes with the walls; treatment that stands free stays with the
/// furniture.
pub(super) fn layer(layout: &Layout, surface: Surface) -> i32 {
    match surface {
        Surface::Object { index, .. } if layout.objects.get(index).is_some_and(|o| o.is_ceiling_panel()) => 1,
        Surface::Object { .. } if acoustics::surface_wall(layout, surface).is_some() => 3,
        Surface::Ceiling => 1,
        Surface::Floor => 2,
        Surface::Wall(_) | Surface::Bay => 3,
        Surface::Object { .. } => 5,
    }
}

pub(super) fn ranked(a: &Acoustics) -> Vec<&acoustics::EarlyReflection> {
    let mut rays: Vec<_> = a.speakers.iter().flat_map(|s| &s.reflections).collect();
    rays.sort_by(|x, y| y.level_db[4].total_cmp(&x.level_db[4]));
    rays
}

fn reflection<'a>(
    layout: &Layout,
    a: &'a Acoustics,
    selected: Option<usize>,
    kind: i32,
    row: i32,
) -> Option<&'a acoustics::EarlyReflection> {
    if row >= 0 {
        return ranked(a).get(row as usize).copied();
    }
    let source = a.speakers.iter().find(|s| Some(s.speaker + 1) == selected).or_else(|| a.speakers.first())?;
    source
        .reflections
        .iter()
        .filter(|r| layer(layout, r.surface) == kind)
        .max_by(|x, y| x.level_db[4].total_cmp(&y.level_db[4]))
}

fn coords(p: Point3) -> String {
    format!("X {}   Y {}   Z {}", units::short(p.x), units::short(p.y), units::short(p.z))
}

fn set_f32_if_changed(cur: f32, next: f32, set: impl FnOnce(f32)) {
    if (cur - next).abs() > 1e-4 {
        set(next);
    }
}

fn set_str_if_changed(cur: slint::SharedString, next: &str, set: impl FnOnce(slint::SharedString)) {
    if cur.as_str() != next {
        set(next.into());
    }
}

impl Scene {
    fn read(ui: &AppWindow, c: &Controller, state: &mut State) -> Self {
        let v = ui.global::<RoomView>();
        let mode = v.get_mode();
        let side_wall = mesh::side_wall_from_ui(v.get_side_wall());
        let side_axis = mesh::side_axis(side_wall);
        let kind = v.get_layer();
        let is_map = kind == v.get_map_layer();
        let layout = &c.layout;

        let mut horiz_map = Image::default();
        let mut vert_map = Image::default();
        let mut surface_map_mode = 0.0_f32;
        let mut side_slice = None;
        let mut slice_z = None;
        let mut slice_x = None;
        let mut volume = None;
        let mut volume_phase = 0.0_f32;
        let mut caption_3d = String::new();
        let mut tip_3d = String::new();

        let interacting = state.slice_scrubbing || c.dragging.is_some() || c.resize_start_layout.is_some();

        if mode == 2 && is_map {
            state.horiz_map.deactivate();
            state.wave_vol.deactivate();
            let slice = state.side_map.sync(ui, c, side_axis, interacting);
            if slice.is_some() {
                vert_map = state.side_map.image();
                if vert_map.size().width > 1 {
                    surface_map_mode = if side_axis == SideAxis::Y { 3.0 } else { 2.0 };
                }
            }
            side_slice = slice;
        } else if mode == 1 && is_map {
            let map_kind = c.current_map_kind();
            let raw_style = v.get_map_3d_style();
            let is_wave = matches!(map_kind, Some(MapKind::Frequency { .. }));
            let style = match map_kind {
                None => 0,
                Some(_) if is_wave => raw_style.clamp(0, 2),
                Some(_) => i32::from(raw_style != 0),
            };

            let max_h = layout.room.max_height();
            let z_max = (max_h - 0.05).max(0.10);
            let x_max = (layout.room.width - 0.05).max(0.10);
            set_f32_if_changed(v.get_slice_z_max(), z_max as f32, |x| v.set_slice_z_max(x));
            set_f32_if_changed(v.get_slice_x_max(), x_max as f32, |x| v.set_slice_x_max(x));

            match (map_kind, style) {
                (Some(MapKind::Frequency { hz }), 2) => {
                    state.horiz_map.deactivate();
                    state.side_map.deactivate();
                    if let Some((vol_data, phase)) = state.wave_vol.sync(ui, c, hz) {
                        volume = Some(vol_data);
                        volume_phase = phase;
                    }
                    caption_3d = format!("3D Standing waves · {:.0} Hz", hz);
                    tip_3d = format!(
                        "Volumetric 3D standing-wave pressure lobes at {:.0} Hz (0 dB nodal planes are transparent).",
                        hz
                    );
                }
                (Some(mk), 1) => {
                    state.wave_vol.deactivate();
                    let raw_z = v.get_slice_z() as f64;
                    let def_z = horiz_map::default_slice_z(layout, mk);
                    let eff_z = if raw_z >= 0.0 { raw_z.clamp(0.05, z_max) } else { def_z };
                    horiz_map = state.horiz_map.sync(ui, c, eff_z, interacting);
                    slice_z = Some(eff_z);

                    let raw_x = v.get_slice_x() as f64;
                    let custom_x = (raw_x >= 0.0).then_some(raw_x.clamp(0.05, x_max));
                    let def_x = side_slice_x(layout, mk).clamp(0.05, x_max);
                    let eff_x = if v.get_slice_x_enabled() {
                        let x_used =
                            state.side_map.sync_at(ui, c, SideAxis::X, custom_x, true, interacting).unwrap_or(def_x);
                        vert_map = state.side_map.image();
                        slice_x = Some(x_used);
                        x_used
                    } else {
                        state.side_map.deactivate();
                        custom_x.unwrap_or(def_x)
                    };

                    set_f32_if_changed(v.get_slice_z_display(), eff_z as f32, |x| v.set_slice_z_display(x));
                    set_f32_if_changed(v.get_slice_x_display(), eff_x as f32, |x| v.set_slice_x_display(x));
                    set_str_if_changed(v.get_slice_z_label(), &units::short(eff_z), |s| v.set_slice_z_label(s));
                    set_str_if_changed(v.get_slice_x_label(), &units::short(eff_x), |s| v.set_slice_x_label(s));

                    if let Some(xs) = slice_x {
                        caption_3d = format!("Slices · Z {} · X {}", units::short(eff_z), units::short(xs));
                        tip_3d = format!(
                            "3D cutting planes at height Z {} and vertical cross-section X {}.",
                            units::short(eff_z),
                            units::short(xs)
                        );
                    } else {
                        caption_3d = format!("Slice · Z {}", units::short(eff_z));
                        tip_3d = format!("Horizontal 3D cutting plane at height Z {}.", units::short(eff_z));
                    }
                }
                _ => {
                    state.horiz_map.deactivate();
                    state.side_map.deactivate();
                    state.wave_vol.deactivate();
                    horiz_map = ui.global::<Planner>().get_heatmap();
                    if horiz_map.size().width > 1 {
                        surface_map_mode = 1.0;
                    }
                }
            }
        } else {
            state.side_map.deactivate();
            state.horiz_map.deactivate();
            state.wave_vol.deactivate();
        }

        set_str_if_changed(v.get_map_3d_caption(), &caption_3d, |s| v.set_map_3d_caption(s));
        set_str_if_changed(v.get_map_3d_tip(), &tip_3d, |s| v.set_map_3d_tip(s));

        let acoustics = c.acoustics.as_ref().filter(|_| c.acoustics_for.as_ref() == Some(layout));
        let ray = acoustics.and_then(|a| reflection(layout, a, c.selection.primary(), kind, v.get_path_row()));
        let blocked = ray
            .and_then(|r| acoustics?.speakers.iter().find(|s| s.speaker == r.speaker))
            .is_some_and(|s| s.wall_blocked || !s.blocked_by.is_empty());
        Self {
            layout: layout.clone(),
            selected: c.selection.items().to_vec(),
            dark: ui.get_is_dark(),
            imperial: units::imperial(),
            mode,
            side_wall,
            layer: kind,
            camera: state.cameras[usize::from(mode == 2)],
            size: vec2(v.get_scene_width(), v.get_scene_height()),
            dpi: ui.window().scale_factor(),
            horiz_map,
            vert_map,
            surface_map_mode,
            side_slice,
            slice_z,
            slice_x,
            volume,
            volume_phase_bits: volume_phase.to_bits(),
            ray: ray.cloned(),
            blocked,
            pending: acoustics.is_none(),
        }
    }

    /// The room, its floor covering and everything in it, before the markers, rays and tags.
    fn mesh(&self) -> Mesh {
        let l = &self.layout;
        let projection = if self.mode == 2 {
            Projection::new_side(l.room, self.size, self.camera, self.side_wall)
        } else {
            Projection::new(l.room, self.size, self.camera, false)
        };
        let mut mesh = Mesh::new(l.room, projection);
        mesh.covering = l.floor_covering;
        mesh.dark = self.dark;
        interior::shell(&mut mesh, &l.objects, self.dark, self.side_slice);
        interior::populate(&mut mesh, l, &self.selected);
        if self.mode == 1 && (self.slice_z.is_some() || self.slice_x.is_some()) {
            let hz = self.slice_z.filter(|_| self.horiz_map.size().width > 1);
            let vx = self.slice_x.filter(|_| self.vert_map.size().width > 1);
            if hz.is_some() || vx.is_some() {
                interior::cutting_planes(&mut mesh, self.dark, hz, vx);
            }
        }
        mesh
    }

    fn draw(&self, ui: &AppWindow, state: &mut State) -> Mesh {
        let v = ui.global::<RoomView>();
        let l = &self.layout;
        let mut mesh = self.mesh();
        let projection = mesh.projection;
        state.tags.clear();
        let mut tag = |at: Vec3, offset: f32, item: i32, text: String, tint: u32| {
            let p = projection.screen(at);
            if p.x < 0. || p.y < 0. || p.x > self.size.x || p.y > self.size.y {
                return;
            }
            let x = p.x.clamp(22., (self.size.x - 22.).max(22.));
            let y = (p.y + offset).clamp(11., (self.size.y - 11.).max(11.));
            if state.tags.iter().any(|t| (t.x - x).abs() < 44. && (t.y - y).abs() < 21.) {
                return;
            }
            state.tags.push(SceneTag {
                x,
                y,
                item,
                text: text.into(),
                tint: Color::from_argb_encoded(0xff000000 | tint),
            });
        };
        let seat = point(l.seat);
        if projection.side && self.ray.is_none() {
            mesh.dot(seat, 4.2, rgb(0x2479e7));
        }
        if let Some(r) = &self.ray {
            let from = point(l.speakers[r.speaker].pos);
            let via = point(r.point);
            let orange = rgb(0xed7621);
            let direct = if self.blocked { rgb(0xdc373b) } else { rgb(0x2479e7) };
            mesh.dashed(from, seat, 2.4, direct, true);
            for (width, color) in [(4.6, Vec3::ONE), (2.6, orange)] {
                mesh.stroke(from, via, width, color, true);
                mesh.stroke(via, seat, width, color, true);
            }
            for (p, color) in [(from, direct), (seat, direct), (via, orange)] {
                mesh.dot(p, 4.2, color);
            }
            let tag_dy = if projection.side && self.layer == 1 {
                22.
            } else if projection.side && self.layer == 2 {
                -20.
            } else if self.layer == 2 {
                18.
            } else {
                -18.
            };
            tag(via, tag_dy, -1, format!("+{:.1} ms", r.delay_ms), 0xb74d0b);
            let name = l.speaker_display_name(r.speaker);
            let surface = acoustics::describe_surface(l, r);
            v.set_path_title(
                format!("{name} → {surface} → {}     {:+.1} dB at 2 kHz", l.seat_display_name(), r.level_db[4]).into(),
            );
            let status = if self.blocked { "Direct path obstructed" } else { "Direct path clear" };
            v.set_path_detail(format!("{status}   ·   Bounce   {}", coords(r.point)).into());
        } else {
            v.set_path_title(
                if self.pending { "Updating reflections…" } else { "No reflection on this surface for this speaker" }
                    .into(),
            );
            v.set_path_detail("".into());
        }
        let color = |idx| if self.selected.contains(&idx) { 0x1d63cb } else { 0x34445b };
        let seat_tag = l
            .seat_custom_name()
            .map(|n| sph_core::planner::truncate_label(n, 14))
            .unwrap_or_else(|| "Seat".to_string());
        tag(seat, -22., 0, seat_tag, color(0));
        let mut speakers: Vec<_> = l.speakers.iter().enumerate().collect();
        speakers.sort_by_key(|(i, _)| {
            (!self.selected.contains(&(i + 1)), self.ray.as_ref().is_none_or(|r| r.speaker != *i))
        });
        for (i, s) in speakers {
            tag(
                point(s.pos),
                -25.,
                (i + 1) as i32,
                l.speaker_short_label(i),
                if s.disabled { 0x737781 } else { color(i + 1) },
            );
        }
        sync_model(v.get_tags(), |m| v.set_tags(m), state.tags.clone());
        v.set_zoom(self.camera.zoom);
        mesh
    }
}

pub(super) fn layout_changed(ui: &Weak<AppWindow>) {
    let Some(ui) = ui.upgrade() else { return };
    ui.global::<RoomView>().set_path_row(-1);
}

pub(super) fn connect(ui: &AppWindow, ctrl: &Rc<RefCell<Controller>>) {
    let state = Rc::new(RefCell::new(State::default()));
    ACTIVE_STATE.with(|slot| *slot.borrow_mut() = Rc::downgrade(&state));
    input::connect(ui, state.clone());

    let weak = ui.as_weak();
    let st_slice = state.clone();
    ui.global::<RoomView>().on_slice_changed(move || {
        let Some(ui) = weak.upgrade() else { return };
        {
            let mut s = st_slice.borrow_mut();
            s.slice_scrubbing = true;
            let weak_refine = ui.as_weak();
            let st_refine = Rc::downgrade(&st_slice);
            s.slice_refine_timer.start(TimerMode::SingleShot, Duration::from_millis(180), move || {
                if let Some(st) = st_refine.upgrade() {
                    st.borrow_mut().slice_scrubbing = false;
                }
                if let Some(ui) = weak_refine.upgrade() {
                    ui.window().request_redraw();
                }
            });
        }
        ui.window().request_redraw();
    });

    let weak = ui.as_weak();
    ui.global::<RoomView>().on_slice_reset(move || {
        if let Some(ui) = weak.upgrade() {
            let v = ui.global::<RoomView>();
            v.set_slice_z(-1.0);
            v.set_slice_x(-1.0);
            ui.window().request_redraw();
        }
    });

    let weak = ui.as_weak();
    ui.global::<RoomView>().on_inspect_path(move |row| {
        let Some(ui) = weak.upgrade() else { return };
        with_active(|ctrl| {
            let c = ctrl.borrow();
            let Some(a) = c.acoustics.as_ref().filter(|_| c.acoustics_for.as_ref() == Some(&c.layout)) else { return };
            let Some(r) = ranked(a).get(row as usize).copied() else { return };
            let v = ui.global::<RoomView>();
            let l = layer(&c.layout, r.surface);
            // Layer 5 marks freestanding furniture reflections internally (`prepare.rs`);
            // map it onto tab 0 (Room) in the 3D/Side layer bar while `path_row` renders the ray.
            v.set_layer(if l == 5 { 0 } else { l });
            v.set_path_row(row);
            v.set_mode(1);
            ui.window().request_redraw();
        });
    });

    let weak = ui.as_weak();
    let ctrl = Rc::downgrade(ctrl);
    let mut renderer: Option<gpu::Renderer> = None;
    let mut previous = None;
    let _ = ui.window().set_rendering_notifier(move |phase, api| {
        let (Some(ui), Some(ctrl)) = (weak.upgrade(), ctrl.upgrade()) else { return };
        if matches!(phase, RenderingState::BeforeRendering) {
            sync_wave_timer(&ui, &ctrl);
        }
        let GraphicsAPI::WGPU30 { device, queue, .. } = api else { return };
        let v = ui.global::<RoomView>();
        if matches!(phase, RenderingState::RenderingTeardown) {
            v.set_frame(Image::default());
            v.set_supported(false);
            if let Ok(mut s) = state.try_borrow_mut() {
                s.side_map.deactivate();
                s.horiz_map.deactivate();
                s.wave_vol.deactivate();
            }
            renderer = None;
            previous = None;
            return;
        }
        if !matches!(phase, RenderingState::BeforeRendering) {
            return;
        }
        if !v.get_supported() {
            v.set_supported(true);
        }
        if ui.get_app_mode() != 0
            || ui.window().is_minimized()
            || v.get_mode() == 0
            || v.get_scene_width() < 1.
            || v.get_scene_height() < 1.
        {
            if let Ok(mut s) = state.try_borrow_mut() {
                s.side_map.deactivate();
                s.horiz_map.deactivate();
                s.wave_vol.deactivate();
            }
            if previous.take().is_some() {
                v.set_frame(Image::default());
                if let Some(gpu) = renderer.as_mut() {
                    gpu.release_targets();
                }
            }
            return;
        }
        let Ok(c) = ctrl.try_borrow() else { return };
        let mut state = state.borrow_mut();
        let scene = Scene::read(&ui, &c, &mut state);
        if previous.as_ref() == Some(&scene) {
            return;
        }
        let mesh = scene.draw(&ui, &mut state);
        let gpu = renderer.get_or_insert_with(|| gpu::Renderer::new(device));
        let frame = gpu.draw(
            device,
            queue,
            gpu::DrawInput {
                mesh: &mesh,
                horiz_map: &scene.horiz_map,
                vert_map: &scene.vert_map,
                surface_map_mode: scene.surface_map_mode,
                volume: scene.volume.as_ref().map(|vol| (vol, f32::from_bits(scene.volume_phase_bits))),
                dark: scene.dark,
                dpi: scene.dpi,
            },
        );
        v.set_frame(frame);
        state.mesh = Some(mesh);
        previous = Some(scene);
    });
}

#[cfg(test)]
pub(super) use input::apply_height_drag as apply_height_drag_for_test;

#[cfg(test)]
mod tests;
