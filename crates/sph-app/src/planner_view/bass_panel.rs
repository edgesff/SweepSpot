//! Room planner inspector bass-view projection (per-component inspection, multi-seat spread,
//! seat-weight controls, and acoustic treatment selection-card descriptions).

use super::speaker_color;
use crate::{Planner, PlannerBassComp, PlannerMode, PlannerSeatWeight, PlannerTip};
use slint::Color;
use sph_core::freq_limits::RatingFreqLimits;
use sph_core::planner::{Analysis, Layout, ObjectKind, RoomObject};
use sph_core::room::RoomDims;
use sph_core::{mounting, seat_weights, treatment, units};
use std::fmt::Write;

const ACCENT_DEFAULT: Color = Color::from_rgb_u8(59, 130, 246);

/// Convert a 20–250 Hz curve to SVG path commands in the 1000 × 300 view box:
/// `x = 1000 · log(f/20) / log(250/20)`, `y = 150 − 10 · dB` (unclipped beyond ±15 dB for pan/zoom).
pub(super) fn curve_path(curve: &[(f64, f64)]) -> String {
    let log_span = (250.0_f64 / 20.0).ln();
    let mut s = String::with_capacity(curve.len() * 14);
    let mut first = true;
    for &(f, db) in curve {
        if !f.is_finite() || !db.is_finite() || f <= 0.0 || !(19.5..=255.0).contains(&f) {
            continue;
        }
        let x = (1000.0 * (f / 20.0).ln() / log_span).clamp(0.0, 1000.0);
        let y = (150.0 - 10.0 * db).clamp(-600.0, 900.0);
        if first {
            let _ = write!(s, "M {x:.1} {y:.1}");
            first = false;
        } else {
            let _ = write!(s, " L {x:.1} {y:.1}");
        }
    }
    s
}

/// Closed SVG polygon path for `±half_db` around `curve` in the 1000 × 300 view box.
pub(super) fn curve_band_path(curve: &[(f64, f64)], half_db: f64) -> String {
    let log_span = (250.0_f64 / 20.0).ln();
    let pts: Vec<(f64, f64)> = curve
        .iter()
        .copied()
        .filter(|&(f, db)| f.is_finite() && db.is_finite() && (19.5..=255.0).contains(&f))
        .collect();
    if pts.len() < 2 {
        return String::new();
    }
    let mut s = String::with_capacity(pts.len() * 28);
    let to_x = |f: f64| (1000.0 * (f / 20.0).ln() / log_span).clamp(0.0, 1000.0);
    let to_y = |db: f64| (150.0 - 10.0 * db).clamp(-600.0, 900.0);
    for (i, &(f, db)) in pts.iter().enumerate() {
        let (x, y) = (to_x(f), to_y(db + half_db));
        let _ = if i == 0 { write!(s, "M {x:.1} {y:.1}") } else { write!(s, " L {x:.1} {y:.1}") };
    }
    for &(f, db) in pts.iter().rev() {
        let _ = write!(s, " L {:.1} {:.1}", to_x(f), to_y(db - half_db));
    }
    s.push_str(" Z");
    s
}

/// Closed SVG polygon path spanning `[lo, hi]` curves in the 1000 × 300 view box.
pub(super) fn curve_envelope_path(lo: &[(f64, f64)], hi: &[(f64, f64)]) -> String {
    if lo.len() < 2 || lo.len() != hi.len() {
        return String::new();
    }
    let log_span = (250.0_f64 / 20.0).ln();
    let to_x = |f: f64| (1000.0 * (f / 20.0).ln() / log_span).clamp(0.0, 1000.0);
    let to_y = |db: f64| (150.0 - 10.0 * db).clamp(-600.0, 900.0);
    let valid: Vec<(f64, f64, f64)> = lo
        .iter()
        .zip(hi)
        .filter_map(|(&(f, a), &(_, b))| {
            (f.is_finite() && a.is_finite() && b.is_finite() && (19.5..=255.0).contains(&f)).then_some((f, a, b))
        })
        .collect();
    if valid.len() < 2 {
        return String::new();
    }
    let mut s = String::with_capacity(valid.len() * 28);
    for (i, &(f, _, h)) in valid.iter().enumerate() {
        let (x, y) = (to_x(f), to_y(h));
        let _ = if i == 0 { write!(s, "M {x:.1} {y:.1}") } else { write!(s, " L {x:.1} {y:.1}") };
    }
    for &(f, l, _) in valid.iter().rev() {
        let _ = write!(s, " L {:.1} {:.1}", to_x(f), to_y(l));
    }
    s.push_str(" Z");
    s
}

