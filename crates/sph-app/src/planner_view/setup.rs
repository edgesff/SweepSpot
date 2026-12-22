//! Planner bootstrap, edit commit pipeline, unit refresh, and public layout accessors.

use super::*;

/// Wire the `Planner` global to the planner state and push the initial layout.
pub fn setup(ui: &AppWindow, rating_limits: sph_core::freq_limits::RatingFreqLimits) -> PlannerHandle {
    let (mut saved, unreadable) = SavedPlanner::load_at_startup();
    // Follow the app-wide user preference curve and rating frequency limits (from Settings).
    let shelf = ui.get_bass_shelf_index().clamp(0, 10);
    saved.layout.bass_shelf_db = shelf as f64;
    saved.layout.rating_limits = rating_limits.sanitized();
    let initial_analysis = analyze(&saved.layout);
    let initial_curve = curve_path(&initial_analysis.curve);
    let initial_locks = HashMap::new();
    let initial_sel = SelectionState::default();
    let initial_items = build_items_with_locks(&saved.layout, &initial_sel, &initial_locks);
    let items_model = Rc::new(VecModel::from(initial_items));
    let initial_cards =
        build_selected_cards(&saved.layout, &initial_analysis, &initial_sel, true, saved.mirror_lock, &initial_locks);
    let cards_model = Rc::new(VecModel::from(initial_cards));

    let initial_notch_wall = match saved.layout.room.footprint {
        Footprint::UShape { side, .. } => side,
        _ => SlopeWall::Back,
    };
    let initial_bay_wall = saved.layout.room.bay.map_or(SlopeWall::Back, |b| b.wall);
    let mut initial_last_bays = [None; 4];
    if let Some(b) = saved.last_bay {
        initial_last_bays[b.wall.index()] = Some(b);
    }

    let ctrl = Rc::new(RefCell::new(Controller {
        ui: ui.as_weak(),
        layout: saved.layout,
        analysis: initial_analysis,
        selection: initial_sel,
        axis_locks: initial_locks,
        map_mode: saved.map_mode,
        map_freq: saved.map_freq,
        wave_playing: false,
        mirror_lock: saved.mirror_lock,
        lr_distance_lock: saved.lr_distance_lock,
        head_distance_lock: saved.head_distance_lock,
        show_reflections: saved.show_reflections,
        show_ceiling: saved.show_ceiling,
        show_end_reflections: !saved.hide_end_reflections,
        show_intro: saved.show_intro,
        last_bay: saved.last_bay,
        auto_rules: saved.auto_rules,
        last_bays: initial_last_bays,
        active_notch_wall: initial_notch_wall,
        active_bay_wall: initial_bay_wall,
        l_ext_mode: false,
        canvas_ppm: 0.0,
        items_model: items_model.clone(),
        cards_model: cards_model.clone(),
        properties_show_all: false,
        panel_type_edit: None,
        marker_actions: Vec::new(),
        bass_view_mode: 0,
        current_curve: initial_curve,
        ghost_curve: String::new(),
        banner_tip: None,
        pending_confirm: None,
        dragging: None,
        drag_start_layout: None,
        sub_drag_start_layout: None,
        orient_drag_start_layout: None,
        resize_start_layout: None,
        undo: UndoStack::new(MAX_UNDO),
        heatmap_gen: 0,
        heatmap_running: false,
        heatmap_cancel: Arc::new(AtomicBool::new(false)),
        heatmap_pending: None,
        heatmap_asked: None,
        heatmap_for: None,
        cached_heatmap: None,
        cached_ramp: None,
        cached_wave: None,
        cached_is_coarse: false,
        last_drag_map_duration: Duration::ZERO,
        acoustics: None,
        acoustics_for: None,
        ac_running: false,
        ac_cancel: Arc::new(AtomicBool::new(false)),
        ac_pending: None,
        optimizing: false,
        opt_gen: 0,
        opt_cancel: Arc::new(AtomicBool::new(false)),
        modes_pending: false,
        modes_running: false,
        sim_dirty_while_hidden: false,
        move_anim: None,
        move_timer: Timer::default(),
        wave_start: Instant::now(),
        wave_timer: Timer::default(),
        save_timer: Timer::default(),
        save_dirty: false,
        ghost_timer: Timer::default(),
        freq_timer: Timer::default(),
        toast_timer: Timer::default(),
        last_drag_analyze: Instant::now() - Duration::from_secs(1),
        drag_analyze_timer: Timer::default(),
    }));

    ACTIVE.with(|slot| *slot.borrow_mut() = Rc::downgrade(&ctrl));

    // Push static preset lists and initial state before wiring callbacks.
    {
        let p = ui.global::<Planner>();
        let layout_presets: Vec<SharedString> = LAYOUT_PRESET_NAMES.iter().map(|s| (*s).into()).collect();
        p.set_layout_presets(ModelRc::new(VecModel::from(layout_presets)));
        let (names, tips) = item_ops::floor_covering_choices();
        p.set_floor_covering_names(ModelRc::new(VecModel::from(names)));
        p.set_floor_covering_tips(ModelRc::new(VecModel::from(tips)));
        p.set_length_unit(units::field_unit().into());
        push_unit_texts(ui);
        p.set_items(ModelRc::from(items_model));
        p.set_selected_cards(ModelRc::from(cards_model));
        p.set_properties_show_all(false);
        p.set_heatmap(empty_image());

        let (patch, mirror_lock, lr_lock, head_lock, show_reflections, show_ceiling, show_ends) = {
            let mut c = ctrl.borrow_mut();
            let mut patch = prepare_full_patch(&mut c, true);
            patch.items_update = None; // already set above
            patch.optimizing = Some(false);
            patch.sync_options = Some((
                c.layout.area as i32,
                c.layout.seat_style.index(),
                c.layout.eq.index(),
                liveliness_index(c.layout.rt60_s),
                c.layout.bass_shelf_db.round().clamp(0.0, 10.0) as i32,
            ));
            patch.sync_map = Some((c.map_mode, c.map_freq as f32));
            patch.sync_wave = Some(false);
            patch.sync_intro = Some(c.show_intro);
            (
                patch,
                c.mirror_lock,
                c.lr_distance_lock,
                c.head_distance_lock,
                c.show_reflections,
                c.show_ceiling,
                c.show_end_reflections,
            )
        };
        p.set_mirror_lock(mirror_lock);
        p.set_lr_distance_lock(lr_lock);
        p.set_head_distance_lock(head_lock);
        p.set_show_reflections(show_reflections);
        p.set_show_ceiling(show_ceiling);
        p.set_show_end_reflections(show_ends);
        p.set_bass_shelf_index(shelf);
        patch.apply(ui);
    }

    connect_callbacks(ui, &ctrl);
    spatial::connect(ui, &ctrl);
    plan_pan::connect(ui);
    selection_actions::connect_selection_callbacks(ui, &ctrl);
    mount_controls::register_callbacks(&ui.global::<Planner>(), &ctrl);
    bay::connect_bay_callbacks(ui, &ctrl);
    item_ops::connect_item_ops_callbacks(ui, &ctrl);
    panel_types::connect_panel_type_callbacks(ui, &ctrl);
    ceiling_tools::connect_ceiling_panel_callbacks(ui, &ctrl);
    group_tools::connect_group_callbacks(ui, &ctrl);
    confirm::connect_confirm_callbacks(ui, &ctrl);
    sub_controls::connect_sub_callbacks(ui, &ctrl);
    distance_ops::connect_distance_callbacks(ui, &ctrl);
    pill_layout::connect_pill_layout_callbacks(ui, &ctrl);
    auto_rules::connect(ui, &ctrl);
    speaker_edits::connect_speaker_and_name_callbacks(ui, &ctrl);
    ux_helpers::connect_ux_callbacks(ui, &ctrl);

    if let Some(note) = unreadable {
        confirm::show_message(&ctrl, "The saved room could not be read", note.message());
    }

    // Kick off the initial background heatmap and acoustics without blocking startup.
    if ctrl.borrow().map_mode != MAP_OFF {
        request_heatmap(&ctrl, false, true);
    } else {
        request_acoustics(&ctrl);
    }

    PlannerHandle { ctrl }
}

