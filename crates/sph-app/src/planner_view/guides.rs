//! Interactive distance guides, reflection markers, and nearby placement suggestions.

use super::*;

#[derive(Clone, Copy, Debug)]
pub(super) enum MarkerAction {
    None,
    MoveItem {
        item_idx: usize,
        x: f64,
        y: f64,
    },
    /// Put a panel over this reflection point, or take away the one covering it.
    TogglePanel {
        speaker: usize,
        wall: Wall,
        coord: Option<f64>,
        /// The wall panel whose front face the reflection is off, if any: the one to take away.
        panel: Option<usize>,
        /// The wall panel that takes the reflection without a bounce off its face, if any: the
        /// one to take away when no panel is in front of the point.
        through: Option<usize>,
        x: f64,
        y: f64,
        z: f64,
    },
    /// Put a ceiling panel under this ceiling reflection point, or take away the one covering it.
    ToggleCeilingPanel(sph_core::planner::CeilingReflection),
}

impl MarkerAction {
    /// Whether this is the marker `before` was for, which may have moved since: the reflection of
    /// the same speaker off the same wall, or off the ceiling.
    pub(super) fn is_same_as(&self, before: &MarkerAction) -> bool {
        match (self, before) {
            (
                Self::TogglePanel { speaker, wall, coord, .. },
                Self::TogglePanel { speaker: of, wall: off, coord: at, .. },
            ) => (speaker, wall, coord) == (of, off, at),
            (Self::ToggleCeilingPanel(now), Self::ToggleCeilingPanel(was)) => now.speaker == was.speaker,
            _ => false,
        }
    }
}

/// Find the best cell within `SUGGEST_RADIUS_M` of `(ix, iy)` where the item can really go
/// (`allowed`) if it improves quality by at least `SUGGEST_MIN_GAIN_PTS` score points.
pub(super) fn find_near_suggestion(
    hm: &Heatmap,
    room: RoomDims,
    ix: f64,
    iy: f64,
    allowed: impl Fn(f64, f64) -> bool,
) -> Option<(f64, f64, i32)> {
    if hm.nx == 0 || hm.ny == 0 || hm.values.len() < hm.nx * hm.ny {
        return None;
    }
    let cur = sample_heatmap_at_m(hm, room.width, room.length, ix, iy).or(hm.current)?;
    if !cur.is_finite() {
        return None;
    }
    let dx_cell = room.width / hm.nx as f64;
    let dy_cell = room.length / hm.ny as f64;
    let mut best: Option<(f64, f64, f64)> = None;
    for j in 0..hm.ny {
        let cy = (j as f64 + 0.5) * dy_cell;
        if (cy - iy).abs() > SUGGEST_RADIUS_M {
            continue;
        }
        let row = j * hm.nx;
        for i in 0..hm.nx {
            let v = hm.values[row + i];
            if !v.is_finite() {
                continue;
            }
            let cx = (i as f64 + 0.5) * dx_cell;
            let dist = (cx - ix).hypot(cy - iy);
            if (0.05..=SUGGEST_RADIUS_M).contains(&dist) && best.is_none_or(|b| v > b.2) && allowed(cx, cy) {
                best = Some((cx, cy, v));
            }
        }
    }
    let (bx, by, bv) = best?;
    let gain = (bv - cur) * 100.0;
    if gain >= SUGGEST_MIN_GAIN_PTS {
        Some((bx, by, gain.round().max(SUGGEST_MIN_GAIN_PTS) as i32))
    } else {
        None
    }
}

