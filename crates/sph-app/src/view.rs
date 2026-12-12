//! Everything the UI shows, derived from the state: positions, results, the bass system,
//! receiver settings, the signal-chain check and the room view.

use crate::app::{default_geometry, hide_tip, model, set_status, Shared, State, ERROR, OK, SMOOTHING};
use crate::model::{Eval, Position, Take};
use crate::plot::{self, channel_color, RoomMarker, TargetMode, View};
use crate::session::TakeKind;
use crate::settings::Settings;
use crate::{
    AppWindow, BestPick, ChipItem, CrossoverOption, HintItem, LegendItem, PartItem, PositionItem, SettingRow,
    SpeakerCard,
};
use slint::{ComponentHandle, SharedString, Weak};
use sph_core::assess::{bass_members, mic_pattern, ComponentKind, SystemView};
use sph_core::channels::Role;
use sph_core::crossover::CrossoverRecommendation;
use sph_core::groupdelay::{longest_ringing, ringing_decays, Ringing, TimeFrequencyMap, BASS_TF, RINGING_DROP_DB};
use sph_core::insights::{bass_grid, HintKind, SpeakerReport};
use sph_core::ranking::Verdict;
use sph_core::room::{
    bass_map, describe_move, fit, BassMap, Ceiling, CutoutCorner, Footprint, Geometry, MapRequest, Point3,
    PredictMember,
};
use sph_core::score::{EqPlan, RINGING_BAD_MS, RINGING_GOOD_MS, SW_BASS, SW_REFLECTIONS, SW_RINGING, SW_TONAL};
use sph_core::stereo_sub::{phase_deg_at_hz, StereoSubKind};
use sph_core::sum::{MemberCfg, Xover};
use std::collections::BTreeMap;
use std::fmt::Write as _;

/// Change in ringing (ms) worth pointing out between positions.
const RINGING_CHANGE_MS: f64 = 15.0;

/// Time–frequency map settings for `view`: start and end (ms) and bandwidth q.
fn tf_params(view: View) -> (f64, f64, f64) {
    match view {
        View::Full => (-5.0, 120.0, 5.0),
        View::Bass => BASS_TF,
    }
}

/// "47 Hz · 228 ms" (with ">" when it had not faded by the end of the analysis).
fn ringing_text(r: &Ringing) -> String {
    format!("{:.0} Hz · {}{:.0} ms", r.freq_hz, if r.open { "> " } else { "" }, r.decay_ms)
}

fn pct(p: f64) -> String {
    if p >= 0.995 {
        ">99%".to_string()
    } else if p < 0.01 {
        "<1%".to_string()
    } else {
        format!("{:.0}%", p * 100.0)
    }
}

// ------------------------------------------------------------------------------------------
// Ranking helpers
// ------------------------------------------------------------------------------------------

/// Every output channel measured in any position, with its label, in channel order.
pub fn all_channels(st: &State) -> Vec<(usize, String)> {
    let mut map: BTreeMap<usize, String> = BTreeMap::new();
    for p in &st.positions {
        for s in &p.report().speakers {
            map.entry(s.channel).or_insert_with(|| s.label.clone());
        }
    }
    map.into_iter().collect()
}

/// Score of a position under a ranking focus (whole position or one speaker's channel).
fn focus_score(p: &Position, focus: Option<usize>) -> Option<f64> {
    match focus {
        None => p.score(),
        Some(ch) => p.speaker_score(ch),
    }
}

/// Best position for one speaker by its own score (earliest wins ties).
fn best_by_speaker(st: &State, channel: usize) -> Option<usize> {
    let mut best: Option<(usize, f64)> = None;
    for (i, p) in st.positions.iter().enumerate() {
        if let Some(s) = p.speaker_score(channel) {
            if best.is_none_or(|(_, b)| s > b + 1e-9) {
                best = Some((i, s));
            }
        }
    }
    best.map(|(i, _)| i)
}

fn count_with(st: &State, channel: usize) -> usize {
    st.positions.iter().filter(|p| p.speaker(channel).is_some()).count()
}

/// The best position in the current focus, if there is anything to compare.
pub fn best_index(st: &State) -> Option<usize> {
    match st.focus {
        None if st.positions.len() >= 2 => st.ranking.ranked.as_ref().map(|r| r.leader),
        None => None,
        Some(ch) => (count_with(st, ch) >= 2).then(|| best_by_speaker(st, ch)).flatten(),
    }
}

/// The overall leader (whole positions), if there are at least two.
fn leader(st: &State) -> Option<usize> {
    (st.positions.len() >= 2).then(|| st.ranking.ranked.as_ref().map(|r| r.leader)).flatten()
}

fn best_for(st: &State, channel: usize) -> Option<usize> {
    (count_with(st, channel) >= 2).then(|| best_by_speaker(st, channel)).flatten()
}

fn prev_with(st: &State, i: usize, channel: usize) -> Option<usize> {
    (0..i).rev().find(|&j| st.positions[j].speaker(channel).is_some())
}

/// Two scores differ by more than their noise (90 % one-sided).
fn significant(a: f64, sa: f64, b: f64, sb: f64) -> bool {
    (a - b).abs() > sph_core::ranking::Z_CLEAR * (sa * sa + sb * sb).sqrt()
}

fn sigma_of(p: &Position) -> f64 {
    p.eval.as_ref().map_or(0.0, |e| e.sigma)
}

// ------------------------------------------------------------------------------------------
// Positions list
// ------------------------------------------------------------------------------------------

pub fn push_all(ui: &AppWindow, st: &State) {
    push_positions(ui, st);
    push_results(ui, st);
    push_chain(ui, st);
    push_room(ui, st);
    push_session_label(ui, st);
}

pub fn push_session_label(ui: &AppWindow, st: &State) {
    let takes: usize = st.positions.iter().map(|p| p.takes.len()).sum();
    let label = match (&st.session_path, takes) {
        (_, 0) => String::new(),
        (Some(p), _) => format!(
            "{} · {takes} take{} · saved automatically",
            p.file_name().map_or_else(String::new, |n| n.to_string_lossy().to_string()),
            if takes == 1 { "" } else { "s" }
        ),
        (None, _) => {
            format!("{takes} take{} · kept automatically, also after closing", if takes == 1 { "" } else { "s" })
        }
    };
    ui.set_session_label(label.into());
}

/// Compact chip label: "Left", "Right", or "Ch 3" for multichannel names.
pub(crate) fn short_label(s: &SpeakerReport) -> String {
    match s.role {
        Role::Other => match s.label.split_once(" · ") {
            Some((ch, _)) => ch.to_string(),
            None => s.label.clone(),
        },
        r => r.short().to_string(),
    }
}

