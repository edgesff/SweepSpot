//! Higher-level Room planner item operations: wall-panel thickness switching, item duplication,
//! unified reflection-marker panel toggling (walls and ceiling), cancel Auto-place, room reset, and canvas toasts.

use super::{
    commit_edit, finish_move, item_count, object_index, object_item, pick_next_main_role, prepare_full_patch,
    request_heatmap, schedule_save, shift_axis_locks_inserted, shift_axis_locks_removed, Controller,
};
use crate::{AppWindow, Planner};
use slint::{ComponentHandle, SharedString, TimerMode};
use sph_core::ceiling_panel::CeilingToggle;
use sph_core::channels::Role;
use sph_core::floor_covering::FloorCovering;
use sph_core::planner::{CeilingReflection, Layout, ObjectKind, PlannedSpeaker, RoomObject, Wall};
use sph_core::room::RoomDims;
use sph_core::treatment::{flush_walls, treatment_box, wall_panel_through, wall_panel_treating};
use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

const TOAST_MS: u64 = 3800;

/// Show a transient canvas toast that auto-dismisses after a few seconds.
pub(super) fn show_toast(ctrl: &Rc<RefCell<Controller>>, kind: i32, text: impl Into<String>) {
    let text = text.into();
    if text.is_empty() {
        return;
    }
    let ui = {
        let c = ctrl.borrow();
        let weak = Rc::downgrade(ctrl);
        c.toast_timer.start(TimerMode::SingleShot, Duration::from_millis(TOAST_MS), move || {
            if let Some(ctrl) = weak.upgrade() {
                dismiss_toast(&ctrl);
            }
        });
        c.ui.upgrade()
    };
    if let Some(ui) = ui {
        let p = ui.global::<Planner>();
        p.set_toast_kind(kind);
        p.set_toast_text(SharedString::from(text));
    }
}

/// Immediately hide the active canvas toast.
pub(super) fn dismiss_toast(ctrl: &Rc<RefCell<Controller>>) {
    let ui = {
        let c = ctrl.borrow();
        c.toast_timer.stop();
        c.ui.upgrade()
    };
    if let Some(ui) = ui {
        ui.global::<Planner>().set_toast_text(SharedString::default());
    }
}

/// Resize a wall panel's thickness while keeping any wall edge it touches flush.
fn resize_panel_thickness(room: RoomDims, o: RoomObject, kind: ObjectKind, new_thick: f64) -> RoomObject {
    let (lo, hi) = treatment_box(room, &o);
    let [flush_l, flush_r, flush_f, flush_b] = flush_walls(room, lo, hi);
    let (nx, ny, nw, nd) = if o.w <= o.d {
        let x = if flush_r && !flush_l {
            o.x + o.w - new_thick
        } else if flush_l {
            o.x
        } else {
            o.x + 0.5 * (o.w - new_thick)
        };
        (x, o.y, new_thick, o.d)
    } else {
        let y = if flush_b && !flush_f {
            o.y + o.d - new_thick
        } else if flush_f {
            o.y
        } else {
            o.y + 0.5 * (o.d - new_thick)
        };
        (o.x, y, o.w, new_thick)
    };
    RoomObject { kind, x: nx, y: ny, w: nw, d: nd, ..o }.clamped(room)
}

/// Switch a wall panel between 5 cm (`0`), 10 cm (`1`), and 15 cm (`2`) thickness presets. A
/// ceiling panel gets that thickness and its kind: its footprint is its face, not its thickness.
pub(super) fn apply_panel_thickness(c: &mut Controller, idx: usize, thickness_idx: i32) -> bool {
    let Some(k) = object_index(&c.layout, idx) else { return false };
    let o = c.layout.objects[k];
    if !o.kind.is_wall_panel() {
        return false;
    }
    let (kind, thick) = match thickness_idx {
        0 => (ObjectKind::Panel5, 0.05),
        1 => (ObjectKind::Panel10, 0.10),
        2 => (ObjectKind::Panel15, 0.15),
        _ => return false,
    };
    let next = if o.is_ceiling_panel() {
        o.with_thickness(Some(thick)).clamped(c.layout.room)
    } else {
        resize_panel_thickness(c.layout.room, o, kind, thick)
    };
    c.layout.objects[k] = next;
    next != o
}

