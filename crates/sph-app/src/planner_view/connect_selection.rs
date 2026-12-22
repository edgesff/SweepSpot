//! UI callbacks for room shape/notches, presets, selection edits, pin, import/export, and arrange.

use super::*;

pub(super) fn connect_shape_and_selection(ui: &AppWindow, ctrl: &Rc<RefCell<Controller>>) {
    let p = ui.global::<Planner>();
    connect_shape_and_cutout_callbacks(&p, ctrl);
    connect_l_ext_callbacks(&p, ctrl);
    connect_selection_and_preset_callbacks(&p, ctrl);
    connect_io_and_arrange_callbacks(&p, ctrl);
    connect_rating_limits_callbacks(&p, ui);
}

fn connect_rating_limits_callbacks(p: &Planner<'_>, ui: &AppWindow) {
    let weak = ui.as_weak();
    p.on_rating_min_accepted(move |text| {
        if let Some(ui) = weak.upgrade() {
            ui.global::<crate::MeasureUi>().invoke_rating_min_accepted(text);
        }
    });
    let weak = ui.as_weak();
    p.on_rating_max_accepted(move |text| {
        if let Some(ui) = weak.upgrade() {
            ui.global::<crate::MeasureUi>().invoke_rating_max_accepted(text);
        }
    });
    let weak = ui.as_weak();
    p.on_rating_limits_reset(move || {
        if let Some(ui) = weak.upgrade() {
            ui.global::<crate::MeasureUi>().invoke_reset_rating_limits();
        }
    });
}

