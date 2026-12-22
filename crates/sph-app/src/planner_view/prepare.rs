//! Builders preparing items, analysis, acoustics, legend, panel, and full UI patches.

use super::*;

pub(super) fn prepare_items_update(c: &mut Controller) -> ItemsUpdate {
    let rows = build_items_with_locks(&c.layout, &c.selection, &c.axis_locks);
    if rows.len() == c.items_model.row_count() {
        ItemsUpdate::InPlace { model: c.items_model.clone(), rows }
    } else {
        let model = Rc::new(VecModel::from(rows));
        c.items_model = model.clone();
        ItemsUpdate::Replace(model)
    }
}

/// Where the room modes stop ruling, Hz: from the 3D simulation's reverb time at that frequency
/// once it has run for this room, else from the bass model's *Room sound* setting. One number,
/// so the bass curve and the acoustics card agree.
pub(super) fn transition_hz(c: &Controller) -> f64 {
    match (&c.acoustics, &c.acoustics_for) {
        (Some(a), Some(l)) if l.room == c.layout.room && a.schroeder_hz.is_finite() => a.schroeder_hz,
        _ => c.analysis.schroeder_hz,
    }
}

pub(super) fn prepare_analysis_patch(c: &Controller) -> AnalysisPatch {
    let overall = c.analysis.scores.overall.clamp(0.0, 100.0);
    let shelf = c.layout.bass_shelf_db.clamp(0.0, 10.0);
    let bass_view = bass_panel::build_bass_view(&c.layout, &c.analysis, c.bass_view_mode, transition_hz(c));
    AnalysisPatch {
        overall: overall as f32,
        verdict: verdict_text(overall),
        scores: build_scores(&c.layout, &c.analysis),
        tips: build_tips(&c.analysis, c.banner_tip.as_ref()),
        modes: build_modes(&c.analysis),
        bass_view,
        seat_weights: bass_panel::build_seat_weights(&c.layout),
        target_curve_commands: curve_path(&c.analysis.target_curve),
        target_band_commands: curve_band_path(&c.analysis.target_curve, 3.0),
        target_curve_label: format!("Harman +{shelf:.0} dB"),
        sub_panel: sub_controls::build_sub_panel(&c.layout, &c.analysis, c.selection.primary(), |i| {
            c.selection.contains(i)
        }),
        sim_cost: sim_cost::estimate_sim_cost(&c.layout),
        constraints_summary: format_constraints_summary(&c.layout),
        auto_place_why: auto_place_why(&c.layout),
    }
}

/// What Auto-place searches: the seat, the speakers and (with a main speaker playing) the acoustic
/// panels, those that are not pinned or disabled.
pub(super) const AUTO_PLACE_ALL: OptimizeWhat = OptimizeWhat { seat: true, mains: true, subs: true };

/// What Auto-place says when everything is pinned or disabled.
pub(super) const NOTHING_TO_PLACE: &str =
    "Everything is pinned or disabled. Turn off Pin in place in Properties for what Auto-place may move.";

/// Why Auto-place has nothing to move; empty if it has.
pub(super) fn auto_place_why(layout: &Layout) -> &'static str {
    if anything_to_place(layout, AUTO_PLACE_ALL, true) {
        ""
    } else if layout.speakers.is_empty() {
        "There is no speaker in the plan."
    } else if layout.objects.iter().any(|o| o.kind.is_wall_panel() && !o.pinned && !o.disabled) {
        "Everything else is pinned or disabled, and placing panels needs a main speaker that is not disabled."
    } else {
        NOTHING_TO_PLACE
    }
}

pub(super) fn format_constraints_summary(layout: &Layout) -> String {
    let pinned = usize::from(layout.seat_pinned)
        + layout.speakers.iter().filter(|s| s.pinned).count()
        + layout.objects.iter().filter(|o| o.pinned && o.kind.is_wall_panel()).count();
    let disabled =
        layout.speakers.iter().filter(|s| s.disabled).count() + layout.objects.iter().filter(|o| o.disabled).count();
    match (pinned, disabled) {
        (0, 0) => String::new(),
        (p, 0) => format!("{p} pinned"),
        (0, d) => format!("{d} disabled"),
        (p, d) => format!("{p} pinned · {d} disabled"),
    }
}

