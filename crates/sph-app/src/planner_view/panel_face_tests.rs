//! First reflections off the face of a panel in the plan: where the marker and its path are, what
//! a click does, and saved files.

use super::item_ops::{toggle_reflection_panel_in_layout, PanelToggle};
use super::*;

/// A wall reflection marker of the plan, the two legs of its path, and what a click on it does.
struct WallMark {
    marker: PlannerMarker,
    legs: [PlannerGuide; 2],
    wall: Wall,
    coord: Option<f64>,
    panel: Option<usize>,
    through: Option<usize>,
    x: f64,
    y: f64,
    z: f64,
}

/// The wall reflection markers of `lay` that can be clicked, in the order of
/// `Analysis::reflections`, each with its reflection.
fn wall_marks(lay: &Layout) -> Vec<(WallMark, sph_core::planner::Reflection)> {
    let a = analyze(lay);
    let (guides, markers, actions) = build_guides_and_markers(lay, &a, None, true, None);
    assert_eq!(markers.len(), actions.len());
    let legs: Vec<&PlannerGuide> = guides.iter().filter(|g| g.kind == 2 && g.label.is_empty()).collect();
    assert_eq!(legs.len(), 2 * a.reflections.len());
    let mut out = Vec::new();
    for (i, r) in a.reflections.iter().enumerate() {
        // The wall markers come first, one for each reflection.
        let marker = markers[i].clone();
        assert!(marker.kind == 0 || marker.kind == 4, "{}", marker.label);
        if let MarkerAction::TogglePanel { wall, coord, panel, through, x, y, z, .. } = actions[i] {
            let legs = [legs[2 * i].clone(), legs[2 * i + 1].clone()];
            out.push((WallMark { marker, legs, wall, coord, panel, through, x, y, z }, *r));
        }
    }
    out
}

fn click(lay: &mut Layout, m: &WallMark) -> PanelToggle {
    let done = toggle_reflection_panel_in_layout(lay, m.wall, m.coord, (m.panel, m.through), m.x, m.y, m.z);
    lay.clamp_into_room();
    done
}

#[test]
fn a_wall_marker_and_its_path_are_on_the_front_face_of_the_panel() {
    let bare = sample_layout();
    let before = wall_marks(&bare);
    assert_eq!(before.len(), 4);
    for gap in [None, Some(0.10), Some(0.30)] {
        // A click on each marker puts a panel there; then each gets the air gap.
        let mut lay = bare.clone();
        for (m, r) in &before {
            assert!(!m.marker.treated && r.panel.is_none());
            assert!(matches!(click(&mut lay, m), PanelToggle::AddedObject { .. }));
        }
        assert_eq!(lay.objects.len(), 4);
        for o in &mut lay.objects {
            o.air_gap = gap;
        }
        let from_wall = 0.10 + gap.unwrap_or(0.0);
        let after = wall_marks(&lay);
        assert_eq!(after.len(), 4);
        for ((m, r), (was, _)) in after.iter().zip(&before) {
            assert_eq!(m.marker.label, was.marker.label);
            assert!(m.marker.label.ends_with(" wall"), "{}", m.marker.label);
            assert!(m.marker.treated && m.marker.kind == 0);
            let k = r.panel.expect("off the face of a panel");
            assert!(lay.objects[k].is_wall_panel());
            // The marker is in front of the wall by the panel's thickness and gap, and both legs
            // of the path end at it.
            let (mx, my) = (f64::from(m.marker.x), f64::from(m.marker.y));
            assert!((mx - r.x).abs() < 1e-5 && (my - r.y).abs() < 1e-5);
            let wall_x = if r.wall == Wall::Left { 0.0 } else { lay.room.width };
            assert!(((mx - wall_x).abs() - from_wall).abs() < 1e-5, "{gap:?} {mx}");
            assert!((m.legs[0].x2, m.legs[0].y2) == (m.marker.x, m.marker.y));
            assert!((m.legs[1].x1, m.legs[1].y1) == (m.marker.x, m.marker.y));
            // The click is given the point of the wall behind it.
            assert!((m.x - wall_x).abs() < 1e-9 && (m.y - r.y).abs() < 1e-9 && (m.z - r.z).abs() < 1e-9);
        }
    }
}