pub fn push_positions(ui: &AppWindow, st: &State) {
    hide_tip(ui);
    let best = best_index(st);
    let tied: Vec<usize> = match (st.focus, &st.ranking.ranked) {
        (None, Some(r)) if st.positions.len() >= 2 && r.tied.len() > 1 => r.tied.clone(),
        _ => Vec::new(),
    };
    let items: Vec<PositionItem> = st
        .positions
        .iter()
        .enumerate()
        .map(|(i, p)| {
            let chips: Vec<ChipItem> = p
                .report()
                .speakers
                .iter()
                .map(|s| {
                    let now = p.speaker_score(s.channel).unwrap_or(s.score.total);
                    let prev = prev_with(st, i, s.channel);
                    let delta = prev.and_then(|j| st.positions[j].speaker_score(s.channel)).map(|v| now - v);
                    let is_best = best_for(st, s.channel) == Some(i);
                    let mut tip = format!("{}: {:.0}/100 (this speaker on its own)", s.label, now);
                    if let (Some(d), Some(j)) = (delta, prev) {
                        let what = if d >= 0.5 {
                            "better"
                        } else if d <= -0.5 {
                            "worse"
                        } else {
                            "unchanged"
                        };
                        let _ = write!(tip, ", {what} by {:.0} since {}", d.abs(), st.positions[j].name);
                    }
                    if let Some(d) = p.main().link.as_ref().and_then(|l| l.displacement_m.get(&s.channel)) {
                        if d.abs() >= 0.02 {
                            let _ = write!(
                                tip,
                                "\nMoved {:.0} cm {} the seat",
                                d.abs() * 100.0,
                                if *d < 0.0 { "closer to" } else { "farther from" }
                            );
                        }
                    }
                    if is_best {
                        let _ = write!(tip, ". Best placement found so far for {}.", s.label);
                    }
                    if let Some(n) = p.speaker_notes.get(&s.channel).filter(|n| !n.trim().is_empty()) {
                        let _ = write!(tip, "\nNote: {}", n.trim());
                    }
                    ChipItem {
                        label: short_label(s).into(),
                        color: channel_color(s.channel),
                        score: now as f32,
                        has_delta: delta.is_some(),
                        delta: delta.unwrap_or(0.0) as f32,
                        best: is_best,
                        tip: tip.into(),
                    }
                })
                .collect();
            let score = focus_score(p, st.focus);
            let delta = match st.focus {
                None => (i > 0).then(|| p.score().zip(st.positions[i - 1].score()).map(|(a, b)| a - b)).flatten(),
                Some(ch) => score
                    .and_then(|s| prev_with(st, i, ch).and_then(|j| st.positions[j].speaker_score(ch)).map(|v| s - v)),
            };
            let mut meta = Vec::new();
            let mut warn = false;
            if st.focus.is_none() {
                if let Some(e) = &p.eval {
                    meta.push(format!("±{:.1}", e.sigma));
                    if st.positions.len() >= 2 {
                        meta.push(format!("{} best", pct(e.p_best)));
                    }
                }
            }
            let n = p.takes.len();
            let points = p.points().len();
            if n > 1 {
                meta.push(if points > 1 { format!("{n} takes · {points} mic points") } else { format!("{n} takes") });
            }
            if p.main().link.as_ref().is_some_and(|l| l.mic_moved_suspected) {
                meta.push("mic moved?".to_string());
                warn = true;
            }
            PositionItem {
                title: p.name.clone().into(),
                note: p.display_note().into(),
                score: score.unwrap_or(0.0) as f32,
                has_score: score.is_some(),
                has_delta: delta.is_some(),
                delta: delta.unwrap_or(0.0) as f32,
                best: best == Some(i),
                tied: tied.contains(&i) && best != Some(i),
                meta: meta.join(" · ").into(),
                meta_warn: warn,
                chips: model(chips),
            }
        })
        .collect();
    let chip_max = st.positions.iter().map(|p| p.report().speakers.len()).max().unwrap_or(0);
    ui.set_chip_max(chip_max as i32);
    ui.set_positions(model(items));
    ui.set_selected_position(st.selected.map_or(-1, |s| s as i32));
    ui.set_best_index(best.map_or(-1, |b| b as i32));
    let mut focus: Vec<SharedString> = vec!["All speakers".into()];
    focus.extend(all_channels(st).into_iter().map(|(_, l)| SharedString::from(l)));
    ui.set_focus_options(model(focus));
}

// ------------------------------------------------------------------------------------------
// Results
// ------------------------------------------------------------------------------------------

fn clear_results(ui: &AppWindow) {
    ui.set_curves(model(Vec::new()));
    ui.set_parts(model(Vec::new()));
    ui.set_speaker_cards(model(Vec::new()));
    ui.set_best_picks(model(Vec::new()));
    ui.set_general_hints(model(Vec::new()));
    ui.set_change_hints(model(Vec::new()));
    ui.set_quality_line("".into());
    ui.set_timing_notes(model(Vec::new()));
    ui.set_legend(model(Vec::new()));
    ui.set_result_title("".into());
    ui.set_current_note("".into());
    ui.set_show_heatmap(false);
    ui.set_has_system(false);
    ui.set_xover_has_rec(false);
    ui.set_xover_in_chain(false);
    ui.set_xover_rec_label("".into());
    ui.set_xover_rec_index(4);
    ui.set_xover_is_active(false);
    ui.set_xover_current_is_good(false);
    ui.set_xover_capability("".into());
    ui.set_xover_summary("".into());
    ui.set_xover_warning("".into());
    ui.set_xover_options(model(Vec::new()));
    ui.set_alignment_title("Subwoofer settings for this placement".into());
    ui.set_alignment_lines(model(Vec::new()));
    ui.set_receiver_rows(model(Vec::new()));
}

fn apply_plot(ui: &AppWindow, plot: plot::PlotData, caption: String) {
    ui.set_curves(model(plot.curves));
    ui.set_grid_commands(plot.grid.into());
    ui.set_x_ticks(model(plot.x_ticks));
    ui.set_y_ticks(model(plot.y_ticks));
    ui.set_legend(model(plot.legend));
    ui.set_log_f_min(plot.log_f_min);
    ui.set_log_f_max(plot.log_f_max);
    ui.set_y_top(plot.y_top);
    ui.set_y_bottom(plot.y_bottom);
    ui.set_y_unit(plot.y_unit.into());
    match plot.heatmap {
        Some(img) => {
            ui.set_heatmap(img);
            ui.set_show_heatmap(true);
        }
        None => ui.set_show_heatmap(false),
    }
    ui.set_plot_caption(caption.into());
}

fn component_tip(kind: ComponentKind) -> String {
    match kind {
        ComponentKind::BassSmoothness => format!(
            "How even the bass is as you actually hear it: all speakers that play bass together \
             (mains + subwoofers, summed with their real timing and your crossover), over the bass \
             band, averaged over the mic points you measured and penalised when it differs from \
             seat to seat. Narrow peaks count less if you plan room EQ (it can cut them); dips \
             always count (EQ cannot fill a cancellation). ±{:.1} dB scores 100, ±{:.0} dB scores 0.",
            sph_core::score::ROUGH_GOOD_DB,
            sph_core::score::ROUGH_BAD_DB
        ),
        ComponentKind::BassDecay => format!(
            "How long the bass keeps sounding after a note stops, at the frequency that rings \
             longest (time to fade {RINGING_DROP_DB:.0} dB). Long ringing is a room mode excited \
             strongly by this placement, heard as boom or one note that hangs on. Only \
             frequencies your speakers actually play count (from just above their low-end limit). \
             {RINGING_GOOD_MS:.0} ms or shorter scores 100, {RINGING_BAD_MS:.0} ms scores 0."
        ),
        ComponentKind::BassLevel => "Whether the bass of the whole system sits where your preference curve \
            puts it (bass shelf) relative to the midrange. Placement near walls and corners adds \
            bass; this tells you whether that is welcome. A subwoofer's level can be set on the \
            amplifier, so with a sub this only counts what its trim cannot fix."
            .to_string(),
        ComponentKind::Reflections => "Sound bouncing off the desk, floor, side walls or ceiling that arrives \
            1–15 ms after the direct sound (0.7–5 kHz). Strong early reflections cause comb \
            filtering and blur the stereo image. Scored from the strongest one (−18 dB or weaker \
            = 100, −4 dB = 0) and the total early energy, averaged over the main speakers."
            .to_string(),
        ComponentKind::Tonal => "How well the response above the bass follows your preference curve \
            without narrow peaks and dips (300 Hz–12 kHz), and its overall tilt. Narrow \
            irregularities come mostly from reflections and the speakers themselves; the broad \
            balance from toe-in and the distance to the walls."
            .to_string(),
        ComponentKind::Image => "A stable, centred stereo image: both main speakers equally far away (to a \
            few cm), equally loud, sounding alike, and — if the room is drawn in the Room tab — \
            spread at a comfortable angle (about 50–70° between them, seen from the seat)."
            .to_string(),
    }
}

fn part(label: &str, value: Option<f64>, detail: String, tip: &str, weight: f64) -> PartItem {
    PartItem {
        label: label.into(),
        value: value.unwrap_or(0.0) as f32,
        available: value.is_some(),
        detail: detail.into(),
        tip: tip.into(),
        weight: (weight * 100.0) as f32,
    }
}

fn speaker_parts(s: &SpeakerReport, ringing_vs: Option<String>) -> Vec<PartItem> {
    let sc = &s.score;
    let refl_detail = s.early.map_or_else(
        || "not rated".to_string(),
        |e| {
            format!(
                "strongest {:.0} dB @ {:.1} ms ({:.2} m)",
                e.strongest_db, e.strongest_delay_ms, e.strongest_extra_m
            )
        },
    );
    let ringing_detail = match (s.ringing, ringing_vs) {
        (Some(r), Some(vs)) => format!("{} ({vs})", ringing_text(&r)),
        (Some(r), None) => ringing_text(&r),
        _ => "not rated".to_string(),
    };
    let tonal_detail = s.tonal.map_or_else(
        || if s.is_sub { "subwoofer: not rated".to_string() } else { "not rated".to_string() },
        |t| {
            format!(
                "{:.1} dB from curve · peaks/dips {:.1} dB · tilt {:+.1} dB/oct",
                t.target_rms_db, t.nbd_db, t.tilt_vs_target_db_oct
            )
        },
    );
    let band = if s.is_sub { "20–120 Hz" } else { "35–250 Hz" };
    vec![
        part(
            "Bass on its own",
            Some(sc.bass),
            format!("±{:.1} dB, {band}", s.bass_rough_db),
            &component_tip(ComponentKind::BassSmoothness),
            SW_BASS,
        ),
        part("Bass decay", sc.ringing, ringing_detail, &component_tip(ComponentKind::BassDecay), SW_RINGING),
        part("Reflections", sc.reflections, refl_detail, &component_tip(ComponentKind::Reflections), SW_REFLECTIONS),
        part("Tonal balance", sc.tonal, tonal_detail, &component_tip(ComponentKind::Tonal), SW_TONAL),
    ]
}