/// How far the wall-distance guides from `(ix, iy)` reach `[left, right, front, back]`, m: to
/// the first wall each way. From the main room, a guide through a bay's opening stops at the main
/// room's wall line across it (what the cards measure from). From inside the bay, every guide
/// stops at the first wall or pane it meets.
pub(super) fn wall_reach(room: RoomDims, ix: f64, iy: f64) -> [f64; 4] {
    let [mx0, my0, mx1, my1] = room.main_box();
    let in_bay = room.all_bays().into_iter().flatten().any(|b| match b.wall {
        SlopeWall::Left => ix < mx0 - 1e-9,
        SlopeWall::Right => ix > mx1 + 1e-9,
        SlopeWall::Front => iy < my0 - 1e-9,
        SlopeWall::Back => iy > my1 + 1e-9,
    });
    let walls = room.wall_segments();
    let reach = |ux: f64, uy: f64, main_d: f64, fallback: f64| {
        ray_hit_walls_2d(&walls, ix, iy, ux, uy)
            .map_or(fallback, |(t, seg)| if seg.bay && !in_bay { main_d } else { t })
    };
    [
        reach(-1.0, 0.0, ix - mx0, ix),
        reach(1.0, 0.0, mx1 - ix, (room.width - ix).max(0.0)),
        reach(0.0, -1.0, iy - my0, iy),
        reach(0.0, 1.0, my1 - iy, (room.length - iy).max(0.0)),
    ]
}

pub(super) fn plain_guide(
    x1: f64,
    y1: f64,
    x2: f64,
    y2: f64,
    label: SharedString,
    kind: i32,
    color: Color,
) -> PlannerGuide {
    PlannerGuide {
        x1: x1 as f32,
        y1: y1 as f32,
        x2: x2 as f32,
        y2: y2 as f32,
        label,
        kind,
        color,
        edit_kind: 0,
        edit_value: SharedString::default(),
        edit_item: -1,
        locked: false,
        label_dx: 0.0,
        label_dy: 0.0,
    }
}

#[cfg(test)]
pub(super) fn build_guides_and_markers(
    layout: &Layout,
    analysis: &Analysis,
    selected: Option<usize>,
    show_reflections: bool,
    active_map: Option<&Heatmap>,
) -> (Vec<PlannerGuide>, Vec<PlannerMarker>, Vec<MarkerAction>) {
    build_guides_and_markers_with_locks(
        layout,
        analysis,
        selected,
        show_reflections,
        false,
        active_map,
        DistanceLocks::default(),
    )
}

pub(super) fn build_guides_and_markers_with_locks(
    layout: &Layout,
    analysis: &Analysis,
    selected: Option<usize>,
    show_reflections: bool,
    show_end_reflections: bool,
    active_map: Option<&Heatmap>,
    locks: DistanceLocks,
) -> (Vec<PlannerGuide>, Vec<PlannerMarker>, Vec<MarkerAction>) {
    let mut guides = Vec::new();
    let mut markers = Vec::new();
    let mut actions = Vec::new();

    add_stereo_triangle_guides(layout, analysis, locks, &mut guides);
    let ends = show_reflections && show_end_reflections;
    add_stereo_and_reflection_guides(layout, analysis, show_reflections, ends, &mut guides, &mut markers, &mut actions);
    add_selected_and_map_guides(layout, selected, active_map, &mut guides, &mut markers, &mut actions);
    set_ceiling_marker_neighbours(&mut markers);
    (guides, markers, actions)
}

/// For each ceiling reflection marker (kind 6), how far the nearest wall, floor or furniture
/// reflection marker is, m (`neighbour`; negative with none): the plan draws it beside one it
/// would hide. With tweeters at ear height the floor and ceiling points are the same.
pub(super) fn set_ceiling_marker_neighbours(markers: &mut [PlannerMarker]) {
    let others: Vec<(f32, f32)> =
        markers.iter().filter(|m| matches!(m.kind, 0 | 3 | 4 | 5)).map(|m| (m.x, m.y)).collect();
    for m in markers.iter_mut().filter(|m| m.kind == 6) {
        m.neighbour =
            others.iter().map(|&(x, y)| (x - m.x).hypot(y - m.y)).fold(
                -1.0,
                |best: f32, d| {
                    if best < 0.0 {
                        d
                    } else {
                        best.min(d)
                    }
                },
            );
    }
}

