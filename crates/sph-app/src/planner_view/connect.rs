//! UI callbacks for item interaction, objects, panels, room resize, and ceiling edits.

use super::*;

pub(super) fn connect_callbacks(ui: &AppWindow, ctrl: &Rc<RefCell<Controller>>) {
    let p = ui.global::<Planner>();
    connect_canvas_drag_callbacks(&p, ctrl);
    connect_canvas_edit_callbacks(&p, ctrl);
    connect_room_resize_callbacks(&p, ctrl);
    connect_ceiling_callbacks(&p, ctrl);
    connect_shape_and_selection(ui, ctrl);
    connect_maps_and_actions(ui, ctrl);
}

fn connect_canvas_drag_callbacks(p: &Planner<'_>, ctrl: &Rc<RefCell<Controller>>) {
    // ---- item-pressed ----
    {
        let weak = Rc::downgrade(ctrl);
        p.on_item_pressed(move |index| {
            let Some(ctrl) = weak.upgrade() else { return };
            finish_move(&ctrl);
            let (ui, patch, need_heatmap) = {
                let mut c = ctrl.borrow_mut();
                if index < 0 || index as usize >= item_count(&c.layout) {
                    return;
                }
                let idx = index as usize;
                let prev_kind = c.current_map_kind();
                let opt_stopped = c.cancel_optimize();
                c.stop_move_animation();
                c.drag_analyze_timer.stop();
                c.selection.press_item(idx);
                c.dragging = None;
                c.drag_start_layout = Some(c.layout.clone());
                let new_kind = c.current_map_kind();

                let mut patch = UiPatch::empty();
                patch.items_update = Some(prepare_items_update(&mut c));
                patch.orientation = Some(orientation_of(&c.layout));
                patch.selected = Some(index);
                patch.selection_card = Some(build_selection_card_with_locks(
                    &c.layout,
                    &c.analysis,
                    c.selection.primary(),
                    c.mirror_lock,
                    &c.axis_locks,
                ));
                patch.cards_update = Some(selection::prepare_cards_update(&mut c));
                patch.sub_panel =
                    Some(sub_controls::build_sub_panel(&c.layout, &c.analysis, c.selection.primary(), |i| {
                        c.selection.contains(i)
                    }));
                let (guides, markers) = prepare_guides_and_markers(&mut c);
                patch.guides = Some(guides);
                patch.markers = Some(markers);
                if opt_stopped {
                    patch.optimizing = Some(false);
                }
                let need_hm = c.map_mode == 1 && new_kind != prev_kind;
                (c.ui.upgrade(), patch, need_hm)
            };
            if let Some(ui) = ui {
                patch.apply(&ui);
            }
            if need_heatmap {
                request_heatmap(&ctrl, false, true);
            }
        });
    }

    // ---- item-moved ----
    {
        let weak = Rc::downgrade(ctrl);
        p.on_item_moved(move |index, x, y| {
            if !x.is_finite() || !y.is_finite() {
                return;
            }
            let Some(ctrl) = weak.upgrade() else { return };
            let (ui, patch, need_drag_hm, schedule_trailing) = {
                let mut c = ctrl.borrow_mut();
                if index < 0 || index as usize >= item_count(&c.layout) {
                    return;
                }
                let idx = index as usize;
                let opt_stopped = c.cancel_optimize();
                c.stop_move_animation();
                c.ghost_timer.stop();
                let first_move = c.dragging != Some(idx);
                if first_move {
                    c.dragging = Some(idx);
                    c.selection.press_item(idx);
                    if c.drag_start_layout.is_none() {
                        c.drag_start_layout = Some(c.layout.clone());
                    }
                    c.ghost_curve = c.current_curve.clone();
                }
                c.banner_tip = None;
                let before_seat = c.layout.seat;
                let before_sp: Vec<_> = c.layout.speakers.iter().map(|s| s.pos).collect();
                if c.selection.items().len() > 1 && c.selection.contains(idx) {
                    group_tools::move_dragged(&mut c, idx, x as f64, y as f64);
                } else {
                    let mirror = c.mirror_lock;
                    let locks = c.distance_locks();
                    apply_item_move_with_locks(&mut c.layout, idx, x as f64, y as f64, mirror, locks);
                }

                let do_analyze = first_move || c.last_drag_analyze.elapsed() >= Duration::from_millis(DRAG_ANALYZE_MS);
                let mut patch = UiPatch::empty();
                patch.items_update = Some(prepare_items_update(&mut c));
                patch.orientation = Some(orientation_of(&c.layout));
                patch.selected = Some(index);
                patch.ghost_curve = Some(c.ghost_curve.clone());
                if opt_stopped {
                    patch.optimizing = Some(false);
                }
                let ui = c.ui.upgrade();
                if do_analyze {
                    c.drag_analyze_timer.stop();
                    drag::fill_drag_analysis_patch(&mut c, ui.as_ref(), &mut patch);
                }
                let need_hm = group_tools::drag_needs_heatmap(&c, idx)
                    || c.current_map_kind().is_some_and(|k| {
                        (c.layout.seat != before_seat && heatmap_depends_on_item(k, 0, &c.layout))
                            || c.layout.speakers.iter().zip(&before_sp).enumerate().any(|(sp_i, (sp, &p0))| {
                                sp.pos != p0 && heatmap_depends_on_item(k, 1 + sp_i, &c.layout)
                            })
                    });
                (ui, patch, need_hm, !do_analyze)
            };
            if let Some(ui) = ui {
                patch.apply(&ui);
            }
            if schedule_trailing {
                drag::schedule_trailing_analyze(&ctrl);
            }
            if need_drag_hm {
                request_heatmap(&ctrl, true, false);
            }
        });
    }

    // ---- drag-place (where a dragged item goes for the place it is drawn at) ----
    {
        let weak = Rc::downgrade(ctrl);
        p.on_drag_place(move |index, x, y| {
            let keep = PlannerPoint { x, y };
            let Some(ctrl) = weak.upgrade() else { return keep };
            let Ok(c) = ctrl.try_borrow() else { return keep };
            if index < 0 || !x.is_finite() || !y.is_finite() {
                return keep;
            }
            let (x, y) = drag_place_for_drawn(&c.layout, index as usize, x as f64, y as f64);
            PlannerPoint { x: x as f32, y: y as f32 }
        });
    }

    // ---- item-released ----
    {
        let weak = Rc::downgrade(ctrl);
        p.on_item_released(move |index, x, y| {
            let Some(ctrl) = weak.upgrade() else { return };
            drag::finish(&ctrl, index, x, y);
        });
    }

    // ---- background-clicked ----
    {
        let weak = Rc::downgrade(ctrl);
        p.on_background_clicked(move || {
            let Some(ctrl) = weak.upgrade() else { return };
            let (ui, patch, need_hm) = {
                let mut c = ctrl.borrow_mut();
                c.drag_analyze_timer.stop();
                c.dragging = None;
                c.drag_start_layout = None;
                if c.selection.is_empty() {
                    return;
                }
                let prev_kind = c.current_map_kind();
                c.selection.clear();
                let new_kind = c.current_map_kind();
                let mut patch = UiPatch::empty();
                patch.items_update = Some(prepare_items_update(&mut c));
                patch.orientation = Some(orientation_of(&c.layout));
                patch.selected = Some(-1);
                patch.selection_card = Some(SelectionCard::default());
                patch.cards_update = Some(selection::prepare_cards_update(&mut c));
                patch.sub_panel = Some(sub_controls::build_sub_panel(&c.layout, &c.analysis, None, |_| false));
                let (guides, markers) = prepare_guides_and_markers(&mut c);
                patch.guides = Some(guides);
                patch.markers = Some(markers);
                let need_hm = c.map_mode == 1 && new_kind != prev_kind;
                (c.ui.upgrade(), patch, need_hm)
            };
            if let Some(ui) = ui {
                patch.apply(&ui);
            }
            if need_hm {
                request_heatmap(&ctrl, false, true);
            }
        });
    }
}