fn hint_kind(k: HintKind) -> i32 {
    match k {
        HintKind::Dip => 0,
        HintKind::Peak => 1,
        HintKind::Reflection => 2,
        HintKind::BassLevel => 3,
        HintKind::Noise => 4,
        HintKind::Info => 5,
    }
}

fn hint(kind: i32, text: impl Into<SharedString>) -> HintItem {
    HintItem { kind, text: text.into() }
}

/// Absolute distance of `channel` for a take: typed / carried, else relative to the reference.
fn distance_fact(t: &Take, s: &SpeakerReport, c: f64) -> String {
    let rel_cm = s.delay_ms / 1000.0 * c * 100.0;
    match (t.distances.get(&s.channel), s.is_reference) {
        (Some(d), true) => format!("{d:.2} m from mic (REF)"),
        (Some(d), false) => format!("{d:.2} m from mic ({rel_cm:+.1} cm vs REF)"),
        (None, true) => "Timing reference".to_string(),
        (None, false) => format!("{rel_cm:+.1} cm vs REF ({:+.2} ms)", s.delay_ms),
    }
}

pub fn push_results(ui: &AppWindow, st: &State) {
    hide_tip(ui);
    let Some(sel) = st.selected.filter(|s| *s < st.positions.len()) else {
        clear_results(ui);
        return;
    };
    let pos = &st.positions[sel];
    let main = pos.main();
    let r = &main.report;
    let opts = st.options();
    let c = opts.speed_of_sound();
    let lead = leader(st);
    let view = View::from_index(ui.get_view_index());
    let smoothing = SMOOTHING[ui.get_smoothing_index().clamp(0, 3) as usize];
    let calibrated = if st.calibration.is_some() { "calibrated" } else { "uncalibrated" };
    let target = opts.report.target;
    let eval = pos.eval.as_ref();
    let system = eval.and_then(|e| e.assessment.system.as_ref());

    ui.set_tf_speakers(model(r.speakers.iter().map(|s| SharedString::from(s.label.as_str())).collect()));
    let tf_index = (ui.get_tf_speaker().max(0) as usize).min(r.speakers.len().saturating_sub(1));
    ui.set_tf_speaker(tf_index as i32);

    // ---- Graph ----
    let mut timing_notes: Vec<SharedString> = Vec::new();
    let mode = TargetMode::from_index(ui.get_target_mode());
    let compare_idx = match lead {
        Some(b) if ui.get_compare_best() && b != sel => Some(b),
        _ => None,
    };
    match ui.get_graph_tab() {
        1 => match system {
            Some(sv) => {
                let cmp = compare_idx.and_then(|b| {
                    let p = &st.positions[b];
                    p.eval.as_ref()?.assessment.system.as_ref().map(|s| (s, p.name.as_str()))
                });
                let (mains, subs) = bass_members(r);
                let active_fc = if main.data.stereo_sub == StereoSubKind::Separated {
                    main.data.stereo_sub_crossover_hz
                } else {
                    (!mains.is_empty() && !subs.is_empty()).then_some(opts.assess.crossover_hz).flatten()
                };
                let plot = plot::build_system(sv, cmp, Some((target, mode)), active_fc);
                let pts = eval.map_or(1, |e| e.assessment.points.len());
                let area = if pts > 1 { format!(" · average of {pts} mic points") } else { String::new() };
                apply_plot(ui, plot, format!("dB · 1/{smoothing:.0} octave · {calibrated}{area}"));
                if let Some(a) = &sv.alignment {
                    timing_notes.push(
                        format!(
                            "Orange: the subwoofer as measured. Blue: with the suggested settings (crossover band ±{:.1} → ±{:.1} dB).",
                            a.rms_before_db, a.rms_after_db
                        )
                        .into(),
                    );
                }
            }
            None => {
                ui.set_curves(model(Vec::new()));
                ui.set_legend(model(Vec::new()));
                ui.set_show_heatmap(false);
                ui.set_plot_caption("".into());
                timing_notes.push("No bass system to show.".into());
            }
        },
        2 => {
            let (f0, f1) = view.range();
            let map = pos.time_frequency(tf_index, ui.get_view_index(), (f0, f1), tf_params(view));
            let gds = ui.get_tf_gd_line().then(|| pos.group_delays(smoothing));
            let gd = gds.as_ref().and_then(|g| g.get(tf_index)).map(|g| (r.grid.as_slice(), g.total_ms.as_slice()));
            let plot = plot::build_time_frequency(&map, ui.get_tf_normalize(), gd, view);
            let label = r.speakers.get(tf_index).map_or("", |s| s.label.as_str());
            apply_plot(
                ui,
                plot,
                format!(
                    "{label}: energy over time (ms) and frequency · wavelet-like, {:.0} dB range",
                    plot::TF_RANGE_DB
                ),
            );
            timing_notes = ringing_notes(&map, label, tf_params(view).2);
        }
        3 => {
            // The room view is an image; the plot stays empty.
            ui.set_show_heatmap(false);
        }
        _ => {
            let compare = compare_idx.map(|b| (st.positions[b].report(), st.positions[b].name.as_str()));
            let plot = plot::build_response(r, compare, view, Some((target, mode)));
            apply_plot(ui, plot, format!("dB (relative) · 1/{smoothing:.0} octave · {calibrated}"));
        }
    }
    ui.set_timing_notes(model(timing_notes));

    // ---- Hero ----
    let is_best = lead == Some(sel);
    let tied = st.ranking.ranked.as_ref().is_some_and(|r| r.tied.len() > 1 && r.tied.contains(&sel));
    ui.set_result_title(pos.name.clone().into());
    ui.set_current_note(pos.note.clone().into());
    ui.set_is_best(is_best);
    ui.set_is_tied(tied && st.positions.len() > 1);
    let score = pos.score().unwrap_or(0.0);
    let sigma = sigma_of(pos);
    ui.set_position_score(score as f32);
    ui.set_position_sigma(sigma as f32);
    if sel > 0 {
        let prev = &st.positions[sel - 1];
        let ps = prev.score().unwrap_or(0.0);
        ui.set_position_has_delta(true);
        ui.set_position_delta((score - ps) as f32);
        let noise = if significant(score, sigma, ps, sigma_of(prev)) { "" } else { " · within the noise" };
        ui.set_position_delta_ref(format!("vs {} ({ps:.0}){noise}", prev.name).into());
    } else {
        ui.set_position_has_delta(false);
        ui.set_position_delta(0.0);
        ui.set_position_delta_ref(
            if st.positions.len() == 1 { "First position: move a speaker and measure again to compare" } else { "" }
                .into(),
        );
    }
    ui.set_position_vs_best(verdict_text(st, sel).into());
    let parts: Vec<PartItem> = eval
        .map(|e| {
            e.assessment
                .components
                .iter()
                .map(|cp| part(cp.kind.label(), cp.value, cp.detail.clone(), &component_tip(cp.kind), cp.kind.weight()))
                .collect()
        })
        .unwrap_or_default();
    ui.set_parts(model(parts));

    // ---- Bass system ----
    push_system(ui, st, pos, eval);

    // ---- Receiver settings ----
    let rows: Vec<SettingRow> = r
        .channel_settings
        .iter()
        .map(|cs| {
            let d = main.distances.get(&cs.channel).copied().or(cs.distance_m);
            SettingRow {
                label: cs.label.clone().into(),
                color: channel_color(cs.channel),
                distance: d.map_or_else(|| "—".to_string(), |d| format!("{d:.2} m")).into(),
                delay: format!("{:.2} ms", cs.delay_ms).into(),
                trim: format!("{:+.1} dB", cs.trim_db).into(),
            }
        })
        .collect();
    ui.set_receiver_rows(model(if rows.len() >= 2 { rows } else { Vec::new() }));
    ui.set_receiver_has_distance(main.distances.len() >= 2);

    // ---- What changed ----
    ui.set_change_hints(model(change_hints(st, sel)));

    // ---- Per-speaker cards ----
    let cards: Vec<SpeakerCard> = r
        .speakers
        .iter()
        .map(|s| {
            let now = pos.speaker_score(s.channel).unwrap_or(s.score.total);
            let prev = prev_with(st, sel, s.channel);
            let prev_score = prev.and_then(|j| st.positions[j].speaker_score(s.channel));
            let delta = prev_score.map(|v| now - v);
            let delta_ref = match (prev, prev_score) {
                (Some(j), Some(v)) => format!("vs {} ({v:.0})", st.positions[j].name),
                _ => format!("First measurement of {}", s.label),
            };
            let best = best_for(st, s.channel);
            let best_text = match best {
                Some(b) if b != sel => format!(
                    "Best {}: {} ({:.0}) · view",
                    s.label,
                    st.positions[b].name,
                    st.positions[b].speaker_score(s.channel).unwrap_or(0.0)
                ),
                _ => String::new(),
            };
            let mut facts = vec![distance_fact(main, s, c)];
            if !s.is_reference {
                facts.push(format!("level {:+.1} dB vs REF", s.level_db));
            }
            facts.push(format!("SNR {:.0} dB", s.snr_db));
            if let (Some(link), Some(j)) = (&main.link, prev) {
                if let Some(d) = link.displacement_m.get(&s.channel).filter(|d| d.abs() >= 0.02) {
                    facts.push(format!(
                        "{:.0} cm {} than in {}",
                        d.abs() * 100.0,
                        if *d < 0.0 { "closer" } else { "farther" },
                        st.positions[j].name
                    ));
                }
            }
            let ringing_vs = match (s.ringing, prev.and_then(|j| st.positions[j].speaker(s.channel)?.ringing)) {
                (Some(now), Some(before)) => {
                    let d = now.decay_ms - before.decay_ms;
                    let name = &st.positions[prev.unwrap_or(0)].name;
                    Some(if d.abs() < RINGING_CHANGE_MS {
                        format!("≈ {name}")
                    } else {
                        format!("{d:+.0} ms vs {name}")
                    })
                }
                _ => None,
            };
            SpeakerCard {
                channel: s.channel as i32,
                name: s.label.clone().into(),
                color: channel_color(s.channel),
                score: now as f32,
                has_delta: delta.is_some(),
                delta: delta.unwrap_or(0.0) as f32,
                delta_ref: delta_ref.into(),
                is_best: best == Some(sel),
                best_text: best_text.into(),
                best_index: best.map_or(-1, |b| b as i32),
                parts: model(speaker_parts(s, ringing_vs)),
                facts: facts.join("  ·  ").into(),
                hints: model(s.notes.iter().map(|h| hint(hint_kind(h.kind), h.text.clone())).collect()),
                note: pos.speaker_notes.get(&s.channel).cloned().unwrap_or_default().into(),
            }
        })
        .collect();
    ui.set_speaker_cards(model(cards));

    // ---- Best of each speaker (only when they come from different positions) ----
    let picks: Vec<(usize, String, usize)> =
        all_channels(st).into_iter().filter_map(|(ch, label)| best_for(st, ch).map(|b| (ch, label, b))).collect();
    let differ = picks.len() >= 2 && picks.iter().any(|p| p.2 != picks[0].2);
    if differ {
        let parts: Vec<String> = picks
            .iter()
            .map(|(ch, label, b)| {
                let p = &st.positions[*b];
                let note = p
                    .speaker_notes
                    .get(ch)
                    .filter(|n| !n.trim().is_empty())
                    .cloned()
                    .or_else(|| (!p.note.trim().is_empty()).then(|| p.note.trim().to_string()));
                match note {
                    Some(n) => format!("{label} as in {} (\u{201c}{n}\u{201d})", p.name),
                    None => format!("{label} as in {}", p.name),
                }
            })
            .collect();
        ui.set_combo_text(
            format!(
                "Each speaker's own score peaks in a different position: {}. Bass adds up between \
                 speakers, so a combination is only proven once measured: try it, then measure.",
                parts.join(", ")
            )
            .into(),
        );
        ui.set_best_picks(model(
            picks
                .iter()
                .map(|(ch, label, b)| BestPick {
                    label: label.clone().into(),
                    color: channel_color(*ch),
                    position: st.positions[*b].name.clone().into(),
                    index: *b as i32,
                    score: st.positions[*b].speaker_score(*ch).unwrap_or(0.0) as f32,
                })
                .collect(),
        ));
    } else {
        ui.set_best_picks(model(Vec::new()));
        ui.set_combo_text("".into());
    }

    // ---- Pairs, chain & quality ----
    let mut general: Vec<HintItem> = Vec::new();
    for t in &pos.takes {
        for w in &t.report.warnings {
            if !general.iter().any(|h| h.text.as_str() == w) {
                general.push(hint(4, w.clone()));
            }
        }
    }
    for p in &r.pairs {
        general.extend(p.notes.iter().map(|n| hint(6, n.clone())));
    }
    general.extend(r.chain_notes.iter().map(|n| hint(4, n.clone())));
    let mics: std::collections::BTreeSet<&str> =
        pos.takes.iter().map(|t| t.data.provenance.input_name.as_str()).filter(|n| !n.is_empty()).collect();
    if mics.len() > 1 {
        general.push(hint(
            4,
            format!(
                "The takes of this position were measured with different microphones ({}). Their results are not comparable.",
                mics.into_iter().collect::<Vec<_>>().join(", ")
            ),
        ));
    }
    if let Some(e) = eval.filter(|e| e.extra_points) {
        general.push(hint(
            5,
            format!(
                "Ranked on the mic point{} every position shares; this position's other points are shown \
                 in the System graph but do not count toward the ranking.",
                if e.assessment.points.len() == 1 { "" } else { "s" }
            ),
        ));
    }
    ui.set_general_hints(model(general));
    let mut quality = vec![format!("SNR ≥ {:.0} dB", r.min_snr_db)];
    if let Some(rep) = r.repeatability_db {
        quality.push(format!("repeatability {rep:.1} dB"));
    }
    quality.push(format!("clock drift {:+.0} ppm", r.clock_drift_ppm));
    quality.push(format!("mic peak {:.0} dBFS", r.input_peak_dbfs));
    quality.push(if st.ranking.evidence >= 1.0 {
        format!("noise of one take ±{:.1} points ({:.0} checks)", st.ranking.sigma_take, st.ranking.evidence)
    } else {
        format!("noise of one take ±{:.1} points (assumed until measured)", st.ranking.sigma_take)
    });
    let prov = &main.data.provenance;
    if !prov.input_name.is_empty() {
        quality.push(prov.input_name.clone());
    }
    if let Some(t) = prov.temperature_c {
        quality.push(format!("{t:.0} °C"));
    }
    ui.set_quality_line(quality.join("  ·  ").into());
}