fn add_stereo_triangle_guides(
    layout: &Layout,
    analysis: &Analysis,
    locks: DistanceLocks,
    guides: &mut Vec<PlannerGuide>,
) {
    let lr_pair = layout
        .speakers
        .iter()
        .enumerate()
        .find(|(_, s)| s.role == Role::Left)
        .zip(layout.speakers.iter().enumerate().find(|(_, s)| s.role == Role::Right));
    let Some(((li, l), (ri, r))) = lr_pair else { return };
    let good = analysis.scores.image.is_some_and(|v| v >= 80.0);
    let col = if good { color_rgb(QUALITY_HI) } else { color_rgb(QUALITY_MID) };
    let red = color_rgb(QUALITY_LO);
    let l_blocked = analysis.occluded.iter().any(|o| o.speaker == li);
    let r_blocked = analysis.occluded.iter().any(|o| o.speaker == ri);
    let angle_deg = analysis.stereo_angle_deg.unwrap_or_else(|| {
        let a = (l.pos.x - layout.seat.x).atan2(layout.seat.y - l.pos.y);
        let b = (r.pos.x - layout.seat.x).atan2(layout.seat.y - r.pos.y);
        let diff = (b - a).abs();
        (if diff > std::f64::consts::PI { 2.0 * std::f64::consts::PI - diff } else { diff }).to_degrees()
    });
    let lr_m = l.pos.dist(&r.pos);
    let l_m = l.pos.dist(&layout.seat);
    let r_m = r.pos.dist(&layout.seat);
    guides.push(PlannerGuide {
        x1: l.pos.x as f32,
        y1: l.pos.y as f32,
        x2: r.pos.x as f32,
        y2: r.pos.y as f32,
        label: format!("{} · {angle_deg:.0}°", units::len(lr_m)).into(),
        kind: 1,
        color: col,
        edit_kind: 1,
        edit_value: units::field(lr_m).into(),
        edit_item: -1,
        locked: locks.lr,
        label_dx: 0.0,
        label_dy: 0.0,
    });
    let l_dist = units::len(l_m);
    guides.push(PlannerGuide {
        x1: l.pos.x as f32,
        y1: l.pos.y as f32,
        x2: layout.seat.x as f32,
        y2: layout.seat.y as f32,
        label: if l_blocked { format!("{l_dist} · blocked").into() } else { l_dist.into() },
        kind: 1,
        color: if l_blocked { red } else { col },
        edit_kind: 2,
        edit_value: units::field(l_m).into(),
        edit_item: (1 + li) as i32,
        locked: locks.head,
        label_dx: 0.0,
        label_dy: 0.0,
    });
    let r_dist = units::len(r_m);
    guides.push(PlannerGuide {
        x1: r.pos.x as f32,
        y1: r.pos.y as f32,
        x2: layout.seat.x as f32,
        y2: layout.seat.y as f32,
        label: if r_blocked { format!("{r_dist} · blocked").into() } else { r_dist.into() },
        kind: 1,
        color: if r_blocked { red } else { col },
        edit_kind: 3,
        edit_value: units::field(r_m).into(),
        edit_item: (1 + ri) as i32,
        locked: locks.head,
        label_dx: 0.0,
        label_dy: 0.0,
    });
}