/// Clamp `bass_view_mode` (`0` Sum, `1` All overlay, `>= 2` solo component `mode - 2`) to valid range.
pub(super) fn clamp_bass_view_mode(mode: i32, analysis: &Analysis) -> i32 {
    let n = analysis.bass_components.len();
    if n < 2 || mode <= 0 {
        0
    } else if mode == 1 {
        1
    } else if ((mode - 2) as usize) < n {
        mode
    } else {
        0
    }
}

/// Return the active primary curve SVG path for `mode` (used for live curve and before-drag ghost).
pub(super) fn active_curve_path(analysis: &Analysis, mode: i32) -> String {
    let m = clamp_bass_view_mode(mode, analysis);
    if m >= 2 {
        if let Some(comp) = analysis.bass_components.get((m - 2) as usize) {
            return curve_path(&comp.curve);
        }
    }
    curve_path(&analysis.curve)
}

/// Vertical dashed lines at custom rating frequency limits inside `(20.0, 250.0)` Hz
/// in a `1000 × 1000` view box, matching Measure mode's `plot::add_rating_limit_markers`.
///
/// Returns `(svg_commands, any_marker_inside_plot)`.
pub(super) fn rating_limit_path(limits: RatingFreqLimits) -> (String, bool) {
    let lim = limits.sanitized();
    if lim.is_auto() {
        return (String::new(), false);
    }
    let (f0, f1) = (20.0_f64, 250.0_f64);
    let log_span = (f1 / f0).ln();
    let mut cmd = String::new();
    let mut added = false;
    for f in [lim.min_hz, lim.max_hz].into_iter().flatten() {
        if f > f0 * 1.01 && f < f1 * 0.99 {
            let x = (1000.0 * (f / f0).ln() / log_span).clamp(0.0, 1000.0);
            let mut y = 18.0_f64;
            while y < 1000.0 {
                let y2 = (y + 36.0).min(1000.0);
                let _ = write!(cmd, "M {x:.1} {y:.1} L {x:.1} {y2:.1} ");
                y += 66.0;
            }
            added = true;
        }
    }
    (cmd, added)
}

pub(super) struct BassViewPatch {
    pub view_mode: i32,
    pub curve_commands: String,
    pub curve_color: Color,
    pub curve_label: String,
    pub curve_samples: Vec<f32>,
    pub target_curve_samples: Vec<f32>,
    pub curve_sum_ref_commands: String,
    pub curve_sum_ref_samples: Vec<f32>,
    pub curve_spread_commands: String,
    pub rating_limit_commands: String,
    pub rating_limit_visible: bool,
    pub rating_limit_label: String,
    pub curve_caption: String,
    pub bass_area_badge: String,
    pub components: Vec<PlannerBassComp>,
}

