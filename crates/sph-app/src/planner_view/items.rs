//! Canvas item builders, movement/interpolation, map orientation, and score rows.

use super::*;

/// Ease-out cubic interpolation curve (`0..=1` → `0..=1`).
pub(super) fn ease_out_cubic(t: f64) -> f64 {
    let u = 1.0 - t.clamp(0.0, 1.0);
    1.0 - u * u * u
}

/// Linearly interpolate the positions of the seat, the speakers and the objects between two layouts
/// with the same speakers and objects.
pub(super) fn lerp_layout(from: &Layout, to: &Layout, t: f64) -> Layout {
    let mut out = to.clone();
    let mix = |a: f64, b: f64| a + (b - a) * t;
    out.seat = Point3::new(mix(from.seat.x, to.seat.x), mix(from.seat.y, to.seat.y), mix(from.seat.z, to.seat.z));
    for (sp, (a, b)) in out.speakers.iter_mut().zip(from.speakers.iter().zip(&to.speakers)) {
        sp.pos = Point3::new(mix(a.pos.x, b.pos.x), mix(a.pos.y, b.pos.y), mix(a.pos.z, b.pos.z));
    }
    // Panels that Auto-place moves; one that goes to another wall turns at once.
    for (o, (a, b)) in out.objects.iter_mut().zip(from.objects.iter().zip(&to.objects)) {
        let ((ax, ay), (bx, by)) = (a.centre(), b.centre());
        if (ax, ay) != (bx, by) {
            (o.x, o.y) = (mix(ax, bx) - 0.5 * o.w, mix(ay, by) - 0.5 * o.d);
        }
    }
    out
}

/// Clamp `(x, y)` inside `room` with `WALL_MARGIN_M` from every outer or inner wall.
pub(super) fn clamp_xy(room: RoomDims, x: f64, y: f64) -> (f64, f64) {
    let p = room.clamp(Point3::new(x, y, 0.5 * room.max_height()), WALL_MARGIN_M);
    (p.x, p.y)
}

/// Number of items on the plan: the seat, the speakers, then the objects.
pub(super) fn item_count(layout: &Layout) -> usize {
    1 + layout.speakers.len() + layout.objects.len()
}

/// The object behind item `item_idx`, if it is one.
pub(super) fn object_index(layout: &Layout, item_idx: usize) -> Option<usize> {
    item_idx.checked_sub(1 + layout.speakers.len()).filter(|&k| k < layout.objects.len())
}

/// Item index of object `k`.
pub(super) fn object_item(layout: &Layout, k: usize) -> usize {
    1 + layout.speakers.len() + k
}

/// Move item `item_idx` (0 = seat, >= 1 = speaker) to `(x, y)` and mirror its partner when
/// enabled (about the mirror axis as it was before the move: through the seat along the way it
/// faces, so a pair dragged behind or level with the seat stays symmetric).
#[cfg(test)]
pub(super) fn apply_item_move(layout: &mut Layout, item_idx: usize, x: f64, y: f64, mirror_lock: bool) {
    apply_item_move_with_locks(layout, item_idx, x, y, mirror_lock, DistanceLocks::default());
}

/// The mirror axis clipped to the room `(x1, y1, x2, y2)`, the anchor the seat faces, and a
/// label for it.
pub(super) struct Orientation {
    pub(super) axis: (f32, f32, f32, f32),
    pub(super) anchor: Anchor,
    pub(super) label: String,
}

pub(super) fn orientation_of(layout: &Layout) -> Orientation {
    let room = layout.room;
    let s = layout.seat;
    let a = layout.mirror_axis();
    // Distance from the seat to the nearest room wall (outer or inner) going along `u`.
    let reach = |u: (f64, f64)| -> f64 { room.ray_hit_wall_2d(s.x, s.y, u.0, u.1).map_or(0.0, |(t, _)| t.max(0.0)) };
    let fwd = reach(a);
    let back = reach((-a.0, -a.1));
    let anchor = layout.anchor();
    let has_pair = layout.speakers.iter().any(|sp| sp.role == Role::Left)
        && layout.speakers.iter().any(|sp| sp.role == Role::Right);
    let label = if has_pair {
        format!("Seat faces the speakers, toward the {}", anchor.name())
    } else {
        format!("Seat faces the {}", anchor.name())
    };
    Orientation {
        axis: (
            (s.x - a.0 * back) as f32,
            (s.y - a.1 * back) as f32,
            (s.x + a.0 * fwd) as f32,
            (s.y + a.1 * fwd) as f32,
        ),
        anchor,
        label,
    }
}