/// The layout's part of [`commit_edit`]: run `edit`, and when it changed the layout, keep
/// everything inside the room and record the layout as it was as one undo step. Returns whether
/// the layout changed.
pub(super) fn apply_edit(c: &mut Controller, edit: impl FnOnce(&mut Controller) -> bool) -> bool {
    let prev = c.layout.clone();
    let changed = edit(c) && c.layout != prev;
    if changed {
        c.layout.clamp_into_room();
        c.push_undo_step(prev);
    }
    changed
}

/// Apply an edit to the layout as one undo step: `edit` returns whether it changed anything.
/// Refreshes the whole view (room fields included), the map and the saved state.
pub(super) fn commit_edit(
    ctrl: &Rc<RefCell<Controller>>,
    banner: Option<PlannerTip>,
    edit: impl FnOnce(&mut Controller) -> bool,
) {
    let toast = banner.as_ref().map(|t| (t.kind, t.text.to_string()));
    finish_move(ctrl);
    let (ui, patch, changed) = {
        let mut c = ctrl.borrow_mut();
        let opt_stopped = c.cancel_optimize();
        c.sub_drag_start_layout = None;
        c.orient_drag_start_layout = None;
        let changed = apply_edit(&mut c, edit);
        if changed {
            c.run_analyze();
            c.ghost_curve.clear();
        }
        if banner.is_some() {
            c.banner_tip = banner;
        }
        let n = item_count(&c.layout);
        c.selection.clamp_to_count(n);
        // Always refresh: an edit that was rejected puts the fields back as they were.
        let mut patch = prepare_full_patch(&mut c, true);
        if changed {
            patch.sync_options = Some((
                c.layout.area as i32,
                c.layout.seat_style.index(),
                c.layout.eq.index(),
                liveliness_index(c.layout.rt60_s),
                c.layout.bass_shelf_db.round().clamp(0.0, 10.0) as i32,
            ));
        }
        if opt_stopped {
            patch.optimizing = Some(false);
        }
        (c.ui.upgrade(), patch, changed)
    };
    if let Some(ui) = ui {
        patch.apply(&ui);
    }
    if changed {
        // An edit that no map reads (the floor covering for the bass maps) keeps the map that is
        // shown or on its way.
        if ctrl.borrow().map_is_current() {
            request_acoustics(ctrl);
        } else {
            request_heatmap(ctrl, false, true);
        }
        schedule_save(ctrl);
    }
    if let Some((kind, text)) = toast {
        item_ops::show_toast(ctrl, kind, text);
    }
}