fn add_stereo_and_reflection_guides(
    layout: &Layout,
    analysis: &Analysis,
    show_reflections: bool,
    show_end_reflections: bool,
    guides: &mut Vec<PlannerGuide>,
    markers: &mut Vec<PlannerMarker>,
    actions: &mut Vec<MarkerAction>,
) {
    let lr_pair = layout
        .speakers
        .iter()
        .enumerate()
        .find(|(_, s)| s.role == Role::Left)
        .zip(layout.speakers.iter().enumerate().find(|(_, s)| s.role == Role::Right));
    // 1b. Non-L/R main speakers blocked by a room wall (L/U cutout or notch).
    for occ in &analysis.occluded {
        if occ.by_object.is_some() {
            continue;
        }
        if lr_pair.is_some_and(|((li, _), (ri, _))| occ.speaker == li || occ.speaker == ri) {
            continue;
        }
        let Some(sp) = layout.speakers.get(occ.speaker) else { continue };
        guides.push(plain_guide(
            sp.pos.x,
            sp.pos.y,
            layout.seat.x,
            layout.seat.y,
            format!("{} blocked by a wall", sp.role.short()).into(),
            2,
            color_rgb(QUALITY_LO),
        ));
    }

    // 2. First-reflection paths (guide kind 2) and wall points (marker kind 0): off the side walls,
    // and with `show_end_reflections` off the walls in front of and behind the listener.
    if show_reflections {
        let walls = layout.room.wall_segments();
        let ends = if show_end_reflections { &analysis.end_reflections[..] } else { &[] };
        for refl in analysis.reflections.iter().chain(ends) {
            let Some(sp) = layout.speakers.get(refl.speaker) else { continue };
            let col = speaker_color(&layout.speakers, refl.speaker);
            // The wall behind the bounce: the bounce itself is on a panel's front face where a
            // wall panel takes the reflection.
            let seg = reflection_segment(&walls, refl.wall, refl.wall_x, refl.wall_y);
            // A panel cannot go on a bay window's glass pane (flat or angled): only show the point.
            let no_panel = seg.is_some_and(|s| s.bay || !s.is_axis());
            let off = if seg.is_some_and(|s| s.bay) {
                "bay window".to_string()
            } else {
                format!("{} wall", wall_name(refl.wall))
            };
            guides.push(plain_guide(sp.pos.x, sp.pos.y, refl.x, refl.y, SharedString::default(), 2, col));
            guides.push(plain_guide(refl.x, refl.y, layout.seat.x, layout.seat.y, SharedString::default(), 2, col));
            markers.push(PlannerMarker {
                x: refl.x as f32,
                y: refl.y as f32,
                kind: if no_panel { 4 } else { 0 },
                label: format!("{} reflection off the {off}", sp.role.short()).into(),
                color: col,
                treated: refl.treated,
                covered: refl.covered,
                on_rug: false,
                neighbour: -1.0,
                label_dx: 0.0,
                label_dy: 0.0,
            });
            if no_panel {
                actions.push(MarkerAction::None);
                continue;
            }
            let panel_coord = if layout.room.is_rectangular() {
                None
            } else {
                seg.filter(|s| s.is_inner && s.is_axis()).map(|s| s.coord())
            };
            // The click works on the wall: a panel goes on it, or the one that takes the
            // reflection, or else the one in front of this point of the wall, goes.
            actions.push(MarkerAction::TogglePanel {
                speaker: refl.speaker,
                wall: refl.wall,
                coord: panel_coord,
                panel: refl.panel,
                through: refl.through,
                x: refl.wall_x,
                y: refl.wall_y,
                z: refl.z,
            });
        }
        // Floor reflections, once there is an active rug to put under them.
        if layout.objects.iter().any(|o| !o.disabled && o.kind == ObjectKind::Rug) {
            for f in &analysis.floor_reflections {
                let Some(sp) = layout.speakers.get(f.speaker) else { continue };
                markers.push(PlannerMarker {
                    x: f.x as f32,
                    y: f.y as f32,
                    kind: 3,
                    label: format!("{} floor reflection", sp.role.short()).into(),
                    color: speaker_color(&layout.speakers, f.speaker),
                    treated: f.treated,
                    covered: false,
                    // On a covering that softens the reflection as a rug does, the tooltip
                    // names the carpet: a rug on it adds next to nothing there.
                    on_rug: f.on_rug && !layout.floor_covering.treats_floor_reflection(),
                    neighbour: -1.0,
                    label_dx: 0.0,
                    label_dy: 0.0,
                });
                actions.push(MarkerAction::None);
            }
        }
        // Ceiling reflections (marker kind 6), with or without a ceiling panel in the room.
        for r in &analysis.ceiling_reflections {
            let Some(sp) = layout.speakers.get(r.speaker) else { continue };
            markers.push(PlannerMarker {
                x: r.x as f32,
                y: r.y as f32,
                kind: 6,
                label: format!("{} ceiling reflection", sp.role.short()).into(),
                color: speaker_color(&layout.speakers, r.speaker),
                treated: r.treated,
                covered: r.covered,
                on_rug: false,
                neighbour: -1.0,
                label_dx: 0.0,
                label_dy: 0.0,
            });
            actions.push(MarkerAction::ToggleCeilingPanel(*r));
        }
    }
}