#[test]
fn a_click_on_a_wall_marker_adds_one_panel_and_the_next_click_removes_it() {
    let l_room = RoomDims::new(4.5, 6.0, 2.6).with_footprint(Footprint::LShape {
        corner: CutoutCorner::BackRight,
        cut_width: 1.5,
        cut_length: 4.5,
    });
    let mut in_l = sample_layout();
    in_l.room = l_room;
    in_l.clamp_into_room();
    let mut clicked = 0;
    for bare in [sample_layout(), in_l] {
        let count = wall_marks(&bare).len();
        assert!(count >= 2, "{count}");
        // The L-shaped room has a reflection off its inner wall.
        let inner = wall_marks(&bare).iter().filter(|(m, _)| m.coord.is_some()).count();
        assert_eq!(inner > 0, !bare.room.is_rectangular());
        for i in 0..count {
            for gap in [None, Some(0.10), Some(0.30)] {
                let mut lay = bare.clone();
                let (m, _) = &wall_marks(&lay)[i];
                let PanelToggle::AddedObject { obj_k, .. } = click(&mut lay, m) else { panic!("{}", m.marker.label) };
                assert_eq!((obj_k, lay.objects.len()), (0, 1));
                lay.objects[0].air_gap = gap;
                lay.clamp_into_room();
                let with_panel = lay.clone();
                // The same marker is now treated, wherever its point is, and a click on it takes
                // the panel away without adding another.
                let marks = wall_marks(&lay);
                assert_eq!(marks.len(), count);
                let (m, r) = &marks[i];
                assert!(m.marker.treated, "{} {gap:?}", m.marker.label);
                if bare.room.is_rectangular() {
                    assert_eq!(r.panel, Some(0), "{} {gap:?}", m.marker.label);
                }
                assert!(
                    matches!(click(&mut lay, m), PanelToggle::RemovedObject { obj_k: 0, .. }),
                    "{}",
                    m.marker.label
                );
                assert_eq!(lay, bare, "{} {gap:?}", m.marker.label);
                // The other markers stay untreated and each of them still adds a panel of its own.
                for (j, (other, _)) in marks.iter().enumerate().filter(|(j, _)| *j != i) {
                    if other.marker.treated {
                        continue;
                    }
                    let mut two = with_panel.clone();
                    assert!(matches!(click(&mut two, other), PanelToggle::AddedObject { obj_k: 1, .. }), "{j}");
                }
                clicked += 1;
            }
        }
    }
    assert!(clicked >= 18, "{clicked}");
}

#[test]
fn a_click_on_a_ceiling_marker_on_a_hung_panel_removes_that_panel() {
    let _units = test_units::metric();
    for gap in [None, Some(0.10), Some(0.30)] {
        let mut c = test_controller(sample_layout());
        c.show_reflections = true;
        let bare = c.layout.clone();
        let marks = ceiling_panels::ceiling_markers(&c);
        assert_eq!(marks.len(), 2);
        let on_ceiling = marks[0].1;
        assert!(on_ceiling.panel.is_none() && (on_ceiling.z - 2.6).abs() < 1e-9);
        let msg = item_ops::toggle_ceiling_panel_in_controller(&mut c, &on_ceiling);
        assert_eq!(msg, "Placed 10 cm ceiling panel (adjust thickness in Props).");
        c.layout.objects[0].air_gap = gap;
        c.layout.clamp_into_room();
        c.run_analyze();

        // The marker is on the panel's underside: lower than the ceiling, and nearer the line
        // from the speaker to the seat when the panel hangs lower.
        let marks = ceiling_panels::ceiling_markers(&c);
        assert_eq!(marks.len(), 2);
        let (m, r) = &marks[0];
        assert!(m.treated && r.treated && !marks[1].0.treated);
        assert_eq!(r.panel, Some(0));
        assert_eq!(m.label.as_str(), "L ceiling reflection");
        let under = 2.6 - 0.10 - gap.unwrap_or(0.0);
        assert!((r.z - under).abs() < 1e-9, "{gap:?} {}", r.z);
        assert!((f64::from(m.x) - r.x).abs() < 1e-5 && (f64::from(m.y) - r.y).abs() < 1e-5);
        assert!(r.delay_ms < on_ceiling.delay_ms);

        // A click takes that panel away and adds none.
        let msg = item_ops::toggle_ceiling_panel_in_controller(&mut c, r);
        assert_eq!(msg, "Removed 10 cm ceiling panel.");
        assert_eq!(c.layout, bare);
    }
}

