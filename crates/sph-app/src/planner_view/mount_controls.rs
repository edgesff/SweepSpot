//! Speaker stand mount (floor / custom height / disabled) and base elevation ("lift") controls,
//! card formatting, input parsing, and live/commit callbacks.

use super::selection::prepare_cards_update;
use super::{
    build_selection_card_with_locks, commit_edit, finish_move, parse_len, prepare_analysis_patch, prepare_full_patch,
    prepare_guides_and_markers, prepare_items_update, request_heatmap, schedule_save, Controller, UiPatch,
};
use crate::Planner;
use sph_core::planner::{Layout, ObjectKind, PlannedSpeaker, STAND_HEIGHT_MAX_M, SUPPORT_SURFACE_TOL_M};
use sph_core::units;
use std::cell::RefCell;
use std::rc::Rc;

/// Mount / elevation state rendered inside a speaker's Properties card.
#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct SpeakerMountCard {
    /// Stand mode for `StandMount` mains: `0` = Auto floor stand, `1` = Custom height, `2` = No stand.
    pub(super) stand_mode: i32,
    pub(super) stand_height_m: f32,
    pub(super) stand_height_max_m: f32,
    pub(super) stand_height_text: String,
    pub(super) stand_summary: String,
    /// Base elevation above the floor (`support_z`), m.
    pub(super) lift_m: f32,
    pub(super) lift_max_m: f32,
    pub(super) lift_text: String,
    pub(super) lift_label: String,
    /// Suggested 1-click surface target ("On Desk · 75 cm" / "On Cabinet · 90 cm"), or `""`.
    pub(super) surface_label: String,
    pub(super) surface_height_m: f32,
    pub(super) surface_tip: String,
}

fn surface_short_name(kind: ObjectKind) -> &'static str {
    match kind {
        ObjectKind::Desk => "Desk",
        ObjectKind::Cabinet => "Cabinet",
        _ => "Surface",
    }
}