pub(super) fn build_bass_view(
    layout: &Layout,
    analysis: &Analysis,
    requested_mode: i32,
    schroeder_hz: f64,
) -> BassViewPatch {
    let mode = clamp_bass_view_mode(requested_mode, analysis);
    let shelf = layout.bass_shelf_db.clamp(0.0, 10.0);
    let sum_path = curve_path(&analysis.curve);
    let spread_path = analysis.seat_spread.as_ref().map(|(lo, hi)| curve_envelope_path(lo, hi)).unwrap_or_default();

    let components: Vec<PlannerBassComp> = analysis
        .bass_components
        .iter()
        .map(|c| PlannerBassComp {
            speaker_index: c.speaker_index as i32,
            label: c.label.clone().into(),
            short_label: c.short_label.clone().into(),
            color: speaker_color(&layout.speakers, c.speaker_index),
            commands: curve_path(&c.curve).into(),
            rough_text: c.rough_db.map_or_else(|| "outside rating range".into(), |r| format!("±{r:.1} dB").into()),
            is_sub: c.is_sub,
        })
        .collect();

    let sum_samples = crate::plot::sample_log_pairs(20.0, 250.0, &analysis.curve);
    let target_curve_samples = crate::plot::sample_log_pairs(20.0, 250.0, &analysis.target_curve);

    let (rating_limit_commands, rating_limit_visible) = rating_limit_path(layout.rating_limits);
    let rating_limit_label = layout.rating_limits.sanitized().summary().unwrap_or_default();
    let outside_rating = analysis.scores.bass_band.is_none() && !layout.speakers.is_empty();

    let (
        curve_commands,
        curve_color,
        curve_label,
        curve_samples,
        curve_sum_ref_commands,
        curve_sum_ref_samples,
        curve_caption,
    ) = if mode >= 2 {
        let comp = &analysis.bass_components[(mode - 2) as usize];
        let ui_comp = &components[(mode - 2) as usize];
        let caption = if outside_rating {
            format!("{} alone · outside rating range ({rating_limit_label})", comp.label)
        } else if let Some(r) = comp.rough_db {
            format!("{} alone · ±{r:.1} dB vs +{shelf:.0} dB (sum ±{:.1} dB)", comp.label, analysis.scores.rough_db)
        } else {
            format!(
                "{} alone · outside rating range ({rating_limit_label}) · sum ±{:.1} dB",
                comp.label, analysis.scores.rough_db
            )
        };
        (
            ui_comp.commands.to_string(),
            ui_comp.color,
            comp.short_label.clone(),
            crate::plot::sample_log_pairs(20.0, 250.0, &comp.curve),
            sum_path,
            sum_samples,
            caption,
        )
    } else if mode == 1 {
        let caption = if outside_rating {
            format!("Sum + {} components · outside rating range ({rating_limit_label})", components.len())
        } else {
            format!("Sum + {} components · ±{:.1} dB vs +{shelf:.0} dB", components.len(), analysis.scores.rough_db)
        };
        (sum_path, ACCENT_DEFAULT, "Sum".to_string(), sum_samples, String::new(), Vec::new(), caption)
    } else {
        let caption = if outside_rating {
            format!("Outside rating range ({rating_limit_label}) · room transition ≈ {schroeder_hz:.0} Hz")
        } else {
            format!(
                "±{:.1} dB vs +{shelf:.0} dB curve · room transition ≈ {schroeder_hz:.0} Hz",
                analysis.scores.rough_db
            )
        };
        (sum_path, ACCENT_DEFAULT, "Sum".to_string(), sum_samples, String::new(), Vec::new(), caption)
    };

    let bass_area_badge = if layout.area > 0 {
        let label = seat_weights::summary_text(layout.seat_weights, layout.area);
        if mode <= 1 && !spread_path.is_empty() {
            format!("{label} · band = seat spread")
        } else {
            label
        }
    } else {
        String::new()
    };

    BassViewPatch {
        view_mode: mode,
        curve_commands,
        curve_color,
        curve_label,
        curve_samples,
        target_curve_samples,
        curve_sum_ref_commands,
        curve_sum_ref_samples,
        curve_spread_commands: spread_path,
        rating_limit_commands,
        rating_limit_visible,
        rating_limit_label,
        curve_caption,
        bass_area_badge,
        components,
    }
}