/// Which `MapKind` corresponds to the current UI mode, selection, mirror lock and frequency.
pub(super) fn effective_map_kind(
    layout: &Layout,
    map_mode: i32,
    selected: Option<usize>,
    mirror_lock: bool,
    map_freq: f64,
) -> Option<MapKind> {
    match map_mode {
        0 => Some(MapKind::Seat),
        1 => {
            let sp_idx = selected
                .and_then(|s| s.checked_sub(1))
                .filter(|&i| i < layout.speakers.len())
                .or_else(|| layout.speakers.iter().position(|s| !s.role.is_sub()))
                .or_else(|| (!layout.speakers.is_empty()).then_some(0))?;
            Some(MapKind::Speaker { index: sp_idx, mirror: mirror_lock })
        }
        2 => Some(MapKind::Frequency { hz: map_freq.clamp(20.0, 200.0) }),
        MAP_CLARITY => layout.speakers.iter().any(|s| !s.role.is_sub()).then_some(MapKind::Clarity),
        _ => None,
    }
}

/// Whether dragging `item_idx` invalidates a heatmap of `kind`.
///
/// The Seat map does not depend on where the seat sits, the Speaker map of speaker `i` does
/// not depend on where `i` (or its mirrored partner) sits, and the Frequency map (pressure at
/// ear height) does not depend on where the seat sits horizontally. Treatment, doors and
/// windows change the bass damping, so every map depends on them.
pub(super) fn heatmap_depends_on_item(kind: MapKind, item_idx: usize, layout: &Layout) -> bool {
    if let Some(k) = object_index(layout, item_idx) {
        if layout.objects.get(k).is_some_and(|o| o.kind.is_treatment() || o.kind.is_opening()) {
            return true;
        }
        return !matches!(kind, MapKind::Frequency { .. });
    }
    match kind {
        // The speakers aim at the seat, so everything counts.
        MapKind::Clarity => true,
        MapKind::Seat => item_idx != 0,
        MapKind::Speaker { index, mirror } => {
            if item_idx == 0 {
                true
            } else {
                let sp = item_idx - 1;
                sp != index && !(mirror && layout.mirror_of(index) == Some(sp))
            }
        }
        MapKind::Frequency { .. } => {
            if item_idx != 0 {
                true
            } else {
                let has_sub = layout.speakers.iter().any(PlannedSpeaker::is_active_sub);
                has_sub
                    && (layout.sub_use_delay
                        || layout.auto_align_subs
                        || layout.auto_crossover
                        || layout.speakers.iter().any(|s| s.is_active_sub() && s.sub_facing.is_none()))
            }
        }
    }
}

pub(super) fn map_caption(kind: Option<MapKind>, layout: &Layout) -> String {
    match kind {
        None => String::new(),
        Some(MapKind::Seat) => "Where you would sit best".to_string(),
        Some(MapKind::Speaker { index, mirror }) => {
            let name = layout.speaker_display_name(index);
            let subject = if layout.speaker_custom_name(index).is_some() || name.starts_with("Subwoofer ") {
                name
            } else {
                format!("the {name}")
            };
            let partner = mirror.then(|| layout.mirror_of(index)).flatten();
            match partner.and_then(|p| layout.speakers.get(p)) {
                Some(_) => {
                    format!(
                        "Where {subject} sounds best ({} follows, mirrored)",
                        layout.speaker_display_name(partner.unwrap())
                    )
                }
                None => format!("Where {subject} sounds best"),
            }
        }
        Some(MapKind::Frequency { hz }) => format!("Bass at {hz:.0} Hz: red = loud, blue = quiet"),
        Some(MapKind::Clarity) => "Clarity if you sat here (C50, mids)".to_string(),
    }
}

pub(super) fn item_locks(locks: &HashMap<usize, (bool, bool)>, idx: usize) -> (bool, bool) {
    locks.get(&idx).copied().unwrap_or((false, false))
}

/// How far a wall panel with an air gap is drawn off its wall on the plan, m `(x, y)`; zero for
/// anything else.
pub(super) fn plan_gap_offset(room: RoomDims, o: &RoomObject) -> (f64, f64) {
    if o.is_wall_panel() && o.air_gap.is_some() {
        let m = sph_core::mounting::mounting(room, o);
        (m.panel.0[0] - m.flush.0[0], m.panel.0[1] - m.flush.0[1])
    } else {
        (0.0, 0.0)
    }
}