/// Space left between a ceiling panel and its copy, m.
const CEILING_COPY_GAP_M: f64 = 0.05;

/// The step that takes copies of the ceiling panels among `sources` together to the nearest
/// place where none of them lies over a ceiling panel of `layout` (the ones they are copied
/// from among them), so the copies keep their places among themselves. `None` when none of
/// `sources` is a ceiling panel or there is no such place; each copy is then placed alone
/// ([`duplicate_object_in_layout`]).
fn ceiling_copy_step(layout: &Layout, sources: &[RoomObject]) -> Option<(f64, f64)> {
    let panels: Vec<RoomObject> = sources.iter().copied().filter(RoomObject::is_ceiling_panel).collect();
    layout.ceiling_free_offset(&panels, CEILING_COPY_GAP_M, None)
}

/// Place a duplicated room object cleanly, preserving custom dimensions and height. A copy of a
/// ceiling panel stays under the ceiling, a step away from the original.
fn duplicate_object_in_layout(layout: &Layout, src: RoomObject) -> RoomObject {
    let room = layout.room;
    if src.is_ceiling_soffit() {
        let placed = layout.new_ceiling_soffit();
        return Layout::unnamed_copy(placed);
    }
    if src.kind.is_treatment() && !src.is_ceiling_panel() {
        let placed = layout.new_object(src.kind);
        let (lo, hi) = treatment_box(room, &placed);
        let [flush_l, flush_r, flush_f, flush_b] = flush_walls(room, lo, hi);
        let (nw, nd) = if src.kind.is_wall_panel() {
            let span = src.w.max(src.d);
            let thick = src.w.min(src.d);
            if placed.w <= placed.d {
                (thick, span)
            } else {
                (span, thick)
            }
        } else {
            (src.w, src.d)
        };
        let nx = if flush_r && !flush_l {
            placed.x + placed.w - nw
        } else if flush_l {
            placed.x
        } else {
            placed.x + 0.5 * (placed.w - nw)
        };
        let ny = if flush_b && !flush_f {
            placed.y + placed.d - nd
        } else if flush_f {
            placed.y
        } else {
            placed.y + 0.5 * (placed.d - nd)
        };
        return RoomObject { x: nx, y: ny, w: nw, d: nd, ..src }.clamped(room);
    }
    let step = 0.25;
    let dx = if src.x + src.w + step <= room.width { step } else { -step };
    let dy = if src.y + src.d + step <= room.length { step } else { -step };
    RoomObject { x: src.x + dx, y: src.y + dy, ..src }.clamped(room)
}

fn best_shared_step(room: RoomDims, objs: &[&RoomObject], candidates: &[(f64, f64)]) -> Option<(f64, f64)> {
    let shifts: Vec<(f64, f64)> = candidates
        .iter()
        .map(|&(dx, dy)| sph_core::object_group::shared_offset(room, objs.iter().copied(), dx, dy))
        .collect();
    candidates
        .iter()
        .zip(&shifts)
        .find(|&(want, &got)| (got.0 - want.0).abs() < 1e-9 && (got.1 - want.1).abs() < 1e-9)
        .map(|(_, &got)| got)
        .or_else(|| {
            let mut best: Option<(f64, f64)> = None;
            for got in shifts {
                let d = got.0.hypot(got.1);
                if d > 1e-6 && best.is_none_or(|b| d > b.0.hypot(b.1) + 1e-9) {
                    best = Some(got);
                }
            }
            best
        })
}

/// Shared offset for copying two or more non-treatment objects together so they keep their
/// relative positions instead of stepping independently away from different walls.
fn free_copy_step(layout: &Layout, sources: &[RoomObject]) -> Option<(f64, f64)> {
    let free: Vec<&RoomObject> = sources.iter().filter(|o| !o.kind.is_treatment()).collect();
    if free.len() < 2 {
        return None;
    }
    let step = 0.25;
    best_shared_step(layout.room, &free, &[(step, step), (-step, step), (step, -step), (-step, -step)])
}