pub(super) fn prepare_guides_and_markers(c: &mut Controller) -> (Vec<PlannerGuide>, Vec<PlannerMarker>) {
    let active = c.active_cached_heatmap().cloned();
    let (mut guides, mut markers, mut actions) = build_guides_and_markers_with_locks(
        &c.layout,
        &c.analysis,
        c.selection.primary(),
        c.show_reflections,
        c.show_end_reflections,
        active.as_ref(),
        c.distance_locks(),
    );
    // The simulation's shadows and furniture reflections, once it is up to date (not mid-drag).
    if c.show_reflections && c.acoustics_for.as_ref() == Some(&c.layout) {
        if let Some(a) = &c.acoustics {
            let (g, m) = build_acoustic_guides(&c.layout, a);
            let (g, m) = without_marked_panel_reflections(&c.layout, &c.analysis, c.show_end_reflections, g, m);
            let red = color_rgb(QUALITY_LO);
            // Skip duplicate red shadow lines on segments already marked blocked by the stereo triangle.
            for guide in g {
                let dup_blocked = guide.color == red
                    && guides.iter().any(|ex| {
                        ex.color == red
                            && (ex.x1 - guide.x1).abs() < 1e-3
                            && (ex.y1 - guide.y1).abs() < 1e-3
                            && (ex.x2 - guide.x2).abs() < 1e-3
                            && (ex.y2 - guide.y2).abs() < 1e-3
                    });
                if !dup_blocked {
                    guides.push(guide);
                }
            }
            // The furniture markers are new neighbours of the ceiling markers; without any, the
            // neighbours found when the markers were built still hold.
            let added = !m.is_empty();
            actions.extend(m.iter().map(|_| MarkerAction::None));
            markers.extend(m);
            if added {
                set_ceiling_marker_neighbours(&mut markers);
            }
        }
    }
    let ppm = pill_layout::effective_ppm(c.canvas_ppm, c.layout.room);
    pill_layout::layout_pills(&mut guides, &mut markers, ppm, c.layout.room, c.show_reflections);
    c.marker_actions = actions;
    (guides, markers)
}

/// The simulation's guides and markers without the reflections off a wall panel's front face that
/// the plan's own wall marker already shows at the same point ([`Reflection::panel`]); with
/// `ends`, those off the walls in front of and behind the listener too.
pub(super) fn without_marked_panel_reflections(
    layout: &Layout,
    analysis: &Analysis,
    ends: bool,
    guides: Vec<PlannerGuide>,
    markers: Vec<PlannerMarker>,
) -> (Vec<PlannerGuide>, Vec<PlannerMarker>) {
    let on_panel: Vec<(f32, f32, Color)> = analysis
        .reflections
        .iter()
        .chain(if ends { &analysis.end_reflections[..] } else { &[] })
        .filter(|r| r.panel.is_some())
        .map(|r| (r.x as f32, r.y as f32, speaker_color(&layout.speakers, r.speaker)))
        .collect();
    let marked = |x: f32, y: f32, color: Color| {
        on_panel.iter().any(|&(px, py, col)| col == color && (px - x).abs() < 0.01 && (py - y).abs() < 0.01)
    };
    let guides = guides
        .into_iter()
        .filter(|g| !(g.label.is_empty() && (marked(g.x1, g.y1, g.color) || marked(g.x2, g.y2, g.color))))
        .collect();
    let markers = markers.into_iter().filter(|m| !(m.kind == 5 && marked(m.x, m.y, m.color))).collect();
    (guides, markers)
}

