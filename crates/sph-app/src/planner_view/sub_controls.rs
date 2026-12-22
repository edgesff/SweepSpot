//! Room planner subwoofer integration panel state, callbacks, and Bass Graphs two-way sync.

use super::selection::prepare_cards_update;
use super::{
    build_selection_card_with_locks, commit_edit, finish_move, prepare_analysis_patch, prepare_full_patch,
    request_heatmap, schedule_save, speaker_color, with_active, Controller, UiPatch,
};
use crate::{AppWindow, Planner, PlannerSubItem};
use slint::ComponentHandle;
use sph_core::planner::{Analysis, Layout, PlannedSubAlignment};
use sph_core::sub_config::{
    clamp_crossover_hz, parse_crossover_hz, parse_phase_deg, CrossoverFilterMode, SubHardwareReadout, SubTune,
};
use std::cell::RefCell;
use std::rc::Rc;

/// Subwoofer integration UI state pushed into the `Planner` global.
pub(super) struct SubPanelPatch {
    pub has_subs: bool,
    pub auto_align: bool,
    pub use_delay: bool,
    pub auto_crossover: bool,
    pub crossover_hz: i32,
    pub effective_crossover_hz: i32,
    pub filter_mode: i32,
    pub summary: String,
    pub items: Vec<PlannerSubItem>,
    pub selected_is_sub: bool,
    pub selected_delay_ms: f32,
    pub selected_gain_db: f32,
    pub selected_invert: bool,
    pub selected_phase_deg: f32,
    pub selected_hw: String,
}

pub(super) fn align_for_speaker(layout: &Layout, analysis: &Analysis, sp_idx: usize) -> PlannedSubAlignment {
    let eff_fc = clamp_crossover_hz(analysis.effective_crossover_hz);
    analysis.sub_alignments.iter().find(|a| a.speaker_index == sp_idx).copied().unwrap_or_else(|| {
        let mut t = layout.speakers[sp_idx].sub_tune.clamped();
        if !layout.sub_use_delay {
            t.delay_ms = 0.0;
        }
        let tune_phase_deg = t.effective_phase_deg();
        let d = layout.speakers[sp_idx].bass_pos().dist(&layout.seat);
        let hw = SubHardwareReadout::compute(t.delay_ms, eff_fc, sph_core::SPEED_OF_SOUND, Some(d));
        PlannedSubAlignment {
            speaker_index: sp_idx,
            delay_ms: t.delay_ms,
            total_delay_ms: t.delay_ms,
            invert: (tune_phase_deg - 180.0).abs() < 0.5,
            tune_phase_deg,
            gain_db: t.gain_db,
            distance_m: d,
            avr_distance_m: hw.avr_distance_m.unwrap_or(d),
            phase_deg: hw.phase_deg,
        }
    })
}

pub(super) fn sub_card_fields(
    layout: &Layout,
    analysis: &Analysis,
    item_idx: usize,
) -> (bool, f32, f32, bool, f32, String) {
    let eff_fc = clamp_crossover_hz(analysis.effective_crossover_hz);
    let sel_sp_idx = item_idx.checked_sub(1).filter(|&i| i < layout.speakers.len());
    match sel_sp_idx {
        Some(idx) if layout.speakers[idx].role.is_sub() => {
            let sp = &layout.speakers[idx];
            let al = align_for_speaker(layout, analysis, idx);
            let hw_text = if sp.disabled {
                "Disabled — ignored by bass & Auto-place".to_string()
            } else if !layout.sub_use_delay {
                format!("Phase {:.0}° · Delay disabled", al.tune_phase_deg)
            } else {
                let avr = format!("AVR {}", sph_core::units::len(al.avr_distance_m));
                let ph = if al.phase_deg.abs() < 0.5 { "0°".to_string() } else { format!("{:+.0}°", al.phase_deg) };
                if (al.total_delay_ms - al.delay_ms).abs() >= 0.05 {
                    format!("{avr} · DSP {:+.2} ms · {ph} @ {eff_fc:.0} Hz", al.total_delay_ms)
                } else {
                    format!("{avr} · {ph} @ {eff_fc:.0} Hz")
                }
            };
            (true, al.delay_ms as f32, al.gain_db as f32, al.invert, al.tune_phase_deg as f32, hw_text)
        }
        _ => (false, 0.0, 0.0, false, 0.0, String::new()),
    }
}