/// Shared along-wall offset when duplicating two or more wall panels that all sit on side walls
/// or all sit on front/back walls, keeping them flush on their walls and spaced as selected.
fn wall_panel_copy_step(layout: &Layout, sources: &[RoomObject]) -> Option<(f64, f64)> {
    let panels: Vec<&RoomObject> = sources.iter().filter(|o| o.is_wall_panel()).collect();
    if panels.len() < 2 {
        return None;
    }
    let room = layout.room;
    let all_side =
        panels.iter().all(|p| matches!(sph_core::mounting::backing_wall(room, p), Some(Wall::Left | Wall::Right)));
    let all_end =
        panels.iter().all(|p| matches!(sph_core::mounting::backing_wall(room, p), Some(Wall::Front | Wall::Back)));
    let step = 0.25;
    if all_side {
        best_shared_step(room, &panels, &[(0.0, step), (0.0, -step)])
    } else if all_end {
        best_shared_step(room, &panels, &[(step, 0.0), (-step, 0.0)])
    } else {
        None
    }
}

/// Add a copy of each of `sources` to `layout`; returns where the copies are in
/// [`Layout::objects`], in the order of `sources`. Copies of ceiling panels go together to a
/// place clear of the ceiling panels there are ([`ceiling_copy_step`]) when there is one,
/// copies of wall panels on matching wall axes slide together ([`wall_panel_copy_step`]), and
/// copies of two or more non-treatment objects step together ([`free_copy_step`]).
pub(super) fn duplicate_objects_in_layout(layout: &mut Layout, sources: &[RoomObject]) -> Vec<usize> {
    let ceiling_step = ceiling_copy_step(layout, sources);
    let wall_step = wall_panel_copy_step(layout, sources);
    let free_step = free_copy_step(layout, sources);
    let mut added = Vec::with_capacity(sources.len());
    for &src in sources {
        let copy = if let Some((dx, dy)) = ceiling_step.filter(|_| src.is_ceiling_panel()) {
            RoomObject { x: src.x + dx, y: src.y + dy, ..src }
        } else if let Some((dx, dy)) = wall_step.filter(|_| src.is_wall_panel()) {
            RoomObject { x: src.x + dx, y: src.y + dy, ..src }.clamped(layout.room)
        } else if let Some((dx, dy)) = free_step.filter(|_| !src.kind.is_treatment()) {
            RoomObject { x: src.x + dx, y: src.y + dy, ..src }.clamped(layout.room)
        } else {
            duplicate_object_in_layout(layout, src)
        };
        // The copy has not been put anywhere by hand yet, and clears any custom name ID.
        let copy = Layout::unnamed_copy(RoomObject { pinned: false, ..copy });
        added.push(layout.objects.len());
        layout.objects.push(copy);
    }
    added
}