/// The headline sentence about where this position stands, with its uncertainty.
fn verdict_text(st: &State, sel: usize) -> String {
    let n = st.positions.len();
    let Some(r) = st.ranking.ranked.as_ref() else { return String::new() };
    if n < 2 {
        return String::new();
    }
    let pos = &st.positions[sel];
    let lp = &st.positions[r.leader];
    let ls = lp.score().unwrap_or(0.0);
    match pos.eval.as_ref().map(|e| e.verdict) {
        Some(Verdict::ClearBest) => format!(
            "Best of {n}: {:.1} ± {:.1} points ahead of the next, more than the noise ({} likely best).",
            r.lead,
            r.lead_sigma,
            pct(r.p_best[sel])
        ),
        Some(Verdict::Tied) if sel == r.leader => {
            let others: Vec<&str> =
                r.tied.iter().filter(|&&i| i != sel).map(|&i| st.positions[i].name.as_str()).collect();
            let mut s = format!(
                "Tied with {} within the measurement noise ({} likely best).",
                others.join(", "),
                pct(r.p_best[sel])
            );
            if r.suggest_repeat {
                s.push_str(" Repeat it to separate them.");
            }
            s
        }
        Some(Verdict::Tied) => format!(
            "Tied with {} ({ls:.0}) within the measurement noise ({} likely best). Either placement works.",
            lp.name,
            pct(r.p_best[sel])
        ),
        Some(Verdict::Behind) => format!(
            "{} leads with {ls:.0}, {:.0} points ahead, more than the noise. Its curves are drawn faded.",
            lp.name,
            ls - pos.score().unwrap_or(0.0)
        ),
        _ => String::new(),
    }
}

