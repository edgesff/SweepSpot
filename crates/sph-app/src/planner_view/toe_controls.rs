//! Main-speaker toe-in/toe-out, vertical tilt (bookshelf vs tower), and subwoofer wall-alignment
//! controls, formatting, and callbacks.

use super::selection::prepare_cards_update;
use super::{
    build_selection_card_with_locks, commit_edit, finish_move, is_inner_wall, prepare_analysis_patch,
    prepare_full_patch, prepare_guides_and_markers, prepare_items_update, request_acoustics, request_heatmap,
    schedule_save, Controller, MapKind, UiPatch,
};
use crate::Planner;
use sph_core::planner::{Layout, PlannedSpeaker, Wall, TOE_MAX_DEG, TOE_MIN_DEG};
use sph_core::room::ray_hit_walls_2d;
use std::cell::RefCell;
use std::rc::Rc;

/// Minimum clearance from the rear edge of a main speaker's cabinet (both rear corners and rear
/// centre) to the nearest wall, along with that wall's human-readable name.
pub(super) fn cabinet_back_gap(layout: &Layout, sp_idx: usize) -> Option<(f64, &'static str)> {
    let sp = layout.speakers.get(sp_idx)?;
    if sp.role.is_sub() {
        return None;
    }
    let room = layout.room;
    let dir = layout.speaker_dir_xy(sp_idx);
    let [_, _, rl, rr] = sp.cabinet_corners(dir);
    let rc = (0.5 * (rl.0 + rr.0), 0.5 * (rl.1 + rr.1));
    let pts = [rl, rc, rr];
    if room.is_rectangular() {
        return pts
            .into_iter()
            .flat_map(|(bx, by)| {
                [
                    (bx, "left wall"),
                    (room.width - bx, "right wall"),
                    (by, "front wall"),
                    (room.length - by, "back wall"),
                ]
            })
            .min_by(|a, b| a.0.total_cmp(&b.0));
    }
    let dirs = [(-1.0, 0.0, "left wall"), (1.0, 0.0, "right wall"), (0.0, -1.0, "front wall"), (0.0, 1.0, "back wall")];
    let walls = room.wall_segments();
    pts.into_iter()
        .filter_map(|(bx, by)| {
            if !room.contains_xy(bx, by) {
                return Some((0.0, "inner wall"));
            }
            dirs.into_iter()
                .filter_map(|(ux, uy, fallback)| {
                    let (t, seg) = ray_hit_walls_2d(&walls, bx, by, ux, uy)?;
                    let name = if seg.bay {
                        "bay window"
                    } else if is_inner_wall(room, &seg) {
                        "inner wall"
                    } else {
                        fallback
                    };
                    Some((t, name))
                })
                .min_by(|a, b| a.0.total_cmp(&b.0))
        })
        .min_by(|a, b| a.0.total_cmp(&b.0))
}

pub(super) fn format_toe_label(deg: f64, auto: bool) -> String {
    let rounded = deg.round();
    let base = if rounded.abs() < 0.5 {
        "0° straight".to_string()
    } else if rounded > 0.0 {
        format!("{rounded:.0}° in")
    } else {
        format!("{:.0}° out", -rounded)
    };
    if auto {
        format!("{base} (auto)")
    } else {
        base
    }
}

pub(super) fn format_tilt_label(deg: f64, auto: bool) -> String {
    let rounded = deg.round();
    let base = if rounded.abs() < 0.5 {
        "0° level".to_string()
    } else if rounded > 0.0 {
        format!("{rounded:.0}° up")
    } else {
        format!("{:.0}° down", -rounded)
    };
    if auto {
        format!("{base} (auto)")
    } else {
        base
    }
}

pub(super) fn format_sub_facing_label(wall: Wall, auto: bool) -> String {
    let name = match wall {
        Wall::Front => "Front wall",
        Wall::Back => "Back wall",
        Wall::Left => "Left wall",
        Wall::Right => "Right wall",
    };
    if auto {
        format!("{name} (auto)")
    } else {
        name.to_string()
    }
}

