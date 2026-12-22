//! Plain-language acoustic diagnosis tips generated from a planner analysis.

use super::*;
use crate::room::RoomDims;
use crate::units::{len, short};

fn tip_occlusions(layout: &Layout, occluded: &[OccludedSpeaker], items: &mut Vec<(f64, Tip)>) {
    let wall_blocked: Vec<&OccludedSpeaker> = occluded.iter().filter(|o| o.by_object.is_none()).collect();
    if !wall_blocked.is_empty() {
        let names: Vec<String> = wall_blocked.iter().map(|o| speaker_phrase(layout, o.speaker)).collect();
        let (subj, verb, pron) = match names.as_slice() {
            [a] => (a.clone(), "is", "it"),
            [a, b] => (format!("{a} and {b}"), "are", "them"),
            _ => (names.join(", "), "are", "them"),
        };
        items.push((
            98.0,
            Tip::new(
                TipKind::Warn,
                format!("{subj} {verb} blocked by a wall. Move {pron} or the seat into line of sight."),
                "There is no direct path from the speaker to your ears — the room wall sits in between. Midrange \
                 and treble only arrive by diffracting around the corner and bouncing off walls, which collapses \
                 the stereo image and dulls the sound.",
            )
            .with_topic(LabTopic::BassVsObjects),
        ));
    }
    for occ in occluded.iter().filter(|o| o.by_object.is_some()) {
        let Some(k) = occ.by_object else { continue };
        let obj = layout.object_custom_name(k).map(str::to_string).unwrap_or_else(|| {
            layout.objects.get(k).map_or_else(|| "furniture".to_string(), |o| o.display_name().to_lowercase())
        });
        let sp = speaker_phrase(layout, occ.speaker);
        // A ceiling panel or ceiling soffit hangs down into the line.
        let hung = layout.objects.get(k).is_some_and(|o| o.is_overhead());
        let (fix, is_there) = if layout.objects.get(k).is_some_and(|o| o.is_ceiling_panel()) {
            ("Move it out of the line or hang it closer to the ceiling (a smaller air gap)", "hangs")
        } else if hung {
            ("Move it out of the line or reduce its drop from the ceiling", "hangs")
        } else {
            ("Move it out of the line or lower it", "stands")
        };
        items.push((
            95.0,
            Tip::new(
                TipKind::Warn,
                format!("The {obj} blocks {sp} (~{:.0} dB loss). {fix}.", occ.loss_db),
                format!(
                    "It {is_there} directly between the speaker and your ears. Bass bends around it, but midrange \
                     and treble are shadowed, dulling the sound and collapsing the stereo image."
                ),
            )
            .with_topic(LabTopic::BassVsObjects),
        ));
    }
}

fn tip_seat_position(layout: &Layout, room: RoomDims, scores: &Scores, items: &mut Vec<(f64, Tip)>) {
    let seat = layout.seat;
    let facing = listener_facing(seat, &layout.speakers);
    let axis = snap8(facing);

    let (back_wall, _, back_gap) = ray_to_wall(room, seat, (-axis.0, -axis.1));
    if back_gap < 0.8 {
        let prio = if back_gap < 0.45 { 96.0 } else { 80.0 };
        let notch_hz = SPEED_OF_SOUND / (4.0 * back_gap.max(0.05));
        let notch = if notch_hz <= 400.0 {
            format!(" Its reflection also cancels around {notch_hz:.0} Hz at your ears (quarter-wave notch).")
        } else {
            String::new()
        };
        items.push((
            prio,
            Tip::new(
                TipKind::Warn,
                format!(
                    "Seat {} from the {} behind it. Move it at least {} out.",
                    len(back_gap),
                    wall_name(back_wall),
                    len(1.0)
                ),
                format!("Bass builds up near a wall: every room mode has a pressure maximum there.{notch}"),
            )
            .with_topic(LabTopic::BackWallSofaTrap),
        ));
    }

    let axis_aligned = axis.0.abs() > 0.9 || axis.1.abs() > 0.9;
    if axis_aligned && scores.bass_band.is_some() && scores.bass < 75.0 {
        let (_, _, front_gap) = ray_to_wall(room, seat, axis);
        let span = front_gap + back_gap;
        let frac = front_gap / span.max(1e-6);
        if (frac - 0.5).abs() <= 0.05 {
            let dim = if axis.1.abs() > 0.9 { "length" } else { "width" };
            items.push((
                90.0,
                Tip::new(
                    TipKind::Warn,
                    format!(
                        "Seat in the middle of the room's {dim} ({:.0} %). Move it about 10 % forward or back.",
                        frac * 100.0
                    ),
                    "Odd-order axial modes (1st, 3rd, …) have a pressure null halfway between the front and back \
                     walls, so those frequencies go missing at the seat. About 38 % from either wall avoids the \
                     deepest nulls.",
                )
                .with_topic(LabTopic::StandingWaves),
            ));
        }
    }
}