#[test]
fn a_reflection_off_a_panel_face_is_marked_once_in_the_plan() {
    let mut lay = sample_layout();
    let marks = wall_marks(&lay);
    let (left, _) = marks.iter().find(|(m, r)| r.speaker == 0 && m.wall == Wall::Left).expect("a left-wall marker");
    click(&mut lay, left);
    // A panel type that absorbs almost nothing, so that the simulation's reflection off the
    // panel is strong enough to be drawn.
    let id = lay.add_panel_type("Hard board");
    lay.panel_types[0].alpha = [Some(0.02); sph_core::panel_type::PANEL_TYPE_POINTS];
    assert!(lay.set_object_panel_type(0, Some(id)));
    let analysis = analyze(&lay);
    let on_face = analysis.reflections.iter().find(|r| r.panel == Some(0)).copied().expect("off the panel");
    let a = acoustics::simulate(&lay, &SimOptions { rays: 1500, seed: 1 }, &AtomicBool::new(false)).unwrap();
    let at_face = |x: f32, y: f32| (f64::from(x) - on_face.x).abs() < 0.01 && (f64::from(y) - on_face.y).abs() < 0.01;
    let (guides, markers) = build_acoustic_guides(&lay, &a);
    assert!(markers.iter().any(|m| m.kind == 5 && at_face(m.x, m.y)), "the simulation draws it");
    let (kept_guides, kept_markers) =
        without_marked_panel_reflections(&lay, &analysis, false, guides.clone(), markers.clone());
    // Only that marker and its two legs go: the plan's own wall marker is at the same point.
    assert!(!kept_markers.iter().any(|m| at_face(m.x, m.y)));
    assert_eq!(kept_markers.len() + 1, markers.len());
    assert_eq!(kept_guides.len() + 2, guides.len());

    // With no reflection off a panel face, nothing is taken out.
    let bare = analyze(&sample_layout());
    let (g, m) = without_marked_panel_reflections(&lay, &bare, false, guides.clone(), markers.clone());
    assert_eq!((g.len(), m.len()), (guides.len(), markers.len()));
}