pub(super) fn parse_toe_input(text: &str) -> Option<Option<f64>> {
    let s = text.trim().to_ascii_lowercase();
    if s.is_empty() {
        return None;
    }
    if matches!(s.as_str(), "auto" | "seat" | "a") {
        return Some(None);
    }
    if matches!(s.as_str(), "straight" | "flat" | "none") {
        return Some(Some(0.0));
    }
    let is_out = s.contains("out");
    let cleaned = s.replace('°', "").replace("deg", "").replace("in", "").replace("out", "").replace('−', "-");
    let v: f64 = cleaned.trim().parse().ok()?;
    if !v.is_finite() {
        return None;
    }
    let signed = if is_out && v > 0.0 { -v } else { v };
    Some(Some(signed.clamp(TOE_MIN_DEG, TOE_MAX_DEG)))
}

pub(super) fn parse_tilt_input(text: &str, range: (f64, f64)) -> Option<Option<f64>> {
    let s = text.trim().to_ascii_lowercase();
    if s.is_empty() {
        return None;
    }
    if matches!(s.as_str(), "auto" | "seat" | "ears" | "a") {
        return Some(None);
    }
    if matches!(s.as_str(), "level" | "flat" | "upright" | "none") {
        return Some(Some(0.0));
    }
    let is_down = s.contains("down") || s.contains("fwd") || s.contains("forward");
    let cleaned = s
        .replace('°', "")
        .replace("deg", "")
        .replace("forward", "")
        .replace("fwd", "")
        .replace("down", "")
        .replace("back", "")
        .replace("up", "")
        .replace('−', "-");
    let v: f64 = cleaned.trim().parse().ok()?;
    if !v.is_finite() {
        return None;
    }
    let signed = if is_down && v > 0.0 { -v } else { v };
    Some(Some(signed.clamp(range.0, range.1)))
}

pub(super) fn apply_tilt_for_item(c: &mut Controller, idx: usize, tilt: Option<f64>) -> bool {
    let Some(sp_idx) = idx.checked_sub(1).filter(|&i| i < c.layout.speakers.len()) else { return false };
    if c.layout.speakers[sp_idx].role.is_sub() {
        return false;
    }
    let before = c.layout.clone();
    let partner = if c.mirror_lock { c.layout.mirror_of(sp_idx) } else { None };
    for k in std::iter::once(sp_idx).chain(partner) {
        let (lo, hi) = c.layout.speakers[k].tilt_range();
        c.layout.speakers[k].tilt_deg = tilt.map(|v| v.clamp(lo, hi));
    }
    c.layout != before
}

pub(super) fn apply_toe_for_item(c: &mut Controller, idx: usize, toe: Option<f64>) -> bool {
    let Some(sp_idx) = idx.checked_sub(1).filter(|&i| i < c.layout.speakers.len()) else { return false };
    if c.layout.speakers[sp_idx].role.is_sub() {
        return false;
    }
    let toe = toe.map(|v| v.clamp(TOE_MIN_DEG, TOE_MAX_DEG));
    let before = c.layout.clone();
    let partner = if c.mirror_lock { c.layout.mirror_of(sp_idx) } else { None };
    for k in std::iter::once(sp_idx).chain(partner) {
        c.layout.speakers[k].toe_deg = toe;
        c.layout.clamp_speaker(k);
    }
    c.layout != before
}

pub(super) fn apply_sub_facing_auto_for_item(c: &mut Controller, idx: usize) -> bool {
    let Some(sp_idx) = idx.checked_sub(1).filter(|&i| i < c.layout.speakers.len()) else { return false };
    if !c.layout.speakers[sp_idx].role.is_sub() || c.layout.speakers[sp_idx].sub_facing.is_none() {
        return false;
    }
    c.layout.speakers[sp_idx].sub_facing = None;
    c.layout.clamp_speaker(sp_idx);
    true
}