fn tip_stereo_geometry(
    layout: &Layout,
    room: RoomDims,
    stereo_angle_deg: Option<f64>,
    distance_diff_m: Option<f64>,
    occluded: &[OccludedSpeaker],
    items: &mut Vec<(f64, Tip)>,
) {
    let Some((li, ri)) = find_lr(&layout.speakers) else {
        return;
    };
    let seat = layout.seat;
    let lpos = layout.speakers[li].pos;
    let rpos = layout.speakers[ri].pos;
    let diff_m = distance_diff_m.unwrap_or(0.0);
    let diff_cm = diff_m * 100.0;
    let ((left_wall, left_gap), (right_wall, right_gap)) = side_gaps(room, seat, lpos, rpos);
    let wall_diff_m = (left_gap - right_gap).abs();
    let angle = stereo_angle_deg.unwrap_or(0.0);
    let swapped = lr_swapped(seat, lpos, rpos);

    if swapped {
        items.push((
            86.0,
            Tip::new(
                TipKind::Warn,
                "Left is on your right. Swap the left and right speaker cables.",
                "Facing the speakers from this seat, the channels are mirrored. Swap the cables, or turn the \
                 seat around.",
            )
            .with_topic(LabTopic::StereoArrivalRace),
        ));
    }

    if diff_cm > 5.0 {
        let prio = if diff_cm > 15.0 { 88.0 } else { 76.0 };
        items.push((
            prio,
            Tip::new(
                TipKind::Warn,
                format!(
                    "L and R distances differ by {} (L {}, R {}). Centre the seat or equalise them.",
                    short(diff_cm / 100.0),
                    len(lpos.dist(&seat)),
                    len(rpos.dist(&seat))
                ),
                "1 cm of path difference is about 29 µs of arrival time; about 1 ms pulls the phantom image \
                 fully to the nearer speaker. Within 1–2 cm keeps the centre locked.",
            )
            .with_topic(LabTopic::StereoArrivalRace),
        ));
    }

    if wall_diff_m > 0.15 {
        items.push((
            70.0,
            Tip::new(
                TipKind::Warn,
                format!("Side-wall gaps differ: {} vs {}. Match them.", len(left_gap), len(right_gap)),
                format!(
                    "The speaker on your left is {} from the {}, the one on your right {} from the {}. Equal gaps \
                     give both the same boundary gain and side reflection, so tonal balance and imaging stay \
                     symmetric.",
                    len(left_gap),
                    wall_name(left_wall),
                    len(right_gap),
                    wall_name(right_wall)
                ),
            )
            .with_topic(LabTopic::AsymmetricWalls),
        ));
    }

    let angle_detail = "ITU-R BS.775 puts Left and Right at ±30° (60° in total). A narrower angle shrinks the \
                        stage; a wider one weakens the phantom centre.";
    if angle < 50.0 {
        let prio = if angle < 44.0 { 74.0 } else { 60.0 };
        items.push((
            prio,
            Tip::new(
                if angle < 40.0 { TipKind::Warn } else { TipKind::Info },
                format!("Stereo angle {angle:.0}°. Move the speakers apart (or the seat closer) toward 60°."),
                angle_detail,
            )
            .with_topic(LabTopic::SweetSpot),
        ));
    } else if angle > 70.0 {
        let prio = if angle > 78.0 { 74.0 } else { 60.0 };
        items.push((
            prio,
            Tip::new(
                if angle > 82.0 { TipKind::Warn } else { TipKind::Info },
                format!("Stereo angle {angle:.0}°. Move the speakers closer together (or the seat back) toward 60°."),
                angle_detail,
            )
            .with_topic(LabTopic::SweetSpot),
        ));
    }

    let lr_occluded = occluded.iter().any(|o| o.speaker == li || o.speaker == ri);
    if !lr_occluded && (angle - 60.0).abs() <= 5.0 && diff_cm <= 2.0 && wall_diff_m <= 0.05 {
        let within = if diff_cm < 1.0 { 1.0 } else { diff_cm.ceil() };
        items.push((
            42.0,
            Tip::new(
                TipKind::Good,
                format!("Stereo triangle on target: {angle:.0}°, distances equal within {}.", short(within / 100.0)),
                "",
            )
            .with_topic(LabTopic::SweetSpot),
        ));
    }
}