/// Put `tip` at the top of the hints and surface it as a transient toast.
pub(super) fn show_banner(ctrl: &Rc<RefCell<Controller>>, tip: PlannerTip) {
    let toast = (tip.kind, tip.text.to_string());
    let (ui, tips) = {
        let mut c = ctrl.borrow_mut();
        c.banner_tip = Some(tip);
        (c.ui.upgrade(), build_tips(&c.analysis, c.banner_tip.as_ref()))
    };
    if let Some(ui) = ui {
        ui.global::<Planner>().set_tips(ModelRc::new(VecModel::from(tips)));
    }
    item_ops::show_toast(ctrl, toast.0, toast.1);
}

/// One line describing the room: its shape, the main room's size (as the room panel shows it)
/// and ceiling, and the depth of any bay.
pub(crate) fn room_summary(r: RoomDims) -> String {
    let (_, _, w, l) = main_frame(r);
    let notch_count = r.all_notches().iter().filter(|n| n.is_some()).count();
    let shape_prefix = match r.footprint {
        Footprint::Rectangle => String::new(),
        Footprint::LShape { .. } => "L-shape · ".to_string(),
        Footprint::UShape { .. } if notch_count > 1 => format!("{notch_count}-notch · "),
        Footprint::UShape { .. } => "U-shape · ".to_string(),
    };
    let dims = match r.ceiling {
        Ceiling::Flat => format!("{} × {} × {}", units::len(w), units::len(l), units::len(r.height)),
        Ceiling::Slanted { .. } if !r.is_flat() => format!(
            "{} × {} × {}–{} sloped ({:.1}°)",
            units::len(w),
            units::len(l),
            units::len(r.min_height()),
            units::len(r.max_height()),
            r.slope_angle_deg()
        ),
        Ceiling::Gable { .. } if !r.is_flat() => format!(
            "{} × {} × {}–{} gable ({:.1}°)",
            units::len(w),
            units::len(l),
            units::len(r.min_height()),
            units::len(r.max_height()),
            r.slope_angle_deg()
        ),
        Ceiling::DoubleGable { .. } if !r.is_flat() => format!(
            "{} × {} × {}–{} attic ({:.1}°)",
            units::len(w),
            units::len(l),
            units::len(r.min_height()),
            units::len(r.max_height()),
            r.slope_angle_deg()
        ),
        _ => format!("{} × {} × {}", units::len(w), units::len(l), units::len(r.mean_height())),
    };
    let bays = r.bays();
    let bay = match bays.as_slice() {
        [] => String::new(),
        [b] => format!(" + {} bay", units::len(b.depth)),
        many => format!(" + {} bays", many.len()),
    };
    format!("{shape_prefix}{dims}{bay}")
}