/// Where item `item_idx` goes, m, when a drag on the plan asks for it to be drawn with its centre
/// at `(x, y)`. A wall panel with an air gap is drawn off its wall by [`plan_gap_offset`], so the
/// place it is stored at is not the place it is drawn at
/// ([`sph_core::mounting::footprint_for_panel_at`]); everything else goes to `(x, y)`.
pub(super) fn drag_place_for_drawn(layout: &Layout, item_idx: usize, x: f64, y: f64) -> (f64, f64) {
    let Some(o) = object_index(layout, item_idx).map(|k| layout.objects[k]) else { return (x, y) };
    let corner = (x - 0.5 * o.w, y - 0.5 * o.d);
    let at = sph_core::mounting::footprint_for_panel_at(layout.room, &o, corner.0, corner.1);
    if at == corner {
        (x, y)
    } else {
        (at.0 + 0.5 * o.w, at.1 + 0.5 * o.d)
    }
}

#[cfg(test)]
pub(super) fn build_items(layout: &Layout, selected: Option<usize>) -> Vec<PlannerItem> {
    let sel = selected.map(SelectionState::single).unwrap_or_default();
    build_items_with_locks(layout, &sel, &HashMap::new())
}

fn opening_plan_fields(room: RoomDims, o: &RoomObject) -> (f32, bool, i32, (f64, f64)) {
    if o.kind.is_opening() {
        if let Some(m) = sph_core::openings::angled_standing_mount(room, o) {
            let door_wall = if o.disabled { -1 } else { m.local_wall as i32 };
            if o.kind == ObjectKind::Door {
                let (right, bottom) = sph_core::openings::angled_door_local_hinge(room, &m, o);
                let angle = match (right, bottom) {
                    (false, false) => 0.0,
                    (true, false) => 90.0,
                    (true, true) => 180.0,
                    (false, true) => 270.0,
                };
                let side_wall = matches!(m.local_wall, Wall::Left | Wall::Right);
                let fold = sph_core::openings::angled_door_fold_beyond(room, &m, o);
                return (angle, side_wall, door_wall, fold);
            }
            return (f32::from(o.facing_steps()) * 90.0, false, door_wall, (100.0, 100.0));
        }
    }
    let angle = if o.kind == ObjectKind::Door {
        let (right, bottom) = sph_core::openings::door_hinge(room, o);
        match (right, bottom) {
            (false, false) => 0.0,
            (true, false) => 90.0,
            (true, true) => 180.0,
            (false, true) => 270.0,
        }
    } else {
        f32::from(o.facing_steps()) * 90.0
    };
    let side_wall = o.kind == ObjectKind::Door && sph_core::openings::leaf_on_side_wall(room, o);
    let door_wall = match o.kind {
        ObjectKind::Door => sph_core::openings::door_wall(room, o),
        ObjectKind::Opening => sph_core::openings::wall_opening_wall(room, o),
        ObjectKind::Window => sph_core::openings::window_wall(room, o),
        _ => None,
    }
    .map_or(-1, |w| w as i32);
    let fold = sph_core::openings::wall_beyond_doorway(room, o).unwrap_or((100.0, 100.0));
    (angle, side_wall, door_wall, fold)
}