fn tip_boundaries(layout: &Layout, room: RoomDims, eff_xo: f64, boundaries: &[Boundary], items: &mut Vec<(f64, Tip)>) {
    let Some((b_lo, b_hi)) = effective_boundary_band(layout, eff_xo) else {
        return;
    };
    if let Some(worst) = boundaries.iter().filter(|b| b.dip_db <= -4.0).min_by(|a, b| a.dip_db.total_cmp(&b.dip_db)) {
        let sp = &layout.speakers[worst.speaker];
        let pair = find_lr(&layout.speakers).filter(|&(li, ri)| {
            let (bl, br) = (boundaries.iter().find(|b| b.speaker == li), boundaries.iter().find(|b| b.speaker == ri));
            (worst.speaker == li || worst.speaker == ri)
                && bl.zip(br).is_some_and(|(bl, br)| {
                    (bl.side.1 - br.side.1).abs() <= 0.06
                        && (bl.end.1 - br.end.1).abs() <= 0.06
                        && (bl.floor_m - br.floor_m).abs() <= 0.06
                })
        });
        let (who, who_short) = if pair.is_some() {
            ("Left and right sit".to_string(), "Left and right".to_string())
        } else {
            (format!("{} sits", sp.role.name()), sp.role.name().to_string())
        };
        let woofer = if sp.is_tower() { "woofers" } else { "woofer" };
        let (gx, gy) = room.ceiling_gradient_at(sp.pos.x, sp.pos.y);
        let ceiling = gx * gx + gy * gy < 1e-4 && sp.bass_z() > room.ceiling_clearance(sp.bass_pos());
        let floor_word = if ceiling { "below the ceiling" } else { "above the floor" };
        let walls = if pair.is_some() && worst.side.0 != Wall::Front && worst.side.0 != Wall::Back {
            "the side walls".to_string()
        } else {
            format!("the {}", wall_name(worst.side.0))
        };
        let d = [worst.side.1, worst.end.1, worst.floor_m];
        let similar = (0..3).any(|i| (i + 1..3).any(|j| (d[i] / d[j].max(1e-3)).ln().abs() < 0.2));
        let why = if similar {
            "similar distances, so their reflections cancel together"
        } else {
            "their reflections cancel"
        };
        let end_depth = match worst.end.0 {
            Wall::Left | Wall::Right => room.width,
            Wall::Front | Wall::Back => room.length,
        };
        let (near, far) = better_end_distances_in_band(worst.side.1, worst.floor_m, sp.depth(), end_depth, b_lo, b_hi);
        let now = boundary_power_in_band(worst.side.1, worst.end.1, worst.floor_m, b_lo, b_hi).quality;
        let mut options: Vec<String> = [near, far]
            .into_iter()
            .flatten()
            .filter(|&(dist, q)| q > now + 0.1 && (dist - worst.end.1).abs() > 0.08)
            .map(|(dist, _)| len(dist))
            .collect();
        options.dedup();
        let fix = if options.is_empty() {
            "Change one wall or floor distance by a third.".to_string()
        } else {
            format!("Try {} from the {}.", options.join(" or "), wall_name(worst.end.0))
        };
        items.push((
            if worst.dip_db <= -6.0 { 78.0 } else { 62.0 },
            Tip::new(
                if worst.dip_db <= -6.0 { TipKind::Warn } else { TipKind::Info },
                format!("{who_short}: {:.0} dB boundary dip at {:.0} Hz. {fix}", -worst.dip_db, worst.dip_hz),
                format!(
                    "{who} {} from the {}, {} from {walls}, {woofer} {} {floor_word}: {why}. The floor and the two \
                     nearest walls reflect the woofer's output back at it (Allison effect); distances that differ \
                     spread the dip out.",
                    len(worst.end.1),
                    wall_name(worst.end.0),
                    len(worst.side.1),
                    len(worst.floor_m),
                ),
            )
            .with_topic(LabTopic::GhostSpeakers),
        ));
    } else if !boundaries.is_empty() && boundaries.iter().all(|b| b.dip_db > -3.0) {
        items.push((
            32.0,
            Tip::new(
                TipKind::Good,
                format!("No deep boundary dip between {b_lo:.0} and {b_hi:.0} Hz."),
                "The main speakers' distances to the walls and the floor differ enough that their reflections don't \
                 cancel together (Allison effect).",
            )
            .with_topic(LabTopic::GhostSpeakers),
        ));
    }

    if let Some(worst) = boundaries
        .iter()
        .filter(|b| (80.0_f64.max(b_lo * 0.85)..=250.0_f64.min(b_hi * 1.15)).contains(&b.floor_hz))
        .min_by(|a, b| (a.floor_hz / 140.0).ln().abs().total_cmp(&(b.floor_hz / 140.0).ln().abs()))
    {
        let sp = &layout.speakers[worst.speaker];
        let woofers = if sp.is_tower() { "'s woofers" } else { "" };
        items.push((
            44.0,
            Tip::new(
                TipKind::Info,
                format!(
                    "The floor bounce from {}{woofers} cancels around {:.0} Hz at your ears.",
                    sp.role.name(),
                    worst.floor_hz
                ),
                "The floor reflection travels further than the direct sound and cancels it where the difference is \
                 half a wavelength. Lower woofers (a tower's) or sitting further back push the notch higher; a rug \
                 is too thin to absorb this low.",
            )
            .with_topic(LabTopic::FloorBounce),
        ));
    }
}

