//! Deferred UI patch snapshots applied cleanly outside RefCell borrows.

use super::*;

/// Snapshot of UI updates prepared while `Controller` is borrowed, then applied after the
/// borrow is released so synchronous Slint `changed` handlers can never re-enter a live borrow.
/// Update a Slint `VecModel` in-place (skipping unchanged rows and reusing repeater widgets),
/// installing a fresh `VecModel` only on the first push.
pub(super) fn sync_model<T: Clone + PartialEq + 'static>(
    current: ModelRc<T>,
    set: impl FnOnce(ModelRc<T>),
    rows: Vec<T>,
) {
    if let Some(vm) = current.as_any().downcast_ref::<VecModel<T>>() {
        let old_len = vm.row_count();
        let new_len = rows.len();
        let common = old_len.min(new_len);
        let mut iter = rows.into_iter();
        for (i, row) in (&mut iter).take(common).enumerate() {
            if vm.row_data(i).as_ref() != Some(&row) {
                vm.set_row_data(i, row);
            }
        }
        if new_len > old_len {
            for row in iter {
                vm.push(row);
            }
        } else {
            for i in (new_len..old_len).rev() {
                vm.remove(i);
            }
        }
    } else {
        set(ModelRc::new(VecModel::from(rows)));
    }
}

pub(super) struct UiPatch {
    pub(super) room: Option<(RoomDims, SlopeWall, SlopeWall, bool)>,
    pub(super) items_update: Option<ItemsUpdate>,
    pub(super) orientation: Option<Orientation>,
    pub(super) selected: Option<i32>,
    pub(super) selection_card: Option<SelectionCard>,
    pub(super) cards_update: Option<(selection::CardsHead, selection::CardsUpdate)>,
    pub(super) stereo_geometry: Option<distance_ops::StereoGeometryPatch>,
    pub(super) guides: Option<Vec<PlannerGuide>>,
    pub(super) markers: Option<Vec<PlannerMarker>>,
    pub(super) panels: Option<Vec<PlannerPanel>>,
    pub(super) panel_types: Option<panel_types::PanelTypesPatch>,
    /// The floor covering's place in the Floor chooser.
    pub(super) floor_covering: Option<i32>,
    pub(super) analysis: Option<AnalysisPatch>,
    pub(super) sub_panel: Option<sub_controls::SubPanelPatch>,
    pub(super) ghost_curve: Option<String>,
    pub(super) history: Option<(bool, bool)>,
    pub(super) optimizing: Option<bool>,
    pub(super) legend: Option<LegendPatch>,
    pub(super) heatmap_image: Option<Image>,
    pub(super) heatmap_busy: Option<bool>,
    pub(super) acoustics: Option<AcousticsPatch>,
    pub(super) acoustics_busy: Option<bool>,
    pub(super) sync_options: Option<(i32, i32, i32, i32, i32)>,
    pub(super) sync_map: Option<(i32, f32)>,
    pub(super) sync_wave: Option<bool>,
    pub(super) sync_intro: Option<bool>,
    /// The tip of the switch that adds a bay ([`bay::bay_add_tip`]), set with `room`.
    pub(super) bay_add_tip: Option<String>,
}

pub(super) enum ItemsUpdate {
    InPlace { model: Rc<VecModel<PlannerItem>>, rows: Vec<PlannerItem> },
    Replace(Rc<VecModel<PlannerItem>>),
}

pub(super) struct AnalysisPatch {
    pub(super) overall: f32,
    pub(super) verdict: &'static str,
    pub(super) scores: Vec<PlannerScore>,
    pub(super) tips: Vec<PlannerTip>,
    pub(super) modes: Vec<PlannerMode>,
    pub(super) bass_view: bass_panel::BassViewPatch,
    pub(super) seat_weights: bass_panel::SeatWeightsPatch,
    pub(super) target_curve_commands: String,
    pub(super) target_band_commands: String,
    pub(super) target_curve_label: String,
    pub(super) sub_panel: sub_controls::SubPanelPatch,
    pub(super) sim_cost: sim_cost::SimCost,
    pub(super) constraints_summary: String,
    pub(super) auto_place_why: &'static str,
}

pub(super) struct LegendPatch {
    pub(super) caption: String,
    pub(super) lo_label: Option<String>,
    pub(super) hi_label: Option<String>,
    pub(super) lo_color: Color,
    pub(super) mid_color: Color,
    pub(super) hi_color: Color,
}

