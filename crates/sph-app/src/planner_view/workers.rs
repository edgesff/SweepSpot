//! Background heatmap/acoustics/optimize threads, debounce timers, animations, and undo/redo.

use super::*;

// Timers & background workers
// ------------------------------------------------------------------------------------------

pub(super) fn schedule_save(ctrl: &Rc<RefCell<Controller>>) {
    let weak = Rc::downgrade(ctrl);
    let mut c = ctrl.borrow_mut();
    c.save_dirty = true;
    c.save_timer.start(TimerMode::SingleShot, Duration::from_millis(SAVE_DEBOUNCE_MS), move || {
        let Some(ctrl) = weak.upgrade() else { return };
        let snapshot = {
            let mut c = ctrl.borrow_mut();
            if !c.save_dirty {
                return;
            }
            c.save_dirty = false;
            c.saved_state()
        };
        snapshot.save();
    });
}

/// End a move that is still shown and show everything at its target, as the end of the move
/// would. An edit calls this before it reads or changes the layout, so that it works on where
/// things are going, not on where they are drawn half-way.
pub(super) fn finish_move(ctrl: &Rc<RefCell<Controller>>) {
    let ended = {
        let mut c = ctrl.borrow_mut();
        let tip = c.move_anim.as_mut().and_then(|anim| anim.banner_on_finish.take());
        c.stop_move_animation().then(|| {
            c.banner_tip = tip;
            (c.ui.upgrade(), prepare_full_patch(&mut c, false))
        })
    };
    let Some((ui, patch)) = ended else { return };
    if let Some(ui) = ui {
        patch.apply(&ui);
    }
    request_heatmap(ctrl, false, true);
    schedule_ghost_clear(ctrl, GHOST_CLEAR_MS);
    schedule_save(ctrl);
}

pub(super) fn schedule_ghost_clear(ctrl: &Rc<RefCell<Controller>>, delay_ms: u64) {
    let weak = Rc::downgrade(ctrl);
    let c = ctrl.borrow();
    c.ghost_timer.start(TimerMode::SingleShot, Duration::from_millis(delay_ms), move || {
        let Some(ctrl) = weak.upgrade() else { return };
        let ui = {
            let mut c = ctrl.borrow_mut();
            if c.dragging.is_some() || c.resize_start_layout.is_some() || c.move_anim.is_some() {
                return;
            }
            c.ghost_curve.clear();
            c.ui.upgrade()
        };
        if let Some(ui) = ui {
            ui.global::<Planner>().set_curve_ghost_commands(SharedString::default());
        }
    });
}

fn needs_2d_wave_timer(ui: &AppWindow, c: &Controller) -> bool {
    ui.get_app_mode() == 0
        && !ui.window().is_minimized()
        && c.wave_playing
        && c.map_mode == 2
        && c.cached_wave.is_some()
        && c.current_map_kind().is_some_and(|k| spatial::uses_planner_heatmap(ui, &c.layout, k))
}

/// Keep `Controller.wave_timer` running only while `Planner.heatmap` is visibly animated.
pub(super) fn sync_wave_timer(ui: &AppWindow, ctrl: &Rc<RefCell<Controller>>) {
    let action = {
        let Ok(c) = ctrl.try_borrow() else { return };
        let needed = needs_2d_wave_timer(ui, &c);
        let running = c.wave_timer.running();
        if needed && !running {
            1
        } else if !needed && running {
            c.wave_timer.stop();
            0
        } else {
            0
        }
    };
    if action == 1 {
        start_wave_timer(ctrl);
    }
}

pub(super) fn start_wave_timer(ctrl: &Rc<RefCell<Controller>>) {
    let weak = Rc::downgrade(ctrl);
    let mut c = ctrl.borrow_mut();
    if !c.ui.upgrade().is_some_and(|u| needs_2d_wave_timer(&u, &c)) {
        c.wave_timer.stop();
        return;
    }
    c.wave_start = Instant::now();
    c.wave_timer.start(TimerMode::Repeated, Duration::from_millis(WAVE_FRAME_MS), move || {
        let Some(ctrl) = weak.upgrade() else { return };
        let (ui, field, elapsed) = {
            let c = ctrl.borrow();
            let ui = c.ui.upgrade();
            if !ui.as_ref().is_some_and(|u| needs_2d_wave_timer(u, &c)) {
                c.wave_timer.stop();
                return;
            }
            let Some(field) = c.cached_wave.clone() else { return };
            (ui, field, c.wave_start.elapsed().as_secs_f64())
        };
        if let Some(ui) = ui {
            let buf = render_wave_frame(&field, elapsed, ui.get_is_dark());
            ui.global::<Planner>().set_heatmap(Image::from_rgba8(buf));
            if ui.global::<crate::RoomView>().get_mode() != 0 {
                ui.window().request_redraw();
            }
        }
    });
}