pub(super) fn build_sub_panel(
    layout: &Layout,
    analysis: &Analysis,
    selected: Option<usize>,
    is_selected: impl Fn(usize) -> bool,
) -> SubPanelPatch {
    let eff_fc = clamp_crossover_hz(analysis.effective_crossover_hz);
    let sub_indices: Vec<usize> =
        layout.speakers.iter().enumerate().filter(|(_, s)| s.role.is_sub()).map(|(i, _)| i).collect();
    let has_subs = !sub_indices.is_empty();

    let mut items = Vec::with_capacity(sub_indices.len());
    for &sp_idx in &sub_indices {
        let sp = &layout.speakers[sp_idx];
        let item_idx = 1 + sp_idx;
        let summary = if sp.disabled {
            "Disabled".to_string()
        } else {
            let al = align_for_speaker(layout, analysis, sp_idx);
            let gain = if al.gain_db.abs() >= 0.05 { format!(" · {:+.1} dB", al.gain_db) } else { String::new() };
            if layout.sub_use_delay {
                let ph =
                    if al.tune_phase_deg >= 0.5 { format!(" · {:.0}°", al.tune_phase_deg) } else { String::new() };
                format!("{:+.2} ms{ph}{gain}", al.delay_ms)
            } else {
                format!("{:.0}°{gain}", al.tune_phase_deg)
            }
        };
        items.push(PlannerSubItem {
            item_index: item_idx as i32,
            label: {
                if let Some(custom) = layout.speaker_custom_name(sp_idx) {
                    custom.into()
                } else {
                    layout.speaker_display_name(sp_idx).replace("Subwoofer", "Sub").into()
                }
            },
            summary: summary.into(),
            color: speaker_color(&layout.speakers, sp_idx),
            selected: is_selected(item_idx),
        });
    }

    let any_active_sub = sub_indices.iter().any(|&i| !layout.speakers[i].disabled);
    let summary = if !has_subs {
        String::new()
    } else if !any_active_sub {
        "Disabled".to_string()
    } else if layout.auto_align_subs {
        if analysis.scores.bass_band.is_none() && !layout.rating_limits.is_auto() {
            "Outside rating range".to_string()
        } else if let Some(before) = analysis.sub_align_rms_before_db {
            if before - analysis.scores.rough_db >= 0.15 {
                format!("Auto · ±{before:.1} → ±{:.1} dB", analysis.scores.rough_db)
            } else {
                "Auto-aligned".to_string()
            }
        } else {
            "Auto-aligned".to_string()
        }
    } else {
        "Manual".to_string()
    };

    let (selected_is_sub, selected_delay_ms, selected_gain_db, selected_invert, selected_phase_deg, selected_hw) =
        selected.map_or((false, 0.0, 0.0, false, 0.0, String::new()), |idx| sub_card_fields(layout, analysis, idx));

    SubPanelPatch {
        has_subs,
        auto_align: layout.auto_align_subs,
        use_delay: layout.sub_use_delay,
        auto_crossover: layout.auto_crossover,
        crossover_hz: clamp_crossover_hz(layout.crossover_hz) as i32,
        effective_crossover_hz: eff_fc as i32,
        filter_mode: layout.crossover_mode.index(),
        summary,
        items,
        selected_is_sub,
        selected_delay_ms,
        selected_gain_db,
        selected_invert,
        selected_phase_deg,
        selected_hw,
    }
}

pub(super) fn apply_sub_panel(p: &Planner, sp: SubPanelPatch) {
    p.set_has_subs(sp.has_subs);
    p.set_sub_auto_align(sp.auto_align);
    p.set_sub_use_delay(sp.use_delay);
    p.set_sub_auto_crossover(sp.auto_crossover);
    p.set_sub_crossover_hz(sp.crossover_hz);
    p.set_sub_effective_crossover_hz(sp.effective_crossover_hz);
    p.set_sub_filter_mode(sp.filter_mode);
    p.set_sub_align_summary(sp.summary.into());
    super::sync_model(p.get_sub_items(), |m| p.set_sub_items(m), sp.items);
    p.set_selected_is_sub(sp.selected_is_sub);
    p.set_selected_sub_delay_ms(sp.selected_delay_ms);
    p.set_selected_sub_gain_db(sp.selected_gain_db);
    p.set_selected_sub_invert(sp.selected_invert);
    p.set_selected_sub_phase_deg(sp.selected_phase_deg);
    p.set_selected_sub_hw(sp.selected_hw.into());
}