impl UiPatch {
    pub(super) fn empty() -> Self {
        Self {
            room: None,
            items_update: None,
            orientation: None,
            selected: None,
            selection_card: None,
            cards_update: None,
            stereo_geometry: None,
            guides: None,
            markers: None,
            panels: None,
            panel_types: None,
            floor_covering: None,
            analysis: None,
            sub_panel: None,
            ghost_curve: None,
            history: None,
            optimizing: None,
            legend: None,
            heatmap_image: None,
            heatmap_busy: None,
            acoustics: None,
            acoustics_busy: None,
            sync_options: None,
            sync_map: None,
            sync_wave: None,
            sync_intro: None,
            bay_add_tip: None,
        }
    }

    pub(super) fn apply(self, ui: &AppWindow) {
        let p = ui.global::<Planner>();
        if let Some((r, active_notch_wall, active_bay_wall, l_ext_mode)) = self.room {
            apply_room_patch(&p, r, active_notch_wall, active_bay_wall, l_ext_mode, self.bay_add_tip);
        }
        if let Some(upd) = self.items_update {
            match upd {
                ItemsUpdate::InPlace { model, rows } => {
                    for (i, row) in rows.into_iter().enumerate() {
                        if model.row_data(i).as_ref() != Some(&row) {
                            model.set_row_data(i, row);
                        }
                    }
                }
                ItemsUpdate::Replace(model) => {
                    p.set_items(ModelRc::from(model));
                }
            }
        }
        if let Some(o) = self.orientation {
            p.set_axis_x1(o.axis.0);
            p.set_axis_y1(o.axis.1);
            p.set_axis_x2(o.axis.2);
            p.set_axis_y2(o.axis.3);
            p.set_facing_anchor(o.anchor.index() as i32);
            p.set_facing_label(o.label.into());
        }
        if let Some(sel) = self.selected {
            p.set_selected(sel);
        }
        if let Some(card) = self.selection_card {
            p.set_selected_title(card.title.into());
        }
        if let Some((head, upd)) = self.cards_update {
            selection::apply_cards_update(&p, head, upd);
        }
        if let Some(sg) = self.stereo_geometry {
            distance_ops::apply_stereo_geometry(&p, sg);
        }
        if let Some(panels) = self.panels {
            sync_model(p.get_panels(), |m| p.set_panels(m), panels);
        }
        if let Some(types) = self.panel_types {
            panel_types::apply_panel_types(&p, types);
        }
        if let Some(index) = self.floor_covering {
            p.set_floor_covering_index(index);
        }
        if let Some(guides) = self.guides {
            sync_model(p.get_guides(), |m| p.set_guides(m), guides);
        }
        if let Some(markers) = self.markers {
            sync_model(p.get_markers(), |m| p.set_markers(m), markers);
        }
        if let Some(a) = self.analysis {
            p.set_overall(a.overall);
            p.set_verdict(a.verdict.into());
            sync_model(p.get_scores(), |m| p.set_scores(m), a.scores);
            sync_model(p.get_tips(), |m| p.set_tips(m), a.tips);
            sync_model(p.get_modes(), |m| p.set_modes(m), a.modes);
            bass_panel::apply_bass_view(&p, a.bass_view);
            bass_panel::apply_seat_weights(&p, a.seat_weights);
            p.set_target_curve_commands(a.target_curve_commands.into());
            p.set_target_band_commands(a.target_band_commands.into());
            p.set_target_curve_label(a.target_curve_label.into());
            sub_controls::apply_sub_panel(&p, a.sub_panel);
            sim_cost::apply_sim_cost(&p, a.sim_cost);
            p.set_constraints_summary(a.constraints_summary.into());
            p.set_auto_place_why(a.auto_place_why.into());
        }
        if let Some(sp) = self.sub_panel {
            sub_controls::apply_sub_panel(&p, sp);
        }
        if let Some(g) = self.ghost_curve {
            p.set_curve_ghost_commands(g.into());
        }
        if let Some((can_u, can_r)) = self.history {
            p.set_can_undo(can_u);
            p.set_can_redo(can_r);
        }
        if let Some(opt) = self.optimizing {
            p.set_optimizing(opt);
        }
        if let Some(leg) = self.legend {
            p.set_map_caption(leg.caption.into());
            if let Some(lo) = leg.lo_label {
                p.set_map_lo_label(lo.into());
            }
            if let Some(hi) = leg.hi_label {
                p.set_map_hi_label(hi.into());
            }
            p.set_map_lo_color(leg.lo_color);
            p.set_map_mid_color(leg.mid_color);
            p.set_map_hi_color(leg.hi_color);
        }
        if let Some(img) = self.heatmap_image {
            p.set_heatmap(img);
        }
        if let Some(busy) = self.heatmap_busy {
            p.set_heatmap_busy(busy);
        }
        if let Some(a) = self.acoustics {
            p.set_acoustics_empty(a.empty);
            p.set_acoustics_headline(a.headline.into());
            p.set_acoustics_verdict(a.verdict);
            p.set_acoustics_target(a.target.into());
            sync_model(p.get_bands(), |m| p.set_bands(m), a.bands);
            p.set_rt_scale(a.rt_scale);
            p.set_rt_target_lo(a.target_lo);
            p.set_rt_target_hi(a.target_hi);
            p.set_clarity_text(a.clarity.into());
            p.set_echo_commands(a.echo.into());
            sync_model(p.get_reflections(), |m| p.set_reflections(m), a.reflections);
            sync_model(p.get_acoustic_tips(), |m| p.set_acoustic_tips(m), a.tips);
            p.set_acoustics_note(a.note.into());
        }
        if let Some(busy) = self.acoustics_busy {
            p.set_acoustics_busy(busy);
        }
        if let Some((area, seat_style, eq, live, shelf)) = self.sync_options {
            p.set_area_index(area);
            p.set_seat_style_index(seat_style);
            p.set_eq_index(eq);
            p.set_liveliness_index(live);
            p.set_bass_shelf_index(shelf);
        }
        if let Some((mode, freq)) = self.sync_map {
            p.set_map_mode(mode);
            p.set_map_freq(freq);
        }
        if let Some(w) = self.sync_wave {
            p.set_wave_playing(w);
        }
        if let Some(intro) = self.sync_intro {
            p.set_show_intro(intro);
        }
    }
}