/// Request a heatmap recompute.
/// - `force_cancel = true`: immediately cancels any running job and bumps generation (discrete
///   changes: release, mode change, preset, undo/redo, speaker switch).
/// - `force_cancel = false`: throttled live mode while dragging/scrubbing (keeps the in-flight
///   drag job alive so live frames publish, queuing only the newest state as pending).
pub(super) fn request_heatmap(ctrl: &Rc<RefCell<Controller>>, is_coarse: bool, force_cancel: bool) {
    let (ui_weak, dark, launch, patch) = {
        let mut c = ctrl.borrow_mut();
        if c.ui.upgrade().is_some_and(|u| u.get_app_mode() != 0) {
            c.sim_dirty_while_hidden = true;
            return;
        }
        match c.current_map_kind() {
            None => {
                // Map is Off (or Speaker map with no speakers).
                c.heatmap_cancel.store(true, Ordering::Relaxed);
                c.heatmap_gen = c.heatmap_gen.wrapping_add(1);
                c.heatmap_pending = None;
                c.heatmap_asked = None;
                c.heatmap_for = None;
                c.cached_heatmap = None;
                c.cached_ramp = None;
                c.cached_wave = None;
                c.stop_wave_animation();
                let mut patch = UiPatch::empty();
                patch.heatmap_image = Some(empty_image());
                patch.heatmap_busy = Some(false);
                patch.legend = Some(prepare_legend_patch(&c, None));
                let (guides, markers) = prepare_guides_and_markers(&mut c);
                patch.guides = Some(guides);
                patch.markers = Some(markers);
                (c.ui.clone(), false, None, Some(patch))
            }
            Some(kind) => {
                let cells_per_m = if is_coarse { DRAG_CELLS_PER_M } else { c.idle_cells_per_m() };
                let req = HeatmapJobRequest { layout: c.layout.clone(), kind, cells_per_m, is_coarse };
                c.heatmap_asked = Some(req.clone());
                let dark = c.ui.upgrade().is_some_and(|u| u.get_is_dark());

                if c.cached_heatmap.is_some() && c.heatmap_for.as_ref() == Some(&req) {
                    if c.heatmap_running {
                        c.heatmap_cancel.store(true, Ordering::Relaxed);
                        c.heatmap_gen = c.heatmap_gen.wrapping_add(1);
                    }
                    c.heatmap_pending = None;
                    let mut patch = UiPatch::empty();
                    patch.heatmap_busy = Some(false);
                    (c.ui.clone(), dark, None, Some(patch))
                } else if c.heatmap_running {
                    if force_cancel {
                        c.heatmap_cancel.store(true, Ordering::Relaxed);
                        c.heatmap_gen = c.heatmap_gen.wrapping_add(1);
                    }
                    c.heatmap_pending = Some(req);
                    let mut patch = UiPatch::empty();
                    patch.heatmap_busy = Some(true);
                    patch.legend = Some(prepare_legend_patch(&c, None));
                    (c.ui.clone(), dark, None, Some(patch))
                } else {
                    c.heatmap_gen = c.heatmap_gen.wrapping_add(1);
                    let generation = c.heatmap_gen;
                    let cancel = Arc::new(AtomicBool::new(false));
                    c.heatmap_cancel = cancel.clone();
                    c.heatmap_running = true;
                    c.heatmap_pending = None;
                    let mut patch = UiPatch::empty();
                    patch.heatmap_busy = Some(true);
                    patch.legend = Some(prepare_legend_patch(&c, None));
                    (c.ui.clone(), dark, Some((req, generation, cancel)), Some(patch))
                }
            }
        }
    };

    if let (Some(ui), Some(patch)) = (ui_weak.upgrade(), patch) {
        patch.apply(&ui);
    }
    if let Some((req, generation, cancel)) = launch {
        spawn_heatmap_thread(ui_weak, req, generation, cancel, (dark, render::CVD_PALETTE.load(Ordering::Relaxed)));
    }
    // Skip 3D ray-tracing during coarse live drags/scrubs; release/discrete edits trigger full refresh.
    if !is_coarse {
        request_acoustics(ctrl);
    }
}