/// Seed every subwoofer's manual `sub_tune` from the current auto-aligned solution and switch
/// `auto_align_subs` to `false` so editing a slider never causes a jump.
pub(super) fn seed_manual_from_auto(c: &mut Controller) {
    if !c.layout.auto_align_subs {
        return;
    }
    c.ensure_analysis();
    for al in &c.analysis.sub_alignments {
        if let Some(sp) = c.layout.speakers.get_mut(al.speaker_index) {
            if sp.role.is_sub() {
                sp.sub_tune = al.tune();
            }
        }
    }
    c.layout.auto_align_subs = false;
}

/// Fast live slider drag update: mutates `sub_tune`, re-runs bass analysis, and updates cards
/// in-place without pushing undo steps or spawning heatmap/acoustics workers.
pub(super) fn live_edit_sub_at_item(
    ctrl: &Rc<RefCell<Controller>>,
    item_idx: usize,
    mutate: impl FnOnce(&mut SubTune),
) {
    finish_move(ctrl);
    let (ui, patch) = {
        let mut c = ctrl.borrow_mut();
        let Some(sp_idx) = item_idx.checked_sub(1).filter(|&i| i < c.layout.speakers.len()) else {
            return;
        };
        if !c.layout.speakers[sp_idx].role.is_sub() {
            return;
        }
        let was_auto = c.layout.auto_align_subs;
        let prev_layout = if c.sub_drag_start_layout.is_none() { Some(c.layout.clone()) } else { None };
        let before_tune = c.layout.speakers[sp_idx].sub_tune;
        seed_manual_from_auto(&mut c);
        mutate(&mut c.layout.speakers[sp_idx].sub_tune);
        c.layout.speakers[sp_idx].sub_tune = c.layout.speakers[sp_idx].sub_tune.clamped();
        if !was_auto && c.layout.speakers[sp_idx].sub_tune == before_tune {
            return;
        }
        let opt_stopped = c.cancel_optimize();
        c.stop_move_animation();
        if let Some(prev) = prev_layout {
            c.sub_drag_start_layout = Some(prev);
        }
        c.run_analyze();
        let mut patch = UiPatch::empty();
        if opt_stopped {
            patch.optimizing = Some(false);
        }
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

/// Commit a subwoofer slider release (or discrete button edit) with a single undo step and
/// background heatmap/save refresh.
pub(super) fn finish_sub_edit_at_item(
    ctrl: &Rc<RefCell<Controller>>,
    item_idx: usize,
    mutate: impl FnOnce(&mut SubTune),
) {
    let had_drag = ctrl.borrow().sub_drag_start_layout.is_some();
    if !had_drag {
        edit_sub_at_item(ctrl, item_idx, mutate);
        return;
    }
    let (ui, patch) = {
        let mut c = ctrl.borrow_mut();
        let prev = c.sub_drag_start_layout.take();
        let Some(sp_idx) = item_idx.checked_sub(1).filter(|&i| i < c.layout.speakers.len()) else {
            return;
        };
        if !c.layout.speakers[sp_idx].role.is_sub() {
            return;
        }
        let opt_stopped = c.cancel_optimize();
        c.stop_move_animation();
        seed_manual_from_auto(&mut c);
        mutate(&mut c.layout.speakers[sp_idx].sub_tune);
        c.layout.speakers[sp_idx].sub_tune = c.layout.speakers[sp_idx].sub_tune.clamped();
        if let Some(p) = prev {
            if p != c.layout {
                c.push_undo_step(p);
            }
        }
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
    request_heatmap(ctrl, false, true);
    schedule_save(ctrl);
}

pub(super) fn edit_sub_at_item(ctrl: &Rc<RefCell<Controller>>, item_idx: usize, mutate: impl FnOnce(&mut SubTune)) {
    commit_edit(ctrl, None, |c| {
        let Some(sp_idx) = item_idx.checked_sub(1).filter(|&i| i < c.layout.speakers.len()) else {
            return false;
        };
        if !c.layout.speakers[sp_idx].role.is_sub() {
            return false;
        }
        seed_manual_from_auto(c);
        mutate(&mut c.layout.speakers[sp_idx].sub_tune);
        c.layout.speakers[sp_idx].sub_tune = c.layout.speakers[sp_idx].sub_tune.clamped();
        true
    });
}

fn edit_selected_sub(ctrl: &Rc<RefCell<Controller>>, mutate: impl FnOnce(&mut SubTune)) {
    let sel = ctrl.borrow().selection.primary();
    if let Some(item_idx) = sel {
        edit_sub_at_item(ctrl, item_idx, mutate);
    }
}

pub(super) fn connect_sub_callbacks(ui: &AppWindow, ctrl: &Rc<RefCell<Controller>>) {
    let p = ui.global::<Planner>();

    {
        let ctrl = ctrl.clone();
        p.on_sub_auto_align_toggled(move |enabled| {
            commit_edit(&ctrl, None, |c| {
                if enabled {
                    c.layout.auto_align_subs = true;
                } else {
                    seed_manual_from_auto(c);
                }
                true
            });
        });
    }
    {
        let ctrl = ctrl.clone();
        p.on_sub_use_delay_toggled(move |enabled| {
            commit_edit(&ctrl, None, |c| {
                if c.layout.sub_use_delay == enabled {
                    return false;
                }
                c.layout.sub_use_delay = enabled;
                if !enabled {
                    for sp in &mut c.layout.speakers {
                        if sp.role.is_sub() {
                            sp.sub_tune.delay_ms = 0.0;
                        }
                    }
                }
                true
            });
        });
    }
    {
        let ctrl = ctrl.clone();
        p.on_sub_auto_crossover_toggled(move |enabled| {
            commit_edit(&ctrl, None, |c| {
                if !enabled && c.layout.auto_crossover {
                    // Seed manual crossover from the auto-selected frequency.
                    c.ensure_analysis();
                    c.layout.crossover_hz = clamp_crossover_hz(c.analysis.effective_crossover_hz);
                }
                c.layout.auto_crossover = enabled;
                true
            });
        });
    }
    {
        let ctrl = ctrl.clone();
        p.on_sub_crossover_hz_changed(move |hz| {
            commit_edit(&ctrl, None, |c| {
                c.layout.auto_crossover = false;
                c.layout.crossover_hz = clamp_crossover_hz(hz as f64);
                true
            });
        });
    }
    {
        let ctrl = ctrl.clone();
        p.on_sub_crossover_text_entered(move |txt| {
            let Some(hz) = parse_crossover_hz(&txt) else {
                // Re-sync invalid input back to current value.
                commit_edit(&ctrl, None, |_| false);
                return;
            };
            commit_edit(&ctrl, None, |c| {
                c.layout.auto_crossover = false;
                c.layout.crossover_hz = hz;
                true
            });
        });
    }
    {
        let ctrl = ctrl.clone();
        p.on_sub_filter_mode_changed(move |idx| {
            commit_edit(&ctrl, None, |c| {
                c.layout.crossover_mode = CrossoverFilterMode::from_index(idx);
                true
            });
        });
    }
    {
        let ctrl = ctrl.clone();
        p.on_selected_sub_delay_changed(move |v| {
            edit_selected_sub(&ctrl, |t| t.delay_ms = v as f64);
        });
    }
    {
        let ctrl = ctrl.clone();
        p.on_selected_sub_gain_changed(move |v| {
            edit_selected_sub(&ctrl, |t| t.gain_db = v as f64);
        });
    }
    {
        let ctrl = ctrl.clone();
        p.on_selected_sub_phase_changed(move |v| {
            edit_selected_sub(&ctrl, |t| t.set_phase_deg(v as f64));
        });
    }
    {
        let ctrl = ctrl.clone();
        p.on_selected_sub_phase_text_entered(move |txt| {
            let Some(deg) = parse_phase_deg(&txt) else {
                commit_edit(&ctrl, None, |_| false);
                return;
            };
            edit_selected_sub(&ctrl, |t| t.set_phase_deg(deg));
        });
    }
    {
        let ctrl = ctrl.clone();
        p.on_selected_sub_invert_toggled(move |inv| {
            edit_selected_sub(&ctrl, |t| t.set_phase_deg(if inv { 180.0 } else { 0.0 }));
        });
    }
    {
        let ctrl = ctrl.clone();
        p.on_selected_sub_reset(move || {
            edit_selected_sub(&ctrl, |t| *t = SubTune::default());
        });
    }
}

// ------------------------------------------------------------------------------------------
// Public two-way sync API called by Bass Graphs (Planner mode)
// ------------------------------------------------------------------------------------------

pub fn set_sub_auto_align(enabled: bool) {
    with_active(|ctrl| {
        commit_edit(&ctrl, None, |c| {
            if enabled {
                c.layout.auto_align_subs = true;
            } else {
                seed_manual_from_auto(c);
            }
            true
        });
    });
}

pub fn set_sub_use_delay(enabled: bool) {
    with_active(|ctrl| {
        commit_edit(&ctrl, None, |c| {
            if c.layout.sub_use_delay == enabled {
                return false;
            }
            c.layout.sub_use_delay = enabled;
            if !enabled {
                for sp in &mut c.layout.speakers {
                    if sp.role.is_sub() {
                        sp.sub_tune.delay_ms = 0.0;
                    }
                }
            }
            true
        });
    });
}

pub fn set_sub_auto_crossover(enabled: bool) {
    with_active(|ctrl| {
        commit_edit(&ctrl, None, |c| {
            if !enabled && c.layout.auto_crossover {
                c.ensure_analysis();
                c.layout.crossover_hz = clamp_crossover_hz(c.analysis.effective_crossover_hz);
            }
            c.layout.auto_crossover = enabled;
            true
        });
    });
}

pub fn set_sub_crossover_hz(hz: f64) {
    with_active(|ctrl| {
        commit_edit(&ctrl, None, |c| {
            c.layout.auto_crossover = false;
            c.layout.crossover_hz = clamp_crossover_hz(hz);
            true
        });
    });
}

pub fn set_sub_filter_mode(mode: CrossoverFilterMode) {
    with_active(|ctrl| {
        commit_edit(&ctrl, None, |c| {
            c.layout.crossover_mode = mode;
            true
        });
    });
}

pub fn live_set_sub_tune(speaker_index: usize, mutate: impl FnOnce(&mut SubTune)) {
    with_active(|ctrl| {
        let on_planner = ctrl.borrow().ui.upgrade().is_none_or(|u| u.get_app_mode() == 0);
        if on_planner {
            live_edit_sub_at_item(&ctrl, speaker_index + 1, mutate);
            return;
        }
        // Bass Graphs tab is active: mutate layout in-place without planner analyze/patch churn.
        finish_move(&ctrl);
        let mut c = ctrl.borrow_mut();
        if c.layout.speakers.get(speaker_index).is_none_or(|s| !s.role.is_sub()) {
            return;
        }
        if c.sub_drag_start_layout.is_none() {
            c.sub_drag_start_layout = Some(c.layout.clone());
        }
        seed_manual_from_auto(&mut c);
        mutate(&mut c.layout.speakers[speaker_index].sub_tune);
        c.layout.speakers[speaker_index].sub_tune = c.layout.speakers[speaker_index].sub_tune.clamped();
        let opt_stopped = c.cancel_optimize();
        c.stop_move_animation();
        let ui = opt_stopped.then(|| c.ui.upgrade()).flatten();
        drop(c);
        if let Some(ui) = ui {
            ui.global::<Planner>().set_optimizing(false);
        }
    });
}

pub fn finish_set_sub_tune(speaker_index: usize, mutate: impl FnOnce(&mut SubTune)) {
    with_active(|ctrl| {
        finish_sub_edit_at_item(&ctrl, speaker_index + 1, mutate);
    });
}