pub(super) fn build_items_with_locks(
    layout: &Layout,
    selection: &SelectionState,
    axis_locks: &HashMap<usize, (bool, bool)>,
) -> Vec<PlannerItem> {
    let mut items = Vec::with_capacity(1 + layout.speakers.len() + layout.objects.len());
    let (seat_lx, seat_ly) = item_locks(axis_locks, 0);
    items.push(PlannerItem {
        kind: 0,
        label: SharedString::default(),
        name: layout.seat_display_name().into(),
        color: seat_color(),
        x: layout.seat.x as f32,
        y: layout.seat.y as f32,
        angle: {
            let f = layout.facing();
            facing_angle_deg(0.0, 0.0, f.0, f.1)
        },
        selected: selection.contains(0),
        mirrored: false,
        pinned: layout.seat_pinned,
        depth: 0.0,
        width: 0.0,
        disabled: false,
        lock_x: seat_lx,
        lock_y: seat_ly,
        // Door and window fields: only read for doors and windows.
        ..Default::default()
    });
    for (i, sp) in layout.speakers.iter().enumerate() {
        let (lx, ly) = item_locks(axis_locks, i + 1);
        let dir = layout.speaker_dir_xy(i);
        items.push(PlannerItem {
            kind: if sp.role.is_sub() { 2 } else { 1 },
            label: layout.speaker_short_label(i).into(),
            name: layout.speaker_display_name(i).into(),
            color: speaker_color(&layout.speakers, i),
            x: sp.pos.x as f32,
            y: sp.pos.y as f32,
            angle: facing_angle_deg(0.0, 0.0, dir.0, dir.1),
            selected: selection.contains(i + 1),
            mirrored: layout.mirror_of(i).is_some(),
            pinned: sp.pinned,
            depth: sp.depth() as f32,
            width: sp.width() as f32,
            disabled: sp.disabled,
            lock_x: lx,
            lock_y: ly,
            ..Default::default()
        });
    }
    for (k, o) in layout.objects.iter().enumerate() {
        let idx = object_item(layout, k);
        let (lx, ly) = item_locks(axis_locks, idx);
        let (cx, cy) = o.centre();
        let (angle, side_wall, door_wall, fold) = opening_plan_fields(layout.room, o);
        let name = {
            let n = layout.object_display_name(k);
            if o.disabled {
                format!("{n} (disabled)")
            } else {
                n
            }
        };
        let (gap_x, gap_y) = plan_gap_offset(layout.room, o);
        let is_diffuser = layout.panel_type_of(o).is_some_and(sph_core::panel_type::PanelType::is_diffuser);
        let color = if is_diffuser {
            Color::from_rgb_u8(139, 92, 246)
        } else if o.kind.is_treatment() {
            Color::from_rgb_u8(16, 185, 129)
        } else if o.kind == ObjectKind::Rug {
            Color::from_rgb_u8(217, 119, 6)
        } else {
            Color::from_rgb_u8(100, 116, 139)
        };
        items.push(PlannerItem {
            kind: match o.kind {
                ObjectKind::Rug => 4,
                ObjectKind::Door => 5,
                ObjectKind::Soffit => 6,
                ObjectKind::Panel5 | ObjectKind::Panel10 | ObjectKind::Panel15 => 7,
                ObjectKind::Window => 8,
                ObjectKind::Tv => 9,
                ObjectKind::Opening => 10,
                ObjectKind::Wall => 11,
                _ => 3,
            },
            label: layout.object_short_label_in(k, units::imperial()).into(),
            name: name.into(),
            color,
            x: cx as f32,
            y: cy as f32,
            angle,
            selected: selection.contains(idx),
            mirrored: false,
            pinned: o.pinned && o.kind.is_wall_panel(),
            depth: o.d as f32,
            width: o.w as f32,
            gap_x: gap_x as f32,
            gap_y: gap_y as f32,
            ceiling: o.is_overhead(),
            ceiling_soffit: o.is_ceiling_soffit(),
            diffuser: is_diffuser,
            disabled: o.disabled,
            open: o.kind == ObjectKind::Door && o.open,
            side_wall,
            door_wall,
            double_door: o.kind == ObjectKind::Door && o.double_door,
            fold_low: fold.0 as f32,
            fold_high: fold.1 as f32,
            double_glazed: o.window.double,
            drapes: o.window.drapes as i32,
            drapes_closed: o.window.drapes_closed,
            lock_x: lx,
            lock_y: ly,
            rot_deg: o.angle_deg as f32,
        });
    }
    items
}

/// What a door or window on a wall adds to the room's absorption over the wall it replaces, in
/// words ("Compared with the wall it replaces, it adds as much absorption in the mids as 0.31 m²
/// of open window, and 0.16 m² more at 125 Hz."); "" for anything else or one not on a wall.
pub(super) fn opening_absorption_text(room: RoomDims, o: &RoomObject) -> String {
    let area_text = |a: f64| {
        if units::imperial() {
            format!("{:.1} sq ft", a * 10.764)
        } else {
            format!("{a:.2} m²")
        }
    };
    let Some(a) = sph_core::openings::opening_absorption(room, o) else { return String::new() };
    let (mids, bass) = (0.5 * (a[2] + a[3]), a[0]);
    let mids_text = if mids >= 0.005 {
        format!("adds as much absorption in the mids as {} of open window", area_text(mids))
    } else if mids <= -0.005 {
        format!("reflects the mids a little better ({} less absorption)", area_text(-mids))
    } else {
        "absorbs the mids about the same".to_string()
    };
    let bass_text = if bass.abs() >= 0.005 {
        format!(", and {} {} at 125 Hz", area_text(bass.abs()), if bass > 0.0 { "more" } else { "less" })
    } else {
        String::new()
    };
    format!("Compared with the wall it replaces, it {mids_text}{bass_text}.")
}