/// Furniture reflections strong enough to hear (paths and points) and direct sound blocked by
/// furniture (a red line), from the 3D simulation.
pub(super) fn build_acoustic_guides(layout: &Layout, a: &Acoustics) -> (Vec<PlannerGuide>, Vec<PlannerMarker>) {
    let mut guides = Vec::new();
    let mut markers = Vec::new();
    let seat = layout.seat;
    for s in &a.speakers {
        let Some(sp) = layout.speakers.get(s.speaker) else { continue };
        if let Some(&k) = s.blocked_by.first() {
            let name =
                layout.objects.get(k).map_or_else(|| "furniture".to_string(), |o| o.display_name().to_lowercase());
            guides.push(plain_guide(
                sp.pos.x,
                sp.pos.y,
                seat.x,
                seat.y,
                format!("{} blocked by the {name}", sp.role.short()).into(),
                2,
                color_rgb(QUALITY_LO),
            ));
        }
        let col = speaker_color(&layout.speakers, s.speaker);
        // A closed door reflects about as much as the wall it is in, and that wall reflection has
        // its own marker: only an open door's leaf is drawn as furniture.
        let closed_door = |r: &acoustics::EarlyReflection| {
            matches!(r.surface, Surface::Object { index, .. }
                if layout.objects.get(index).is_some_and(|o| o.kind == ObjectKind::Door && !o.open))
        };
        // A ceiling panel's reflection is at the ceiling reflection point, which has its own
        // marker (and a click there takes the panel away).
        let ceiling_panel = |r: &acoustics::EarlyReflection| {
            matches!(r.surface, Surface::Object { index, .. }
                if layout.objects.get(index).is_some_and(RoomObject::is_ceiling_panel))
        };
        for r in s.reflections.iter().filter(|r| {
            matches!(r.surface, Surface::Object { .. }) && r.level_db[4] > -10.0 && !closed_door(r) && !ceiling_panel(r)
        }) {
            for (x1, y1, x2, y2) in [(sp.pos.x, sp.pos.y, r.point.x, r.point.y), (r.point.x, r.point.y, seat.x, seat.y)]
            {
                guides.push(plain_guide(x1, y1, x2, y2, SharedString::default(), 2, col));
            }
            markers.push(PlannerMarker {
                x: r.point.x as f32,
                y: r.point.y as f32,
                kind: 5,
                label: format!(
                    "{} reflection off the {}, {:.1} ms late, {} dB",
                    sp.role.short(),
                    acoustics::describe_surface(layout, r),
                    r.delay_ms,
                    signed_db(r.level_db[4])
                )
                .into(),
                color: col,
                treated: r.level_db[4] < -6.0,
                covered: false,
                on_rug: false,
                neighbour: -1.0,
                label_dx: 0.0,
                label_dy: 0.0,
            });
        }
    }
    (guides, markers)
}

/// "+3" / "−4" (a real minus sign).
pub(super) fn signed_db(v: f64) -> String {
    let r = v.round();
    if r < 0.0 {
        format!("−{:.0}", -r)
    } else {
        format!("+{r:.0}")
    }
}

/// What the acoustics card shows.
pub(super) struct AcousticsPatch {
    pub(super) empty: bool,
    pub(super) headline: String,
    pub(super) verdict: i32,
    pub(super) target: String,
    pub(super) bands: Vec<PlannerBand>,
    pub(super) rt_scale: f32,
    pub(super) target_lo: f32,
    pub(super) target_hi: f32,
    pub(super) clarity: String,
    pub(super) echo: String,
    pub(super) reflections: Vec<PlannerReflection>,
    pub(super) tips: Vec<PlannerTip>,
    pub(super) note: String,
}

pub(super) fn tip_kind_index(k: TipKind) -> i32 {
    match k {
        TipKind::Info => 0,
        TipKind::Good => 1,
        TipKind::Warn => 2,
    }
}