/// Typical size of a new `kind` object in the current units: furniture by its footprint
/// ("1.60 m × 2.00 m"), treatment by width, depth and height ("60 cm × 5 cm × 120 cm").
pub(super) fn object_size_text(kind: ObjectKind) -> String {
    let (w, d) = kind.default_size();
    if kind.is_treatment() {
        format!("{} × {} × {}", units::short(w), units::short(d), units::short(kind.default_height()))
    } else if kind == ObjectKind::Window {
        let glass = kind.default_height() - sph_core::planner::WindowSpec::DEFAULT.sill;
        format!("{} wide × {} tall", units::len(w), units::len(glass))
    } else if kind == ObjectKind::Tv {
        let screen = kind.default_height() - sph_core::planner::TV_BOTTOM_M;
        format!("{} wide × {} tall", units::len(w), units::len(screen))
    } else if kind == ObjectKind::Wall {
        format!("{} × {} · full height", units::short(w), units::short(d))
    } else {
        format!("{} × {}", units::len(w), units::len(d))
    }
}

/// Push the texts that carry a length but don't depend on the layout (object names and sizes on
/// the Add buttons, seat spacing) in the current units.
pub(super) fn push_unit_texts(ui: &AppWindow) {
    let p = ui.global::<Planner>();
    let list = |f: &dyn Fn(ObjectKind) -> String| {
        let texts: Vec<SharedString> = ObjectKind::ALL.iter().map(|&k| f(k).into()).collect();
        ModelRc::new(VecModel::from(texts))
    };
    p.set_object_names(list(&|k| k.name().to_string()));
    p.set_object_labels(list(&|k| k.short_label().to_string()));
    p.set_object_sizes(list(&object_size_text));
    p.set_seat_pitch_text(units::short(SEAT_PITCH_M).into());
    let (short, long) = sph_core::planner::CEILING_PANEL_SIZE_M;
    p.set_ceiling_panel_size(format!("{} × {}", units::short(short), units::short(long)).into());
}

/// Re-label everything after the length units changed (values are kept as they are, in m).
pub fn refresh_units(ui: &AppWindow) {
    ui.global::<Planner>().set_length_unit(units::field_unit().into());
    push_unit_texts(ui);
    with_active(|ctrl| {
        let (ui, patch) = {
            let mut c = ctrl.borrow_mut();
            c.run_analyze(); // tips carry lengths
            c.acoustics_for = None; // so do the acoustics tips
            (c.ui.upgrade(), prepare_full_patch(&mut c, true))
        };
        if let Some(ui) = ui {
            patch.apply(&ui);
        }
        auto_rules::show(&ctrl, "");
        request_acoustics(&ctrl);
    });
}