fn live_orient_edit(ctrl: &Rc<RefCell<Controller>>, apply: impl FnOnce(&mut Controller) -> bool) {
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

fn commit_orient_edit(ctrl: &Rc<RefCell<Controller>>, apply: impl FnOnce(&mut Controller)) {
    finish_move(ctrl);
    let (ui, patch, changed, need_hm) = {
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
            (c.ui.upgrade(), patch, false, false)
        } else {
            let pos_changed = c.layout.speakers.iter().zip(&prev.speakers).any(|(a, b)| a.pos != b.pos);
            let need_hm = pos_changed || c.current_map_kind() == Some(MapKind::Clarity);
            c.push_undo_step(prev);
            c.run_analyze();
            let mut patch = prepare_full_patch(&mut c, false);
            if opt_stopped {
                patch.optimizing = Some(false);
            }
            (c.ui.upgrade(), patch, true, need_hm)
        }
    };
    if let Some(ui) = ui {
        patch.apply(&ui);
    }
    if changed {
        schedule_save(ctrl);
        if need_hm {
            request_heatmap(ctrl, false, true);
        } else {
            request_acoustics(ctrl);
        }
    }
}

fn live_toe_at_item(ctrl: &Rc<RefCell<Controller>>, idx: usize, deg: f64) {
    live_orient_edit(ctrl, move |c| apply_toe_for_item(c, idx, Some(deg)));
}

fn commit_toe_edit(ctrl: &Rc<RefCell<Controller>>, idx: usize, toe: Option<f64>) {
    commit_orient_edit(ctrl, move |c| {
        apply_toe_for_item(c, idx, toe);
    });
}

fn live_tilt_at_item(ctrl: &Rc<RefCell<Controller>>, idx: usize, deg: f64) {
    live_orient_edit(ctrl, move |c| apply_tilt_for_item(c, idx, Some(deg)));
}

fn commit_tilt_edit(ctrl: &Rc<RefCell<Controller>>, idx: usize, tilt: Option<f64>) {
    commit_orient_edit(ctrl, move |c| {
        apply_tilt_for_item(c, idx, tilt);
    });
}