pub(super) fn build_acoustics_patch(layout: &Layout, a: &Acoustics) -> AcousticsPatch {
    let rt = a.rt_mid();
    let (lo, hi) = acoustics::rt_target(a.volume_m3);
    let (verdict, word) = if rt > hi {
        (2, "Lively")
    } else if rt < lo {
        (0, "Quite dead")
    } else {
        (1, "Balanced")
    };
    let bands = (0..NB)
        .map(|b| {
            // Bass is allowed to linger a little longer than the mids.
            let top = if b < 2 { 1.5 * hi } else { hi };
            let v = a.rt60[b];
            PlannerBand {
                label: BAND_LABELS[b].into(),
                rt: v as f32,
                text: format!("{v:.2}").into(),
                verdict: if v > top {
                    2
                } else if v < 0.8 * lo {
                    0
                } else {
                    1
                },
            }
        })
        .collect();
    let top = a.rt60.iter().copied().fold(hi * 1.25, f64::max) * 1.08;
    let mid = |v: &[f64; NB]| 0.5 * (v[2] + v[3]);
    let echo = a.echogram.iter().enumerate().fold(String::new(), |mut out, (i, db)| {
        if *db > -59.5 {
            let x = 1000.0 * (i as f64 + 0.5) / acoustics::ECHO_MS as f64;
            let _ = write!(out, "M {x:.1} 300 L {x:.1} {:.1} ", (-5.0 * db).clamp(0.0, 300.0));
        }
        out
    });
    let reflections = spatial::ranked(a)
        .into_iter()
        .take(5)
        .filter_map(|r| {
            let idx = r.speaker;
            let sp = layout.speakers.get(idx)?;
            let mut text = acoustics::describe_surface(layout, r);
            if let Some(f) = text.get_mut(0..1) {
                f.make_ascii_uppercase();
            }
            Some(PlannerReflection {
                text: text.into(),
                speaker: sp.role.short().into(),
                color: speaker_color(&layout.speakers, idx),
                delay: format!("{:.1} ms after the direct sound", r.delay_ms).into(),
                level: format!("{} dB", signed_db(r.level_db[4])).into(),
                strength: ((r.level_db[4] + 20.0) / 20.0).clamp(0.0, 1.0) as f32,
                furniture: spatial::layer(layout, r.surface) == 5,
            })
        })
        .collect();
    let room_sound = match Liveliness::nearest(layout.rt60_s) {
        Liveliness::Bare => "bare",
        Liveliness::Furnished => "furnished",
        Liveliness::Treated => "treated",
    };
    AcousticsPatch {
        empty: a.speakers.is_empty(),
        headline: format!("{word} · {rt:.2} s"),
        verdict,
        target: format!("RT60 in the mids · target {lo:.2}–{hi:.2} s"),
        bands,
        rt_scale: ((top * 10.0).ceil() / 10.0) as f32,
        target_lo: lo as f32,
        target_hi: hi as f32,
        clarity: format!(
            "C50 {} dB · C80 {} dB · D/R {} dB (mids, at the seat)",
            signed_db(mid(&a.c50)),
            signed_db(mid(&a.c80)),
            signed_db(mid(&a.dr_db))
        ),
        echo,
        reflections,
        tips: a
            .tips
            .iter()
            .map(|t| PlannerTip {
                kind: tip_kind_index(t.kind),
                text: t.text.clone().into(),
                detail: t.detail.clone().into(),
                lab_id: t.topic.map_or(-1, bass_panel::lab_id_for_topic),
            })
            .collect(),
        note: format!(
            "Valid above ≈ {:.0} Hz (Schroeder frequency). Room sound \"{room_sound}\" covers what isn't drawn.",
            a.schroeder_hz
        ),
    }
}

pub(super) fn prepare_legend_patch(c: &Controller, ramp: Option<RampInfo>) -> LegendPatch {
    let kind = c.current_map_kind();
    let (q_lo, q_mid, q_hi) = render::active_quality_stops();
    match kind {
        None => LegendPatch {
            caption: if c.map_mode == 1 && c.layout.speakers.is_empty() {
                "Add a speaker to see its placement map".to_string()
            } else if c.map_mode == MAP_CLARITY {
                "Add a speaker to see where it sounds clear".to_string()
            } else {
                String::new()
            },
            lo_label: Some(String::new()),
            hi_label: Some(String::new()),
            lo_color: color_rgb(q_lo),
            mid_color: color_rgb(q_mid),
            hi_color: color_rgb(q_hi),
        },
        Some(MapKind::Frequency { .. }) => LegendPatch {
            caption: map_caption(kind, &c.layout),
            lo_label: Some("−12 dB".to_string()),
            hi_label: Some("+12 dB".to_string()),
            lo_color: color_rgb(FREQ_LO),
            mid_color: Color::from_argb_u8(24, 148, 163, 184),
            hi_color: color_rgb(FREQ_HI),
        },
        Some(MapKind::Clarity) => {
            let (lo_label, hi_label) = match ramp.filter(|r| r.has_data) {
                Some(r) => (
                    Some(format!("{} dB", signed_db(clarity_db(r.lo)))),
                    Some(format!("{} dB", signed_db(clarity_db(r.hi)))),
                ),
                None => (None, None),
            };
            LegendPatch {
                caption: map_caption(kind, &c.layout),
                lo_label,
                hi_label,
                lo_color: color_rgb(q_lo),
                mid_color: color_rgb(q_mid),
                hi_color: color_rgb(q_hi),
            }
        }
        Some(MapKind::Seat | MapKind::Speaker { .. }) => {
            let (lo_label, hi_label) = match ramp.filter(|r| r.has_data) {
                Some(r) => (
                    Some(format!("{:.0}", (r.lo * 100.0).clamp(0.0, 100.0))),
                    Some(format!("{:.0}", (r.hi * 100.0).clamp(0.0, 100.0))),
                ),
                None => (None, None),
            };
            LegendPatch {
                caption: map_caption(kind, &c.layout),
                lo_label,
                hi_label,
                lo_color: color_rgb(q_lo),
                mid_color: color_rgb(q_mid),
                hi_color: color_rgb(q_hi),
            }
        }
    }
}