/// What changed since the placement this one is compared with.
fn change_hints(st: &State, sel: usize) -> Vec<HintItem> {
    let pos = &st.positions[sel];
    let main = pos.main();
    let mut out = Vec::new();
    let Some(link) = &main.link else { return out };
    let label = |ch: usize| {
        main.report
            .speakers
            .iter()
            .find(|s| s.channel == ch)
            .map_or_else(|| format!("Ch {}", ch + 1), |s| s.label.clone())
    };
    let prev_name = (0..sel)
        .rev()
        .find(|&j| st.positions[j].points().contains(&main.data.point))
        .map_or_else(|| "the previous position".to_string(), |j| st.positions[j].name.clone());
    if link.mic_moved_suspected {
        out.push(hint(
            4,
            format!(
                "The speakers you did not move all sound different from {prev_name}: the microphone probably \
                 moved. Keep it in the same spot so positions compare fairly."
            ),
        ));
    }
    for ch in &link.changed_unexpectedly {
        out.push(hint(4, format!("{} changed since {prev_name} although it was not marked as moved.", label(*ch))));
    }
    for ch in &link.unchanged_unexpectedly {
        out.push(hint(5, format!("{} was marked as moved but measures the same as in {prev_name}.", label(*ch))));
    }
    if let Some(a) = link.anchor {
        let moved: Vec<String> = link
            .displacement_m
            .iter()
            .filter(|(ch, d)| **ch != a && d.abs() >= 0.02)
            .map(|(ch, d)| {
                format!("{} {:.0} cm {}", label(*ch), d.abs() * 100.0, if *d < 0.0 { "closer" } else { "farther" })
            })
            .collect();
        if !moved.is_empty() {
            out.push(hint(
                5,
                format!(
                    "Since {prev_name}: {} (distance to the seat, measured against {}, which stayed put).",
                    moved.join(", "),
                    label(a)
                ),
            ));
        } else if main.data.stereo_sub == StereoSubKind::Combined
            && main.data.moved.as_ref().is_some_and(|m| m.iter().any(|&ch| main.report.speaker(ch).is_none()))
        {
            out.push(hint(5, format!("Since {prev_name}: Subwoofer moved (main speakers stayed put).")));
        }
    }
    out
}

fn push_system(ui: &AppWindow, st: &State, pos: &Position, eval: Option<&Eval>) {
    let Some(sv) = eval.and_then(|e| e.assessment.system.as_ref()) else {
        ui.set_has_system(false);
        ui.set_xover_has_rec(false);
        ui.set_xover_in_chain(false);
        ui.set_xover_options(model(Vec::new()));
        return;
    };
    ui.set_has_system(true);
    ui.set_system_title(sv.label.clone().into());
    let mut lines = vec![format!(
        "Smoothness ±{:.1} dB ({:.0}–{:.0} Hz) · reaches {:.0} Hz (−6 dB)",
        sv.roughness_db, sv.band.0, sv.band.1, sv.extension_hz
    )];
    if let Some(cdb) = sv.consistency_db {
        lines.push(format!("Seat-to-seat difference ±{cdb:.1} dB across the listening area"));
    }
    if let Some(l) = sv.level_vs_target_db {
        lines.push(format!("Bass level {l:+.1} dB vs your curve"));
    }
    if let Some(r) = &sv.ringing {
        lines.push(format!("Longest ringing {}", ringing_text(r)));
    }
    ui.set_system_lines(model(lines.into_iter().map(SharedString::from).collect()));
    ui.set_system_hints(model(sv.notes.iter().map(|n| hint(5, n.clone())).collect()));

    let c = st.options().speed_of_sound();
    let (mains, subs) = bass_members(pos.report());
    let has_mains_and_sub = !mains.is_empty() && !subs.is_empty();
    let is_separated_21 = pos.main().data.stereo_sub == StereoSubKind::Separated;
    let hw_fc = pos.main().data.stereo_sub_crossover_hz.unwrap_or(80.0);
    let active_fc = if is_separated_21 { None } else { st.settings.crossover_hz() };

    // Recommended crossover card (when both mains and subwoofer are present).
    if !has_mains_and_sub {
        ui.set_xover_has_rec(false);
        ui.set_xover_in_chain(false);
        ui.set_xover_options(model(Vec::new()));
    } else if is_separated_21 {
        ui.set_xover_has_rec(false);
        ui.set_xover_in_chain(true);
        ui.set_xover_in_chain_text(
            format!(
                "Hardware crossover (~{hw_fc:.0} Hz) is built into your stereo 2.1 chain — adjust the \
                 subwoofer's own crossover knob and compare positions to test different frequencies."
            )
            .into(),
        );
        ui.set_xover_options(model(Vec::new()));
    } else if active_fc.is_none() {
        ui.set_xover_has_rec(false);
        ui.set_xover_in_chain(true);
        ui.set_xover_in_chain_text(
            "Crossover recommendation is paused while “In the chain” is selected. Measure full-range and \
             pick a crossover frequency under Setup → Crossover to compare 50–120 Hz."
                .into(),
        );
        ui.set_xover_options(model(Vec::new()));
    } else if let Some(rec) = eval.and_then(|e| e.crossover.as_ref()) {
        push_crossover_rec(ui, pos, rec, c);
    } else {
        ui.set_xover_has_rec(false);
        ui.set_xover_in_chain(false);
        ui.set_xover_options(model(Vec::new()));
    }

    // Subwoofer settings: receiver distance for discrete subs, phase/move/gain for stereo 2.1.
    let label = |ch: usize| pos.speaker(ch).map_or_else(|| format!("Ch {}", ch + 1), |s| s.label.clone());
    let align_title = if is_separated_21 {
        format!("Subwoofer settings for this placement (stereo 2.1, ~{hw_fc:.0} Hz hardware crossover)")
    } else {
        match active_fc {
            Some(fc) if has_mains_and_sub => format!("Subwoofer settings for this placement (at {fc:.0} Hz crossover)"),
            _ => "Subwoofer settings for this placement".to_string(),
        }
    };
    ui.set_alignment_title(align_title.into());
    let mut align = Vec::new();
    if let Some(a) = &sv.alignment {
        for s in &a.subs {
            let mut parts = Vec::new();
            if s.delay_ms.abs() >= 0.25 {
                let m = s.delay_ms.abs() * c / 1000.0;
                if is_separated_21 {
                    let deg = phase_deg_at_hz(s.delay_ms, hw_fc);
                    parts.push(format!(
                        "timing {:+.2} ms (phase dial ~{:+.0}° at {:.0} Hz, or move sub {:.2} m {})",
                        s.delay_ms,
                        deg,
                        hw_fc,
                        m,
                        if s.delay_ms > 0.0 { "farther" } else { "closer" }
                    ));
                } else {
                    parts.push(format!(
                        "delay {:+.2} ms (on a receiver: set its distance {:.2} m {})",
                        s.delay_ms,
                        m,
                        if s.delay_ms > 0.0 { "shorter" } else { "longer" }
                    ));
                }
            }
            if s.invert {
                parts.push(if is_separated_21 {
                    "flip phase switch (180°)".to_string()
                } else {
                    "polarity inverted (180°)".to_string()
                });
            }
            if s.gain_db.abs() >= 0.5 {
                parts.push(if is_separated_21 {
                    format!("sub volume {:+.1} dB", s.gain_db)
                } else {
                    format!("level {:+.1} dB", s.gain_db)
                });
            }
            if parts.is_empty() {
                align.push(format!("{}: already right as it is.", label(s.channel)));
            } else {
                align.push(format!("{}: {}.", label(s.channel), parts.join(", ")));
            }
        }
        align.push(format!(
            "Crossover region ±{:.1} → ±{:.1} dB · summation {:+.1} → {:+.1} dB (0 = adding like independent sources).",
            a.rms_before_db, a.rms_after_db, a.efficiency_before_db, a.efficiency_after_db
        ));
    }
    ui.set_alignment_lines(model(align.into_iter().map(SharedString::from).collect()));
}