fn connect_canvas_edit_callbacks(p: &Planner<'_>, ctrl: &Rc<RefCell<Controller>>) {
    // ---- marker-clicked ----
    {
        let weak = Rc::downgrade(ctrl);
        p.on_marker_clicked(move |index| {
            let Some(ctrl) = weak.upgrade() else { return };
            let clicked: Option<usize> = index.try_into().ok();
            let mut action = clicked.and_then(|i| ctrl.borrow().marker_actions.get(i).copied());
            let on_reflection =
                matches!(action, Some(MarkerAction::TogglePanel { .. } | MarkerAction::ToggleCeilingPanel(_)));
            if on_reflection && ctrl.borrow().move_anim.is_some() {
                // Where the reflection is at the end of the move that is still shown, if it is there.
                finish_move(&ctrl);
                action =
                    action.and_then(|was| ctrl.borrow().marker_actions.iter().find(|m| m.is_same_as(&was)).copied());
            }
            let (ui, opt_patch, target) = {
                let mut c = ctrl.borrow_mut();
                if let Some(MarkerAction::TogglePanel { wall, coord, panel, through, x, y, z, .. }) = action {
                    // While the room's modes are being solved, the markers belong to an earlier room.
                    if c.modes_pending {
                        return;
                    }
                    drop(c);
                    item_ops::toggle_reflection_panel(&ctrl, wall, coord, (panel, through), x, y, z);
                    return;
                }
                if let Some(MarkerAction::ToggleCeilingPanel(r)) = action {
                    if c.modes_pending {
                        return;
                    }
                    drop(c);
                    item_ops::toggle_ceiling_reflection_panel(&ctrl, r);
                    return;
                }
                let Some(MarkerAction::MoveItem { item_idx, x, y }) = action else { return };
                let opt_stopped = c.cancel_optimize();
                c.banner_tip = None;
                // From where a move still shown is going (the new move starts there).
                c.stop_move_animation();
                let mut target = c.layout.clone();
                apply_item_move_with_locks(&mut target, item_idx, x, y, c.mirror_lock, c.distance_locks());
                let mut patch = UiPatch::empty();
                if opt_stopped {
                    patch.optimizing = Some(false);
                }
                (c.ui.upgrade(), patch, target)
            };
            if let Some(ui) = ui {
                opt_patch.apply(&ui);
            }
            start_move_animation(&ctrl, target, MARKER_ANIM_MS, None);
        });
    }

    // ---- remove-selected ----
    {
        let weak = Rc::downgrade(ctrl);
        p.on_remove_selected(move || {
            let Some(ctrl) = weak.upgrade() else { return };
            let indices = ctrl.borrow().selection.items().to_vec();
            selection_actions::remove_items_in_order(&ctrl, indices);
        });
    }

    // ---- add-item ----
    {
        let weak = Rc::downgrade(ctrl);
        p.on_add_item(move |kind| {
            let Some(ctrl) = weak.upgrade() else { return };
            let (ui, patch) = {
                let mut c = ctrl.borrow_mut();
                let opt_stopped = c.cancel_optimize();
                c.stop_move_animation();
                c.banner_tip = None;
                c.ghost_curve.clear();
                let role = if kind == 1 { Role::Sub } else { pick_next_main_role(&c.layout.speakers) };
                let prev = c.layout.clone();
                let pos = c.layout.spot_for_new(role);
                let new_sp_item = 1 + c.layout.speakers.len();
                c.layout.speakers.push(PlannedSpeaker::new(role, pos));
                shift_axis_locks_inserted(&mut c.axis_locks, new_sp_item);
                c.selection.on_item_inserted(new_sp_item);
                c.layout.clamp_into_room();
                c.selection.select_single(new_sp_item);
                c.push_undo_step(prev);
                c.run_analyze();
                let mut patch = prepare_full_patch(&mut c, false);
                if opt_stopped {
                    patch.optimizing = Some(false);
                }
                (c.ui.upgrade(), patch)
            };
            if let Some(ui) = ui {
                patch.apply(&ui);
            }
            request_heatmap(&ctrl, false, true);
            schedule_save(&ctrl);
        });
    }

    // ---- add-object ----
    {
        let weak = Rc::downgrade(ctrl);
        p.on_add_object(move |kind| {
            let Some(&kind) = usize::try_from(kind).ok().and_then(|i| ObjectKind::ALL.get(i)) else { return };
            let Some(ctrl) = weak.upgrade() else { return };
            commit_edit(&ctrl, None, move |c| {
                let object = c.layout.new_object(kind);
                c.layout.objects.push(object);
                let idx = object_item(&c.layout, c.layout.objects.len() - 1);
                c.selection.select_single(idx);
                true
            });
        });
    }

    // ---- add-ceiling-panel ----
    {
        let weak = Rc::downgrade(ctrl);
        p.on_add_ceiling_panel(move || {
            let Some(ctrl) = weak.upgrade() else { return };
            commit_edit(&ctrl, None, item_ops::add_ceiling_panel);
        });
    }

    // ---- floor-item-under (what a click on a selected ceiling panel reaches) ----
    {
        let weak = Rc::downgrade(ctrl);
        p.on_floor_item_under(move |x, y, tol| {
            let Some(ctrl) = weak.upgrade() else { return -1 };
            let Ok(c) = ctrl.try_borrow() else { return -1 };
            item_ops::floor_object_under(&c.layout, x as f64, y as f64, tol as f64).map_or(-1, |i| i as i32)
        });
    }

    // ---- panel-clicked (take a panel away) ----
    {
        let weak = Rc::downgrade(ctrl);
        p.on_panel_clicked(move |index| {
            let Some(ctrl) = weak.upgrade() else { return };
            commit_edit(&ctrl, None, move |c| match usize::try_from(index) {
                Ok(i) if i < c.layout.panels.len() => {
                    c.layout.panels.remove(i);
                    true
                }
                _ => false,
            });
        });
    }
}