pub(super) fn build_panels(layout: &Layout) -> Vec<PlannerPanel> {
    layout
        .panels
        .iter()
        .map(|p| {
            let ((x1, y1), (x2, y2)) = p.ends(layout.room);
            PlannerPanel { x1: x1 as f32, y1: y1 as f32, x2: x2 as f32, y2: y2 as f32 }
        })
        .collect()
}

/// Lightweight visual-only patch used while dragging wall/cutout resize handles; heavy modal
/// analysis, inspector cards, guides, heatmaps, and 3D acoustics run once on pointer release.
pub(super) fn prepare_resize_preview_patch(c: &mut Controller) -> UiPatch {
    let mut patch = UiPatch::empty();
    patch.room = Some((c.layout.room, c.active_notch_wall, c.active_bay_wall, c.l_ext_mode));
    patch.bay_add_tip = Some(bay::bay_add_tip(c.layout.room, c.last_bay));
    patch.items_update = Some(prepare_items_update(c));
    patch.orientation = Some(orientation_of(&c.layout));
    patch.panels = Some(build_panels(&c.layout));
    patch.ghost_curve = Some(c.ghost_curve.clone());
    patch
}

pub(super) fn prepare_full_patch(c: &mut Controller, include_room: bool) -> UiPatch {
    let mut patch = UiPatch::empty();
    if include_room {
        patch.room = Some((c.layout.room, c.active_notch_wall, c.active_bay_wall, c.l_ext_mode));
        patch.bay_add_tip = Some(bay::bay_add_tip(c.layout.room, c.last_bay));
    }
    patch.items_update = Some(prepare_items_update(c));
    patch.orientation = Some(orientation_of(&c.layout));
    patch.selected = Some(c.selection.primary().map_or(-1, |i| i as i32));
    patch.selection_card = Some(build_selection_card_with_locks(
        &c.layout,
        &c.analysis,
        c.selection.primary(),
        c.mirror_lock,
        &c.axis_locks,
    ));
    patch.cards_update = Some(selection::prepare_cards_update(c));
    patch.stereo_geometry = Some(distance_ops::build_stereo_geometry(&c.layout, &c.analysis));
    let (guides, markers) = prepare_guides_and_markers(c);
    patch.guides = Some(guides);
    patch.markers = Some(markers);
    patch.panels = Some(build_panels(&c.layout));
    c.panel_type_edit = panel_types::shown_panel_type(&c.layout, c.panel_type_edit);
    patch.panel_types = Some(panel_types::build_panel_types(&c.layout, c.panel_type_edit));
    patch.floor_covering = Some(c.layout.floor_covering.index());
    patch.analysis = Some(prepare_analysis_patch(c));
    patch.ghost_curve = Some(c.ghost_curve.clone());
    patch.history = Some((c.undo.can_undo(), c.undo.can_redo()));
    patch.legend = Some(prepare_legend_patch(c, c.cached_ramp));
    patch
}

// ------------------------------------------------------------------------------------------