fn push_crossover_rec(ui: &AppWindow, pos: &Position, rec: &CrossoverRecommendation, c: f64) {
    ui.set_xover_has_rec(true);
    ui.set_xover_in_chain(false);
    ui.set_xover_rec_label(format!("{:.0} Hz", rec.recommended_hz).into());
    ui.set_xover_rec_index(Settings::index_for_crossover_hz(rec.recommended_hz).unwrap_or(4));
    ui.set_xover_is_active(rec.current_index == Some(rec.recommended_index));
    ui.set_xover_current_is_good(rec.current_is_good);
    ui.set_xover_capability(rec.capability_line.clone().into());
    ui.set_xover_summary(rec.summary.clone().into());
    ui.set_xover_warning(rec.warning.clone().unwrap_or_default().into());

    let opts: Vec<CrossoverOption> = rec
        .candidates
        .iter()
        .enumerate()
        .map(|(idx, cand)| {
            let is_rec = idx == rec.recommended_index;
            let is_active = rec.current_index == Some(idx);
            let has_caution = !cand.cautions.is_empty();
            let (tag, tag_kind) = if is_rec {
                ("Best".to_string(), 1)
            } else if let Some(first) = cand.cautions.first() {
                (first.short_label().to_string(), 3)
            } else if is_active {
                ("Active".to_string(), 2)
            } else {
                (String::new(), 0)
            };

            let mut tip = format!("{:.0} Hz (LR24)", cand.freq_hz);
            if is_rec && is_active {
                tip.push_str(" · Recommended & active");
            } else if is_rec {
                tip.push_str(" · Recommended");
            } else if is_active {
                tip.push_str(" · Currently active");
            }
            let _ = write!(
                tip,
                "\nPlacement score: {:.0} · Bass smoothness: ±{:.1} dB",
                cand.assess_score, cand.roughness_db
            );
            if let Some(cdb) = cand.consistency_db {
                let _ = write!(tip, " · Seat spread: ±{cdb:.1} dB");
            }
            if let Some(r_ms) = cand.ringing_ms {
                let _ = write!(tip, "\nBass decay: {r_ms:.0} ms");
            }
            if let Some(al) = &cand.alignment {
                for s in &al.subs {
                    let sub_name =
                        pos.speaker(s.channel).map_or_else(|| format!("Ch {}", s.channel + 1), |sp| sp.label.clone());
                    let m = s.delay_ms.abs() * c / 1000.0;
                    let dir = if s.delay_ms > 0.0 { "shorter" } else { "longer" };
                    let pol = if s.invert { ", inverted" } else { "" };
                    let _ =
                        write!(tip, "\n{sub_name}: {:+.2} ms ({m:.2} m {dir}){pol}, {:+.1} dB", s.delay_ms, s.gain_db);
                }
                let _ = write!(tip, "\nCrossover summation: {:+.1} dB", al.efficiency_after_db);
            }
            if let Some(detail) = &cand.caution_detail {
                let _ = write!(tip, "\nCaution: {detail}.");
            }
            if is_active {
                tip.push_str("\nCurrently applied.");
            } else {
                let _ = write!(tip, "\nClick to switch to {:.0} Hz.", cand.freq_hz);
            }

            CrossoverOption {
                freq_label: format!("{:.0} Hz", cand.freq_hz).into(),
                rough_label: format!("±{:.1} dB", cand.roughness_db).into(),
                score: cand.assess_score as f32,
                tag: tag.into(),
                tag_kind,
                is_active,
                is_recommended: is_rec,
                has_caution,
                settings_index: Settings::index_for_crossover_hz(cand.freq_hz).unwrap_or(4),
                tip: tip.into(),
            }
        })
        .collect();
    ui.set_xover_options(model(opts));
}

/// The frequencies that ring longest in a time–frequency map made with bandwidth `q`.
fn ringing_notes(map: &TimeFrequencyMap, label: &str, q: f64) -> Vec<SharedString> {
    let picked = longest_ringing(&ringing_decays(map, q), 3);
    if picked.is_empty() {
        return Vec::new();
    }
    let list: Vec<String> = picked
        .iter()
        .map(|r| format!("{:.0} Hz ({}{:.0} ms)", r.freq_hz, if r.open { "> " } else { "" }, r.decay_ms))
        .collect();
    vec![format!("{label}: longest ringing (time to fade {RINGING_DROP_DB:.0} dB): {}.", list.join(", ")).into()]
}

/// One line for the status bar after a measurement.
pub fn measurement_summary(st: &State, idx: usize, kind: &str, before_best: Option<usize>) -> String {
    let p = &st.positions[idx];
    let score = p.score().unwrap_or(0.0);
    let sigma = sigma_of(p);
    let mut s = match kind {
        "repeat" => {
            let last = p.takes.last().and_then(|t| t.single).map(|(a, _)| a);
            let first = p.takes.iter().find(|t| t.data.point == p.takes.last().map_or(0, |l| l.data.point));
            let diff = match (last, first.and_then(|t| t.single).map(|(a, _)| a)) {
                (Some(a), Some(b)) => format!(" This take differed from the first by {:.1} points.", (a - b).abs()),
                _ => String::new(),
            };
            format!("{} measured again: now {score:.1} ± {sigma:.1} ({} takes).{diff}", p.name, p.takes.len())
        }
        "point" => {
            let t = p.takes.last();
            let label = t
                .map(|t| t.data.point)
                .and_then(|pt| mic_pattern(5, st.settings.mic_spacing_m()).get(pt).map(|m| m.label))
                .unwrap_or("");
            format!("Mic point {label} added to {}: {score:.0} ± {sigma:.1} over {} points.", p.name, p.points().len())
        }
        _ => {
            let mut s = format!("{}: {score:.0} ± {sigma:.1}.", p.name);
            if st.positions.len() >= 2 {
                if let Some(r) = &st.ranking.ranked {
                    if r.leader == idx {
                        if r.tied.len() > 1 {
                            s.push_str(" Highest so far, but tied within the noise.");
                        } else if before_best.is_some_and(|b| b != idx) {
                            s.push_str(" New best.");
                        } else {
                            s.push_str(" Best so far.");
                        }
                    } else {
                        let l = &st.positions[r.leader];
                        let _ = write!(s, " {} is still best ({:.0}).", l.name, l.score().unwrap_or(0.0));
                    }
                }
            }
            s
        }
    };
    if p.main().link.as_ref().is_some_and(|l| l.mic_moved_suspected) && kind == "new" {
        s.push_str(" Careful: the speakers you did not move sound different — did the mic move?");
    }
    if let Some(seq) = &st.sequence {
        if let Some(pt) = seq.current() {
            let _ = write!(s, " Next: mic point {} of {} ({}).", seq.next + 1, seq.points.len(), pt.label);
        }
    } else if p.takes.last().is_some_and(|t| t.data.kind == TakeKind::Point) {
        s.push_str(" Listening area complete; put the mic back at the seat.");
    }
    s
}

// ------------------------------------------------------------------------------------------
// Signal chain check
// ------------------------------------------------------------------------------------------

pub fn push_chain(ui: &AppWindow, st: &State) {
    let Some(c) = &st.chain else {
        ui.set_chain_hints(model(Vec::new()));
        return;
    };
    let mut list: Vec<HintItem> = c.problems.iter().map(|p| hint(4, p.clone())).collect();
    let mut facts = Vec::new();
    for p in &c.probes {
        facts.push(format!(
            "{:+.0} dB step: level {:+.1} dB, bass {:+.1}, treble {:+.1}",
            p.gain_db, p.level_error_db, p.bass_tilt_db, p.treble_tilt_db
        ));
    }
    if let Some(t) = &c.thd_bass {
        facts.push(format!("THD {}{:.1}% at {:.0} Hz", if t.noise_limited { "<" } else { "" }, t.percent, t.freq_hz));
    }
    if let Some(t) = &c.thd_mid {
        facts.push(format!("{}{:.2}% at {:.0} Hz", if t.noise_limited { "<" } else { "" }, t.percent, t.freq_hz));
    }
    if c.ok {
        list.insert(
            0,
            hint(5, "Signal chain is linear: no loudness compensation, compression or AGC, low distortion."),
        );
    }
    list.push(hint(5, facts.join(" · ")));
    ui.set_chain_hints(model(list));
}

// ------------------------------------------------------------------------------------------
// Room view
// ------------------------------------------------------------------------------------------

/// The geometry the room view shows: the selected position's, else the session's latest.
pub fn current_geometry(st: &State) -> Option<Geometry> {
    st.selected
        .and_then(|s| st.positions.get(s))
        .and_then(|p| p.main().data.geometry.clone())
        .or_else(|| st.geometry.clone())
}

/// The geometry to draw: current, completed with defaults for speakers it lacks.
fn display_geometry(st: &State) -> Geometry {
    let def = default_geometry(st);
    let mut g = current_geometry(st).unwrap_or_else(|| def.clone());
    for ch in channels_to_place(st) {
        g.speakers.entry(ch).or_insert_with(|| def.speakers.get(&ch).copied().unwrap_or(Point3::new(1.0, 1.0, 1.0)));
    }
    g
}

fn channels_to_place(st: &State) -> Vec<usize> {
    match st.selected.and_then(|s| st.positions.get(s)) {
        Some(p) => p.report().speakers.iter().map(|s| s.channel).collect(),
        None => {
            let mut list = st.enabled_channels();
            if st.stereo_sub_mode() == StereoSubKind::Separated {
                let vsub = st.virtual_sub_channel();
                if !list.contains(&vsub) {
                    list.push(vsub);
                }
            }
            list
        }
    }
}

/// What a click on the room places: the seat, then every speaker.
pub fn place_targets(st: &State) -> Vec<(usize, String)> {
    let sel_pos = st.selected.and_then(|s| st.positions.get(s));
    channels_to_place(st)
        .into_iter()
        .map(|ch| {
            let label = sel_pos.and_then(|p| p.speaker(ch).map(|s| s.label.clone())).unwrap_or_else(|| {
                if ch == st.virtual_sub_channel() && st.stereo_sub_mode() == StereoSubKind::Separated {
                    "Subwoofer (2.1)".to_string()
                } else {
                    st.label(ch)
                }
            });
            (ch, label)
        })
        .collect()
}