/// A saved planner with a wall panel on the right wall and a ceiling panel, as the version
/// before a bounce could be on a panel's face wrote it.
const SAVED_BEFORE: &str = concat!(
    r#"{"layout":{"room":{"width":4.5,"length":6.0,"height":2.6,"ceiling":{"kind":"Flat"},"#,
    r#""footprint":{"kind":"Rectangle"},"extra_notches":[null,null,null,null],"bay":null,"#,
    r#""extra_bays":[null,null,null,null]},"seat":{"x":2.25,"y":3.7,"z":1.1},"#,
    r#""seat_pinned":false,"seat_style":"Seat","speakers":[{"role":"Left","pos":{"x":1.1,"#,
    r#""y":0.9,"z":1.0},"pinned":false,"cabinet_m":0.0,"kind":"StandMount","woofer_z":0.0,"#,
    r#""sub_tune":{"delay_ms":0.0,"invert":false,"phase_deg":0.0,"gain_db":0.0},"#,
    r#""disabled":false,"toe_deg":null,"sub_facing":null},{"role":"Right","pos":{"x":3.4,"#,
    r#""y":0.9,"z":1.0},"pinned":false,"cabinet_m":0.0,"kind":"StandMount","woofer_z":0.0,"#,
    r#""sub_tune":{"delay_ms":0.0,"invert":false,"phase_deg":0.0,"gain_db":0.0},"#,
    r#""disabled":false,"toe_deg":null,"sub_facing":null},{"role":"Sub","pos":{"x":0.6,"y":0.5,"#,
    r#""z":0.35},"pinned":false,"cabinet_m":0.0,"kind":"StandMount","woofer_z":0.0,"#,
    r#""sub_tune":{"delay_ms":0.0,"invert":false,"phase_deg":0.0,"gain_db":0.0},"#,
    r#""disabled":false,"toe_deg":null,"sub_facing":null}],"area":1,"seat_weights":[1.0,1.0,"#,
    r#"1.0,1.0,1.0],"crossover_hz":80.0,"auto_crossover":false,"crossover_mode":"Lr24Both","#,
    r#""auto_align_subs":true,"sub_use_delay":true,"eq":"CutOnly","bass_shelf_db":4.0,"#,
    r#""rt60_s":0.4,"objects":[{"kind":"Panel10","x":4.4,"y":2.28495575221239,"w":0.1,"d":0.6,"#,
    r#""h":0.0,"disabled":false,"open":false,"side_wall":false,"double_door":false,"#,
    r#""hinge_flip":false,"window":{"double":false,"drapes":"None","drapes_closed":false,"#,
    r#""sill":0.9}},{"kind":"Panel10","x":1.3935483870967742,"y":1.7451612903225806,"w":0.6,"#,
    r#""d":1.2,"h":0.0,"mount":"Ceiling","disabled":false,"open":false,"side_wall":false,"#,
    r#""double_door":false,"hinge_flip":false,"window":{"double":false,"drapes":"None","#,
    r#""drapes_closed":false,"sill":0.9}}],"panels":[]},"map_mode":0,"map_freq":45.0,"#,
    r#""mirror_lock":true,"show_reflections":true,"show_ceiling":true,"area_index":1,"#,
    r#""eq_index":1,"show_intro":true,"map_modes_version":1,"last_bay":null}"#,
);

#[test]
fn a_file_saved_before_shows_its_panel_reflections_on_the_panel_faces_and_saves_unchanged() {
    let mut back: SavedPlanner = serde_json::from_str(SAVED_BEFORE).unwrap();
    back.sanitize();
    let objects = &back.layout.objects;
    assert_eq!(objects.len(), 2);
    assert!(objects[0].is_wall_panel() && objects[1].is_ceiling_panel());
    assert_eq!(serde_json::to_string(&back).unwrap(), SAVED_BEFORE);
    // Nothing about the reflections is in the file: they are worked out from the room.
    for key in ["wall_x", "wall_y", "\"panel\""] {
        assert!(!SAVED_BEFORE.contains(key), "{key}");
    }
    let a = analyze(&back.layout);
    assert!(a.reflections.iter().any(|r| r.panel == Some(0) && r.treated));
    assert!(a.ceiling_reflections.iter().any(|r| r.panel == Some(1) && r.treated));
    // The room this version makes with the same two clicks is written the same way.
    let mut lay = sample_layout();
    let marks = wall_marks(&lay);
    click(&mut lay, &marks[0].0);
    let over = analyze(&lay).ceiling_reflections[0];
    let hung = lay.ceiling_panel_for(&over);
    lay.objects.push(hung);
    let saved =
        SavedPlanner { area_index: lay.area as i32, eq_index: lay.eq.index(), layout: lay, ..SavedPlanner::default() };
    assert_eq!(serde_json::to_string(&saved).unwrap(), SAVED_BEFORE);
}