/// Duplicate the given item indices (speakers, subwoofers, furniture, treatment) as one undo step.
pub(super) fn duplicate_items(ctrl: &Rc<RefCell<Controller>>, indices: Vec<usize>) {
    finish_move(ctrl);
    let outcome = {
        let mut c = ctrl.borrow_mut();
        let count = item_count(&c.layout);
        let mut valid: Vec<usize> = indices.into_iter().filter(|&i| i >= 1 && i < count).collect();
        valid.sort_unstable();
        valid.dedup();
        if valid.is_empty() {
            return;
        }
        let mut sp_sources = Vec::new();
        let mut obj_sources = Vec::new();
        for idx in valid {
            if let Some(k) = object_index(&c.layout, idx) {
                obj_sources.push(c.layout.objects[k]);
            } else if let Some(sp) = c.layout.speakers.get(idx - 1) {
                sp_sources.push(*sp);
            }
        }
        if sp_sources.is_empty() && obj_sources.is_empty() {
            return;
        }
        let opt_stopped = c.cancel_optimize();
        c.stop_move_animation();
        c.banner_tip = None;
        c.ghost_curve.clear();
        let prev = c.layout.clone();
        let mut new_indices = Vec::new();
        let mut single_label = String::new();

        for sp in sp_sources {
            let role = if sp.role.is_sub() { Role::Sub } else { pick_next_main_role(&c.layout.speakers) };
            let mut pos = c.layout.spot_for_new(role);
            pos.z = sp.pos.z;
            let mut copy = PlannedSpeaker::new(role, pos);
            copy.kind = sp.kind;
            copy.woofer_z = sp.woofer_z;
            copy.cabinet_m = sp.cabinet_m;
            copy.sub_tune = sp.sub_tune;
            copy.disabled = sp.disabled;
            copy.toe_deg = sp.toe_deg;
            copy.tilt_deg = sp.tilt_deg;
            copy.sub_facing = sp.sub_facing;
            copy.stand_disabled = sp.stand_disabled;
            copy.stand_height_m = sp.stand_height_m;
            copy.cabinet_w_m = sp.cabinet_w_m;
            copy.cabinet_h_m = sp.cabinet_h_m;
            copy.axis_x_m = sp.axis_x_m;
            copy.axis_y_m = sp.axis_y_m;
            let new_item = 1 + c.layout.speakers.len();
            c.layout.speakers.push(copy);
            shift_axis_locks_inserted(&mut c.axis_locks, new_item);
            c.selection.on_item_inserted(new_item);
            for existing in &mut new_indices {
                if *existing >= new_item {
                    *existing += 1;
                }
            }
            new_indices.push(new_item);
            single_label = role.name().to_string();
        }

        for k in duplicate_objects_in_layout(&mut c.layout, &obj_sources) {
            new_indices.push(object_item(&c.layout, k));
            single_label = c.layout.object_display_name(k);
        }

        c.layout.clamp_into_room();
        c.selection.clear();
        for idx in &new_indices {
            c.selection.toggle_item(*idx);
        }
        c.push_undo_step(prev);
        c.run_analyze();
        let mut patch = prepare_full_patch(&mut c, false);
        if opt_stopped {
            patch.optimizing = Some(false);
        }
        let msg = if new_indices.len() == 1 {
            format!("Duplicated {single_label}.")
        } else {
            format!("Duplicated {} items.", new_indices.len())
        };
        (c.ui.upgrade(), patch, msg)
    };
    let (ui, patch, msg) = outcome;
    if let Some(ui) = ui {
        patch.apply(&ui);
    }
    request_heatmap(ctrl, false, true);
    schedule_save(ctrl);
    show_toast(ctrl, 0, msg);
}

/// Toggle an acoustic wall panel at a first-reflection point: removes a covering legacy panel, or
/// the wall panel the reflection is off (the first of `panel`), a treatment object covering the
/// point, or the wall panel that takes the reflection without a bounce off its face (the second
/// of `panel`) if present, otherwise places a real editable 10 cm (4") wall panel.
pub(super) enum PanelToggle {
    RemovedLegacy,
    RemovedObject { obj_k: usize, name: String },
    AddedObject { obj_k: usize, name: String },
}

pub(super) fn toggle_reflection_panel_in_layout(
    layout: &mut Layout,
    wall: Wall,
    coord: Option<f64>,
    (panel, through): (Option<usize>, Option<usize>),
    x: f64,
    y: f64,
    z: f64,
) -> PanelToggle {
    let room = layout.room;
    let wall_coord = coord.unwrap_or(match wall {
        Wall::Left | Wall::Front => 0.0,
        Wall::Right => room.width,
        Wall::Back => room.length,
    });
    let legacy_before = layout.panels.len();
    layout.panels.retain(|p| !p.covers_on_coord(wall, coord, room, x, y));
    if layout.panels.len() != legacy_before {
        return PanelToggle::RemovedLegacy;
    }
    let treating = wall_panel_treating(room, &layout.objects, panel, wall, wall_coord, x, y, z)
        .or_else(|| wall_panel_through(room, &layout.objects, through, wall, wall_coord));
    if let Some(obj_k) = treating {
        let name = layout.object_display_name(obj_k);
        layout.objects.remove(obj_k);
        return PanelToggle::RemovedObject { obj_k, name };
    }
    let kind = ObjectKind::Panel10;
    let (def_w, def_d) = kind.default_size();
    let span = def_w.max(def_d);
    let thick = def_w.min(def_d);
    let (px, py, pw, pd) = match wall {
        Wall::Left => (wall_coord, y - 0.5 * span, thick, span),
        Wall::Right => (wall_coord - thick, y - 0.5 * span, thick, span),
        Wall::Front => (x - 0.5 * span, wall_coord, span, thick),
        Wall::Back => (x - 0.5 * span, wall_coord - thick, span, thick),
    };
    let panel = RoomObject::sized(kind, px, py, pw, pd).clamped(room);
    let obj_k = layout.objects.len();
    layout.objects.push(panel);
    PanelToggle::AddedObject { obj_k, name: kind.name().to_string() }
}

