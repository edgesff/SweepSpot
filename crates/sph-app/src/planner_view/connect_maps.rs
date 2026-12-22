//! UI callbacks for heatmaps, standing waves, modes, options, bass view, auto-place, and undo/redo.

use super::*;

pub(super) fn connect_maps_and_actions(ui: &AppWindow, ctrl: &Rc<RefCell<Controller>>) {
    let p = ui.global::<Planner>();
    connect_map_and_wave_callbacks(&p, ctrl);
    connect_options_and_history_callbacks(&p, ctrl);
}

fn connect_map_and_wave_callbacks(p: &Planner<'_>, ctrl: &Rc<RefCell<Controller>>) {
    // ---- map-mode-changed ----
    {
        let weak = Rc::downgrade(ctrl);
        p.on_map_mode_changed(move |mode| {
            let mode = mode.clamp(0, MAP_OFF);
            let Some(ctrl) = weak.upgrade() else { return };
            let (ui, changed) = {
                let mut c = ctrl.borrow_mut();
                if c.map_mode == mode {
                    (None, false)
                } else {
                    c.map_mode = mode;
                    if mode != 2 {
                        c.stop_wave_animation();
                    }
                    (c.ui.upgrade(), true)
                }
            };
            if changed {
                if let Some(ui) = ui {
                    ui.global::<Planner>().set_map_mode(mode);
                }
                request_heatmap(&ctrl, false, true);
                schedule_save(&ctrl);
            }
        });
    }

    // ---- map-freq-changed ----
    {
        let weak = Rc::downgrade(ctrl);
        p.on_map_freq_changed(move |hz| {
            if !hz.is_finite() {
                return;
            }
            let hz = (hz as f64).clamp(20.0, 200.0);
            let Some(ctrl) = weak.upgrade() else { return };
            let (ui, caption_patch, active_freq_mode) = {
                let mut c = ctrl.borrow_mut();
                if (c.map_freq - hz).abs() < 0.05 {
                    return;
                }
                c.map_freq = hz;
                if c.map_mode == 2 {
                    let mut p = UiPatch::empty();
                    p.legend = Some(prepare_legend_patch(&c, None));
                    (c.ui.upgrade(), Some(p), true)
                } else {
                    (None, None, false)
                }
            };
            if let (Some(ui), Some(patch)) = (ui, caption_patch) {
                patch.apply(&ui);
            }
            if active_freq_mode {
                request_heatmap(&ctrl, true, false);
                let weak_refine = Rc::downgrade(&ctrl);
                ctrl.borrow().freq_timer.start(TimerMode::SingleShot, Duration::from_millis(180), move || {
                    if let Some(ctrl) = weak_refine.upgrade() {
                        if ctrl.borrow().map_mode == 2 {
                            request_heatmap(&ctrl, false, true);
                        }
                    }
                });
            }
            schedule_save(&ctrl);
        });
    }

    // ---- wave-toggled ----
    {
        let weak = Rc::downgrade(ctrl);
        p.on_wave_toggled(move |playing| {
            let Some(ctrl) = weak.upgrade() else { return };
            let (ui, img_to_push, should_start_timer) = {
                let mut c = ctrl.borrow_mut();
                c.wave_playing = playing;
                if playing && c.map_mode == 2 {
                    c.wave_start = Instant::now();
                    let dark = c.ui.upgrade().is_some_and(|u| u.get_is_dark());
                    let img = c.cached_wave.as_ref().map(|f| Image::from_rgba8(render_wave_frame(f, 0.0, dark)));
                    (c.ui.upgrade(), img, true)
                } else {
                    c.stop_wave_animation();
                    let dark = c.ui.upgrade().is_some_and(|u| u.get_is_dark());
                    let img = if c.map_mode == 2 {
                        c.active_cached_heatmap().map(|hm| Image::from_rgba8(render_heatmap(hm, dark).buffer))
                    } else {
                        None
                    };
                    (c.ui.upgrade(), img, false)
                }
            };
            if let Some(ui) = ui {
                if let Some(img) = img_to_push {
                    ui.global::<Planner>().set_heatmap(img);
                }
                if ui.global::<crate::RoomView>().get_mode() != 0 {
                    ui.window().request_redraw();
                }
            }
            if should_start_timer {
                start_wave_timer(&ctrl);
            }
        });
    }

    // ---- mode-picked ----
    {
        let weak = Rc::downgrade(ctrl);
        p.on_mode_picked(move |hz| {
            if !hz.is_finite() {
                return;
            }
            let hz = (hz as f64).clamp(20.0, 200.0);
            let Some(ctrl) = weak.upgrade() else { return };
            let (ui, patch) = {
                let mut c = ctrl.borrow_mut();
                if c.map_mode == 2 && (c.map_freq - hz).abs() < 0.05 {
                    return;
                }
                c.map_mode = 2;
                c.map_freq = hz;
                let mut patch = UiPatch::empty();
                patch.sync_map = Some((2, hz as f32));
                patch.legend = Some(prepare_legend_patch(&c, None));
                (c.ui.upgrade(), patch)
            };
            if let Some(ui) = ui {
                patch.apply(&ui);
            }
            request_heatmap(&ctrl, false, true);
            schedule_save(&ctrl);
        });
    }
}