#[test]
fn a_click_removes_a_panel_that_passes_the_end_of_an_inner_wall() {
    // The inner wall of this room is on the right, from 1.5 m to the back wall. The right
    // speaker's bounce on it is 2 cm from its end.
    let mut lay = sample_layout();
    lay.room = RoomDims::new(4.5, 6.0, 2.6).with_footprint(Footprint::LShape {
        corner: CutoutCorner::BackRight,
        cut_width: 1.5,
        cut_length: 4.5,
    });
    lay.seat = Point3::new(1.0, 4.0, 1.1);
    lay.speakers[0].pos = Point3::new(0.5, 0.28, 1.0);
    lay.speakers[1].pos = Point3::new(2.0, 0.28, 1.0);
    let bare = wall_marks(&lay);
    let at = bare.iter().position(|(m, r)| r.speaker == 1 && m.coord == Some(3.0)).expect("on the inner wall");
    assert!((bare[at].1.y - 1.52).abs() < 1e-9 && !bare[at].0.marker.treated);
    // A panel on that wall, 30 cm off it, that passes the wall's end: the bounce on its face is
    // in front of the part past the end.
    let panel = RoomObject::sized(ObjectKind::Panel10, 2.9, 1.1, 0.10, 0.60);
    lay.objects = vec![RoomObject { air_gap: Some(0.30), ..panel }];
    let marks = wall_marks(&lay);
    let (m, r) = &marks[at];
    assert!(m.marker.treated && r.panel == Some(0) && r.wall_y < 1.5, "{r:?}");
    assert_eq!(m.marker.label, bare[at].0.marker.label);
    // The click takes that panel away and adds none.
    assert!(matches!(click(&mut lay, m), PanelToggle::RemovedObject { obj_k: 0, .. }));
    assert!(lay.objects.is_empty());
}

#[test]
fn a_click_on_a_marker_treated_by_a_panel_beside_its_point_removes_that_panel() {
    use sph_core::treatment::covers_wall_reflection;
    let bare = sample_layout();
    let marks = wall_marks(&bare);
    let (at, (m, r)) = marks
        .iter()
        .enumerate()
        .find(|(_, (m, r))| r.speaker == 0 && m.wall == Wall::Left)
        .expect("a left-wall marker");
    // A 10 cm panel flush on the left wall that ends 5 cm short of the bounce, on the speaker's
    // side: the sound to the bounce passes through it, and misses its front face.
    assert!(bare.speakers[0].pos.y < r.y - 0.5);
    let panel = RoomObject::sized(ObjectKind::Panel10, 0.0, r.y - 0.05 - 0.60, 0.10, 0.60);
    let mut lay = bare.clone();
    lay.objects = vec![panel, RoomObject::new(ObjectKind::Bed, 3.0, 4.8)];
    assert!(covers_wall_reflection(lay.room, &lay.objects, m.wall, 0.0, m.x, m.y, m.z).is_none());
    let treated = wall_marks(&lay);
    let (m, r) = &treated[at];
    assert!(m.marker.treated && r.panel.is_none() && m.panel.is_none() && m.through == Some(0), "{r:?}");
    assert_eq!(m.marker.label, marks[at].0.marker.label);
    // The click takes that panel away and adds none; the marker is then untreated.
    assert!(matches!(click(&mut lay, m), PanelToggle::RemovedObject { obj_k: 0, .. }));
    assert_eq!(lay.objects, vec![RoomObject::new(ObjectKind::Bed, 3.0, 4.8)]);
    let after = wall_marks(&lay);
    assert!(!after[at].0.marker.treated && after[at].0.through.is_none());
    // The next click puts a panel over the point as before.
    assert!(matches!(click(&mut lay, &after[at].0), PanelToggle::AddedObject { obj_k: 1, .. }));
    assert_eq!(wall_marks(&lay)[at].1.panel, Some(1));

    // The ceiling: a panel hung 30 cm under it that starts 10 cm past the point, towards the
    // seat, is in the way of the sound and has no bounce on its underside.
    let _units = test_units::metric();
    let mut c = test_controller(bare.clone());
    c.show_reflections = true;
    let on_ceiling = ceiling_panels::ceiling_markers(&c)[0].1;
    let mut hung = RoomObject::ceiling_panel(ObjectKind::Panel10, on_ceiling.x, on_ceiling.y, true);
    hung.y = on_ceiling.y + 0.10;
    hung.air_gap = Some(0.30);
    c.layout.objects = vec![hung];
    c.run_analyze();
    let marks = ceiling_panels::ceiling_markers(&c);
    let (m, r) = &marks[0];
    assert!(m.treated && r.treated && r.panel.is_none() && r.through == Some(0), "{r:?}");
    assert!((r.x, r.y, r.z) == (on_ceiling.x, on_ceiling.y, on_ceiling.z));
    let msg = item_ops::toggle_ceiling_panel_in_controller(&mut c, r);
    assert_eq!(msg, "Removed 10 cm ceiling panel.");
    assert_eq!(c.layout, bare);
}