pub(super) fn toggle_reflection_panel(
    ctrl: &Rc<RefCell<Controller>>,
    wall: Wall,
    coord: Option<f64>,
    panel: (Option<usize>, Option<usize>),
    x: f64,
    y: f64,
    z: f64,
) {
    let mut toast_msg = String::new();
    commit_edit(ctrl, None, |c| {
        match toggle_reflection_panel_in_layout(&mut c.layout, wall, coord, panel, x, y, z) {
            PanelToggle::RemovedLegacy => {
                toast_msg = "Removed wall panel.".to_string();
            }
            PanelToggle::RemovedObject { obj_k, name } => {
                let item_idx = object_item(&c.layout, obj_k);
                shift_axis_locks_removed(&mut c.axis_locks, item_idx);
                c.selection.on_item_removed(item_idx);
                toast_msg = format!("Removed {name}.");
            }
            PanelToggle::AddedObject { obj_k, name } => {
                let item_idx = object_item(&c.layout, obj_k);
                c.selection.select_single(item_idx);
                toast_msg = format!("Placed {name} (adjust thickness in Props).");
            }
        }
        true
    });
    if !toast_msg.is_empty() {
        show_toast(ctrl, 1, toast_msg);
    }
}

/// Put a ceiling panel under the ceiling first-reflection point `r`, or take away the one that
/// covers it, as one undo step.
pub(super) fn toggle_ceiling_reflection_panel(ctrl: &Rc<RefCell<Controller>>, r: CeilingReflection) {
    let mut toast_msg = String::new();
    commit_edit(ctrl, None, |c| {
        toast_msg = toggle_ceiling_panel_in_controller(c, &r);
        true
    });
    show_toast(ctrl, 1, toast_msg);
}

/// The edit of [`toggle_ceiling_reflection_panel`]: changes the layout and the selection, and
/// returns the message to show.
pub(super) fn toggle_ceiling_panel_in_controller(c: &mut Controller, r: &CeilingReflection) -> String {
    // The name of the panel that goes, read before it is gone.
    let covering = c.layout.ceiling_panel_treating(r).map(|k| c.layout.object_display_name(k));
    match c.layout.toggle_ceiling_panel(r) {
        CeilingToggle::Removed(obj_k) => {
            // Its item index as it was: the objects follow the speakers.
            let item_idx = object_item(&c.layout, obj_k);
            shift_axis_locks_removed(&mut c.axis_locks, item_idx);
            c.selection.on_item_removed(item_idx);
            format!("Removed {}.", covering.unwrap_or_else(|| "ceiling panel".to_string()))
        }
        CeilingToggle::Added(obj_k) => {
            let item_idx = object_item(&c.layout, obj_k);
            c.selection.select_single(item_idx);
            format!("Placed {} (adjust thickness in Props).", c.layout.object_display_name(obj_k))
        }
    }
}

/// Add a ceiling panel from the treatment picker: above the point halfway between the main
/// speakers and the seat ([`Layout::new_ceiling_panel`]).
pub(super) fn add_ceiling_panel(c: &mut Controller) -> bool {
    let panel = c.layout.new_ceiling_panel();
    c.layout.objects.push(panel);
    let idx = object_item(&c.layout, c.layout.objects.len() - 1);
    c.selection.select_single(idx);
    true
}