pub(super) fn register_callbacks(p: &Planner<'_>, ctrl: &Rc<RefCell<Controller>>) {
    {
        let weak = Rc::downgrade(ctrl);
        p.on_item_toe_auto(move |index| {
            let Some(ctrl) = weak.upgrade() else { return };
            let Ok(idx) = usize::try_from(index) else { return };
            commit_toe_edit(&ctrl, idx, None);
        });
    }
    {
        let weak = Rc::downgrade(ctrl);
        p.on_item_toe_live(move |index, deg| {
            let Some(ctrl) = weak.upgrade() else { return };
            let Ok(idx) = usize::try_from(index) else { return };
            if deg.is_finite() {
                live_toe_at_item(&ctrl, idx, deg as f64);
            }
        });
    }
    {
        let weak = Rc::downgrade(ctrl);
        p.on_item_toe_changed(move |index, deg| {
            let Some(ctrl) = weak.upgrade() else { return };
            let Ok(idx) = usize::try_from(index) else { return };
            if deg.is_finite() {
                commit_toe_edit(&ctrl, idx, Some(deg as f64));
            }
        });
    }
    {
        let weak = Rc::downgrade(ctrl);
        p.on_item_toe_text_entered(move |index, text| {
            let Some(ctrl) = weak.upgrade() else { return };
            let Ok(idx) = usize::try_from(index) else { return };
            match parse_toe_input(&text) {
                Some(toe) => commit_toe_edit(&ctrl, idx, toe),
                None => commit_edit(&ctrl, None, |_| false),
            }
        });
    }
    {
        let weak = Rc::downgrade(ctrl);
        p.on_item_tilt_auto(move |index| {
            let Some(ctrl) = weak.upgrade() else { return };
            let Ok(idx) = usize::try_from(index) else { return };
            commit_tilt_edit(&ctrl, idx, None);
        });
    }
    {
        let weak = Rc::downgrade(ctrl);
        p.on_item_tilt_live(move |index, deg| {
            let Some(ctrl) = weak.upgrade() else { return };
            let Ok(idx) = usize::try_from(index) else { return };
            if deg.is_finite() {
                live_tilt_at_item(&ctrl, idx, deg as f64);
            }
        });
    }
    {
        let weak = Rc::downgrade(ctrl);
        p.on_item_tilt_changed(move |index, deg| {
            let Some(ctrl) = weak.upgrade() else { return };
            let Ok(idx) = usize::try_from(index) else { return };
            if deg.is_finite() {
                commit_tilt_edit(&ctrl, idx, Some(deg as f64));
            }
        });
    }
    {
        let weak = Rc::downgrade(ctrl);
        p.on_item_tilt_text_entered(move |index, text| {
            let Some(ctrl) = weak.upgrade() else { return };
            let Ok(idx) = usize::try_from(index) else { return };
            let range = {
                let c = ctrl.borrow();
                idx.checked_sub(1).and_then(|i| c.layout.speakers.get(i)).map(PlannedSpeaker::tilt_range)
            };
            match range.and_then(|r| parse_tilt_input(&text, r)) {
                Some(tilt) => commit_tilt_edit(&ctrl, idx, tilt),
                None => commit_edit(&ctrl, None, |_| false),
            }
        });
    }
    {
        let weak = Rc::downgrade(ctrl);
        p.on_item_sub_facing_auto(move |index| {
            let Some(ctrl) = weak.upgrade() else { return };
            let Ok(idx) = usize::try_from(index) else { return };
            commit_edit(&ctrl, None, move |c| apply_sub_facing_auto_for_item(c, idx));
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::planner_view::{apply_item_move, build_items, build_selection_card};
    use sph_core::planner::{analyze, LayoutPreset};
    use sph_core::room::{Point3, RoomDims};

    #[test]
    fn speaker_wall_clamping_toe_and_sub_orientation_ui_contract() {
        let _units = crate::planner_view::test_units::metric();
        let mut lay = Layout::preset(RoomDims::new(4.5, 6.0, 2.6), LayoutPreset::StereoSub);

        lay.speakers[0].toe_deg = Some(25.0);
        apply_item_move(&mut lay, 1, 0.05, 0.05, false);
        for (cx, cy) in lay.speakers[0].cabinet_corners(lay.speaker_dir_xy(0)) {
            assert!(lay.room.signed_wall_distance_xy(cx, cy) >= -1e-4, "main corner ({cx:.3}, {cy:.3}) escaped wall");
        }
        apply_item_move(&mut lay, 3, 0.05, 0.05, false);
        for (cx, cy) in lay.speakers[2].cabinet_corners(lay.speaker_dir_xy(2)) {
            assert!(lay.room.signed_wall_distance_xy(cx, cy) >= -1e-4, "sub corner ({cx:.3}, {cy:.3}) escaped wall");
        }

        let mut lay = Layout::preset(RoomDims::new(4.5, 6.0, 2.6), LayoutPreset::StereoSub);
        lay.speakers[2].pos = Point3::new(0.5, 0.5, 0.35);
        let items = build_items(&lay, None);
        assert!(items[3].angle.abs() < 1e-3, "front-left sub should face back wall (0°), got {}", items[3].angle);
        lay.speakers[2].pos = Point3::new(0.5, 3.0, 0.35);
        let items = build_items(&lay, None);
        assert!(
            (items[3].angle - 90.0).abs() < 1e-3,
            "left-wall sub should face right wall (90°), got {}",
            items[3].angle
        );

        lay.speakers[0].toe_deg = Some(0.0);
        lay.speakers[1].toe_deg = Some(0.0);
        let items = build_items(&lay, None);
        assert!(items[1].angle.abs() < 1e-3 && items[2].angle.abs() < 1e-3);

        lay.speakers[0].toe_deg = Some(15.0);
        lay.speakers[1].toe_deg = Some(15.0);
        let items = build_items(&lay, None);
        assert!((items[1].angle - 15.0).abs() < 1e-2 && (items[2].angle + 15.0).abs() < 1e-2);

        lay.speakers[0].toe_deg = Some(-10.0);
        lay.speakers[1].toe_deg = Some(-10.0);
        let items = build_items(&lay, None);
        assert!((items[1].angle + 10.0).abs() < 1e-2 && (items[2].angle - 10.0).abs() < 1e-2);

        let a = analyze(&lay);
        let main_card = build_selection_card(&lay, &a, Some(1));
        assert!(!main_card.toe_auto && (main_card.toe_deg + 10.0).abs() < 1e-3);
        assert_eq!(main_card.toe_label, "10° out");
        assert!(!main_card.rotatable);

        let sub_card = build_selection_card(&lay, &a, Some(3));
        assert!(sub_card.sub_facing_auto && sub_card.sub_facing_label.contains("auto"));
        assert!(sub_card.rotatable);

        assert_eq!(parse_toe_input("auto"), Some(None));
        assert_eq!(parse_toe_input("straight"), Some(Some(0.0)));
        assert_eq!(parse_toe_input("15°"), Some(Some(15.0)));
        assert_eq!(parse_toe_input("10 out"), Some(Some(-10.0)));
        assert_eq!(parse_toe_input("-45"), Some(Some(TOE_MIN_DEG)));
        assert_eq!(parse_toe_input("90"), Some(Some(TOE_MAX_DEG)));
        assert_eq!(parse_toe_input("abc"), None);
    }

    #[test]
    fn speaker_tilt_bookshelf_vs_tower_ui_contract_and_kind_switch() {
        use sph_core::planner::{
            SpeakerKind, BOOKSHELF_TILT_MAX_DEG, BOOKSHELF_TILT_MIN_DEG, TOWER_TILT_MAX_DEG, TOWER_TILT_MIN_DEG,
        };
        let mut lay = Layout::preset(RoomDims::new(4.5, 6.0, 2.6), LayoutPreset::StereoSub);
        lay.speakers[0].pos.z = 0.70;
        lay.speakers[1].pos.z = 0.70;
        lay.seat.z = 1.20;

        // Bookshelf card exposes ±20° range and auto-aims toward ears.
        let a = analyze(&lay);
        let book_card = build_selection_card(&lay, &a, Some(1));
        assert!(book_card.tilt_auto);
        assert_eq!(book_card.tilt_min, BOOKSHELF_TILT_MIN_DEG as f32);
        assert_eq!(book_card.tilt_max, BOOKSHELF_TILT_MAX_DEG as f32);
        assert!(book_card.tilt_label.contains("up (auto)"));
        assert!(book_card.detail.contains("Tilt:"));

        // Manual +18° on bookshelf works in full; switching to Tower clamps it to +10°.
        lay.speakers[0].tilt_deg = Some(18.0);
        let a = analyze(&lay);
        let book_card = build_selection_card(&lay, &a, Some(1));
        assert!(!book_card.tilt_auto && (book_card.tilt_deg - 18.0).abs() < 1e-3);
        assert_eq!(book_card.tilt_label, "18° up");

        lay.speakers[0].kind = SpeakerKind::Tower;
        let a = analyze(&lay);
        let tower_card = build_selection_card(&lay, &a, Some(1));
        assert_eq!(tower_card.tilt_min, TOWER_TILT_MIN_DEG as f32);
        assert_eq!(tower_card.tilt_max, TOWER_TILT_MAX_DEG as f32);
        assert!((tower_card.tilt_deg - TOWER_TILT_MAX_DEG as f32).abs() < 1e-3);
        assert_eq!(tower_card.tilt_label, "10° up");

        // Parsing respects type-specific range.
        let book_r = (BOOKSHELF_TILT_MIN_DEG, BOOKSHELF_TILT_MAX_DEG);
        let tower_r = (TOWER_TILT_MIN_DEG, TOWER_TILT_MAX_DEG);
        assert_eq!(parse_tilt_input("auto", book_r), Some(None));
        assert_eq!(parse_tilt_input("level", book_r), Some(Some(0.0)));
        assert_eq!(parse_tilt_input("16° up", book_r), Some(Some(16.0)));
        assert_eq!(parse_tilt_input("16° up", tower_r), Some(Some(TOWER_TILT_MAX_DEG)));
        assert_eq!(parse_tilt_input("12 down", book_r), Some(Some(-12.0)));
        assert_eq!(parse_tilt_input("12 down", tower_r), Some(Some(TOWER_TILT_MIN_DEG)));
        assert_eq!(parse_tilt_input("xyz", book_r), None);
    }
}