pub(super) fn spawn_heatmap_thread(
    ui_weak: Weak<AppWindow>,
    req: HeatmapJobRequest,
    generation: u64,
    cancel: Arc<AtomicBool>,
    (dark, cvd): (bool, bool),
) {
    std::thread::spawn(move || {
        sph_core::threads::lower_current_thread_priority();
        let t0 = Instant::now();
        let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            heatmap(&req.layout, req.kind, req.cells_per_m, &cancel)
        }))
        .ok()
        .flatten();
        let elapsed = t0.elapsed();
        let rendered = res.map(|hm| {
            let img = render_heatmap(&hm, dark);
            (hm, img)
        });
        let _ = ui_weak.upgrade_in_event_loop(move |ui| {
            with_active(|ctrl| {
                on_heatmap_finished(&ui, &ctrl, generation, req, (dark, cvd), elapsed, rendered);
            });
        });
    });
}

pub(super) fn on_heatmap_finished(
    ui: &AppWindow,
    ctrl: &Rc<RefCell<Controller>>,
    generation: u64,
    req: HeatmapJobRequest,
    (job_dark, job_cvd): (bool, bool),
    elapsed: Duration,
    result: Option<(Heatmap, RenderedHeatmap)>,
) {
    let was_coarse = req.is_coarse;
    let dark = ui.get_is_dark();
    let cvd = render::CVD_PALETTE.load(Ordering::Relaxed);
    let (patch, next_launch, start_wave) = {
        let mut c = ctrl.borrow_mut();
        c.heatmap_running = false;
        if was_coarse && result.is_some() {
            c.last_drag_map_duration = elapsed;
        }

        let mut patch = UiPatch::empty();
        let mut start_wave = false;

        // Publish only if this job's generation is still current (never show stale maps).
        if generation == c.heatmap_gen {
            if let Some((hm, rendered)) = result {
                let rendered = if dark != job_dark || cvd != job_cvd { render_heatmap(&hm, dark) } else { rendered };
                let is_freq = matches!(hm.kind, MapKind::Frequency { .. });
                c.cached_ramp = Some(rendered.ramp);
                c.cached_wave = rendered.wave.clone();
                c.cached_is_coarse = was_coarse;
                c.heatmap_for = Some(req);
                c.cached_heatmap = Some(hm);

                if is_freq && c.wave_playing && c.map_mode == 2 {
                    if let Some(field) = &c.cached_wave {
                        let buf = render_wave_frame(field, c.wave_start.elapsed().as_secs_f64(), dark);
                        patch.heatmap_image = Some(Image::from_rgba8(buf));
                    } else {
                        patch.heatmap_image = Some(Image::from_rgba8(rendered.buffer));
                    }
                    start_wave = true;
                } else {
                    patch.heatmap_image = Some(Image::from_rgba8(rendered.buffer));
                }

                patch.legend = Some(prepare_legend_patch(&c, c.cached_ramp));
                let (guides, markers) = prepare_guides_and_markers(&mut c);
                patch.guides = Some(guides);
                patch.markers = Some(markers);
            } else {
                // The newest job gave no map: the next edit asks again.
                c.heatmap_asked = None;
            }
        }

        // Launch any pending request (at most one job in flight at a time).
        let next_launch = if let Some(req) = c.heatmap_pending.take() {
            c.heatmap_gen = c.heatmap_gen.wrapping_add(1);
            let next_gen = c.heatmap_gen;
            let cancel = Arc::new(AtomicBool::new(false));
            c.heatmap_cancel = cancel.clone();
            c.heatmap_running = true;
            patch.heatmap_busy = Some(true);
            Some((req, next_gen, cancel))
        } else {
            patch.heatmap_busy = Some(false);
            None
        };

        (patch, next_launch, start_wave)
    };

    patch.apply(ui);
    if ui.global::<crate::RoomView>().get_mode() != 0 {
        ui.window().request_redraw();
    }
    if start_wave && ui.get_app_mode() == 0 {
        let should_start = {
            let c = ctrl.borrow();
            c.wave_playing && c.map_mode == 2 && !c.wave_timer.running()
        };
        if should_start {
            start_wave_timer(ctrl);
        }
    }
    if let Some((req, next_gen, cancel)) = next_launch {
        if ui.get_app_mode() == 0 {
            let pal = (dark, cvd);
            spawn_heatmap_thread(ui.as_weak(), req, next_gen, cancel, pal);
        } else {
            let mut c = ctrl.borrow_mut();
            c.heatmap_running = false;
            c.sim_dirty_while_hidden = true;
        }
    }
}