/// What the map can move: (index of the member, mirror member, label).
pub fn map_targets(st: &State) -> Vec<(usize, Option<usize>, String)> {
    let Some(sv) = selected_system(st) else { return Vec::new() };
    let Some(p) = st.selected.and_then(|s| st.positions.get(s)) else { return Vec::new() };
    let role = |ch: usize| p.speaker(ch).map_or(Role::Other, |s| s.role);
    let name = |ch: usize| p.speaker(ch).map_or_else(|| format!("Ch {}", ch + 1), |s| s.label.clone());
    let mut out = Vec::new();
    let l = sv.channels.iter().position(|c| role(*c) == Role::Left);
    let r = sv.channels.iter().position(|c| role(*c) == Role::Right);
    if let (Some(l), Some(r)) = (l, r) {
        out.push((l, Some(r), "Left + Right, mirrored".to_string()));
    }
    for (i, ch) in sv.channels.iter().enumerate() {
        out.push((i, None, name(*ch)));
    }
    out
}

fn selected_system(st: &State) -> Option<&SystemView> {
    st.selected.and_then(|s| st.positions.get(s))?.eval.as_ref()?.assessment.system.as_ref()
}

/// A computed bass map, with what it was computed from.
#[derive(Clone)]
pub struct RoomPrediction {
    pub map: Option<BassMap>,
    pub text: String,
}

/// Inputs for the room worker.
struct RoomJob {
    geometry: Geometry,
    measured: BTreeMap<usize, Vec<f64>>,
    members: Vec<PredictMember>,
    moving: usize,
    mirror: Option<usize>,
    points: Vec<Point3>,
    plan: EqPlan,
    band: (f64, f64),
    front_only: bool,
    c: f64,
    label: String,
}

fn room_job(st: &State) -> Result<RoomJob, String> {
    let p = st.selected.and_then(|s| st.positions.get(s)).ok_or("Select a position.")?;
    if p.main().data.stereo_sub == StereoSubKind::Combined {
        return Err("In Combined stereo 2.1 mode, the subwoofer's bass is mixed into Left and Right, so the \
             room model cannot tell which bass came from the sub. Switch Setup → Shared sub (2.1) to \
             \u{201c}Separate (2 passes)\u{201d} to map subwoofer positions."
            .to_string());
    }
    let geometry = current_geometry(st).ok_or(
        "Enter the room: type its size above, then click where the seat and each speaker are \
         (the list on the left says what the next click places).",
    )?;
    let sv = selected_system(st).ok_or("This position has no bass system to predict.")?;
    if let Some(ch) = sv.channels.iter().find(|c| !geometry.speakers.contains_key(c)) {
        let name = p.speaker(*ch).map_or_else(|| st.label(*ch), |s| s.label.clone());
        return Err(format!("Place {name} in the room first."));
    }
    let targets = map_targets(st);
    let (moving, mirror, label) = targets
        .get(st.room.map_index.max(0) as usize)
        .cloned()
        .or_else(|| targets.first().cloned())
        .ok_or("Nothing to move.")?;
    let main = p.main();
    let measured: BTreeMap<usize, Vec<f64>> = main
        .report
        .speakers
        .iter()
        .filter(|s| sv.channels.contains(&s.channel))
        .map(|s| (s.channel, s.bass_db.clone()))
        .collect();
    let opts = st.options();
    let assess_opts = opts.assess_for(&main.data);
    let subs: Vec<usize> = sv.channels.iter().copied().filter(|c| p.speaker(*c).is_some_and(|s| s.is_sub)).collect();
    let fc = assess_opts.crossover_hz.filter(|_| !subs.is_empty());
    let cfgs: Vec<MemberCfg> = match &sv.alignment {
        Some(a) => a.cfg.clone(),
        None => sv
            .channels
            .iter()
            .map(|ch| MemberCfg {
                xover: match (fc, subs.contains(ch)) {
                    (Some(f), true) => Xover::LowPass(f),
                    (Some(f), false) => Xover::HighPass(f),
                    (None, _) => Xover::None,
                },
                ..Default::default()
            })
            .collect(),
    };
    let members: Vec<PredictMember> = sv
        .channels
        .iter()
        .zip(cfgs)
        .map(|(ch, cfg)| PredictMember { channel: *ch, pos: geometry.speakers[ch], cfg })
        .collect();
    let pattern = mic_pattern(5, st.settings.mic_spacing_m());
    let pts = p.eval.as_ref().map_or_else(|| vec![0], |e| e.assessment.points.clone());
    let points: Vec<Point3> =
        pts.iter().filter_map(|i| pattern.get(*i)).map(|m| geometry.offset(m.dx_m, m.dy_m)).collect();
    let front_only = !subs.contains(&sv.channels[moving]);
    Ok(RoomJob {
        geometry,
        measured,
        members,
        moving,
        mirror,
        points,
        plan: opts.assess.eq_plan,
        band: sv.band,
        front_only,
        c: opts.speed_of_sound(),
        label,
    })
}

fn run_room_job(job: RoomJob) -> RoomPrediction {
    let Some(f) = fit(&job.geometry, &bass_grid(), &job.measured, job.c) else {
        return RoomPrediction {
            map: None,
            text: "The room model could not be fitted (check the room size).".to_string(),
        };
    };
    let req = MapRequest {
        members: &job.members,
        moving: job.moving,
        mirror: job.mirror,
        points: &job.points,
        plan: job.plan,
        band: job.band,
        resolution: 5.0,
        front_only: job.front_only,
    };
    let map = bass_map(&f, &req);
    let trust = if f.residual_db < 2.5 {
        "the model matches this measurement well"
    } else if f.residual_db < 4.5 {
        "the model matches this measurement roughly"
    } else {
        "the model matches this measurement poorly (furniture, openings or a non-rectangular room); treat it as a hint"
    };
    let mut text = format!(
        "Green: smoother bass than now if {} moved there; red: rougher. Predicted now ±{:.1} dB; {trust} (±{:.1} dB).",
        job.label, map.current_db, f.residual_db
    );
    match &map.suggestion {
        Some(s) => {
            let _ = write!(
                text,
                " Try: {} → predicted ±{:.1} dB. Then measure to confirm.",
                describe_move(s.dx_m, s.dy_m),
                s.predicted_db
            );
        }
        None => text.push_str(" Nothing within 60 cm is clearly better: this spot is a local optimum."),
    }
    RoomPrediction { map: Some(map), text }
}

/// Compute the room map on a worker if the Room tab is open and it is out of date.
pub fn maybe_compute_room(ui: &AppWindow, shared: &Shared) {
    let mut st = shared.lock().unwrap();
    if ui.get_graph_tab() != 3 || st.reanalysing {
        return;
    }
    push_room(ui, &st);
    let Some(sel) = st.selected.filter(|s| *s < st.positions.len()) else { return };
    let key = (sel, st.positions[sel].takes.len(), st.room.map_index, st.version);
    if st.room.cache_key == Some(key) || st.room.computing {
        return;
    }
    let job = match room_job(&st) {
        Ok(j) => j,
        Err(msg) => {
            st.room.cache = Some(RoomPrediction { map: None, text: msg });
            st.room.cache_key = Some(key);
            push_room(ui, &st);
            return;
        }
    };
    st.room.computing = true;
    ui.set_room_busy(true);
    drop(st);
    let weak: Weak<AppWindow> = ui.as_weak();
    let shared = shared.clone();
    std::thread::spawn(move || {
        let pred = run_room_job(job);
        let _ = weak.upgrade_in_event_loop(move |ui| {
            {
                let mut st = shared.lock().unwrap();
                st.room.computing = false;
                ui.set_room_busy(false);
                // Store only if nothing changed meanwhile (otherwise recompute below).
                let now = st
                    .selected
                    .filter(|s| *s < st.positions.len())
                    .map(|s| (s, st.positions[s].takes.len(), st.room.map_index, st.version));
                if now == Some(key) && st.room.cache_key.is_none_or(|k| k != key) {
                    st.room.cache = Some(pred);
                    st.room.cache_key = Some(key);
                    push_room(&ui, &st);
                    return;
                }
                if now == Some(key) {
                    return;
                }
            }
            maybe_compute_room(&ui, &shared);
        });
    });
}