/// Pause Planner simulation animations & background map/acoustics workers when switching to
/// another workspace (Measure, Bass Analysis, EQ), and resume them when returning to Planner.
pub fn on_app_mode_changed(ui: &AppWindow, planner_active: bool) {
    if !planner_active {
        spatial::pause();
    }
    with_active(|ctrl| {
        if !planner_active {
            let mut c = ctrl.borrow_mut();
            c.wave_timer.stop();
            if c.heatmap_running || c.heatmap_pending.is_some() {
                c.heatmap_cancel.store(true, Ordering::Relaxed);
                c.heatmap_pending = None;
                c.sim_dirty_while_hidden = true;
            }
            if c.ac_running || c.ac_pending.is_some() {
                c.ac_cancel.store(true, Ordering::Relaxed);
                c.ac_pending = None;
                c.sim_dirty_while_hidden = true;
            }
            return;
        }
        let (need_refresh, resume_wave) = {
            let mut c = ctrl.borrow_mut();
            let dirty = std::mem::take(&mut c.sim_dirty_while_hidden);
            let wave = c.wave_playing && c.map_mode == 2 && c.cached_wave.is_some() && !c.wave_timer.running();
            (dirty, wave)
        };
        if need_refresh {
            request_heatmap(&ctrl, false, true);
        }
        if resume_wave {
            start_wave_timer(&ctrl);
        }
        if ui.global::<crate::RoomView>().get_mode() != 0 {
            ui.window().request_redraw();
        }
    });
}

/// Re-render cached 2D/3D planner heatmaps when the light/dark theme changes.
pub fn refresh_theme(ui: &AppWindow, dark: bool) {
    with_active(|ctrl| {
        let image = {
            let c = ctrl.borrow();
            if c.wave_playing && c.map_mode == 2 {
                c.cached_wave.as_ref().map(|field| {
                    Image::from_rgba8(render_wave_frame(field, c.wave_start.elapsed().as_secs_f64(), dark))
                })
            } else {
                c.cached_heatmap.as_ref().map(|hm| Image::from_rgba8(render_heatmap(hm, dark).buffer))
            }
        };
        if let Some(img) = image {
            ui.global::<Planner>().set_heatmap(img);
        }
        if ui.global::<crate::RoomView>().get_mode() != 0 {
            ui.window().request_redraw();
        }
    });
}

/// Snapshot of the Room Planner's current layout (dimensions, shape, ceiling, seat, speakers),
/// so Measurement mode can copy it in one click without re-entering anything.
pub fn current_layout() -> Layout {
    ACTIVE
        .with(|slot| slot.borrow().upgrade().map(|ctrl| ctrl.borrow().layout.clone()))
        .unwrap_or_else(|| SavedPlanner::load().layout)
}

/// True when the user has saved or modified a room layout in the Room Planner (as opposed to an
/// untouched default room). Used to auto-sync Measure mode without inventing a fake room.
pub fn has_user_layout() -> bool {
    if SavedPlanner::path().is_some_and(|p| p.exists()) {
        return true;
    }
    ACTIVE.with(|slot| {
        slot.borrow().upgrade().is_some_and(|ctrl| {
            let c = ctrl.borrow();
            c.save_dirty || !c.undo.undo.is_empty()
        })
    })
}

/// Sync the room planner's preference curve bass shelf (0..=10 dB) when changed in Measure mode.
pub fn set_bass_shelf_db(ui: &AppWindow, shelf_db: i32) {
    let shelf = shelf_db.clamp(0, 10);
    ui.global::<Planner>().set_bass_shelf_index(shelf);
    with_active(|ctrl| {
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
        }
        if need_hm {
            request_heatmap(&ctrl, false, true);
        }
        schedule_save(&ctrl);
    });
}