fn connect_room_resize_callbacks(p: &Planner<'_>, ctrl: &Rc<RefCell<Controller>>) {
    // ---- room-resized ----
    {
        let weak = Rc::downgrade(ctrl);
        p.on_room_resized(move |w, l| {
            if !w.is_finite() || !l.is_finite() {
                return;
            }
            let Some(ctrl) = weak.upgrade() else { return };
            let (ui, patch) = {
                let mut c = ctrl.borrow_mut();
                let opt_stopped = c.cancel_optimize();
                c.stop_move_animation();
                c.ghost_timer.stop();
                if c.resize_start_layout.is_none() {
                    c.resize_start_layout = Some(c.layout.clone());
                    c.ghost_curve = c.current_curve.clone();
                }
                c.banner_tip = None;
                let start = c.resize_start_layout.as_ref().map_or(c.layout.room, |s| s.room);
                if let Some(room) = resized_room(c.layout.room, start, w as f64, l as f64) {
                    c.layout.room = room;
                }
                c.layout.clamp_into_room();
                let mut patch = prepare_resize_preview_patch(&mut c);
                if opt_stopped {
                    patch.optimizing = Some(false);
                }
                (c.ui.upgrade(), patch)
            };
            if let Some(ui) = ui {
                patch.apply(&ui);
            }
        });
    }

    // ---- room-resize-done ----
    {
        let weak = Rc::downgrade(ctrl);
        p.on_room_resize_done(move || {
            let Some(ctrl) = weak.upgrade() else { return };
            let (ui, patch, changed) = {
                let mut c = ctrl.borrow_mut();
                let start = c.resize_start_layout.take();
                let changed = start.as_ref().is_some_and(|s| *s != c.layout);
                let patch = if let Some(prev) = start {
                    if changed {
                        c.push_undo_step(prev);
                        c.run_analyze();
                        prepare_full_patch(&mut c, true)
                    } else {
                        let mut p = UiPatch::empty();
                        p.history = Some((c.undo.can_undo(), c.undo.can_redo()));
                        p
                    }
                } else {
                    UiPatch::empty()
                };
                (c.ui.upgrade(), patch, changed)
            };
            if let Some(ui) = ui {
                patch.apply(&ui);
            }
            if changed {
                request_heatmap(&ctrl, false, true);
                schedule_save(&ctrl);
            }
            schedule_ghost_clear(&ctrl, GHOST_CLEAR_MS);
        });
    }

    // ---- room-dims-entered ----
    {
        let weak = Rc::downgrade(ctrl);
        p.on_room_dims_entered(move |w, l, h| {
            let Some(ctrl) = weak.upgrade() else { return };
            let parsed = parse_room_dims(w.as_str(), l.as_str(), h.as_str(), ctrl.borrow().layout.room);
            let (ui, patch, changed) = {
                let mut c = ctrl.borrow_mut();
                match parsed {
                    None => {
                        // Restore valid room dims to the UI if input was invalid.
                        let mut patch = UiPatch::empty();
                        patch.room = Some((c.layout.room, c.active_notch_wall, c.active_bay_wall, c.l_ext_mode));
                        (c.ui.upgrade(), patch, false)
                    }
                    Some(dims)
                        if (dims.width - c.layout.room.width).abs() < 1e-4
                            && (dims.length - c.layout.room.length).abs() < 1e-4
                            && (dims.height - c.layout.room.height).abs() < 1e-4
                            && dims.ceiling == c.layout.room.ceiling
                            && dims.footprint == c.layout.room.footprint =>
                    {
                        let mut patch = UiPatch::empty();
                        patch.room = Some((c.layout.room, c.active_notch_wall, c.active_bay_wall, c.l_ext_mode));
                        (c.ui.upgrade(), patch, false)
                    }
                    Some(dims) => {
                        let opt_stopped = c.cancel_optimize();
                        c.stop_move_animation();
                        c.banner_tip = None;
                        c.ghost_curve.clear();
                        let prev = c.layout.clone();
                        c.layout.room = dims;
                        c.layout.clamp_into_room();
                        c.push_undo_step(prev);
                        c.run_analyze();
                        let mut patch = prepare_full_patch(&mut c, true);
                        if opt_stopped {
                            patch.optimizing = Some(false);
                        }
                        (c.ui.upgrade(), patch, true)
                    }
                }
            };
            if let Some(ui) = ui {
                patch.apply(&ui);
            }
            if changed {
                request_heatmap(&ctrl, false, true);
                schedule_save(&ctrl);
            }
        });
    }
}