pub(super) fn apply_bass_view(p: &Planner<'_>, patch: BassViewPatch) {
    p.set_bass_view_mode(patch.view_mode);
    p.set_curve_commands(patch.curve_commands.into());
    p.set_curve_color(patch.curve_color);
    p.set_curve_label(patch.curve_label.into());
    super::sync_model(p.get_curve_samples(), |m| p.set_curve_samples(m), patch.curve_samples);
    super::sync_model(p.get_target_curve_samples(), |m| p.set_target_curve_samples(m), patch.target_curve_samples);
    p.set_curve_sum_ref_commands(patch.curve_sum_ref_commands.into());
    super::sync_model(p.get_curve_sum_ref_samples(), |m| p.set_curve_sum_ref_samples(m), patch.curve_sum_ref_samples);
    p.set_curve_spread_commands(patch.curve_spread_commands.into());
    p.set_rating_limit_commands(patch.rating_limit_commands.into());
    p.set_rating_limit_visible(patch.rating_limit_visible);
    p.set_rating_limit_label(patch.rating_limit_label.into());
    p.set_curve_caption(patch.curve_caption.into());
    p.set_bass_area_badge(patch.bass_area_badge.into());
    super::sync_model(p.get_bass_components(), |m| p.set_bass_components(m), patch.components);
}

pub(super) struct SeatWeightsPatch {
    pub preset: i32,
    pub rows: Vec<PlannerSeatWeight>,
}

pub(super) fn build_seat_weights(layout: &Layout) -> SeatWeightsPatch {
    let preset = seat_weights::detect_preset(layout.seat_weights, layout.area) as i32;
    let pcts = seat_weights::rounded_percents(layout.seat_weights, layout.area);
    let rows = seat_weights::spatial_order(layout.area)
        .iter()
        .map(|&(seat_idx, label)| {
            let pct = pcts[seat_idx];
            PlannerSeatWeight {
                seat_index: seat_idx as i32,
                label: label.into(),
                percent_text: format!("{pct}").into(),
                percent: pct,
                is_center: seat_idx == 0,
            }
        })
        .collect();
    SeatWeightsPatch { preset, rows }
}

pub(super) fn apply_seat_weights(p: &Planner<'_>, patch: SeatWeightsPatch) {
    p.set_seat_weight_preset(patch.preset);
    super::sync_model(p.get_seat_weights(), |m| p.set_seat_weights(m), patch.rows);
}

/// Parse a user-typed percentage string (e.g. `"50"`, `"50%"`, `"25.5"`) into `0..=100`.
pub(super) fn parse_percent(raw: &str) -> Option<f64> {
    let trimmed = raw.trim().trim_end_matches('%').trim();
    let v: f64 = trimmed.parse().ok()?;
    v.is_finite().then(|| v.clamp(0.0, 100.0))
}

/// Status text for a selected treatment piece: [`treatment_selection_note`], or for a piece with
/// a panel type the type's name and its octave values as typed. Behind an air gap the 125 Hz
/// value is the one the gap gives it, never less than the typed one.
///
/// `gap` is the air gap in effect behind it, m ([`mounting::Mounting::gap`]).
pub(super) fn treatment_note(layout: &Layout, o: &RoomObject, gap: f64) -> String {
    let Some((t, mut alpha)) = layout.panel_type_of(o).and_then(|t| Some((t, t.octave_alpha_typed()?))) else {
        return treatment_selection_note(layout.room, o, gap);
    };
    if let Some(m) = mounting::material_gap(o, &layout.panel_types, gap).filter(|_| gap > 0.0) {
        alpha[0] = alpha[0].max(m.alpha[0]);
    }
    format!(
        "Panel type: {} (absorption from its typed values; size and thickness only place it{}).\n{}.{}\n\
         Absorption α: {:.2} @ 125 Hz · {:.2} @ 1 kHz{}",
        t.label(),
        // With an air gap the thickness also sets how far the gap moves the bass absorption.
        if gap > 0.0 { ", and the thickness sets what the air gap does" } else { "" },
        placement_zone_text(layout.room, o, gap),
        air_gap_line(o, gap),
        alpha[0],
        alpha[3],
        scattering_line(t)
    )
}