/// The floor object under the point `(x, y)`, as an item index: the one drawn on top there (a
/// rug lies under the rest, later objects over earlier ones). Ceiling panels are not looked at.
/// `tol` m is how far outside an object's edge still counts (a thin panel is drawn wider than it
/// is). A wall panel with an air gap is looked for where it is drawn, off its wall.
pub(super) fn floor_object_under(layout: &Layout, x: f64, y: f64, tol: f64) -> Option<usize> {
    let tol = if tol.is_finite() { tol.clamp(0.0, 0.5) } else { 0.0 };
    let hit = |o: &RoomObject| {
        if o.is_overhead() {
            return false;
        }
        let (gx, gy) = super::items::plan_gap_offset(layout.room, o);
        let (ox, oy) = (o.x + gx, o.y + gy);
        x >= ox - tol && x <= ox + o.w + tol && y >= oy - tol && y <= oy + o.d + tol
    };
    let top = |rug: bool| layout.objects.iter().rposition(|o| (o.kind == ObjectKind::Rug) == rug && hit(o));
    top(false).or_else(|| top(true)).map(|k| object_item(layout, k))
}

/// Cancel an in-progress Auto-place background optimization.
pub(super) fn cancel_auto_place(ctrl: &Rc<RefCell<Controller>>) {
    let (ui, stopped) = {
        let mut c = ctrl.borrow_mut();
        let stopped = c.cancel_optimize();
        (c.ui.upgrade(), stopped)
    };
    if stopped {
        if let Some(ui) = ui {
            ui.global::<Planner>().set_optimizing(false);
        }
        show_toast(ctrl, 0, "Auto-place cancelled.");
    }
}

/// The Floor chooser's entries and their tooltips, in its order.
pub(super) fn floor_covering_choices() -> (Vec<SharedString>, Vec<SharedString>) {
    let all = FloorCovering::ALL;
    (all.iter().map(|f| f.name().into()).collect(), all.iter().map(|f| f.description().into()).collect())
}

/// Entry `index` of the Floor chooser was picked: the floor gets that covering. Returns whether
/// that changed anything.
pub(super) fn apply_floor_covering(c: &mut Controller, index: i32) -> bool {
    let Some(&covering) = usize::try_from(index).ok().and_then(|i| FloorCovering::ALL.get(i)) else {
        return false;
    };
    c.layout.set_floor_covering(covering)
}

/// Reset the room dimensions and layout to defaults (recorded as an undo step).
pub(super) fn reset_room(ctrl: &Rc<RefCell<Controller>>) {
    let mut did_reset = false;
    commit_edit(ctrl, None, |c| {
        // The panel types and rating limits are kept: they are user settings, not part of the room.
        // The floor covering is part of the room and goes back to the hard floor.
        let fresh = Layout {
            bass_shelf_db: c.layout.bass_shelf_db,
            rating_limits: c.layout.rating_limits,
            panel_types: c.layout.panel_types.clone(),
            ..Layout::default()
        };
        if c.layout == fresh {
            return false;
        }
        c.selection.clear();
        c.axis_locks.clear();
        c.last_bay = None;
        c.last_bays = [None; 4];
        c.sub_drag_start_layout = None;
        c.orient_drag_start_layout = None;
        c.layout = fresh;
        c.sync_active_walls();
        did_reset = true;
        true
    });
    if did_reset {
        show_toast(ctrl, 0, "Room reset to defaults (Ctrl+Z to undo).");
    } else {
        show_toast(ctrl, 0, "Room is already at default settings.");
    }
}