#[test]
fn a_click_removes_the_panel_the_reflection_is_off_of_two_over_one_point() {
    let mut lay = sample_layout();
    let bare = wall_marks(&lay);
    assert!(matches!(click(&mut lay, &bare[0].0), PanelToggle::AddedObject { obj_k: 0, .. }));
    // A second panel over the same stretch of wall, 20 cm off it: the sound bounces off that one.
    let flush = lay.objects[0];
    let spaced = RoomObject { air_gap: Some(0.20), ..flush };
    lay.objects.push(spaced);
    let marks = wall_marks(&lay);
    let (m, r) = &marks[0];
    assert!(m.marker.treated && r.panel == Some(1), "{r:?}");
    let PanelToggle::RemovedObject { obj_k, .. } =
        toggle_reflection_panel_in_layout(&mut lay, m.wall, m.coord, (m.panel, m.through), m.x, m.y, m.z)
    else {
        panic!("{}", m.marker.label)
    };
    assert_eq!((obj_k, lay.objects.as_slice()), (1, &[flush][..]));
    // The next click takes the flush one, and the one after that adds a panel again.
    let marks = wall_marks(&lay);
    let (m, r) = &marks[0];
    assert!(m.marker.treated && r.panel == Some(0), "{r:?}");
    assert!(matches!(click(&mut lay, m), PanelToggle::RemovedObject { obj_k: 0, .. }));
    assert!(lay.objects.is_empty());
    let marks = wall_marks(&lay);
    assert!(!marks[0].0.marker.treated);
    assert!(matches!(click(&mut lay, &marks[0].0), PanelToggle::AddedObject { obj_k: 0, .. }));
    assert_eq!(lay.objects, vec![flush]);
}

#[test]
fn the_reflections_list_styles_a_panel_reflection_as_the_side_and_3d_views_layer_it() {
    let mut lay = sample_layout();
    for (m, _) in wall_marks(&lay.clone()) {
        click(&mut lay, &m);
    }
    // Panels that absorb almost nothing, so that the reflections off them are in the list.
    let id = lay.add_panel_type("Hard board");
    lay.panel_types[0].alpha = [Some(0.02); sph_core::panel_type::PANEL_TYPE_POINTS];
    for k in 0..lay.objects.len() {
        assert!(lay.set_object_panel_type(k, Some(id)));
    }
    // A cabinet top between the left speaker and the seat.
    lay.objects.push(RoomObject::new(ObjectKind::Cabinet, 1.6, 2.2));
    let a = acoustics::simulate(&lay, &SimOptions { rays: 1500, seed: 1 }, &AtomicBool::new(false)).unwrap();
    let listed: Vec<_> = spatial::ranked(&a).into_iter().take(5).collect();
    let patch = build_acoustics_patch(&lay, &a);
    assert_eq!(patch.reflections.len(), listed.len());
    let mut off_wall_panels = 0;
    for (row, r) in patch.reflections.iter().zip(&listed) {
        let on_wall_panel = matches!(r.surface, Surface::Object { index, .. } if lay.objects[index].is_wall_panel());
        off_wall_panels += usize::from(on_wall_panel);
        assert_eq!(row.furniture, spatial::layer(&lay, r.surface) == 5, "{}", row.text);
        assert!(!(on_wall_panel && row.furniture), "{}", row.text);
    }
    assert!(off_wall_panels >= 1, "{:?}", patch.reflections.iter().map(|r| r.text.to_string()).collect::<Vec<_>>());
}

/// A panel type that absorbs about half as much as a rug from 500 Hz up, in `lay`: its id.
fn add_weak_type(lay: &mut Layout) -> u32 {
    let id = lay.add_panel_type("Thin felt");
    let octave = [0.02, 0.05, 0.10, 0.20, 0.30, 0.35];
    lay.panel_types[0] = sph_core::panel_type::PanelType::new(id, "Thin felt", octave);
    id
}