/// A line of its own with the scattering typed for the panel type `t`; empty if there is none.
fn scattering_line(t: &sph_core::panel_type::PanelType) -> String {
    if t.scattering.iter().all(Option::is_none) {
        return String::new();
    }
    let only_mid = t.scattering.iter().enumerate().all(|(b, s)| matches!(b, 2 | 3) || s.is_none());
    if only_mid {
        let typed = |b: usize| t.scattering[b].map_or("built-in".to_string(), |s| format!("{s:.2}"));
        return format!("\nScattering: {} @ 500 Hz · {} @ 1 kHz", typed(2), typed(3));
    }
    let parts: Vec<String> = sph_core::acoustics::BANDS_HZ
        .iter()
        .zip(t.scattering)
        .filter_map(|(&hz, s)| {
            let label = if hz >= 1000.0 { format!("{} kHz", hz / 1000.0) } else { format!("{hz} Hz") };
            s.map(|s| format!("{s:.2} @ {label}"))
        })
        .collect();
    format!("\nScattering: {}", parts.join(" · "))
}

/// A line of its own about the air gap `gap` in effect behind the wall panel `o` (above it, for
/// a ceiling panel); empty without one.
fn air_gap_line(o: &RoomObject, gap: f64) -> String {
    if gap <= 0.0 {
        return String::new();
    }
    let lower = 100.0 * (1.0 - mounting::gap_frequency_scale(o.panel_thickness_m(), gap));
    let side = if o.is_ceiling_panel() { "above" } else { "behind" };
    format!(
        "\nAir gap of {} {side} it: its bass absorption sits about {lower:.0}% lower in frequency.",
        units::small(gap)
    )
}

/// Where the treatment piece `o` is, with the air gap `gap` in effect behind it, m.
fn placement_zone_text(room: RoomDims, o: &RoomObject, gap: f64) -> &'static str {
    match treatment::placement_zone(room, o) {
        treatment::TreatmentZone::Corner => "Corner placement — maximum bass-mode damping",
        treatment::TreatmentZone::Wall if gap > 0.0 => "On the wall — treats reflections and room modes",
        treatment::TreatmentZone::Wall => "Flush against wall — treats reflections and room modes",
        treatment::TreatmentZone::Freestanding => {
            "Freestanding — move into a corner or against a wall for strongest effect"
        }
        treatment::TreatmentZone::Ceiling if gap > 0.0 => "Hung under the ceiling — treats reflections and room modes",
        treatment::TreatmentZone::Ceiling => "Flush under the ceiling — treats reflections and room modes",
        treatment::TreatmentZone::CeilingCorner => {
            "Ceiling–wall corner — damps axial and tangential modes along the upper boundary"
        }
    }
}

/// Descriptive status text for a selected acoustic treatment component in the SelectionCard,
/// with the air gap `gap` in effect behind it, m ([`mounting::Mounting::gap`]).
pub(super) fn treatment_selection_note(room: RoomDims, o: &RoomObject, gap: f64) -> String {
    let zone = placement_zone_text(room, o, gap);
    let gap_line = air_gap_line(o, gap);
    // The built-in values of its kind, as the air gap behind it makes them.
    let alpha_line = mounting::material_gap(&RoomObject { panel_type: None, ..*o }, &[], gap)
        .map(|m| format!("Absorption α: {:.2} @ 125 Hz · {:.2} @ 1 kHz", m.alpha[0], m.alpha[3]))
        .unwrap_or_default();
    let role = match o.kind {
        ObjectKind::Panel5 if o.is_ceiling_panel() => {
            "Thin ceiling absorber (best for first reflections & 500 Hz–4 kHz)."
        }
        ObjectKind::Panel10 if o.is_ceiling_panel() => "Broadband ceiling absorber (effective down to 125–250 Hz).",
        ObjectKind::Soffit if o.is_ceiling_soffit() => {
            "Horizontal ceiling–wall bass trap (damps 20–250 Hz modes & 125 Hz+ decay with no floor footprint)."
        }
        ObjectKind::Soffit => "Broadband corner bass trap (damps 20–250 Hz modes & 125 Hz+ decay).",
        ObjectKind::Panel5 => "Thin wall absorber (best for first reflections & 500 Hz–4 kHz).",
        ObjectKind::Panel10 => "Broadband wall absorber (effective down to 125–250 Hz).",
        ObjectKind::Panel15 => "Deep broadband absorber (reaches into upper bass & low mids).",
        _ => "",
    };
    if alpha_line.is_empty() {
        format!("{role}\n{zone}.{gap_line}")
    } else {
        format!("{role}\n{zone}.{gap_line}\n{alpha_line}")
    }
}