/// Simulate the room acoustics of the current layout in the background, unless that result is
/// already there. At most one job runs; a newer layout cancels it and waits its turn.
pub(super) fn request_acoustics(ctrl: &Rc<RefCell<Controller>>) {
    let (ui_weak, launch, busy) = {
        let mut c = ctrl.borrow_mut();
        if c.ui.upgrade().is_some_and(|u| u.get_app_mode() != 0) {
            c.sim_dirty_while_hidden = true;
            return;
        }
        if c.acoustics_for.as_ref() == Some(&c.layout) {
            if c.ac_running {
                c.ac_cancel.store(true, Ordering::Relaxed);
            }
            c.ac_pending = None;
            (c.ui.clone(), None, false)
        } else if c.ac_running {
            c.ac_cancel.store(true, Ordering::Relaxed);
            c.ac_pending = Some(c.layout.clone());
            (c.ui.clone(), None, true)
        } else {
            let cancel = Arc::new(AtomicBool::new(false));
            c.ac_cancel = cancel.clone();
            c.ac_running = true;
            c.ac_pending = None;
            (c.ui.clone(), Some((c.layout.clone(), cancel)), true)
        }
    };
    if let Some(ui) = ui_weak.upgrade() {
        let mut patch = UiPatch::empty();
        patch.acoustics_busy = Some(busy);
        patch.apply(&ui);
    }
    if let Some((layout, cancel)) = launch {
        spawn_acoustics_thread(ui_weak, layout, cancel);
    }
}

pub(super) fn spawn_acoustics_thread(ui_weak: Weak<AppWindow>, layout: Layout, cancel: Arc<AtomicBool>) {
    std::thread::spawn(move || {
        sph_core::threads::lower_current_thread_priority();
        let result = acoustics::simulate(&layout, &SimOptions::default(), &cancel);
        let _ = ui_weak.upgrade_in_event_loop(move |ui| {
            with_active(|ctrl| on_acoustics_finished(&ui, &ctrl, layout, result));
        });
    });
}

pub(super) fn on_acoustics_finished(
    ui: &AppWindow,
    ctrl: &Rc<RefCell<Controller>>,
    layout: Layout,
    result: Option<Acoustics>,
) {
    let (patch, next) = {
        let mut c = ctrl.borrow_mut();
        c.ac_running = false;
        let mut patch = UiPatch::empty();
        if let Some(a) = result.filter(|_| layout == c.layout) {
            patch.acoustics = Some(build_acoustics_patch(&layout, &a));
            c.acoustics = Some(a);
            c.acoustics_for = Some(layout);
            let (guides, markers) = prepare_guides_and_markers(&mut c);
            patch.guides = Some(guides);
            patch.markers = Some(markers);
            // The bass caption quotes the simulation's transition frequency.
            patch.analysis = Some(prepare_analysis_patch(&c));
        }
        let next = c.ac_pending.take().filter(|l| c.acoustics_for.as_ref() != Some(l)).map(|l| {
            let cancel = Arc::new(AtomicBool::new(false));
            c.ac_cancel = cancel.clone();
            c.ac_running = true;
            (l, cancel)
        });
        patch.acoustics_busy = Some(next.is_some());
        (patch, next)
    };
    patch.apply(ui);
    if ui.global::<crate::RoomView>().get_mode() != 0 {
        ui.window().request_redraw();
    }
    if let Some((layout, cancel)) = next {
        if ui.get_app_mode() == 0 {
            spawn_acoustics_thread(ui.as_weak(), layout, cancel);
        } else {
            let mut c = ctrl.borrow_mut();
            c.ac_running = false;
            c.sim_dirty_while_hidden = true;
        }
    }
}