fn tip_bass_curve_and_consistency(
    layout: &Layout,
    scores: &Scores,
    curve: &[(f64, f64)],
    target_curve: &[(f64, f64)],
    items: &mut Vec<(f64, Tip)>,
) {
    let Some((lo_hz, hi_hz)) = scores.bass_band else {
        return;
    };
    let in_band: Vec<(f64, f64)> = curve
        .iter()
        .zip(target_curve)
        .filter(|(&(f, _), _)| (lo_hz..=hi_hz).contains(&f))
        .map(|(&(f, db), &(_, t_db))| (f, db - t_db))
        .collect();
    let dip_thr = if layout.eq == EqPlan::Full { -12.0 } else { -9.0 };
    if let Some(&(dip_f, dip_db)) = in_band.iter().min_by(|a, b| a.1.total_cmp(&b.1)) {
        if dip_db < dip_thr {
            let prio = if dip_db < dip_thr - 4.0 { 84.0 } else { 66.0 };
            items.push((
                prio,
                Tip::new(
                    TipKind::Warn,
                    format!(
                        "{:.0} dB below target around {dip_f:.0} Hz. Use the Best seat or Speaker spot map to \
                         move out of it.",
                        -dip_db
                    ),
                    "A cancellation is missing energy relative to your preference curve: room EQ cannot fill it, and \
                     boosting only wastes amplifier power. Moving the seat or the speaker is the fix.",
                )
                .with_topic(LabTopic::CutVsBoostEq),
            ));
        }
    }
    if layout.eq == EqPlan::None {
        if let Some(&(peak_f, peak_db)) = in_band.iter().max_by(|a, b| a.1.total_cmp(&b.1)) {
            if peak_db > 8.0 {
                items.push((
                    58.0,
                    Tip::new(
                        TipKind::Info,
                        format!(
                            "+{peak_db:.0} dB above target around {peak_f:.0} Hz. Shift the seat, or cut it with room EQ."
                        ),
                        "A room resonance (mode) rising above your preference curve. Unlike a dip, a peak responds \
                         well to EQ cuts.",
                    )
                    .with_topic(LabTopic::CutVsBoostEq),
                ));
            }
        }
    }

    if let Some(c) = scores.consistency {
        if c < 50.0 {
            let n_subs = layout.speakers.iter().filter(|s| s.is_active_sub()).count();
            let (advice, detail) = if n_subs < 2 {
                (
                    "Move the seat off the walls, or add a second subwoofer.",
                    "Two subwoofers at the midpoints of opposite walls even out the seats almost as well as four, \
                     one per wall midpoint (Welti & Devantier, JAES 2006).",
                )
            } else {
                (
                    "Put the subwoofers at the midpoints of opposite walls.",
                    "Front and back, or left and right; with four, one at the middle of each wall. These layouts \
                     even out the seats best (Welti & Devantier, JAES 2006).",
                )
            };
            items.push((
                55.0,
                Tip::new(TipKind::Info, format!("Bass varies across the seats ({c:.0}/100). {advice}"), detail)
                    .with_topic(LabTopic::TwoSubsVsOne),
            ));
        } else if c >= 80.0 {
            items.push((
                30.0,
                Tip::new(TipKind::Good, "Bass is consistent across the seats.", "").with_topic(LabTopic::TwoSubsVsOne),
            ));
        }
    }
}