/// Sound lab catalog index (`soundlab::catalog::LABS`) corresponding to a core [`LabTopic`].
pub(crate) fn lab_id_for_topic(topic: sph_core::planner::LabTopic) -> i32 {
    use sph_core::planner::LabTopic::*;
    match topic {
        GhostSpeakers => 0,
        StandingWaves => 1,
        TwoSubsVsOne => 2,
        BackWallSofaTrap => 3,
        RoomRatios => 4,
        PortWallGap => 5,
        FloorBounce => 8,
        WhyRugsMissBass => 11,
        StereoArrivalRace => 14,
        SweetSpot => 15,
        EarlyReflections => 17,
        FastLateEcho => 18,
        BassVsObjects => 19,
        CutVsBoostEq => 21,
        PanelAirGap => 22,
        DeskConsoleBounce => 23,
        DoorsGlassDrapes => 25,
        AsymmetricWalls => 27,
        HouseCurveVolume => 28,
        AbsorptionVsDiffusion => 35,
    }
}

/// Sound lab catalog index for a room item card's header `(i)` button, or `-1` if none.
pub(super) fn item_lab_id(layout: &Layout, idx: usize) -> i32 {
    if idx == 0 {
        return lab_id_for_topic(sph_core::planner::LabTopic::StandingWaves);
    }
    if let Some(k) = super::object_index(layout, idx) {
        let o = &layout.objects[k];
        return match o.kind {
            ObjectKind::Panel5 | ObjectKind::Panel10 | ObjectKind::Panel15 => {
                lab_id_for_topic(sph_core::planner::LabTopic::PanelAirGap)
            }
            ObjectKind::Soffit | ObjectKind::Rug => lab_id_for_topic(sph_core::planner::LabTopic::WhyRugsMissBass),
            ObjectKind::Door | ObjectKind::Window | ObjectKind::Opening => {
                lab_id_for_topic(sph_core::planner::LabTopic::DoorsGlassDrapes)
            }
            ObjectKind::Desk | ObjectKind::DiningTable | ObjectKind::TvConsole | ObjectKind::Tv => {
                lab_id_for_topic(sph_core::planner::LabTopic::DeskConsoleBounce)
            }
            ObjectKind::Bed | ObjectKind::Sofa | ObjectKind::Chair | ObjectKind::Cabinet | ObjectKind::Bookshelf => {
                lab_id_for_topic(sph_core::planner::LabTopic::BassVsObjects)
            }
            ObjectKind::Wall => lab_id_for_topic(sph_core::planner::LabTopic::AsymmetricWalls),
        };
    }
    match layout.speakers.get(idx - 1) {
        Some(sp) if sp.role.is_sub() => 24, // Lifting a Sub
        Some(_) => lab_id_for_topic(sph_core::planner::LabTopic::GhostSpeakers),
        None => -1,
    }
}

pub(super) fn build_tips(analysis: &Analysis, banner: Option<&PlannerTip>) -> Vec<PlannerTip> {
    let mut out = Vec::with_capacity(analysis.tips.len() + usize::from(banner.is_some()));
    if let Some(b) = banner {
        out.push(b.clone());
    }
    for t in &analysis.tips {
        out.push(super::tip_actions::build_planner_tip(t));
    }
    out
}