fn connect_ceiling_callbacks(p: &Planner<'_>, ctrl: &Rc<RefCell<Controller>>) {
    // ---- floor-covering-chosen ----
    {
        let weak = Rc::downgrade(ctrl);
        p.on_floor_covering_chosen(move |index| {
            let Some(ctrl) = weak.upgrade() else { return };
            commit_edit(&ctrl, None, move |c| item_ops::apply_floor_covering(c, index));
        });
    }

    // ---- ceiling-changed ----
    {
        let weak = Rc::downgrade(ctrl);
        p.on_ceiling_changed(move |kind, dir, high_text| {
            let Some(ctrl) = weak.upgrade() else { return };
            let cur = ctrl.borrow().layout.room;
            let parsed = apply_ceiling_edit(cur, kind, dir, high_text.as_str());
            let (ui, patch, changed) = {
                let mut c = ctrl.borrow_mut();
                match parsed {
                    None => {
                        let mut patch = UiPatch::empty();
                        patch.room = Some((c.layout.room, c.active_notch_wall, c.active_bay_wall, c.l_ext_mode));
                        (c.ui.upgrade(), patch, false)
                    }
                    Some(dims) if dims == c.layout.room => {
                        let mut patch = UiPatch::empty();
                        patch.room = Some((c.layout.room, c.active_notch_wall, c.active_bay_wall, c.l_ext_mode));
                        (c.ui.upgrade(), patch, false)
                    }
                    Some(dims) => {
                        let opt_stopped = c.cancel_optimize();
                        c.stop_move_animation();
                        c.banner_tip = None;
                        c.ghost_curve.clear();
                        let prev = c.layout.clone();
                        c.layout.room = dims;
                        c.layout.clamp_into_room();
                        c.push_undo_step(prev);
                        c.run_analyze();
                        let mut patch = prepare_full_patch(&mut c, true);
                        if opt_stopped {
                            patch.optimizing = Some(false);
                        }
                        (c.ui.upgrade(), patch, true)
                    }
                }
            };
            if let Some(ui) = ui {
                patch.apply(&ui);
            }
            if changed {
                request_heatmap(&ctrl, false, true);
                schedule_save(&ctrl);
            }
        });
    }

    // ---- ceiling-angle-entered ----
    {
        let weak = Rc::downgrade(ctrl);
        p.on_ceiling_angle_entered(move |angle_text| {
            let Some(ctrl) = weak.upgrade() else { return };
            let cur = ctrl.borrow().layout.room;
            let parsed = parse_angle_deg(angle_text.as_str()).and_then(|deg| cur.with_slope_angle_deg(deg, 40.0));
            let (ui, patch, changed) = {
                let mut c = ctrl.borrow_mut();
                match parsed {
                    None => {
                        let mut patch = UiPatch::empty();
                        patch.room = Some((c.layout.room, c.active_notch_wall, c.active_bay_wall, c.l_ext_mode));
                        (c.ui.upgrade(), patch, false)
                    }
                    Some(dims) if dims == c.layout.room => {
                        let mut patch = UiPatch::empty();
                        patch.room = Some((c.layout.room, c.active_notch_wall, c.active_bay_wall, c.l_ext_mode));
                        (c.ui.upgrade(), patch, false)
                    }
                    Some(dims) => {
                        let opt_stopped = c.cancel_optimize();
                        c.stop_move_animation();
                        c.banner_tip = None;
                        c.ghost_curve.clear();
                        let prev = c.layout.clone();
                        c.layout.room = dims;
                        c.layout.clamp_into_room();
                        c.push_undo_step(prev);
                        c.run_analyze();
                        let mut patch = prepare_full_patch(&mut c, true);
                        if opt_stopped {
                            patch.optimizing = Some(false);
                        }
                        (c.ui.upgrade(), patch, true)
                    }
                }
            };
            if let Some(ui) = ui {
                patch.apply(&ui);
            }
            if changed {
                request_heatmap(&ctrl, false, true);
                schedule_save(&ctrl);
            }
        });
    }

    // ---- ceiling-run-entered (4-way Attic slope run) ----
    {
        let weak = Rc::downgrade(ctrl);
        p.on_ceiling_run_entered(move |run_text| {
            let Some(ctrl) = weak.upgrade() else { return };
            let cur = ctrl.borrow().layout.room;
            let (cur_run, _, _) = ceiling_run_state(cur);
            let (_, _, mw, ml) = main_frame(cur);
            let max_run = 0.5 * mw.min(ml);
            let parsed =
                parse_len(run_text.as_str(), cur_run, 0.05, max_run).and_then(|r| cur.with_double_gable_run(r));
            let (ui, patch, changed) = {
                let mut c = ctrl.borrow_mut();
                match parsed {
                    None => {
                        let mut patch = UiPatch::empty();
                        patch.room = Some((c.layout.room, c.active_notch_wall, c.active_bay_wall, c.l_ext_mode));
                        (c.ui.upgrade(), patch, false)
                    }
                    Some(dims) if dims == c.layout.room => {
                        let mut patch = UiPatch::empty();
                        patch.room = Some((c.layout.room, c.active_notch_wall, c.active_bay_wall, c.l_ext_mode));
                        (c.ui.upgrade(), patch, false)
                    }
                    Some(dims) => {
                        let opt_stopped = c.cancel_optimize();
                        c.stop_move_animation();
                        c.banner_tip = None;
                        c.ghost_curve.clear();
                        let prev = c.layout.clone();
                        c.layout.room = dims;
                        c.layout.clamp_into_room();
                        c.push_undo_step(prev);
                        c.run_analyze();
                        let mut patch = prepare_full_patch(&mut c, true);
                        if opt_stopped {
                            patch.optimizing = Some(false);
                        }
                        (c.ui.upgrade(), patch, true)
                    }
                }
            };
            if let Some(ui) = ui {
                patch.apply(&ui);
            }
            if changed {
                request_heatmap(&ctrl, false, true);
                schedule_save(&ctrl);
            }
        });
    }
}