pub(super) fn pick_worst_boundary(boundaries: &[Boundary]) -> Option<&Boundary> {
    // The deepest dip in the bass a main speaker puts into the room.
    boundaries.iter().min_by(|a, b| a.dip_db.total_cmp(&b.dip_db))
}

pub(super) fn build_scores(layout: &Layout, analysis: &Analysis) -> Vec<PlannerScore> {
    let sc = &analysis.scores;
    let mut rows = Vec::with_capacity(4);

    let shelf = layout.bass_shelf_db.clamp(0.0, 10.0);
    let (bass_available, bass_detail, bass_tip) = match sc.bass_band {
        Some((lo, hi)) => {
            let band_label =
                format!("{}–{}", sph_core::freq_limits::format_freq_hz(lo), sph_core::freq_limits::format_freq_hz(hi));
            (
                true,
                format!("±{:.1} dB vs +{shelf:.0} dB curve", sc.rough_db),
                format!(
                    "How closely the predicted bass at the seat follows your Harman +{shelf:.0} dB preference curve over \
                     {band_label} (1/6-octave smoothed, after the room EQ you plan). Lower ±dB means smoother bass matching \
                     your preferred bass shelf."
                ),
            )
        }
        None => {
            let reason = if !layout.speakers.is_empty() && !layout.rating_limits.is_auto() {
                "Outside rating range"
            } else {
                "Not available"
            };
            (
                false,
                reason.to_string(),
                "The configured Rating range excludes the room planner's bass band (20–200 Hz), so bass smoothness is omitted from the overall score."
                    .to_string(),
            )
        }
    };
    rows.push(PlannerScore {
        label: "Bass at seat".into(),
        value: sc.bass.clamp(0.0, 100.0) as f32,
        available: bass_available,
        detail: bass_detail.into(),
        tip: bass_tip.into(),
        lab_id: bass_panel::lab_id_for_topic(sph_core::planner::LabTopic::StandingWaves),
    });

    if layout.area > 0 {
        let val = sc.consistency.unwrap_or(0.0);
        let detail = if sc.consistency.is_some() {
            let seats = if layout.area == 1 { "the 3 seats" } else { "the 5 seats" };
            if val >= 80.0 {
                format!("Even across {seats}")
            } else if val >= 60.0 {
                format!("Moderate shift across {seats}")
            } else {
                format!("Varies strongly across {seats}")
            }
        } else if !layout.speakers.is_empty() && !layout.rating_limits.is_auto() && sc.bass_band.is_none() {
            "Outside rating range".to_string()
        } else {
            "Not available".to_string()
        };
        rows.push(PlannerScore {
            label: "Seat-to-seat".into(),
            value: val.clamp(0.0, 100.0) as f32,
            available: sc.consistency.is_some(),
            detail: detail.into(),
            tip: "How much the bass differs from seat to seat: the spread of the response across the seats (Welti & Devantier's mean spatial variance). Higher is more even.".into(),
            lab_id: bass_panel::lab_id_for_topic(sph_core::planner::LabTopic::TwoSubsVsOne),
        });
    }

    let image_detail = if sc.image.is_some() {
        let mut parts = Vec::new();
        let occ_reason = |by_object: Option<usize>| match by_object {
            None => "wall".to_string(),
            Some(k) => {
                layout.objects.get(k).map_or_else(|| "furniture".to_string(), |o| o.display_name().to_lowercase())
            }
        };
        let li = layout.speakers.iter().position(|s| s.role == Role::Left);
        let ri = layout.speakers.iter().position(|s| s.role == Role::Right);
        let l_occ = li.and_then(|i| analysis.occluded.iter().find(|o| o.speaker == i));
        let r_occ = ri.and_then(|i| analysis.occluded.iter().find(|o| o.speaker == i));
        match (l_occ, r_occ) {
            (Some(lo), Some(ro)) => {
                let lr = occ_reason(lo.by_object);
                let rr = occ_reason(ro.by_object);
                if lr == rr {
                    parts.push(format!("Left and Right blocked by {lr}"));
                } else {
                    parts.push("Left and Right blocked".to_string());
                }
            }
            (Some(lo), None) => parts.push(format!("Left blocked by {}", occ_reason(lo.by_object))),
            (None, Some(ro)) => parts.push(format!("Right blocked by {}", occ_reason(ro.by_object))),
            (None, None) => {}
        }
        if let Some(ang) = analysis.stereo_angle_deg {
            parts.push(format!("{ang:.0}°"));
        }
        if l_occ.is_none() && r_occ.is_none() {
            if let Some(diff) = analysis.distance_diff_m {
                if diff < 0.005 {
                    parts.push("equal distances".to_string());
                } else {
                    parts.push(format!("distances equal within {}", units::short(diff)));
                }
            }
        }
        parts.join(" · ")
    } else {
        "Add Left and Right speakers".to_string()
    };
    rows.push(PlannerScore {
        label: "Stereo image".into(),
        value: sc.image.unwrap_or(0.0).clamp(0.0, 100.0) as f32,
        available: sc.image.is_some(),
        detail: image_detail.into(),
        tip: "Stereo angle at the seat (60° ideal, ITU-R BS.775), equal distances to the ears (±1 cm ideal), equal \
              side-wall gaps, and clear line of sight to both speakers."
            .into(),
        lab_id: bass_panel::lab_id_for_topic(sph_core::planner::LabTopic::SweetSpot),
    });

    let boundary_detail = match pick_worst_boundary(&analysis.boundaries) {
        Some(b) => {
            let floor = analysis.boundaries.iter().map(|b| b.floor_hz).fold(f64::INFINITY, f64::min);
            format!(
                "dip {} dB at {:.0} Hz · floor {:.0} Hz · baffle ~{:.0} Hz",
                signed_db(b.dip_db),
                b.dip_hz,
                floor,
                b.baffle_step_hz
            )
        }
        None if layout.speakers.iter().any(|s| !s.role.is_sub()) && !layout.rating_limits.is_auto() => {
            "Outside rating range".to_string()
        }
        None => "No main speakers".to_string(),
    };
    rows.push(PlannerScore {
        label: "Wall & floor bounce".into(),
        value: sc.boundary.clamp(0.0, 100.0) as f32,
        available: sc.boundary_available,
        detail: boundary_detail.into(),
        tip: "Speaker-boundary interference (Allison effect): the floor and the two nearest walls reflect each woofer's output back at it and cancel it at some frequencies. Similar distances to the three stack the cancellations into one deep dip; different distances spread it out. The floor bounce on the way to your ears counts for a quarter.".into(),
        lab_id: bass_panel::lab_id_for_topic(sph_core::planner::LabTopic::GhostSpeakers),
    });

    rows.push(reflections_score_row(layout, analysis));

    rows
}