pub(super) fn build_modes(analysis: &Analysis) -> Vec<PlannerMode> {
    analysis
        .modes
        .iter()
        .map(|m| PlannerMode {
            freq: format!("{:.0} Hz", m.hz).into(),
            label: m.label.clone().into(),
            strength: (m.at_seat as f32).clamp(0.0, 1.0),
            hz: m.hz as f32,
            ring: format!("{:.1} s", m.t60_s).into(),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use sph_core::planner::{analyze, LayoutPreset};
    use sph_core::room::RoomDims;

    #[test]
    fn bass_view_switches_between_sum_all_and_individual_components() {
        let mut lay = Layout::preset(RoomDims::new(4.5, 6.0, 2.6), LayoutPreset::StereoSub);
        lay.seat_weights = seat_weights::preset_weights(1, 1); // 50/25/25
        let a = analyze(&lay);

        let sum = build_bass_view(&lay, &a, 0, a.schroeder_hz);
        assert_eq!(sum.view_mode, 0);
        assert_eq!(sum.components.len(), 3);
        assert!(sum.curve_sum_ref_commands.is_empty());
        assert!(!sum.curve_spread_commands.is_empty());
        assert!(sum.bass_area_badge.contains("C 50% / L 25% / R 25%"));

        let all = build_bass_view(&lay, &a, 1, a.schroeder_hz);
        assert_eq!(all.view_mode, 1);
        assert!(all.curve_caption.contains("Sum + 3 components"));

        let solo_sub = build_bass_view(&lay, &a, 4, a.schroeder_hz);
        assert_eq!(solo_sub.view_mode, 4);
        assert!(!solo_sub.curve_sum_ref_commands.is_empty());
        assert!(solo_sub.curve_caption.contains("alone"));

        // Out-of-range mode clamps safely back to Sum.
        let clamped = build_bass_view(&lay, &a, 99, a.schroeder_hz);
        assert_eq!(clamped.view_mode, 0);
    }

    #[test]
    fn seat_weights_ui_order_and_percent_parsing() {
        let mut lay = Layout::preset(RoomDims::new(4.5, 6.0, 2.6), LayoutPreset::Stereo);
        lay.area = 1;
        lay.seat_weights = seat_weights::preset_weights(1, 1);
        let sw = build_seat_weights(&lay);
        assert_eq!(sw.preset, 1);
        let labels: Vec<&str> = sw.rows.iter().map(|r| r.label.as_str()).collect();
        let pcts: Vec<i32> = sw.rows.iter().map(|r| r.percent).collect();
        assert_eq!(labels, vec!["Left", "Center", "Right"]);
        assert_eq!(pcts, vec![25, 50, 25]);
        assert_eq!(parse_percent(" 50% "), Some(50.0));
        assert_eq!(parse_percent("150"), Some(100.0));
        assert_eq!(parse_percent("abc"), None);
    }

    #[test]
    fn treatment_note_reflects_corner_placement() {
        let lay = Layout::preset(RoomDims::new(4.5, 6.0, 2.6), LayoutPreset::Stereo);
        let sof = lay.new_object(ObjectKind::Soffit);
        let note = treatment_selection_note(lay.room, &sof, mounting::mounting(lay.room, &sof).gap);
        assert!(note.contains("Corner placement"), "{note}");
        assert!(note.contains("0.88 @ 125 Hz"), "{note}");
    }

    #[test]
    fn curve_path_maps_viewbox_and_clamps_y() {
        let path = curve_path(&[(20.0, 0.0), (250.0, 0.0), (250.0, 30.0), (20.0, -30.0)]);
        assert_eq!(path, "M 0.0 150.0 L 1000.0 150.0 L 1000.0 -150.0 L 0.0 450.0");
        let extreme = curve_path(&[(20.0, 100.0), (250.0, -100.0)]);
        assert_eq!(extreme, "M 0.0 -600.0 L 1000.0 900.0");
        // Geometric midpoint of 20 and 250 Hz is sqrt(5000) ≈ 70.7107 Hz -> x = 500.0.
        let mid = curve_path(&[(5000.0_f64.sqrt(), 5.0)]);
        assert_eq!(mid, "M 500.0 100.0");
        assert_eq!(curve_path(&[]), "");
    }

    #[test]
    fn rating_limit_path_and_bass_view_reflect_configured_limits() {
        let (auto_cmd, auto_vis) = rating_limit_path(RatingFreqLimits::default());
        assert!(auto_cmd.is_empty() && !auto_vis);

        // Single lower limit at 50 Hz: dashed vertical line at exact log-x position.
        let (lo_cmd, lo_vis) = rating_limit_path(RatingFreqLimits::new(Some(50.0), None));
        assert!(lo_vis);
        let expected_x50 = 1000.0 * (50.0_f64 / 20.0).ln() / (250.0_f64 / 20.0).ln();
        let prefix50 = format!("M {expected_x50:.1} 18.0 L {expected_x50:.1} 54.0 ");
        assert!(lo_cmd.starts_with(&prefix50), "expected {prefix50:?}, got {lo_cmd:?}");
        let single_dashes = lo_cmd.matches("M ").count();
        assert!(single_dashes >= 12, "expected vertical dash segments, got {single_dashes}");

        // Single upper limit at 150 Hz.
        let (hi_cmd, hi_vis) = rating_limit_path(RatingFreqLimits::new(None, Some(150.0)));
        assert!(hi_vis);
        let expected_x150 = 1000.0 * (150.0_f64 / 20.0).ln() / (250.0_f64 / 20.0).ln();
        assert!(hi_cmd.starts_with(&format!("M {expected_x150:.1} 18.0")));
        assert_eq!(hi_cmd.matches("M ").count(), single_dashes);

        // Both inside (50 Hz and 150 Hz): draws two vertical dashed lines.
        let (both_cmd, both_vis) = rating_limit_path(RatingFreqLimits::new(Some(50.0), Some(150.0)));
        assert!(both_vis);
        assert_eq!(both_cmd.matches("M ").count(), single_dashes * 2);

        // Mixed (50 Hz inside, 10 kHz outside): draws only the 50 Hz line.
        let (mix_cmd, mix_vis) = rating_limit_path(RatingFreqLimits::new(Some(50.0), Some(10_000.0)));
        assert!(mix_vis);
        assert_eq!(mix_cmd.matches("M ").count(), single_dashes);

        // Plot border (20 / 250 Hz) and out-of-range (300 Hz+) emit no delimiter lines.
        assert_eq!(rating_limit_path(RatingFreqLimits::new(Some(20.0), Some(250.0))), (String::new(), false));
        assert_eq!(rating_limit_path(RatingFreqLimits::new(Some(300.0), Some(10_000.0))), (String::new(), false));

        // build_bass_view wires marker commands/label and surfaces outside-rating caption cleanly.
        let mut lay = Layout::preset(RoomDims::new(4.5, 6.0, 2.6), LayoutPreset::StereoSub);
        lay.rating_limits = RatingFreqLimits::new(Some(50.0), Some(150.0));
        let a_in = analyze(&lay);
        let v_in = build_bass_view(&lay, &a_in, 0, a_in.schroeder_hz);
        assert!(v_in.rating_limit_visible);
        assert_eq!(v_in.rating_limit_commands, both_cmd);
        assert_eq!(v_in.rating_limit_label, "50 Hz–150 Hz");
        assert!(!v_in.curve_caption.contains("Outside rating range"));

        lay.rating_limits = RatingFreqLimits::new(Some(100.0), Some(200.0));
        let a_no_sub = analyze(&lay);
        let sub_pos = a_no_sub.bass_components.iter().position(|c| c.is_sub).unwrap();
        let v_sub = build_bass_view(&lay, &a_no_sub, (sub_pos + 2) as i32, a_no_sub.schroeder_hz);
        assert_eq!(v_sub.components[sub_pos].rough_text.as_str(), "outside rating range");
        assert!(v_sub.curve_caption.contains("outside rating range"), "{}", v_sub.curve_caption);

        lay.rating_limits = RatingFreqLimits::new(Some(300.0), None);
        let a_out = analyze(&lay);
        for mode in [0, 1, 2] {
            let v_out = build_bass_view(&lay, &a_out, mode, a_out.schroeder_hz);
            assert!(!v_out.rating_limit_visible);
            assert!(v_out.rating_limit_commands.is_empty());
            assert_eq!(v_out.rating_limit_label, "300 Hz+");
            assert!(
                v_out.curve_caption.to_ascii_lowercase().contains("outside rating range"),
                "mode={mode}: {}",
                v_out.curve_caption
            );
        }
    }
}