fn apply_room_patch(
    p: &Planner<'_>,
    r: RoomDims,
    active_notch_wall: SlopeWall,
    active_bay_wall: SlopeWall,
    l_ext_mode: bool,
    bay_add_tip: Option<String>,
) {
    let (ckind, cdir, chigh) = ceiling_ui_state(r);
    let (crun, cflat_frac, cflat_label) = ceiling_run_state(r);
    let (skind, sorient, cw, cl, coff) = shape_ui_state_for(r, active_notch_wall);
    let (area_label, shape_hint) = shape_area_and_hint(r, l_ext_mode);
    let all_notches = r.all_notches();
    let notch_count = all_notches.iter().filter(|n| n.is_some()).count();
    let notch_walls: Vec<bool> = all_notches.iter().map(Option::is_some).collect();
    let active_notch_enabled = skind == 2 && all_notches[active_notch_wall.index()].is_some();
    p.set_room_w(r.width as f32);
    p.set_room_l(r.length as f32);
    p.set_room_h(r.height as f32);
    p.set_room_h_high(chigh as f32);
    p.set_ceiling_kind(ckind);
    p.set_ceiling_dir(cdir);
    p.set_ceiling_run(crun as f32);
    p.set_ceiling_run_text(if ckind == 3 { units::field(crun).into() } else { SharedString::default() });
    p.set_ceiling_flat_frac(cflat_frac);
    p.set_ceiling_flat_label(cflat_label.into());
    p.set_shape_kind(skind);
    p.set_shape_orient(sorient);
    p.set_active_notch_enabled(active_notch_enabled);
    p.set_notch_count(notch_count as i32);
    sync_model(p.get_notch_walls(), |m| p.set_notch_walls(m), notch_walls);
    p.set_cut_w(cw as f32);
    p.set_cut_l(cl as f32);
    p.set_cut_offset(coff as f32);
    p.set_cut_w_text(if skind == 1 || active_notch_enabled {
        units::field(cw).into()
    } else {
        SharedString::default()
    });
    p.set_cut_l_text(if skind == 1 || active_notch_enabled {
        units::field(cl).into()
    } else {
        SharedString::default()
    });
    p.set_cut_offset_text(if active_notch_enabled { units::field(coff).into() } else { SharedString::default() });
    p.set_shape_area_label(area_label.into());
    p.set_shape_hint(shape_hint.into());
    push_l_shape_props(p, r, l_ext_mode);
    bay::push_bay(p, r, active_bay_wall);
    if let Some(tip) = bay_add_tip {
        p.set_bay_add_tip(tip.into());
    }
    let [mx0, my0, mx1, my1] = r.main_box();
    let mw = (mx1 - mx0).max(0.5);
    let ml = (my1 - my0).max(0.5);
    let raw_cuts = r.cutout_rects();
    let cutout_rects: Vec<BayRect> = raw_cuts
        .iter()
        .map(|&[x0, y0, x1, y1]| BayRect {
            x0: x0 as f32,
            y0: y0 as f32,
            x1: x1 as f32,
            y1: y1 as f32,
            pad_l: x0 <= mx0 + 0.001,
            pad_r: x1 >= mx1 - 0.001,
            pad_t: y0 <= my0 + 0.001,
            pad_b: y1 >= my1 - 0.001,
            label: cutout_rect_label(r, [x0, y0, x1, y1]).into(),
        })
        .collect();
    let diagram_cutouts: Vec<BayRect> = raw_cuts
        .iter()
        .map(|&[x0, y0, x1, y1]| BayRect {
            x0: ((x0 - mx0) / mw).clamp(0.0, 1.0) as f32,
            y0: ((y0 - my0) / ml).clamp(0.0, 1.0) as f32,
            x1: ((x1 - mx0) / mw).clamp(0.0, 1.0) as f32,
            y1: ((y1 - my0) / ml).clamp(0.0, 1.0) as f32,
            pad_l: false,
            pad_r: false,
            pad_t: false,
            pad_b: false,
            label: SharedString::default(),
        })
        .collect();
    p.set_has_cutout(!cutout_rects.is_empty());
    sync_model(p.get_cutout_rects(), |m| p.set_cutout_rects(m), cutout_rects);
    sync_model(p.get_diagram_cutouts(), |m| p.set_diagram_cutouts(m), diagram_cutouts);
    if let Some([x0, y0, x1, y1]) = active_cutout_rect_for(r, active_notch_wall) {
        p.set_cut_x0(x0 as f32);
        p.set_cut_y0(y0 as f32);
        p.set_cut_x1(x1 as f32);
        p.set_cut_y1(y1 as f32);
    } else {
        p.set_cut_x0(0.0);
        p.set_cut_y0(0.0);
        p.set_cut_x1(0.0);
        p.set_cut_y1(0.0);
    }
    let (_, _, main_w, main_l) = main_frame(r);
    p.set_room_w_text(units::field(main_w).into());
    p.set_room_l_text(units::field(main_l).into());
    p.set_room_h_text(units::field(r.height).into());
    p.set_room_h_high_text(units::field(chigh).into());
    let angle_deg = r.slope_angle_deg();
    let desc = ceiling_descriptions(r);
    p.set_ceiling_angle_deg(angle_deg as f32);
    p.set_ceiling_angle_text(format!("{angle_deg:.1}").into());
    p.set_ceiling_pitch_tip(desc.pitch_tip.into());
    p.set_ceiling_low_wall_tip(desc.low_wall_tip.into());
    p.set_ceiling_high_wall_tip(desc.high_wall_tip.into());
    p.set_ceiling_span_label(desc.span_label.into());
    p.set_ceiling_measure_hint(desc.measure_hint.into());
    p.set_ceiling_low_zone_frac(ceiling_low_zone_frac(r));
    sync_model(p.get_ceiling_contours(), |m| p.set_ceiling_contours(m), build_ceiling_contours(r));
    if r.is_flat() {
        p.set_ceiling_low_label("".into());
        p.set_ceiling_high_label("".into());
        p.set_ceiling_angle_label("".into());
    } else {
        p.set_ceiling_low_label(units::len(r.min_height()).into());
        p.set_ceiling_high_label(units::len(r.max_height()).into());
        p.set_ceiling_angle_label(format!("{angle_deg:.1}°").into());
    }
    p.set_room_summary(room_summary(r).into());
}