fn tip_sub_clearance(layout: &Layout, room: RoomDims, items: &mut Vec<(f64, Tip)>) {
    let axis = snap8(listener_facing(layout.seat, &layout.speakers));
    let walls = if room.is_rectangular() { Vec::new() } else { room.wall_segments() };
    let mut worst: Option<(Wall, f64, f64)> = None;
    for sp in &layout.speakers {
        if !sp.is_active_sub() {
            continue;
        }
        let g_free = sub_driver_free_gap_m(sp.depth());
        let (wall, gap) = sub_driver_wall_gap_in(room, &walls, axis, sp);
        if gap < g_free && worst.is_none_or(|(_, bg, _)| gap < bg) {
            worst = Some((wall, gap, g_free));
        }
    }
    if let Some((wall, gap, g_free)) = worst {
        let prio = if gap < 0.04 { 91.0 } else { 77.0 };
        let sev = if gap < 0.04 { " (severely restricted)" } else { "" };
        items.push((
            prio,
            Tip::new(
                TipKind::Warn,
                format!(
                    "Subwoofer driver faces the {} only {} away{sev}. Rotate it or leave at least {} clearance.",
                    wall_name(wall),
                    short(gap),
                    short(g_free),
                ),
                "Firing a driver almost flush into a rigid wall traps air in a narrow slit, choking excursion, rolling \
                 off upper bass around the crossover, and shifting phase. Rotate the subwoofer or pull it out.",
            )
            .with_topic(LabTopic::PortWallGap),
        ));
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn build_tips(
    layout: &Layout,
    room: RoomDims,
    eff_xo: f64,
    scores: &Scores,
    curve: &[(f64, f64)],
    target_curve: &[(f64, f64)],
    stereo_angle_deg: Option<f64>,
    distance_diff_m: Option<f64>,
    boundaries: &[Boundary],
    reflections: &[Reflection],
    floor_reflections: &[FloorReflection],
    ceiling_reflections: &[CeilingReflection],
    occluded: &[OccludedSpeaker],
) -> Vec<Tip> {
    if layout.speakers.is_empty() {
        return vec![Tip::new(TipKind::Info, "Add a speaker to analyse the room.", "")];
    }

    let mut items: Vec<(f64, Tip)> = Vec::new();
    tip_occlusions(layout, occluded, &mut items);
    tip_sub_clearance(layout, room, &mut items);
    tip_seat_position(layout, room, scores, &mut items);
    tip_stereo_geometry(layout, room, stereo_angle_deg, distance_diff_m, occluded, &mut items);
    tip_boundaries(layout, room, eff_xo, boundaries, &mut items);
    tip_bass_curve_and_consistency(layout, scores, curve, target_curve, &mut items);
    super::tips_room::tip_reflections_and_room(
        layout,
        room,
        scores,
        reflections,
        floor_reflections,
        ceiling_reflections,
        &mut items,
    );

    items.sort_by(|a, b| b.0.total_cmp(&a.0));
    items.truncate(6);
    items.into_iter().map(|(_, t)| t).collect()
}

// ---------------------------------------------------------------------------
// Public API: analyze