pub(super) fn spawn_modes_thread(ui_weak: Weak<AppWindow>, layout: Layout) {
    std::thread::spawn(move || {
        sph_core::threads::lower_current_thread_priority();
        // Report back even if the solve panics, so a later edit can start a new worker.
        let solved = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| prepare_analyze(&layout))).is_ok();
        let room = layout.room;
        let _ = ui_weak.upgrade_in_event_loop(move |ui| {
            with_active(|ctrl| on_modes_ready(&ui, &ctrl, room, solved));
        });
    });
}

/// The mode-solver worker finished `room`. If it succeeded, show the analysis that was waiting
/// (or chain the next room if it changed meanwhile); if it failed, retry only when the room
/// changed, leaving the previous analysis in place until the next edit otherwise.
pub(super) fn on_modes_ready(ui: &AppWindow, ctrl: &Rc<RefCell<Controller>>, room: RoomDims, solved: bool) {
    let patch = {
        let mut c = ctrl.borrow_mut();
        c.modes_running = false;
        if !c.modes_pending || (!solved && c.layout.room == room) {
            return;
        }
        c.run_analyze();
        if c.modes_pending {
            return;
        }
        prepare_full_patch(&mut c, false)
    };
    patch.apply(ui);
    if ui.global::<crate::RoomView>().get_mode() != 0 {
        ui.window().request_redraw();
    }
}

/// Animate seat and speakers smoothly from the current layout to `target` over `duration_ms`.
pub(super) fn start_move_animation(
    ctrl: &Rc<RefCell<Controller>>,
    target: Layout,
    duration_ms: u64,
    banner_on_finish: Option<PlannerTip>,
) {
    let weak = Rc::downgrade(ctrl);
    let (ui, ghost_patch) = {
        let mut c = ctrl.borrow_mut();
        c.stop_move_animation();
        c.ghost_timer.stop();
        c.ghost_curve = c.current_curve.clone();
        c.move_anim = Some(MoveAnimation {
            start: c.layout.clone(),
            target,
            started_at: Instant::now(),
            duration: Duration::from_millis(duration_ms.max(1)),
            last_analyze: Instant::now() - Duration::from_secs(1),
            banner_on_finish,
        });
        let mut p = UiPatch::empty();
        p.ghost_curve = Some(c.ghost_curve.clone());
        (c.ui.upgrade(), p)
    };
    if let Some(ui) = ui {
        ghost_patch.apply(&ui);
    }

    let c = ctrl.borrow();
    c.move_timer.start(TimerMode::Repeated, Duration::from_millis(MOVE_FRAME_MS), move || {
        let Some(ctrl) = weak.upgrade() else { return };
        let (ui, patch, finished, toast) = {
            let mut c = ctrl.borrow_mut();
            let Some(anim) = c.move_anim.as_mut() else {
                c.move_timer.stop();
                return;
            };
            let raw_t = (anim.started_at.elapsed().as_secs_f64() / anim.duration.as_secs_f64()).clamp(0.0, 1.0);
            if raw_t >= 1.0 {
                let anim = c.move_anim.take().unwrap();
                c.move_timer.stop();
                c.layout = anim.target;
                c.push_undo_step(anim.start);
                c.banner_tip = anim.banner_on_finish;
                let toast = c.banner_tip.as_ref().map(|t| (t.kind, t.text.to_string()));
                c.run_analyze();
                let patch = prepare_full_patch(&mut c, false);
                (c.ui.upgrade(), patch, true, toast)
            } else {
                let eased = ease_out_cubic(raw_t);
                let interp = lerp_layout(&anim.start, &anim.target, eased);
                let do_analyze = anim.last_analyze.elapsed() >= Duration::from_millis(50);
                if do_analyze {
                    anim.last_analyze = Instant::now();
                }
                c.layout = interp;
                let mut patch = UiPatch::empty();
                if do_analyze {
                    c.run_analyze();
                    patch.analysis = Some(prepare_analysis_patch(&c));
                    patch.selection_card = Some(build_selection_card_with_locks(
                        &c.layout,
                        &c.analysis,
                        c.selection.primary(),
                        c.mirror_lock,
                        &c.axis_locks,
                    ));
                    patch.cards_update = Some(selection::prepare_cards_update(&mut c));
                    let (guides, markers) = prepare_guides_and_markers(&mut c);
                    patch.guides = Some(guides);
                    patch.markers = Some(markers);
                }
                patch.items_update = Some(prepare_items_update(&mut c));
                patch.orientation = Some(orientation_of(&c.layout));
                (c.ui.upgrade(), patch, false, None)
            }
        };

        if let Some(ui) = ui {
            patch.apply(&ui);
        }
        if finished {
            request_heatmap(&ctrl, false, true);
            schedule_save(&ctrl);
            schedule_ghost_clear(&ctrl, GHOST_CLEAR_MS);
            if let Some((kind, text)) = toast {
                item_ops::show_toast(&ctrl, kind, text);
            }
        }
    });
}