pub(super) fn connect_item_ops_callbacks(ui: &AppWindow, ctrl: &Rc<RefCell<Controller>>) {
    let p = ui.global::<Planner>();
    {
        let weak = Rc::downgrade(ctrl);
        p.on_item_panel_thickness_chosen(move |index, thickness_idx| {
            let Some(ctrl) = weak.upgrade() else { return };
            let Ok(idx) = usize::try_from(index) else { return };
            commit_edit(&ctrl, None, move |c| apply_panel_thickness(c, idx, thickness_idx));
        });
    }
    {
        let weak = Rc::downgrade(ctrl);
        p.on_item_duplicate(move |index| {
            let Some(ctrl) = weak.upgrade() else { return };
            if let Ok(idx) = usize::try_from(index) {
                duplicate_items(&ctrl, vec![idx]);
            }
        });
    }
    {
        let weak = Rc::downgrade(ctrl);
        p.on_duplicate_selected(move || {
            let Some(ctrl) = weak.upgrade() else { return };
            let indices = ctrl.borrow().selection.items().to_vec();
            duplicate_items(&ctrl, indices);
        });
    }
    {
        let weak = Rc::downgrade(ctrl);
        p.on_cancel_auto_place(move || {
            let Some(ctrl) = weak.upgrade() else { return };
            cancel_auto_place(&ctrl);
        });
    }
    {
        let weak = Rc::downgrade(ctrl);
        p.on_reset_room(move || {
            let Some(ctrl) = weak.upgrade() else { return };
            super::confirm::request_reset(&ctrl);
        });
    }
    {
        let weak = Rc::downgrade(ctrl);
        p.on_dismiss_toast(move || {
            let Some(ctrl) = weak.upgrade() else { return };
            dismiss_toast(&ctrl);
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sph_core::planner::LayoutPreset;

    #[test]
    fn panel_thickness_change_keeps_wall_edge_flush() {
        let room = RoomDims::new(4.5, 6.0, 2.6);
        // Right-wall 5 cm panel flush with x = 4.5.
        let right_5 = RoomObject { h: 1.40, ..RoomObject::sized(ObjectKind::Panel5, 4.45, 2.0, 0.05, 0.60) };
        let right_15 = resize_panel_thickness(room, right_5, ObjectKind::Panel15, 0.15);
        assert_eq!(right_15.kind, ObjectKind::Panel15);
        assert!((right_15.x + right_15.w - room.width).abs() < 1e-9, "right edge stays flush");
        assert!((right_15.w - 0.15).abs() < 1e-9);
        assert!((right_15.d - 0.60).abs() < 1e-9);
        assert!((right_15.h - 1.40).abs() < 1e-9);

        // Back-wall 10 cm panel flush with y = 6.0 -> shrunk to 5 cm stays flush at y = 6.0.
        let back_10 = RoomObject::sized(ObjectKind::Panel10, 1.8, 5.90, 0.60, 0.10);
        let back_5 = resize_panel_thickness(room, back_10, ObjectKind::Panel5, 0.05);
        assert_eq!(back_5.kind, ObjectKind::Panel5);
        assert!((back_5.y + back_5.d - room.length).abs() < 1e-9, "back edge stays flush");
        assert!((back_5.d - 0.05).abs() < 1e-9);

        // A panel hung at a set height stays there; one hung at the usual height stays that way.
        let raised = RoomObject { bottom: Some(0.9), ..right_5 };
        assert_eq!(resize_panel_thickness(room, raised, ObjectKind::Panel15, 0.15).bottom, Some(0.9));
        assert_eq!(right_15.bottom, None);
    }

    #[test]
    fn duplicating_a_panel_keeps_how_high_it_hangs() {
        let room = RoomDims::new(4.5, 6.0, 2.6);
        let mut lay = Layout::preset(room, LayoutPreset::Stereo);
        let mut p = lay.new_object(ObjectKind::Panel10);
        assert_eq!(p.bottom, None);
        lay.objects.push(p);
        assert_eq!(duplicate_object_in_layout(&lay, p).bottom, None);

        p.h = 0.60;
        p.bottom = Some(1.40);
        lay.objects[0] = p;
        let copy = duplicate_object_in_layout(&lay, p);
        assert_eq!(copy.bottom, Some(1.40));
        let (lo, hi) = treatment_box(room, &copy);
        assert!((lo[2] - 1.40).abs() < 1e-9 && (hi[2] - 2.00).abs() < 1e-9);
        // Under a lower ceiling the copy hangs lower to fit, and keeps the height that was set.
        lay.room = RoomDims::new(4.5, 6.0, 1.9);
        let low = duplicate_object_in_layout(&lay, p);
        assert_eq!(low.bottom, Some(1.40));
        let (lo, hi) = treatment_box(lay.room, &low);
        assert!((lo[2] - 1.28).abs() < 1e-9 && (hi[2] - 1.88).abs() < 1e-9, "{lo:?} {hi:?}");
    }

    #[test]
    fn duplicating_or_resizing_a_panel_keeps_its_air_gap() {
        let room = RoomDims::new(4.5, 6.0, 2.6);
        let mut lay = Layout::preset(room, LayoutPreset::Stereo);
        let mut p = lay.new_object(ObjectKind::Panel10);
        lay.objects.push(p);
        assert_eq!(duplicate_object_in_layout(&lay, p).air_gap, None);
        p.air_gap = Some(0.10);
        lay.objects[0] = p;
        assert_eq!(duplicate_object_in_layout(&lay, p).air_gap, Some(0.10));

        // A thicker panel stays on its wall, where its footprint is, with the same gap.
        let right = RoomObject { air_gap: Some(0.10), ..RoomObject::sized(ObjectKind::Panel5, 4.45, 2.0, 0.05, 0.60) };
        let thick = resize_panel_thickness(room, right, ObjectKind::Panel15, 0.15);
        assert_eq!(thick.air_gap, Some(0.10));
        assert!((thick.x + thick.w - room.width).abs() < 1e-9);
        let m = sph_core::mounting::mounting(room, &thick);
        assert_eq!(m.backing, Some(sph_core::planner::Wall::Right));
        assert!((m.panel.1[0] - (room.width - 0.10)).abs() < 1e-9 && (m.solid.1[0] - room.width).abs() < 1e-9);
    }

    #[test]
    fn duplicating_a_ceiling_panel_keeps_it_under_the_ceiling() {
        let room = RoomDims::new(4.5, 6.0, 2.6);
        let mut lay = Layout::preset(room, LayoutPreset::Stereo);
        let src = RoomObject {
            air_gap: Some(0.10),
            panel_type: Some(3),
            ..RoomObject::ceiling_panel(ObjectKind::Panel15, 2.25, 3.0, false)
        };
        lay.objects.push(src);
        let copy = duplicate_object_in_layout(&lay, src);
        // The same panel, a step away: not moved to a wall or made as thin as its kind.
        assert!(copy.is_ceiling_panel());
        assert_eq!(copy, RoomObject { x: src.x + 0.25, y: src.y + 0.25, ..src });
        let m = sph_core::mounting::mounting(room, &copy);
        assert!(m.ceiling && (m.panel.1[2] - 2.5).abs() < 1e-9 && (m.panel.0[2] - 2.35).abs() < 1e-9);
        // In the corner the copy steps back into the room.
        let corner = RoomObject::ceiling_panel(ObjectKind::Panel10, 4.2, 5.4, true).clamped(room);
        let copy = duplicate_object_in_layout(&lay, corner);
        assert!(copy.is_ceiling_panel() && copy.kind == ObjectKind::Panel10);
        assert_eq!((copy.w, copy.d), (corner.w, corner.d));
        assert!((copy.x - (corner.x - 0.25)).abs() < 1e-9 && (copy.y - (corner.y - 0.25)).abs() < 1e-9);
    }

    #[test]
    fn duplicating_custom_panel_preserves_dimensions_and_places_on_next_spot() {
        let mut lay = Layout::preset(RoomDims::new(4.5, 6.0, 2.6), LayoutPreset::Stereo);
        let mut p = lay.new_object(ObjectKind::Panel15);
        p.h = 1.60;
        if p.w <= p.d {
            p.d = 0.80;
        } else {
            p.w = 0.80;
        }
        lay.objects.push(p);

        let copy = duplicate_object_in_layout(&lay, p);
        assert_eq!(copy.kind, ObjectKind::Panel15);
        assert!((copy.h - 1.60).abs() < 1e-9);
        assert!((copy.w.max(copy.d) - 0.80).abs() < 1e-9);
        assert!((copy.w.min(copy.d) - 0.15).abs() < 1e-9);
        assert!(
            (copy.x - p.x).abs() > 0.1 || (copy.y - p.y).abs() > 0.1,
            "duplicate placed at a different wall location"
        );
    }
}