fn reflections_score_row(layout: &Layout, analysis: &Analysis) -> PlannerScore {
    let sc = &analysis.scores;
    let has_mains = layout.speakers.iter().any(|s| !s.role.is_sub() && !s.disabled);
    let detail = if sc.reflections.is_some() {
        let strongest = analysis
            .reflections
            .iter()
            .filter(|r| r.delay_ms <= sph_core::planner::EARLY_REFLECTION_MS)
            .max_by(|a, b| a.level_db.total_cmp(&b.level_db));
        match strongest {
            Some(r) => format!("strongest side {:.0} dB at {:.1} ms", r.level_db, r.delay_ms),
            None => "first-order walls, floor & ceiling".to_string(),
        }
    } else if has_mains && !layout.rating_limits.is_auto() {
        "Outside rating range".to_string()
    } else {
        "No main speakers".to_string()
    };
    PlannerScore {
        label: "Early reflections".into(),
        value: sc.reflections.unwrap_or(0.0).clamp(0.0, 100.0) as f32,
        available: sc.reflections.is_some(),
        detail: detail.into(),
        tip: "First-order reflections off the walls (including behind the seat), floor (with or without a rug), and \
              ceiling arriving within 15 ms (1–4 kHz), scored on the same scale as Measure. Pulling speakers and \
              seat away from nearby walls, adding a rug, or placing acoustic panels improves it."
            .into(),
        lab_id: bass_panel::lab_id_for_topic(sph_core::planner::LabTopic::EarlyReflections),
    }
}