// ------------------------------------------------------------------------------------------
// Setup & callback wiring

/// What Auto-place did when it moved acoustic panels.
pub(super) fn panels_moved_text(
    panels: usize,
    others_too: bool,
    drop_db: f64,
    old_score: f64,
    new_score: f64,
) -> String {
    let others = if others_too { "seat or speakers and " } else { "" };
    let what = if panels == 1 { format!("{others}1 panel") } else { format!("{others}{panels} panels") };
    let score = format!("score {old_score:.0} → {new_score:.0}");
    if drop_db >= 0.5 {
        format!("Auto-place moved {what}: early reflections at the seat {drop_db:.1} dB weaker, {score}.")
    } else {
        format!("Auto-place moved {what}: {score}.")
    }
}

/// How Left, Right and the seat stand now, and what the rules for it came to.
fn spacing_text(layout: &Layout, found: SpacingFound) -> Option<String> {
    let s = spacing(layout)?;
    let len = units::len;
    let how = match found {
        SpacingFound::Kept | SpacingFound::Set => "",
        SpacingFound::Narrower => " The full width did not fit.",
        SpacingFound::NoRoom => " Left, Right and the seat stay: no place in this room keeps to all the settings.",
    };
    let sides = len(s.sides.0.min(s.sides.1));
    Some(format!(
        "Speakers {} apart, {} from the seat, {sides} from the side walls.{how}",
        len(s.apart),
        len(s.to_seat)
    ))
}