#[test]
fn a_wall_marker_under_a_panel_that_absorbs_little_is_untreated_and_a_click_removes_the_panel() {
    let bare = sample_layout();
    let mut lay = bare.clone();
    for (m, _) in wall_marks(&bare) {
        assert!(!m.marker.treated && !m.marker.covered);
        assert!(matches!(click(&mut lay, &m), PanelToggle::AddedObject { .. }));
    }
    // The built-in panels treat them.
    assert!(wall_marks(&lay).iter().all(|(m, r)| m.marker.treated && m.marker.covered && r.treated));
    let id = add_weak_type(&mut lay);
    let typed_bare = Layout { panel_types: lay.panel_types.clone(), ..bare.clone() };
    for k in 0..lay.objects.len() {
        assert!(lay.set_object_panel_type(k, Some(id)));
    }
    // With the weak type each marker is still on its panel's face, covered and not treated.
    let marks = wall_marks(&lay);
    assert_eq!(marks.len(), 4);
    for (m, r) in &marks {
        assert!(m.marker.covered && !m.marker.treated && r.covered && !r.treated, "{r:?}");
        assert!(r.panel.is_some() && (f64::from(m.marker.x) - r.x).abs() < 1e-5);
    }
    // A click on each takes its panel away and never adds one; the next click adds one again.
    for n in (0..4).rev() {
        let marks = wall_marks(&lay);
        let (m, _) = marks.iter().find(|(m, _)| m.marker.covered).unwrap();
        assert!(matches!(click(&mut lay, m), PanelToggle::RemovedObject { .. }));
        assert_eq!(lay.objects.len(), n);
    }
    assert_eq!(lay, typed_bare);
    let marks = wall_marks(&lay);
    assert!(marks.iter().all(|(m, _)| !m.marker.covered && !m.marker.treated));
    assert!(matches!(click(&mut lay, &marks[0].0), PanelToggle::AddedObject { obj_k: 0, .. }));
}

#[test]
fn a_ceiling_marker_under_a_panel_that_absorbs_little_is_untreated_and_a_click_removes_the_panel() {
    let _units = test_units::metric();
    let mut bare = sample_layout();
    let id = add_weak_type(&mut bare);
    let mut c = test_controller(bare.clone());
    c.show_reflections = true;
    let r = ceiling_panels::ceiling_markers(&c)[0].1;
    assert_eq!(
        item_ops::toggle_ceiling_panel_in_controller(&mut c, &r),
        "Placed 10 cm ceiling panel (adjust thickness in Props)."
    );
    c.run_analyze();
    let (m, r) = ceiling_panels::ceiling_markers(&c)[0].clone();
    assert!(m.covered && m.treated && r.treated, "{r:?}");
    assert!(c.layout.set_object_panel_type(0, Some(id)));
    c.run_analyze();
    let (m, weak) = ceiling_panels::ceiling_markers(&c)[0].clone();
    assert!(m.covered && !m.treated && weak.covered && !weak.treated, "{weak:?}");
    assert_eq!((weak.x, weak.y, weak.z, weak.panel), (r.x, r.y, r.z, Some(0)));
    assert_eq!(item_ops::toggle_ceiling_panel_in_controller(&mut c, &weak), "Removed 10 cm ceiling panel.");
    assert_eq!(c.layout, bare);
}

#[test]
fn a_marker_is_found_again_by_its_speaker_and_surface() {
    let mut lay = Layout::preset(RoomDims::new(4.0, 6.0, 2.6), LayoutPreset::Stereo);
    let marks = |lay: &Layout| build_guides_and_markers(lay, &analyze(lay), None, true, None).2;
    let before = marks(&lay);
    lay.seat.y += 0.4;
    let after = marks(&lay);
    let clickable = |m: &&MarkerAction| !matches!(m, MarkerAction::None | MarkerAction::MoveItem { .. });
    assert!(before.iter().filter(clickable).count() >= 4);
    for (i, was) in before.iter().enumerate().filter(|(_, m)| clickable(m)) {
        let same: Vec<usize> = (0..after.len()).filter(|&k| after[k].is_same_as(was)).collect();
        assert_eq!(same, [i]);
    }
}