/// Build the stand & elevation readout fields for speaker `sp_idx` and append a detail summary line.
pub(super) fn speaker_mount_card(
    layout: &Layout,
    sp_idx: usize,
    sp: &PlannedSpeaker,
    lines: &mut Vec<String>,
) -> SpeakerMountCard {
    let ceil = layout.room.ceiling_height_at(sp.pos.x, sp.pos.y);
    let sup_z = sp.support_z();
    let max_lift = sp.max_support_z(ceil).max(0.05);
    let stand_h = sp.stand_height();
    let max_stand = sp.max_stand_height(ceil).max(0.05);

    let stand_mode = if sp.role.is_sub() || sp.is_tower() || sp.stand_disabled {
        2
    } else if sp.clamped_stand_height_m().is_some() {
        1
    } else {
        0
    };

    let suggested = layout.suggested_support_surface(sp_idx);
    let on_surface = suggested.filter(|&(_, _, h)| (sup_z - h).abs() <= SUPPORT_SURFACE_TOL_M + 0.005);

    let stand_summary = if sp.role.is_sub() || sp.is_tower() {
        String::new()
    } else {
        match stand_mode {
            0 => format!("{} stand (auto)", units::len(stand_h)),
            1 => {
                if let Some((_, kind, _)) = on_surface {
                    format!("{} stand · on {}", units::len(stand_h), surface_short_name(kind))
                } else if sup_z > 0.005 {
                    format!("{} stand · +{}", units::len(stand_h), units::len(sup_z))
                } else {
                    format!("{} stand", units::len(stand_h))
                }
            }
            _ => {
                if let Some((_, kind, _)) = on_surface {
                    format!("No stand · on {}", surface_short_name(kind))
                } else if sup_z > 0.005 {
                    format!("No stand · +{}", units::len(sup_z))
                } else {
                    "No stand · floor".to_string()
                }
            }
        }
    };

    let lift_label = if let Some((_, kind, h)) = on_surface {
        format!("On {} ({})", surface_short_name(kind), units::len(h))
    } else if sup_z <= 0.005 {
        "On floor".to_string()
    } else {
        format!("Lifted {}", units::len(sup_z))
    };

    if !sp.role.is_sub() && !sp.is_tower() {
        lines.push(format!("Mount: {stand_summary}"));
    } else if sp.role.is_sub() {
        let top = sp.pos.z + sp.top_clearance();
        lines.push(format!(
            "Vertical: bottom {} · driver {} · top {} ({lift_label})",
            units::len(sup_z),
            units::len(sp.pos.z),
            units::len(top),
        ));
    } else if sup_z > 0.005 {
        lines.push(format!("Elevation: {lift_label} (base above floor)"));
    }

    let (surface_label, surface_height_m, surface_tip) = match suggested {
        Some((_, kind, h)) => {
            let name = surface_short_name(kind);
            let h_str = units::len(h);
            let label = format!("On {name} · {h_str}");
            let tip = if stand_mode == 0 {
                format!("Sit on {name} ({h_str}) — disables the floor stand and rests the speaker on the {name}")
            } else if stand_mode == 1 {
                format!(
                    "Sit on {name} ({h_str}) — places the {} stand's base on top of the {name}",
                    units::len(stand_h)
                )
            } else if sp.is_tower() {
                format!("Lift tower onto {name} ({h_str}) — moves tweeter and woofers up together")
            } else {
                format!("Sit speaker directly on {name} ({h_str})")
            };
            (label, h as f32, tip)
        }
        None => (String::new(), 0.0, String::new()),
    };

    let lift_text = if sup_z <= 0.002 { "0".to_string() } else { units::field(sup_z) };
    let stand_height_text = if stand_h <= 0.002 { "0".to_string() } else { units::field(stand_h) };

    SpeakerMountCard {
        stand_mode,
        stand_height_m: stand_h as f32,
        stand_height_max_m: max_stand as f32,
        stand_height_text,
        stand_summary,
        lift_m: sup_z as f32,
        lift_max_m: max_lift as f32,
        lift_text,
        lift_label,
        surface_label,
        surface_height_m,
        surface_tip,
    }
}

/// Parse user-typed stand height text: `"auto"` / `"floor"` -> auto, `"off"` / `"none"` / `"0"` -> disable,
/// or a length in current units / expressions (`"15cm"`, `"6in"`, `"65"`).
pub(super) enum StandTextAction {
    Auto,
    Disable,
    Height(f64),
}

pub(super) fn parse_stand_height_input(text: &str, current_m: f64, max_m: f64) -> Option<StandTextAction> {
    let s = text.trim().to_ascii_lowercase();
    if s.is_empty() {
        return None;
    }
    if matches!(s.as_str(), "auto" | "floor" | "a") {
        return Some(StandTextAction::Auto);
    }
    if matches!(s.as_str(), "off" | "none" | "no" | "disabled" | "desk" | "desktop") {
        return Some(StandTextAction::Disable);
    }
    let v = parse_len(text, current_m, 0.0, max_m.min(STAND_HEIGHT_MAX_M))?;
    if v < 0.005 {
        Some(StandTextAction::Disable)
    } else {
        Some(StandTextAction::Height(v))
    }
}

/// Parse user-typed base elevation ("lift") text: `"floor"` / `"0"` -> `0.0`, or a length in current units.
pub(super) fn parse_lift_input(text: &str, current_m: f64, max_m: f64) -> Option<f64> {
    let s = text.trim().to_ascii_lowercase();
    if s.is_empty() {
        return None;
    }
    if matches!(s.as_str(), "floor" | "ground" | "none" | "off") {
        return Some(0.0);
    }
    parse_len(text, current_m, 0.0, max_m)
}

fn mirror_indices(c: &Controller, sp_idx: usize) -> Vec<usize> {
    let partner = if c.mirror_lock { c.layout.mirror_of(sp_idx) } else { None };
    std::iter::once(sp_idx).chain(partner).collect()
}