fn add_selected_and_map_guides(
    layout: &Layout,
    selected: Option<usize>,
    active_map: Option<&Heatmap>,
    guides: &mut Vec<PlannerGuide>,
    markers: &mut Vec<PlannerMarker>,
    actions: &mut Vec<MarkerAction>,
) {
    // 3. Wall-distance guides (kind 0) for the selected item.
    if let Some(idx) = selected {
        let pos = if idx == 0 {
            Some((layout.seat.x, layout.seat.y))
        } else if let Some(k) = object_index(layout, idx) {
            // An object: to its front-left corner (what its fields say).
            layout.objects.get(k).map(|o| (o.x, o.y))
        } else {
            layout.speakers.get(idx - 1).map(|s| (s.pos.x, s.pos.y))
        };
        if let Some((ix, iy)) = pos {
            let wall_col = Color::from_rgb_u8(100, 116, 139);
            let [dl, dr, df, db] = wall_reach(layout.room, ix, iy);
            // Nearest side wall (outer or inner).
            if dl <= dr {
                guides.push(plain_guide(ix - dl, iy, ix, iy, units::len(dl).into(), 0, wall_col));
            } else {
                guides.push(plain_guide(ix, iy, ix + dr, iy, units::len(dr).into(), 0, wall_col));
            }
            // Front wall (or inner wall ahead).
            guides.push(plain_guide(ix, iy - df, ix, iy, units::len(df).into(), 0, wall_col));
            // Seat: also back wall (or inner wall behind).
            if idx == 0 {
                guides.push(plain_guide(ix, iy, ix, iy + db, units::len(db).into(), 0, wall_col));
            }
        }
    }

    // 4. Suggestion marker (kind 2) + arrow (guide kind 3) and Best spot marker (kind 1).
    if let Some(hm) = active_map {
        let mut suggestion_xy: Option<(f64, f64)> = None;
        let suggest_target = match (selected, hm.kind) {
            (Some(0), MapKind::Seat) => Some((0usize, layout.seat.x, layout.seat.y)),
            (Some(sel), MapKind::Speaker { index, .. }) if sel == index + 1 => {
                layout.speakers.get(index).map(|s| (sel, s.pos.x, s.pos.y))
            }
            _ => None,
        };
        if let Some((item_idx, ix, iy)) = suggest_target {
            let mask = MapMask::new(layout, hm.kind);
            let allowed = |x: f64, y: f64| mask.as_ref().is_none_or(|m| m.margin(x, y) >= 0.0);
            if let Some((sx, sy, pts)) = find_near_suggestion(hm, layout.room, ix, iy, allowed) {
                let green = color_rgb(QUALITY_HI);
                guides.push(plain_guide(ix, iy, sx, sy, SharedString::default(), 3, green));
                markers.push(PlannerMarker {
                    x: sx as f32,
                    y: sy as f32,
                    kind: 2,
                    label: format!("Try here (+{pts})").into(),
                    color: green,
                    treated: false,
                    covered: false,
                    on_rug: false,
                    neighbour: -1.0,
                    label_dx: 0.0,
                    label_dy: 0.0,
                });
                actions.push(MarkerAction::MoveItem { item_idx, x: sx, y: sy });
                suggestion_xy = Some((sx, sy));
            }
        }

        if let Some((bx, by)) = hm.best {
            let best_meta = match hm.kind {
                MapKind::Seat => Some((0usize, "Best seat")),
                MapKind::Speaker { index, .. } if index < layout.speakers.len() => Some((index + 1, "Best spot")),
                _ => None,
            };
            // Avoid overlapping labels if the suggestion sits on top of the global best spot.
            let duplicates_suggestion = suggestion_xy.is_some_and(|(sx, sy)| (bx - sx).hypot(by - sy) < 0.15);
            if let (Some((item_idx, label)), false) = (best_meta, duplicates_suggestion) {
                markers.push(PlannerMarker {
                    x: bx as f32,
                    y: by as f32,
                    kind: 1,
                    label: label.into(),
                    color: color_rgb(QUALITY_HI),
                    treated: false,
                    covered: false,
                    on_rug: false,
                    neighbour: -1.0,
                    label_dx: 0.0,
                    label_dy: 0.0,
                });
                actions.push(MarkerAction::MoveItem { item_idx, x: bx, y: by });
            }
        }
    }
}