fn connect_options_and_history_callbacks(p: &Planner<'_>, ctrl: &Rc<RefCell<Controller>>) {
    // ---- options-changed ----
    {
        let weak = Rc::downgrade(ctrl);
        p.on_options_changed(move || {
            let Some(ctrl) = weak.upgrade() else { return };
            let Some(ui) = ctrl.borrow().ui.upgrade() else { return };
            let pg = ui.global::<Planner>();
            let mirror_lock = pg.get_mirror_lock();
            let show_reflections = pg.get_show_reflections();
            let show_ceiling = pg.get_show_ceiling();
            let show_ends = pg.get_show_end_reflections();
            let area = pg.get_area_index().clamp(0, 2) as u8;
            let seat_style = SeatStyle::from_index(pg.get_seat_style_index());
            let eq = EqPlan::from_index(pg.get_eq_index().clamp(0, 2));
            let live = pg.get_liveliness_index();

            finish_move(&ctrl);
            let (patch, need_hm) = {
                let mut c = ctrl.borrow_mut();
                // Only an actual change of the control rewrites the RT60 (a hand-edited value stays).
                let rt60 = if live != liveliness_index(c.layout.rt60_s) {
                    Liveliness::ALL[live.clamp(0, 2) as usize].rt60_s()
                } else {
                    c.layout.rt60_s
                };
                let live_changed = rt60 != c.layout.rt60_s;
                let area_changed = c.layout.area != area;
                let style_changed = c.layout.seat_style != seat_style;
                let analysis_changed = area_changed || c.layout.eq != eq || live_changed;
                let mirror_changed = c.mirror_lock != mirror_lock;
                c.mirror_lock = mirror_lock;
                c.show_reflections = show_reflections;
                c.show_ceiling = show_ceiling;
                c.show_end_reflections = show_ends;
                c.layout.area = area;
                c.layout.seat_style = seat_style;
                c.layout.eq = eq;
                c.layout.rt60_s = rt60;
                let mut opt_stopped = false;
                if analysis_changed || style_changed {
                    opt_stopped = c.cancel_optimize();
                }
                if analysis_changed {
                    c.run_analyze();
                }
                let mut patch = UiPatch::empty();
                if area_changed || style_changed || mirror_changed {
                    patch.items_update = Some(prepare_items_update(&mut c));
                    patch.selection_card = Some(build_selection_card_with_locks(
                        &c.layout,
                        &c.analysis,
                        c.selection.primary(),
                        c.mirror_lock,
                        &c.axis_locks,
                    ));
                    patch.cards_update = Some(selection::prepare_cards_update(&mut c));
                }
                if analysis_changed {
                    patch.analysis = Some(prepare_analysis_patch(&c));
                }
                let (guides, markers) = prepare_guides_and_markers(&mut c);
                patch.guides = Some(guides);
                patch.markers = Some(markers);
                patch.legend = Some(prepare_legend_patch(&c, c.cached_ramp));
                if opt_stopped {
                    patch.optimizing = Some(false);
                }
                let need_hm = (analysis_changed && (c.map_mode == 0 || c.map_mode == 1))
                    || (style_changed && c.map_mode == 0)
                    || (mirror_changed && c.map_mode == 1)
                    || (live_changed && (c.map_mode == 2 || c.map_mode == MAP_CLARITY));
                (patch, need_hm)
            };
            patch.apply(&ui);
            if need_hm {
                request_heatmap(&ctrl, false, true);
            } else {
                // Room sound changes the acoustics even when no map needs redrawing.
                request_acoustics(&ctrl);
            }
            schedule_save(&ctrl);
        });
    }

    // ---- bass-view-changed (Sum / All / solo component) ----
    {
        let weak = Rc::downgrade(ctrl);
        p.on_bass_view_changed(move |mode| {
            let Some(ctrl) = weak.upgrade() else { return };
            let (ui, patch) = {
                let mut c = ctrl.borrow_mut();
                c.bass_view_mode = bass_panel::clamp_bass_view_mode(mode, &c.analysis);
                c.current_curve = bass_panel::active_curve_path(&c.analysis, c.bass_view_mode);
                c.ghost_curve.clear();
                let mut patch = UiPatch::empty();
                patch.analysis = Some(prepare_analysis_patch(&c));
                patch.ghost_curve = Some(String::new());
                (c.ui.upgrade(), patch)
            };
            if let Some(ui) = ui {
                patch.apply(&ui);
            }
        });
    }

    // ---- seat-weight-preset-picked & seat-weight-entered ----
    {
        let weak = Rc::downgrade(ctrl);
        p.on_seat_weight_preset_picked(move |preset| {
            let Some(ctrl) = weak.upgrade() else { return };
            let idx = usize::try_from(preset).unwrap_or(0);
            commit_edit(&ctrl, None, move |c| {
                let next = sph_core::seat_weights::preset_weights(c.layout.area, idx);
                if next == c.layout.seat_weights {
                    return false;
                }
                c.layout.seat_weights = next;
                true
            });
        });
    }
    {
        let weak = Rc::downgrade(ctrl);
        p.on_seat_weight_entered(move |seat_idx, text| {
            let Some(ctrl) = weak.upgrade() else { return };
            let Some(pct) = bass_panel::parse_percent(&text) else {
                if let Some(ui) = ctrl.borrow().ui.upgrade() {
                    let sw = bass_panel::build_seat_weights(&ctrl.borrow().layout);
                    bass_panel::apply_seat_weights(&ui.global::<Planner>(), sw);
                }
                return;
            };
            let Ok(si) = usize::try_from(seat_idx) else { return };
            commit_edit(&ctrl, None, move |c| {
                c.layout.seat_weights =
                    sph_core::seat_weights::set_seat_percent(c.layout.seat_weights, c.layout.area, si, pct);
                true
            });
        });
    }
    {
        let weak = Rc::downgrade(ctrl);
        p.on_auto_place(move || {
            let Some(ctrl) = weak.upgrade() else { return };
            // A move that is still shown ends first, so that the search starts from its target.
            finish_move(&ctrl);
            if !anything_to_place(&ctrl.borrow().layout, AUTO_PLACE_ALL, true) {
                item_ops::show_toast(&ctrl, 0, NOTHING_TO_PLACE);
                return;
            }
            let (ui_weak, start_layout, old_score, opt_gen, cancel, keep, rules) = {
                let mut c = ctrl.borrow_mut();
                if c.optimizing {
                    return;
                }
                c.optimizing = true;
                c.opt_gen = c.opt_gen.wrapping_add(1);
                let cancel = Arc::new(AtomicBool::new(false));
                c.opt_cancel = cancel.clone();
                // While the room's modes are being solved, `analysis` is for an earlier layout.
                let old_score = (!c.modes_pending).then_some(c.analysis.scores.overall);
                // A locked distance stays as it is: the listening triangle moves as a whole.
                let keep = KeepDistances { lr: c.lr_distance_lock, head: c.head_distance_lock };
                (c.ui.clone(), c.layout.clone(), old_score, c.opt_gen, cancel, keep, c.auto_rules)
            };
            if let Some(ui) = ui_weak.upgrade() {
                ui.global::<Planner>().set_optimizing(true);
            }

            std::thread::spawn(move || {
                sph_core::threads::lower_current_thread_priority();
                let old_score = old_score.unwrap_or_else(|| analyze(&start_layout).scores.overall);
                let found = auto_place_keeping(&start_layout, AUTO_PLACE_ALL, true, keep, Some(rules), &cancel);
                let result = found.map(|best| {
                    let score = analyze(&best.layout).scores.overall;
                    (best, score)
                });
                let _ = ui_weak.upgrade_in_event_loop(move |ui| {
                    with_active(|ctrl| {
                        on_optimize_finished(&ui, &ctrl, opt_gen, start_layout, old_score, result);
                    });
                });
            });
        });
    }

    // ---- undo ----
    {
        let weak = Rc::downgrade(ctrl);
        p.on_undo(move || {
            let Some(ctrl) = weak.upgrade() else { return };
            apply_history_step(&ctrl, true);
        });
    }

    // ---- redo ----
    {
        let weak = Rc::downgrade(ctrl);
        p.on_redo(move || {
            let Some(ctrl) = weak.upgrade() else { return };
            apply_history_step(&ctrl, false);
        });
    }

    // ---- intro-dismissed ----
    {
        let weak = Rc::downgrade(ctrl);
        p.on_intro_dismissed(move || {
            let Some(ctrl) = weak.upgrade() else { return };
            let (ui, saved) = {
                let mut c = ctrl.borrow_mut();
                c.show_intro = false;
                c.save_dirty = false;
                (c.ui.upgrade(), c.saved_state())
            };
            if let Some(ui) = ui {
                ui.global::<Planner>().set_show_intro(false);
            }
            saved.save();
        });
    }
}