pub(super) fn apply_stand_mode_for_item(c: &mut Controller, idx: usize, mode: i32) -> bool {
    let Some(sp_idx) = idx.checked_sub(1).filter(|&i| i < c.layout.speakers.len()) else { return false };
    let sp0 = c.layout.speakers[sp_idx];
    if sp0.role.is_sub() || sp0.is_tower() {
        return false;
    }
    let before = c.layout.clone();
    let targets = mirror_indices(c, sp_idx);
    for k in targets {
        let sp = c.layout.speakers[k];
        if sp.role.is_sub() || sp.is_tower() {
            continue;
        }
        let ceil = c.layout.room.ceiling_height_at(sp.pos.x, sp.pos.y);
        let under_z = c.layout.supporting_object_under(k).map(|(_, o)| c.layout.object_top_z(o));
        match mode {
            0 => c.layout.speakers[k].set_stand_auto(),
            1 => c.layout.speakers[k].set_stand_custom_default(ceil),
            2 => c.layout.speakers[k].disable_stand(under_z, ceil),
            _ => {}
        }
        c.layout.clamp_speaker(k);
    }
    c.layout != before
}

pub(super) fn apply_stand_height_for_item(c: &mut Controller, idx: usize, height_m: f64) -> bool {
    let Some(sp_idx) = idx.checked_sub(1).filter(|&i| i < c.layout.speakers.len()) else { return false };
    let sp0 = c.layout.speakers[sp_idx];
    if sp0.role.is_sub() || sp0.is_tower() || !height_m.is_finite() {
        return false;
    }
    let before = c.layout.clone();
    for k in mirror_indices(c, sp_idx) {
        let sp = c.layout.speakers[k];
        if sp.role.is_sub() || sp.is_tower() {
            continue;
        }
        let ceil = c.layout.room.ceiling_height_at(sp.pos.x, sp.pos.y);
        c.layout.speakers[k].set_stand_height(height_m, ceil);
        c.layout.clamp_speaker(k);
    }
    c.layout != before
}

pub(super) fn apply_stand_height_text_for_item(c: &mut Controller, idx: usize, text: &str) -> bool {
    let Some(sp_idx) = idx.checked_sub(1).filter(|&i| i < c.layout.speakers.len()) else { return false };
    let sp = c.layout.speakers[sp_idx];
    if sp.role.is_sub() || sp.is_tower() {
        return false;
    }
    let ceil = c.layout.room.ceiling_height_at(sp.pos.x, sp.pos.y);
    let Some(action) = parse_stand_height_input(text, sp.stand_height(), sp.max_stand_height(ceil)) else {
        return false;
    };
    match action {
        StandTextAction::Auto => apply_stand_mode_for_item(c, idx, 0),
        StandTextAction::Disable => apply_stand_mode_for_item(c, idx, 2),
        StandTextAction::Height(h) => apply_stand_height_for_item(c, idx, h),
    }
}

pub(super) fn apply_lift_for_item(c: &mut Controller, idx: usize, support_z: f64) -> bool {
    let Some(sp_idx) = idx.checked_sub(1).filter(|&i| i < c.layout.speakers.len()) else { return false };
    if !support_z.is_finite() {
        return false;
    }
    let before = c.layout.clone();
    for k in mirror_indices(c, sp_idx) {
        let sp = c.layout.speakers[k];
        let ceil = c.layout.room.ceiling_height_at(sp.pos.x, sp.pos.y);
        c.layout.speakers[k].lift_to(support_z, ceil);
        c.layout.clamp_speaker(k);
    }
    c.layout != before
}

pub(super) fn apply_lift_text_for_item(c: &mut Controller, idx: usize, text: &str) -> bool {
    let Some(sp_idx) = idx.checked_sub(1).filter(|&i| i < c.layout.speakers.len()) else { return false };
    let sp = c.layout.speakers[sp_idx];
    let ceil = c.layout.room.ceiling_height_at(sp.pos.x, sp.pos.y);
    let Some(z) = parse_lift_input(text, sp.support_z(), sp.max_support_z(ceil)) else {
        return false;
    };
    apply_lift_for_item(c, idx, z)
}