pub(super) fn on_optimize_finished(
    ui: &AppWindow,
    ctrl: &Rc<RefCell<Controller>>,
    opt_gen: u64,
    start_layout: Layout,
    old_score: f64,
    result: Option<(Placement, f64)>,
) {
    let outcome = {
        let mut c = ctrl.borrow_mut();
        if opt_gen != c.opt_gen {
            return;
        }
        c.optimizing = false;
        // Moving the seat or a speaker off a bed or desk is worth it even if it costs points.
        let freed = |best: &Layout| blocked_by_objects(&start_layout) && !blocked_by_objects(best);
        match result {
            Some((
                Placement { layout: best, panels_moved, reflections_drop_db, spacing: found, way_cleared },
                new_score,
            )) if best != start_layout
                && (panels_moved > 0
                    || new_score > old_score + 0.25
                    || freed(&best)
                    || way_cleared
                    || matches!(found, SpacingFound::Set | SpacingFound::Narrower)) =>
            {
                let freed_lower = freed(&best) && new_score < old_score;
                let tip = PlannerTip {
                    kind: if freed_lower { 0 } else { 1 },
                    lab_id: -1,
                    detail: {
                        let mut detail = spacing_text(&best, found).unwrap_or_default();
                        if freed_lower {
                            let why = "The best spots were under furniture. Pin what must stay, or move the \
                                       furniture, to compare.";
                            detail = format!("{why} {detail}").trim_end().to_string();
                        }
                        detail.into()
                    },
                    text: if freed(&best) {
                        if freed_lower {
                            format!("Auto-place moved items off the furniture: score {old_score:.0} → {new_score:.0}.")
                        } else {
                            format!("Auto-place moved things off the furniture and raised the score to {new_score:.0}.")
                        }
                    } else if panels_moved > 0 {
                        let others_too = best.seat != start_layout.seat || best.speakers != start_layout.speakers;
                        panels_moved_text(panels_moved, others_too, reflections_drop_db, old_score, new_score)
                    } else if way_cleared && !matches!(found, SpacingFound::Set | SpacingFound::Narrower) {
                        format!(
                            "Auto-place moved a subwoofer out of the way from the door: score {old_score:.0} → {new_score:.0}."
                        )
                    } else if new_score.round() > old_score.round() {
                        format!("Auto-place raised the score from {old_score:.0} to {new_score:.0}.")
                    } else if new_score < old_score {
                        format!(
                            "Auto-place set the seat and speakers by its settings: score {old_score:.0} → {new_score:.0}."
                        )
                    } else {
                        format!("Auto-place fine-tuned the layout (+{:.1} points).", new_score - old_score)
                    }
                    .into(),
                };
                Ok((best, tip))
            }
            Some((placement, _)) => {
                let any_pinned = c.layout.seat_pinned
                    || c.layout.speakers.iter().any(|sp| sp.pinned)
                    || c.layout.objects.iter().any(|o| o.pinned && o.kind.is_wall_panel());
                let mains_play = c.layout.speakers.iter().any(|s| !s.disabled && !s.role.is_sub());
                let no_wall = mains_play && c.layout.objects.iter().any(|o| panel_off_the_wall(c.layout.room, o));
                let text = if placement.spacing == SpacingFound::NoRoom {
                    "Auto-place found nothing better."
                } else if no_wall {
                    "No open wall has room for the panels that stand in the room."
                } else if any_pinned {
                    "Already the best layout the model finds with these pins."
                } else {
                    "Already the best layout the model finds."
                };
                let detail = spacing_text(&start_layout, placement.spacing).unwrap_or_default();
                let text = if detail.is_empty() { text.to_string() } else { format!("{text} {detail}") };
                c.banner_tip = Some(PlannerTip { kind: 0, text: text.as_str().into(), detail: "".into(), lab_id: -1 });
                Err((build_tips(&c.analysis, c.banner_tip.as_ref()), Some((0, text.to_string()))))
            }
            None => Err((build_tips(&c.analysis, c.banner_tip.as_ref()), None)),
        }
    };

    ui.global::<Planner>().set_optimizing(false);
    match outcome {
        Ok((best, tip)) => {
            start_move_animation(ctrl, best, AUTO_PLACE_ANIM_MS, Some(tip));
        }
        Err((tips, toast)) => {
            ui.global::<Planner>().set_tips(ModelRc::new(VecModel::from(tips)));
            if let Some((kind, text)) = toast {
                item_ops::show_toast(ctrl, kind, text);
            }
        }
    }
}

pub(super) fn apply_history_step(ctrl: &Rc<RefCell<Controller>>, is_undo: bool) {
    // A move still shown becomes the last step first: undo then takes it back.
    finish_move(ctrl);
    let (ui, patch) = {
        let mut c = ctrl.borrow_mut();
        let current = c.layout.clone();
        let restored = if is_undo { c.undo.undo(current) } else { c.undo.redo(current) };
        let Some(next) = restored else { return };
        let opt_stopped = c.cancel_optimize();
        c.ghost_timer.stop();
        c.ghost_curve.clear();
        c.banner_tip = None;
        c.axis_locks.clear();
        c.sub_drag_start_layout = None;
        c.orient_drag_start_layout = None;
        let rating_limits = c.layout.rating_limits;
        c.layout = next;
        c.layout.rating_limits = rating_limits;
        c.sync_active_walls();
        let n = item_count(&c.layout);
        c.selection.clamp_to_count(n);
        c.run_analyze();
        let mut patch = prepare_full_patch(&mut c, true);
        patch.sync_options = Some((
            c.layout.area as i32,
            c.layout.seat_style.index(),
            c.layout.eq.index(),
            liveliness_index(c.layout.rt60_s),
            c.layout.bass_shelf_db.round().clamp(0.0, 10.0) as i32,
        ));
        if opt_stopped {
            patch.optimizing = Some(false);
        }
        (c.ui.upgrade(), patch)
    };
    if let Some(ui) = ui {
        patch.apply(&ui);
    }
    request_heatmap(ctrl, false, true);
    schedule_save(ctrl);
}