/// Sync the room planner's rating frequency limits when changed in Settings / Measure / Planner.
pub fn set_rating_limits(ui: &AppWindow, limits: sph_core::freq_limits::RatingFreqLimits) {
    let lim = limits.sanitized();
    let p = ui.global::<Planner>();
    p.set_rating_min_hz(lim.min_hz.map(sph_core::freq_limits::format_freq_input).unwrap_or_default().into());
    p.set_rating_max_hz(lim.max_hz.map(sph_core::freq_limits::format_freq_input).unwrap_or_default().into());
    with_active(|ctrl| {
        finish_move(&ctrl);
        let (ui, patch, need_hm) = {
            let mut c = ctrl.borrow_mut();
            if c.layout.rating_limits == lim {
                return;
            }
            let opt_stopped = c.cancel_optimize();
            let need_hm = c.map_mode == 0 || c.map_mode == 1;
            if need_hm {
                c.cached_heatmap = None;
                c.heatmap_for = None;
            }
            c.layout.rating_limits = lim;
            c.run_analyze();
            let mut patch = UiPatch::empty();
            patch.analysis = Some(prepare_analysis_patch(&c));
            let (guides, markers) = prepare_guides_and_markers(&mut c);
            patch.guides = Some(guides);
            patch.markers = Some(markers);
            if opt_stopped {
                patch.optimizing = Some(false);
            }
            (c.ui.upgrade(), patch, need_hm)
        };
        if let Some(ui) = ui {
            patch.apply(&ui);
            if ui.global::<crate::RoomView>().get_mode() != 0 {
                ui.window().request_redraw();
            }
        }
        if need_hm {
            request_heatmap(&ctrl, false, true);
        }
        schedule_save(&ctrl);
    });
}

/// Surface a warning toast on the Room planner canvas (e.g. invalid rating-limit input).
pub fn show_warning_toast(text: impl Into<String>) {
    let msg = text.into();
    with_active(|ctrl| {
        item_ops::show_toast(&ctrl, 2, msg);
    });
}

/// Surface a positive/info toast on the Room planner canvas (e.g. debug export saved).
pub fn show_info_toast(text: impl Into<String>) {
    let msg = text.into();
    with_active(|ctrl| {
        item_ops::show_toast(&ctrl, 1, msg);
    });
}

/// Read-only snapshot of live Room Planner controller state for debug export.
pub(crate) fn snapshot_data() -> Option<crate::debug_snapshot::PlannerLiveData> {
    ACTIVE.with(|slot| {
        let ctrl = slot.borrow().upgrade()?;
        let c = ctrl.borrow();
        Some(crate::debug_snapshot::PlannerLiveData {
            saved_state: c.saved_state(),
            analysis: c.analysis.clone(),
            acoustics: c.acoustics.clone(),
            ui_flags: crate::debug_snapshot::PlannerUiFlagsSnapshot {
                bass_view_mode: c.bass_view_mode,
                wave_playing: c.wave_playing,
                acoustics_matches_layout: c.acoustics_for.as_ref() == Some(&c.layout),
                acoustics_running: c.ac_running,
                heatmap_running: c.heatmap_running,
                optimizing: c.optimizing,
                modes_pending: c.modes_pending,
            },
        })
    })
}

/// Shift stored axis-lock indices when an item is inserted or removed at `at`.
pub(super) fn shift_axis_locks_removed(locks: &mut HashMap<usize, (bool, bool)>, removed: usize) {
    let old = std::mem::take(locks);
    for (idx, val) in old {
        if idx < removed {
            locks.insert(idx, val);
        } else if idx > removed {
            locks.insert(idx - 1, val);
        }
    }
}

pub(super) fn shift_axis_locks_inserted(locks: &mut HashMap<usize, (bool, bool)>, inserted: usize) {
    let old = std::mem::take(locks);
    for (idx, val) in old {
        if idx < inserted {
            locks.insert(idx, val);
        } else {
            locks.insert(idx + 1, val);
        }
    }
}