fn live_mount_edit(ctrl: &Rc<RefCell<Controller>>, apply: impl FnOnce(&mut Controller) -> bool) {
    finish_move(ctrl);
    let (ui, patch) = {
        let mut c = ctrl.borrow_mut();
        let prev_layout = if c.orient_drag_start_layout.is_none() { Some(c.layout.clone()) } else { None };
        if !apply(&mut c) {
            return;
        }
        let opt_stopped = c.cancel_optimize();
        c.stop_move_animation();
        if let Some(prev) = prev_layout {
            c.orient_drag_start_layout = Some(prev);
        }
        c.run_analyze();
        let mut patch = UiPatch::empty();
        if opt_stopped {
            patch.optimizing = Some(false);
        }
        patch.items_update = Some(prepare_items_update(&mut c));
        let (guides, markers) = prepare_guides_and_markers(&mut c);
        patch.guides = Some(guides);
        patch.markers = Some(markers);
        patch.analysis = Some(prepare_analysis_patch(&c));
        patch.selection_card = Some(build_selection_card_with_locks(
            &c.layout,
            &c.analysis,
            c.selection.primary(),
            c.mirror_lock,
            &c.axis_locks,
        ));
        patch.cards_update = Some(prepare_cards_update(&mut c));
        (c.ui.upgrade(), patch)
    };
    if let Some(ui) = ui {
        patch.apply(&ui);
    }
}

fn commit_mount_edit(ctrl: &Rc<RefCell<Controller>>, apply: impl FnOnce(&mut Controller)) {
    finish_move(ctrl);
    let (ui, patch, changed) = {
        let mut c = ctrl.borrow_mut();
        let opt_stopped = c.cancel_optimize();
        let drag_prev = c.orient_drag_start_layout.take();
        let prev = drag_prev.unwrap_or_else(|| c.layout.clone());
        apply(&mut c);
        let changed = c.layout != prev;
        if !changed {
            let mut patch = UiPatch::empty();
            patch.cards_update = Some(prepare_cards_update(&mut c));
            if opt_stopped {
                patch.optimizing = Some(false);
            }
            (c.ui.upgrade(), patch, false)
        } else {
            c.push_undo_step(prev);
            c.run_analyze();
            let mut patch = prepare_full_patch(&mut c, false);
            if opt_stopped {
                patch.optimizing = Some(false);
            }
            (c.ui.upgrade(), patch, true)
        }
    };
    if let Some(ui) = ui {
        patch.apply(&ui);
    }
    if changed {
        schedule_save(ctrl);
        // `request_heatmap(..., is_coarse: false, ...)` already triggers `request_acoustics`.
        request_heatmap(ctrl, false, true);
    }
}