fn connect_shape_and_cutout_callbacks(p: &Planner<'_>, ctrl: &Rc<RefCell<Controller>>) {
    // ---- shape-changed (Rect / L-Shape / U-Shape, corner/side, cutout dims) ----
    {
        let weak = Rc::downgrade(ctrl);
        p.on_shape_changed(move |kind, orient, cw_text, cl_text| {
            let Some(ctrl) = weak.upgrade() else { return };
            let cur = {
                let mut c = ctrl.borrow_mut();
                if kind == 2 {
                    c.active_notch_wall = SlopeWall::from_index(orient.clamp(0, 3) as usize);
                }
                c.layout.room
            };
            commit_room(&ctrl, apply_shape_edit(cur, kind, orient, cw_text.as_str(), cl_text.as_str()));
        });
    }

    // ---- notch-wall-selected (switch inspected wall in multi-notch U-shape panel) ----
    {
        let weak = Rc::downgrade(ctrl);
        p.on_notch_wall_selected(move |i| {
            let Some(ctrl) = weak.upgrade() else { return };
            let wall = SlopeWall::from_index(i.clamp(0, 3) as usize);
            let (ui, patch) = {
                let mut c = ctrl.borrow_mut();
                c.active_notch_wall = wall;
                let mut patch = UiPatch::empty();
                patch.room = Some((c.layout.room, c.active_notch_wall, c.active_bay_wall, c.l_ext_mode));
                (c.ui.upgrade(), patch)
            };
            if let Some(ui) = ui {
                patch.apply(&ui);
            }
        });
    }

    // ---- notch-wall-toggled (enable/disable a wall's notch independently) ----
    {
        let weak = Rc::downgrade(ctrl);
        p.on_notch_wall_toggled(move |i, on| {
            let Some(ctrl) = weak.upgrade() else { return };
            let wall = SlopeWall::from_index(i.clamp(0, 3) as usize);
            let cur = {
                let mut c = ctrl.borrow_mut();
                c.active_notch_wall = wall;
                c.layout.room
            };
            commit_room(&ctrl, apply_notch_wall_toggle(cur, wall, on));
        });
    }

    // ---- notch-offset-entered (signed along-wall offset of active notch) ----
    {
        let weak = Rc::downgrade(ctrl);
        p.on_notch_offset_entered(move |text| {
            let Some(ctrl) = weak.upgrade() else { return };
            let (cur, wall) = {
                let c = ctrl.borrow();
                (c.layout.room, c.active_notch_wall)
            };
            commit_room(&ctrl, apply_notch_offset_edit(cur, wall, text.as_str()));
        });
    }

    // ---- cutout-resized (live drag of L inner corner or U notch edges/offset) ----
    {
        let weak = Rc::downgrade(ctrl);
        p.on_cutout_resized(move |cw, cl, offset| {
            let Some(ctrl) = weak.upgrade() else { return };
            let (ui, patch) = {
                let mut c = ctrl.borrow_mut();
                let Some(next_room) =
                    apply_cutout_resize_on(c.layout.room, c.active_notch_wall, cw as f64, cl as f64, offset as f64)
                else {
                    return;
                };
                if next_room == c.layout.room {
                    return;
                }
                let opt_stopped = c.cancel_optimize();
                c.stop_move_animation();
                c.ghost_timer.stop();
                if c.resize_start_layout.is_none() {
                    c.resize_start_layout = Some(c.layout.clone());
                    c.ghost_curve = c.current_curve.clone();
                }
                c.banner_tip = None;
                c.layout.room = next_room;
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

    // ---- cutout-resize-done ----
    {
        let weak = Rc::downgrade(ctrl);
        p.on_cutout_resize_done(move || {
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
}

fn connect_selection_and_preset_callbacks(p: &Planner<'_>, ctrl: &Rc<RefCell<Controller>>) {
    // ---- layout-preset ----
    {
        let weak = Rc::downgrade(ctrl);
        p.on_layout_preset(move |index| {
            let Some(&preset) = index.try_into().ok().and_then(|i: usize| LAYOUT_PRESETS.get(i)) else {
                return;
            };
            let Some(ctrl) = weak.upgrade() else { return };
            finish_move(&ctrl);
            let (ui, patch) = {
                let mut c = ctrl.borrow_mut();
                // Only the speakers change; the layout already in use changes nothing.
                let next = c.layout.with_speaker_preset(preset);
                if next == c.layout {
                    return;
                }
                let opt_stopped = c.cancel_optimize();
                c.stop_move_animation();
                c.banner_tip = None;
                c.ghost_curve.clear();
                let prev = std::mem::replace(&mut c.layout, next);
                // Speakers and objects move to new item indices when the speaker count changes;
                // keep the same things selected and their axis locks intact.
                let map = item_map_after_speaker_switch(&prev, &c.layout);
                c.axis_locks = c
                    .axis_locks
                    .drain()
                    .filter_map(|(old, lock)| map.get(old).copied().flatten().map(|new_idx| (new_idx, lock)))
                    .collect();
                c.selection.remap(&map);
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

    // ---- multi-select actions & keyboard shortcuts ----
    {
        let weak = Rc::downgrade(ctrl);
        p.on_center_selected(move |axis| {
            let Some(ctrl) = weak.upgrade() else { return };
            commit_edit(&ctrl, None, move |c| group_actions::center_selected(c, axis));
        });
    }
    {
        let weak = Rc::downgrade(ctrl);
        p.on_rotate_selected(move || {
            let Some(ctrl) = weak.upgrade() else { return };
            commit_edit(&ctrl, None, group_actions::rotate_selected);
        });
    }
    {
        let weak = Rc::downgrade(ctrl);
        p.on_toggle_disable_selected(move || {
            let Some(ctrl) = weak.upgrade() else { return };
            commit_edit(&ctrl, None, selection_actions::toggle_disable_selected);
        });
    }
    {
        let weak = Rc::downgrade(ctrl);
        p.on_toggle_axis_lock(move |axis| {
            let Some(ctrl) = weak.upgrade() else { return };
            selection_actions::refresh_selection_only(&ctrl, false, move |c| {
                let ids: Vec<usize> = c.selection.items().to_vec();
                if ids.is_empty() {
                    return;
                }
                let next_val = ids.iter().any(|&idx| {
                    let (lx, ly) = item_locks(&c.axis_locks, idx);
                    if axis == 0 {
                        !lx
                    } else {
                        !ly
                    }
                });
                for idx in ids {
                    let entry = c.axis_locks.entry(idx).or_insert((false, false));
                    if axis == 0 {
                        entry.0 = next_val;
                    } else {
                        entry.1 = next_val;
                    }
                    if !entry.0 && !entry.1 {
                        c.axis_locks.remove(&idx);
                    }
                }
            });
        });
    }
    {
        let weak = Rc::downgrade(ctrl);
        p.on_nudge_selected(move |dx, dy| {
            if !dx.is_finite() || !dy.is_finite() {
                return;
            }
            let Some(ctrl) = weak.upgrade() else { return };
            commit_edit(&ctrl, None, move |c| selection_actions::nudge_selection(c, dx as f64, dy as f64));
        });
    }
}

fn connect_io_and_arrange_callbacks(p: &Planner<'_>, ctrl: &Rc<RefCell<Controller>>) {
    // ---- bass-shelf-changed (user preference curve changed inside Room planner) ----
    {
        let weak = Rc::downgrade(ctrl);
        p.on_bass_shelf_changed(move |shelf_db| {
            let shelf = shelf_db.clamp(0, 10);
            let Some(ctrl) = weak.upgrade() else { return };
            finish_move(&ctrl);
            let (ui, patch, need_hm) = {
                let mut c = ctrl.borrow_mut();
                if (c.layout.bass_shelf_db - shelf as f64).abs() < 1e-6 {
                    return;
                }
                let opt_stopped = c.cancel_optimize();
                c.layout.bass_shelf_db = shelf as f64;
                c.run_analyze();
                let mut patch = UiPatch::empty();
                patch.analysis = Some(prepare_analysis_patch(&c));
                let (guides, markers) = prepare_guides_and_markers(&mut c);
                patch.guides = Some(guides);
                patch.markers = Some(markers);
                if opt_stopped {
                    patch.optimizing = Some(false);
                }
                let need_hm = c.map_mode == 0 || c.map_mode == 1;
                (c.ui.upgrade(), patch, need_hm)
            };
            if let Some(ui) = ui {
                patch.apply(&ui);
                // Keep Settings + Measure mode in sync with the updated preference curve.
                if ui.get_bass_shelf_index() != shelf {
                    ui.set_bass_shelf_index(shelf);
                    ui.global::<crate::MeasureUi>().invoke_view_changed();
                }
            }
            if need_hm {
                request_heatmap(&ctrl, false, true);
            }
            schedule_save(&ctrl);
        });
    }

    // ---- pin-toggled (Auto-place leaves pinned things where they are) ----
    {
        let weak = Rc::downgrade(ctrl);
        p.on_pin_toggled(move || {
            let Some(ctrl) = weak.upgrade() else { return };
            commit_edit(&ctrl, None, group_actions::toggle_pin_selected);
        });
    }

    // ---- export-layout / import-layout ----
    {
        let weak = Rc::downgrade(ctrl);
        p.on_export_layout(move || {
            let Some(ctrl) = weak.upgrade() else { return };
            let Some(ui) = ctrl.borrow().ui.upgrade() else { return };
            let weak_ctrl = Rc::downgrade(&ctrl);
            crate::file_dialog::save_file(
                &ui,
                |d| {
                    d.set_title("Export the room layout")
                        .set_file_name(format!("room-layout.{LAYOUT_FILE_EXT}"))
                        .add_filter("Room layout", &[LAYOUT_FILE_EXT])
                },
                move |_ui, path| {
                    let Some(ctrl) = weak_ctrl.upgrade() else { return };
                    let path = crate::file_dialog::ensure_extension(path, LAYOUT_FILE_EXT);
                    let layout = ctrl.borrow().layout.clone();
                    let tip = match LayoutFile::new(layout).save(&path) {
                        Ok(()) => PlannerTip {
                            kind: 1,
                            text: format!("Room layout exported to {}.", path.display()).into(),
                            detail: "".into(),
                            lab_id: -1,
                        },
                        Err(e) => PlannerTip {
                            kind: 2,
                            text: format!("Could not export the room layout: {e}").into(),
                            detail: "".into(),
                            lab_id: -1,
                        },
                    };
                    show_banner(&ctrl, tip);
                },
            );
        });
    }
    {
        let weak = Rc::downgrade(ctrl);
        p.on_import_layout(move || {
            let Some(ctrl) = weak.upgrade() else { return };
            let Some(ui) = ctrl.borrow().ui.upgrade() else { return };
            let weak_ctrl = Rc::downgrade(&ctrl);
            crate::file_dialog::pick_file(
                &ui,
                |d| {
                    d.set_title("Import a room layout")
                        .add_filter("Room layout", &[LAYOUT_FILE_EXT, "json"])
                        .add_filter("All files", &["*"])
                },
                move |_ui, path| {
                    let Some(ctrl) = weak_ctrl.upgrade() else { return };
                    match LayoutFile::load(&path) {
                        Ok(imported) => {
                            let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                            let tip = PlannerTip {
                                kind: 1,
                                text: format!("Imported {name}: {}.", room_summary(imported.room)).into(),
                                detail: "".into(),
                                lab_id: -1,
                            };
                            confirm::request_import(&ctrl, imported, &name, tip);
                        }
                        Err(e) => show_banner(
                            &ctrl,
                            PlannerTip {
                                kind: 2,
                                text: format!("Could not import that file: {e}").into(),
                                detail: "".into(),
                                lab_id: -1,
                            },
                        ),
                    }
                },
            );
        });
    }

    // ---- arrange (aim at a wall or corner) ----
    {
        let weak = Rc::downgrade(ctrl);
        p.on_arrange(move |index| {
            let Some(&anchor) = index.try_into().ok().and_then(|i: usize| Anchor::ALL.get(i)) else {
                return;
            };
            let Some(ctrl) = weak.upgrade() else { return };
            let (ui, opt_patch, target) = {
                let mut c = ctrl.borrow_mut();
                let opt_stopped = c.cancel_optimize();
                c.banner_tip = None;
                // From where a move still shown is going (the new move starts there).
                c.stop_move_animation();
                let target = c.layout.arrange(anchor);
                let mut patch = UiPatch::empty();
                if opt_stopped {
                    patch.optimizing = Some(false);
                }
                (c.ui.upgrade(), patch, target)
            };
            if let Some(ui) = ui {
                opt_patch.apply(&ui);
            }
            let what = match anchor.wall() {
                Some(_) => format!("Speakers set up along the {}, the seat facing them.", anchor.name()),
                None => format!("Speakers set up across the {} at 45°, the seat on its diagonal.", anchor.name()),
            };
            let tip = PlannerTip {
                kind: 1,
                text: what.into(),
                detail: "Auto-place can fine-tune the positions from here.".into(),
                lab_id: -1,
            };
            start_move_animation(&ctrl, target, AUTO_PLACE_ANIM_MS, Some(tip));
        });
    }
}