/// Draw the room (and the cached map if it belongs to the current selection).
pub fn push_room(ui: &AppWindow, st: &State) {
    let g = display_geometry(st);
    let targets = place_targets(st);
    let mut place: Vec<SharedString> = vec!["Seat (mic)".into()];
    place.extend(targets.iter().map(|(_, l)| SharedString::from(l.as_str())));
    ui.set_place_options(model(place));
    ui.set_place_index(st.room.place_index.clamp(0, targets.len() as i32));
    ui.set_map_options(model(map_targets(st).into_iter().map(|(_, _, l)| SharedString::from(l)).collect()));
    ui.set_map_index(st.room.map_index);
    ui.set_room_w(format!("{:.2}", g.room.width).into());
    ui.set_room_l(format!("{:.2}", g.room.length).into());
    ui.set_room_h(format!("{:.2}", g.room.height).into());
    let (ckind, cdir, chigh) = match g.room.ceiling {
        Ceiling::Flat => (0, 1, g.room.height),
        Ceiling::Slanted { high_wall, high_height } => (1, high_wall.index() as i32, high_height),
        Ceiling::Gable { ridge, peak_height } => (2, ridge.index() as i32, peak_height),
        Ceiling::DoubleGable { flat_height, .. } => (3, 0, flat_height),
    };
    let ang = g.room.slope_angle_deg();
    let span = g.room.slope_span();
    let (crun, cflat_frac) = match g.room.ceiling {
        Ceiling::DoubleGable { slope_run, .. } => {
            let half_min = 0.5 * g.room.width.min(g.room.length);
            let run = slope_run.clamp(0.05, half_min);
            let frac = ((1.0 - run / half_min.max(1e-6)) * 0.85).clamp(0.0, 0.82) as f32;
            (run, frac)
        }
        _ => (0.0, 0.0),
    };
    let hint = match g.room.ceiling {
        Ceiling::Flat => String::new(),
        Ceiling::Slanted { high_wall, .. } => format!(
            "Measure straight up at the {} (low) and {} (high) walls, or enter the angle.",
            high_wall.opposite().name(),
            high_wall.name()
        ),
        Ceiling::Gable { ridge, .. } => {
            let eaves = match ridge {
                sph_core::room::RidgeAxis::FrontToBack => "Left & Right",
                sph_core::room::RidgeAxis::LeftToRight => "Front & Back",
            };
            format!("Measure at the {eaves} walls and the centre ridge peak, or enter the angle.")
        }
        Ceiling::DoubleGable { slope_run, .. } => {
            let fw = (g.room.width - 2.0 * slope_run).max(0.0);
            let fl = (g.room.length - 2.0 * slope_run).max(0.0);
            if fw > 0.05 && fl > 0.05 {
                format!("4-way attic ceiling with flat centre {fw:.2} × {fl:.2} m.")
            } else {
                "4-way pyramid hip ceiling.".to_string()
            }
        }
    };
    let (skind, sorient, cw, cl) = match g.room.footprint {
        Footprint::Rectangle => (0, CutoutCorner::BackRight.index() as i32, 0.0, 0.0),
        Footprint::LShape { corner, cut_width, cut_length } => (1, corner.index() as i32, cut_width, cut_length),
        Footprint::UShape { side, notch_width, notch_depth, .. } => (2, side.index() as i32, notch_width, notch_depth),
    };
    ui.set_room_ceiling_kind(ckind);
    ui.set_room_ceiling_dir(cdir);
    ui.set_room_h_high(format!("{:.2}", chigh).into());
    ui.set_room_h_lo_num(g.room.min_height() as f32);
    ui.set_room_h_hi_num(g.room.max_height() as f32);
    ui.set_room_ceiling_angle(format!("{ang:.1}").into());
    ui.set_room_ceiling_run(format!("{crun:.2}").into());
    ui.set_room_ceiling_flat_frac(cflat_frac);
    ui.set_room_ceiling_angle_label(if g.room.is_flat() { "".into() } else { format!("{ang:.1}°").into() });
    ui.set_room_ceiling_span_label(if span > 0.0 { format!("{span:.2} m").into() } else { "".into() });
    ui.set_room_ceiling_hint(hint.into());
    ui.set_room_shape_kind(skind);
    ui.set_room_shape_orient(sorient);
    ui.set_room_cut_w(format!("{cw:.2}").into());
    ui.set_room_cut_l(format!("{cl:.2}").into());
    ui.set_room_w_num(g.room.width as f32);
    ui.set_room_l_num(g.room.length as f32);
    if let Some([x0, y0, x1, y1]) = g.room.cutout_rect() {
        ui.set_room_cut_x0(x0 as f32);
        ui.set_room_cut_y0(y0 as f32);
        ui.set_room_cut_x1(x1 as f32);
        ui.set_room_cut_y1(y1 as f32);
    } else {
        ui.set_room_cut_x0(0.0);
        ui.set_room_cut_y0(0.0);
        ui.set_room_cut_x1(0.0);
        ui.set_room_cut_y1(0.0);
    }
    ui.set_room_shape_area_label(format!("{:.1} m²", g.room.floor_area()).into());
    ui.set_room_aspect((g.room.width / g.room.length) as f32);
    ui.set_room_entered(current_geometry(st).is_some());

    let sel = st.selected.filter(|s| *s < st.positions.len());
    let key_now = sel.map(|s| (s, st.positions[s].takes.len(), st.room.map_index, st.version));
    let pred = st.room.cache.as_ref().filter(|_| st.room.cache_key.is_some() && st.room.cache_key == key_now);
    let map = pred.and_then(|p| p.map.as_ref());
    let pattern = mic_pattern(5, st.settings.mic_spacing_m());
    let pts: Vec<usize> = sel
        .and_then(|s| st.positions[s].eval.as_ref())
        .map_or_else(|| (0..st.settings.mic_points()).collect(), |e| e.assessment.points.clone());
    let mic_points: Vec<Point3> =
        pts.iter().filter_map(|i| pattern.get(*i)).map(|m| g.offset(m.dx_m, m.dy_m)).collect();
    let markers: Vec<RoomMarker> = targets
        .iter()
        .filter_map(|(ch, _)| {
            g.speakers.get(ch).map(|p| RoomMarker {
                pos: *p,
                color: channel_color(*ch),
                ring: map.is_some_and(|m| m.channel == *ch || m.mirror == Some(*ch)),
            })
        })
        .collect();
    let img = plot::room_image(
        &g.room,
        &g.listener,
        &mic_points,
        &markers,
        map,
        ui.get_is_dark(),
        ui.get_room_show_ceiling(),
    );
    ui.set_room_image(img);
    let mut legend: Vec<LegendItem> = targets
        .iter()
        .map(|(ch, l)| LegendItem {
            label: l.clone().into(),
            color: channel_color(*ch),
            kind: 0,
            tip: Default::default(),
        })
        .collect();
    if let Some(a) = g.stereo_angle_deg(
        targets.iter().find(|(ch, _)| st.role(*ch) == Role::Left).map_or(usize::MAX, |t| t.0),
        targets.iter().find(|(ch, _)| st.role(*ch) == Role::Right).map_or(usize::MAX, |t| t.0),
    ) {
        legend.push(LegendItem {
            label: format!("stereo angle {a:.0}°").into(),
            color: slint::Color::from_rgb_u8(128, 128, 128),
            kind: 2,
            tip: Default::default(),
        });
    }
    ui.set_room_legend(model(legend));
    let text = if st.room.computing {
        "Predicting the bass across the room…".to_string()
    } else {
        pred.map_or_else(String::new, |p| p.text.clone())
    };
    ui.set_room_text(text.into());
}

// ------------------------------------------------------------------------------------------
// Export
// ------------------------------------------------------------------------------------------

pub fn export_csv(ui: &AppWindow, shared: &Shared) {
    let (name, csv) = {
        let st = shared.lock().unwrap();
        let Some(pos) = st.selected.and_then(|s| st.positions.get(s)) else { return };
        let r = pos.report();
        let target = st.options().report.target;
        let off = plot::target_offset(r, &target);
        let system = pos.eval.as_ref().and_then(|e| e.assessment.system.as_ref());
        let mut csv = String::from("frequency_hz");
        for s in &r.speakers {
            let _ = write!(csv, ",{} (dB)", s.label.replace(',', " "));
        }
        if let Some(sv) = system {
            let _ = write!(csv, ",{} sum (dB)", sv.label.replace(',', " "));
        }
        let _ = write!(csv, ",target bass +{} dB (dB)", st.settings.bass_shelf_db);
        csv.push('\n');
        for (i, f) in r.grid.iter().enumerate() {
            let _ = write!(csv, "{f:.2}");
            for s in &r.speakers {
                let _ = write!(csv, ",{:.2}", s.curve_db[i]);
            }
            if let Some(sv) = system {
                match sv.grid.iter().position(|g| (g - f).abs() < 1e-6) {
                    Some(k) => {
                        let _ = write!(csv, ",{:.2}", sv.curve_db[k]);
                    }
                    None => csv.push(','),
                }
            }
            let _ = write!(csv, ",{:.2}", target.db_at(*f) + off);
            csv.push('\n');
        }
        (pos.name.clone(), csv)
    };
    let file_name = format!("{}.csv", name.to_lowercase().replace(' ', "-"));
    let Some(path) = rfd::FileDialog::new().set_file_name(&file_name).add_filter("CSV", &["csv"]).save_file() else {
        return;
    };
    match std::fs::write(&path, csv) {
        Ok(()) => set_status(ui, OK, format!("Exported {}.", path.display())),
        Err(e) => set_status(ui, ERROR, format!("Export failed: {e}")),
    }
}