pub(super) fn register_callbacks(p: &Planner<'_>, ctrl: &Rc<RefCell<Controller>>) {
    {
        let weak = Rc::downgrade(ctrl);
        p.on_item_stand_mode_chosen(move |index, mode| {
            let Some(ctrl) = weak.upgrade() else { return };
            let Ok(idx) = usize::try_from(index) else { return };
            commit_mount_edit(&ctrl, move |c| {
                apply_stand_mode_for_item(c, idx, mode);
            });
        });
    }
    {
        let weak = Rc::downgrade(ctrl);
        p.on_item_stand_height_live(move |index, h| {
            let Some(ctrl) = weak.upgrade() else { return };
            let Ok(idx) = usize::try_from(index) else { return };
            if h.is_finite() {
                live_mount_edit(&ctrl, move |c| apply_stand_height_for_item(c, idx, h as f64));
            }
        });
    }
    {
        let weak = Rc::downgrade(ctrl);
        p.on_item_stand_height_changed(move |index, h| {
            let Some(ctrl) = weak.upgrade() else { return };
            let Ok(idx) = usize::try_from(index) else { return };
            if h.is_finite() {
                commit_mount_edit(&ctrl, move |c| {
                    apply_stand_height_for_item(c, idx, h as f64);
                });
            }
        });
    }
    {
        let weak = Rc::downgrade(ctrl);
        p.on_item_stand_height_text_entered(move |index, text| {
            let Some(ctrl) = weak.upgrade() else { return };
            let Ok(idx) = usize::try_from(index) else { return };
            commit_edit(&ctrl, None, move |c| apply_stand_height_text_for_item(c, idx, &text));
        });
    }
    {
        let weak = Rc::downgrade(ctrl);
        p.on_item_lift_live(move |index, z| {
            let Some(ctrl) = weak.upgrade() else { return };
            let Ok(idx) = usize::try_from(index) else { return };
            if z.is_finite() {
                live_mount_edit(&ctrl, move |c| apply_lift_for_item(c, idx, z as f64));
            }
        });
    }
    {
        let weak = Rc::downgrade(ctrl);
        p.on_item_lift_changed(move |index, z| {
            let Some(ctrl) = weak.upgrade() else { return };
            let Ok(idx) = usize::try_from(index) else { return };
            if z.is_finite() {
                commit_mount_edit(&ctrl, move |c| {
                    apply_lift_for_item(c, idx, z as f64);
                });
            }
        });
    }
    {
        let weak = Rc::downgrade(ctrl);
        p.on_item_lift_text_entered(move |index, text| {
            let Some(ctrl) = weak.upgrade() else { return };
            let Ok(idx) = usize::try_from(index) else { return };
            commit_edit(&ctrl, None, move |c| apply_lift_text_for_item(c, idx, &text));
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sph_core::planner::{analyze, LayoutPreset, RoomObject, SpeakerKind};
    use sph_core::room::RoomDims;

    #[test]
    fn mount_card_formats_stand_modes_and_suggested_surface() {
        let _units = super::super::test_units::metric();
        let mut lay = Layout::preset(RoomDims::new(4.5, 6.0, 2.6), LayoutPreset::StereoSub);
        let sp0 = lay.speakers[0].pos;
        lay.objects.push(RoomObject::new(ObjectKind::Desk, sp0.x, sp0.y)); // 75 cm

        // Auto floor stand with desk in room offers 1-click "On Desk · 75 cm".
        let mut lines = Vec::new();
        let card = speaker_mount_card(&lay, 0, &lay.speakers[0], &mut lines);
        assert_eq!(card.stand_mode, 0);
        assert!(card.stand_summary.contains("auto"), "got: {}", card.stand_summary);
        assert_eq!(card.lift_label, "On floor");
        assert!(card.surface_label.contains("On Desk"), "got: {}", card.surface_label);
        assert!((card.surface_height_m - 0.75).abs() < 1e-4);

        // Sitting on desk with no stand.
        lay.speakers[0].lift_to(0.75, lay.room.height);
        let card2 = speaker_mount_card(&lay, 0, &lay.speakers[0], &mut Vec::new());
        assert_eq!(card2.stand_mode, 2);
        assert!(card2.stand_summary.contains("No stand"), "got: {}", card2.stand_summary);
        assert!(card2.lift_label.contains("On Desk"), "got: {}", card2.lift_label);
        assert_eq!(card2.lift_text, "75");

        // Adding 15 cm desktop stand on the desk.
        lay.speakers[0].set_stand_height(0.15, lay.room.height);
        let card3 = speaker_mount_card(&lay, 0, &lay.speakers[0], &mut Vec::new());
        assert_eq!(card3.stand_mode, 1);
        assert!((card3.stand_height_m - 0.15).abs() < 1e-4);
        assert!((card3.lift_m - 0.75).abs() < 1e-4);
        assert!(card3.stand_summary.contains("15 cm"), "got: {}", card3.stand_summary);

        // Tower lifted onto the desk.
        lay.speakers[1].kind = SpeakerKind::Tower;
        lay.speakers[1].lift_to(0.75, lay.room.height);
        let a = analyze(&lay);
        let sel = super::super::build_selection_card(&lay, &a, Some(2));
        assert!(sel.is_speaker && sel.tower);
        assert!((sel.mount.lift_m - 0.75).abs() < 1e-4);
        assert_eq!(sel.woofer, "115");

        // Subwoofer also exposes lift controls.
        let sub_sel = super::super::build_selection_card(&lay, &a, Some(3));
        assert!(sub_sel.is_speaker && !sub_sel.kind_editable);
        assert!(sub_sel.mount.surface_label.contains("On Desk"));
    }

    #[test]
    fn stand_and_lift_text_parsers_handle_keywords_and_units() {
        let _units = super::super::test_units::metric();
        assert!(matches!(parse_stand_height_input("auto", 0.5, 2.0), Some(StandTextAction::Auto)));
        assert!(matches!(parse_stand_height_input("off", 0.5, 2.0), Some(StandTextAction::Disable)));
        assert!(matches!(parse_stand_height_input("0", 0.5, 2.0), Some(StandTextAction::Disable)));
        match parse_stand_height_input("15cm", 0.5, 2.0) {
            Some(StandTextAction::Height(h)) => assert!((h - 0.15).abs() < 1e-9),
            _ => panic!("expected Height(0.15)"),
        }
        assert!((parse_lift_input("floor", 0.75, 1.5).unwrap()).abs() < 1e-9);
        assert!((parse_lift_input("75cm", 0.0, 1.5).unwrap() - 0.75).abs() < 1e-9);
        assert!((parse_lift_input("30in", 0.0, 1.5).unwrap() - 30.0 * 0.0254).abs() < 1e-9);
    }

    #[test]
    fn mount_edits_respect_mirror_lock_and_shift_tower_woofers() {
        let _units = super::super::test_units::metric();
        let mut lay = Layout::preset(RoomDims::new(4.5, 6.0, 2.6), LayoutPreset::Stereo);
        lay.objects.push(RoomObject::new(ObjectKind::Desk, lay.speakers[0].pos.x, lay.speakers[0].pos.y));
        let mut c = super::super::tests::test_controller_pub(lay);
        c.mirror_lock = true;

        // Disabling stand on Left mirrors to Right.
        assert!(apply_stand_mode_for_item(&mut c, 1, 2));
        assert!(c.layout.speakers[0].stand_disabled);
        assert!(c.layout.speakers[1].stand_disabled);

        // Lifting Left onto 75 cm desk mirrors to Right.
        assert!(apply_lift_for_item(&mut c, 1, 0.75));
        assert!((c.layout.speakers[0].support_z() - 0.75).abs() < 1e-6);
        assert!((c.layout.speakers[1].support_z() - 0.75).abs() < 1e-6);

        // Adding 15 cm desktop stand mirrors to Right.
        assert!(apply_stand_height_for_item(&mut c, 1, 0.15));
        assert!((c.layout.speakers[0].stand_height() - 0.15).abs() < 1e-6);
        assert!((c.layout.speakers[1].stand_height() - 0.15).abs() < 1e-6);
        assert!((c.layout.speakers[0].support_z() - 0.75).abs() < 1e-6);

        // With mirror_lock off, lifting only Left leaves Right unchanged.
        c.mirror_lock = false;
        assert!(apply_lift_for_item(&mut c, 1, 0.0));
        assert!(c.layout.speakers[0].support_z().abs() < 1e-6);
        assert!((c.layout.speakers[1].support_z() - 0.75).abs() < 1e-6);

        // Tower with custom woofer_z shifts woofer on lift.
        c.layout.speakers[0].kind = SpeakerKind::Tower;
        c.layout.speakers[0].pos.z = 1.0;
        c.layout.speakers[0].woofer_z = 0.50;
        assert!(apply_lift_for_item(&mut c, 1, 0.75));
        assert!((c.layout.speakers[0].pos.z - 1.75).abs() < 1e-6);
        assert!((c.layout.speakers[0].woofer_z - 1.25).abs() < 1e-6);
    }
}
