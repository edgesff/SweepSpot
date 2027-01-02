//! Named panel types and wall-panel air-gap tests in the Room planner.

use super::*;

#[test]
fn files_saved_without_panel_types_load_and_save_unchanged() {
    // What a version without panel types wrote: no panel-type text anywhere in it.
    let saved = SavedPlanner { layout: treated_layout(), ..SavedPlanner::default() };
    let old_json = serde_json::to_string_pretty(&saved).unwrap();
    assert!(!old_json.contains("panel_type"), "{old_json}");
    let mut back: SavedPlanner = serde_json::from_str(&old_json).unwrap();
    back.sanitize();
    assert!(back.layout.panel_types.is_empty());
    assert!(back.layout.objects.iter().all(|o| o.panel_type.is_none()));
    // Once read, it is written back and read again without a change.
    let json = serde_json::to_string_pretty(&back).unwrap();
    assert!(!json.contains("panel_type"));
    let mut again: SavedPlanner = serde_json::from_str(&json).unwrap();
    again.sanitize();
    assert_eq!(again, back);
    assert_eq!(serde_json::to_string_pretty(&again).unwrap(), json);
    // The same for an exported room file.
    let file = serde_json::to_string_pretty(&LayoutFile::new(back.layout.clone())).unwrap();
    assert!(!file.contains("panel_type"));
    assert_eq!(LayoutFile::parse(&file).unwrap(), back.layout);
}

#[test]
fn panel_types_and_their_use_are_saved_with_the_layout() {
    let mut lay = treated_layout();
    let id = lay.add_panel_type("Hard board");
    assert!(lay.set_panel_type_point(id, 3, Some(0.57)) && lay.set_panel_type_point(id, 13, Some(1.09)));
    assert!(lay.set_object_panel_type(0, Some(id)));
    // planner.json and the exported room file both carry the types and which piece has one.
    let saved = SavedPlanner { layout: lay.clone(), ..SavedPlanner::default() };
    let mut back: SavedPlanner = serde_json::from_str(&serde_json::to_string_pretty(&saved).unwrap()).unwrap();
    back.sanitize();
    assert_eq!(back.layout.panel_types, lay.panel_types);
    assert_eq!(back.layout.objects[0].panel_type, Some(id));
    let file = serde_json::to_string_pretty(&LayoutFile::new(lay.clone())).unwrap();
    let loaded = LayoutFile::parse(&file).unwrap();
    assert_eq!(loaded.panel_types, lay.panel_types);
    assert_eq!(loaded.objects[0].panel_type, Some(id));
    // A file whose piece names a type that is not in it loads with the built-in values.
    let mut dangling = lay.clone();
    dangling.panel_types.clear();
    let file = serde_json::to_string(&LayoutFile::new(dangling)).unwrap();
    assert_eq!(LayoutFile::parse(&file).unwrap().objects[0].panel_type, None);
}

#[test]
fn a_treatment_card_offers_the_panel_types_and_shows_the_one_in_use() {
    let _units = test_units::metric();
    let mut c = test_controller(treated_layout());
    let (panel, soffit, desk) = (object_item(&c.layout, 0), object_item(&c.layout, 1), object_item(&c.layout, 2));
    let cards =
        |c: &Controller| build_selected_cards(&c.layout, &c.analysis, &c.selection, true, true, &HashMap::new());
    let detail = |c: &Controller| build_selection_card(&c.layout, &c.analysis, Some(panel)).detail;
    let shown = cards(&c);
    assert!(shown[panel].is_treatment && shown[soffit].is_treatment && !shown[desk].is_treatment);
    assert_eq!(shown[panel].panel_type_index, 0);
    let built_in = detail(&c);
    assert!(built_in.contains("Broadband wall absorber"), "{built_in}");

    // Two types; the second goes on the panel, and only on the panel.
    assert!(panel_types::add_panel_type(&mut c) && panel_types::add_panel_type(&mut c));
    let ids: Vec<u32> = c.layout.panel_types.iter().map(|t| t.id).collect();
    assert_eq!(c.panel_type_edit, Some(ids[1]));
    assert!(c.layout.rename_panel_type(ids[1], "Hard board"));
    let patch = panel_types::build_panel_types(&c.layout, c.panel_type_edit);
    let choices: Vec<&str> = patch.choices.iter().map(|s| s.as_str()).collect();
    assert_eq!(choices, ["Built-in", "Panel type", "Hard board", "+ Basic diffuser"]);
    assert!(panel_types::apply_panel_type_for_item(&mut c, panel, 2));
    assert!(!panel_types::apply_panel_type_for_item(&mut c, desk, 2), "furniture has no panel type");
    assert!(!panel_types::apply_panel_type_for_item(&mut c, panel, 4), "no such entry");
    assert!(!panel_types::apply_panel_type_for_item(&mut c, desk, 3) && c.layout.panel_types.len() == 2);
    assert!(!panel_types::apply_panel_type_for_item(&mut c, 0, 1), "the seat has no panel type");
    assert_eq!(c.layout.objects[0].panel_type, Some(ids[1]));
    let shown = cards(&c);
    assert_eq!((shown[panel].panel_type_index, shown[soffit].panel_type_index), (2, 0));
    // The plan keeps the piece's own name; the card's text names the type.
    assert_eq!(shown[panel].title.as_str(), "10 cm panel");
    assert!(detail(&c).contains("Panel type: Hard board"), "{}", detail(&c));

    // Values typed for the type: 125 Hz octave = (0.57 + 0.64 + 0.84) / 3, shown as typed.
    for (i, text) in [(3, "0.57"), (4, "0,64"), (5, " 0.84 "), (10, "0.5"), (13, "1.09")] {
        assert!(panel_types::enter_panel_type_point(&mut c, ids[1], i, text), "{text}");
    }
    assert!(detail(&c).contains("0.68 @ 125 Hz · 1.09 @ 1 kHz"), "{}", detail(&c));
    let patch = panel_types::build_panel_types(&c.layout, c.panel_type_edit);
    assert_eq!((patch.edit_index, patch.edit_id, patch.edit_name.as_str()), (1, ids[1] as i32, "Hard board"));
    assert_eq!(patch.points.len(), 21);
    let point = |i: usize| (patch.points[i].label.as_str(), patch.points[i].value.as_str(), patch.points[i].required);
    assert_eq!(point(0), ("50 Hz", "", false));
    assert_eq!(point(4), ("125 Hz", "0.64", true));
    assert_eq!(point(10), ("500 Hz", "0.50", true));
    assert_eq!(point(13), ("1 kHz", "1.09", true));
    assert_eq!(point(14), ("1.25 kHz", "", false));
    assert!(patch.summary.contains("125 Hz 0.68") && patch.summary.contains("1 kHz 0.99"), "{}", patch.summary);
    assert_eq!(patch.rows[1].note.as_str(), "Used by 1 piece");
    assert_eq!(patch.rows[0].note.as_str(), "Not used");
    // The absorption line of the card follows the type (0.5 at 500 Hz, not the built-in 0.99).
    assert_ne!(detail(&c).lines().last(), built_in.lines().last());

    // Refused, with nothing changed: not a number, out of range, a required field left blank.
    let before = c.layout.clone();
    for (i, text) in [(4, "abc"), (4, "1.6"), (4, "-0.1"), (4, ""), (21, "0.5")] {
        assert!(!panel_types::enter_panel_type_point(&mut c, ids[1], i, text), "{i} {text:?}");
    }
    assert!(!panel_types::enter_panel_type_point(&mut c, 99, 4, "0.5"), "no such type");
    assert!(!c.layout.rename_panel_type(ids[1], "Panel type") && !c.layout.rename_panel_type(ids[1], " "));
    assert_eq!(c.layout, before);
    // A field that is not required can be cleared again.
    assert!(panel_types::enter_panel_type_point(&mut c, ids[1], 3, ""));
    assert_eq!(c.layout.panel_type(ids[1]).unwrap().alpha[3], None);

    // Typing a size or choosing a thickness leaves the type on the piece and its values alone.
    let typed = c.layout.panel_types.clone();
    assert!(item_ops::apply_panel_thickness(&mut c, panel, 2));
    assert!(selection_actions::apply_position_for_item(&mut c, panel, "0", "250", "5", "90"));
    assert_eq!(c.layout.objects[0].kind, ObjectKind::Panel5);
    assert_eq!((c.layout.objects[0].panel_type, &c.layout.panel_types), (Some(ids[1]), &typed));

    // A copy shows in the editor; deleting the type in use puts the panel back on Built-in, and
    // one undo step brings back the type and its use.
    assert!(panel_types::duplicate_panel_type(&mut c, ids[1]));
    assert_eq!(c.layout.panel_types[2].name, "Hard board copy");
    assert_eq!(c.panel_type_edit, Some(c.layout.panel_types[2].id));
    let prev = c.layout.clone();
    assert!(panel_types::delete_panel_type(&mut c, ids[1]));
    assert!(!panel_types::delete_panel_type(&mut c, ids[1]));
    assert_eq!(c.layout.objects[0].panel_type, None);
    assert_eq!(cards(&c)[panel].panel_type_index, 0);
    assert_eq!(c.panel_type_edit, Some(c.layout.panel_types[1].id), "the editor moves to the next type");
    c.push_undo_step(prev.clone());
    let current = c.layout.clone();
    c.layout = c.undo.undo(current).unwrap();
    assert_eq!(c.layout, prev);
    assert_eq!(c.layout.objects[0].panel_type, Some(ids[1]));
    // The editor shows a type that exists, or none when there is none.
    assert_eq!(panel_types::shown_panel_type(&c.layout, Some(99)), Some(ids[0]));
    assert_eq!(panel_types::build_panel_types(&sample_layout(), Some(1)).edit_index, -1);
}

#[test]
fn a_panel_type_takes_scattering_values_or_an_estimate_from_the_pattern_width() {
    let _units = test_units::imperial();
    let mut c = test_controller(treated_layout());
    assert!(panel_types::add_panel_type(&mut c));
    let id = c.layout.panel_types[0].id;
    let panel = object_item(&c.layout, 0);
    assert!(panel_types::apply_panel_type_for_item(&mut c, panel, 1));
    let shown = |c: &Controller| -> Vec<String> {
        let patch = panel_types::build_panel_types(&c.layout, Some(id));
        assert!(patch.scattering.iter().all(|p| !p.required));
        patch.scattering.iter().map(|p| p.value.to_string()).collect()
    };
    let detail = |c: &Controller| build_selection_card(&c.layout, &c.analysis, Some(panel)).detail;
    assert_eq!(shown(&c), [""; 6]);
    assert!(!detail(&c).contains("Scattering"), "{}", detail(&c));

    assert!(panel_types::enter_panel_type_scattering(&mut c, id, 3, "0,79"));
    assert_eq!(shown(&c), ["", "", "", "0.79", "", ""]);
    assert!(detail(&c).contains("Scattering: built-in @ 500 Hz · 0.79 @ 1 kHz"), "{}", detail(&c));
    let before = c.layout.clone();
    for (band, text) in [(3, "abc"), (3, "1.6"), (3, "-0.1"), (6, "0.5")] {
        assert!(!panel_types::enter_panel_type_scattering(&mut c, id, band, text), "{band} {text:?}");
    }
    assert!(!panel_types::enter_panel_type_scattering(&mut c, 99, 3, "0.5"));
    for text in ["", "wide", "0", "-6 in", "20 ft"] {
        assert!(!panel_types::estimate_panel_type_scattering(&mut c, id, text), "{text:?}");
        assert_eq!(panel_types::pattern_width(text), None, "{text:?}");
    }
    assert_eq!(c.layout, before);

    // 6 is six inches here, as in the Air gap field.
    assert!(panel_types::estimate_panel_type_scattering(&mut c, id, "6"));
    let inches = shown(&c);
    assert!(inches.iter().all(|v| !v.is_empty()), "{inches:?}");
    assert!(panel_types::estimate_panel_type_scattering(&mut c, id, "15.24 cm"));
    assert_eq!(shown(&c), inches);
    assert!(panel_types::enter_panel_type_scattering(&mut c, id, 3, ""));
    assert_eq!(shown(&c)[3], "");
    // With 500 Hz and 1 kHz blank, the note still shows the bands that were typed.
    for b in 0..4 {
        assert!(panel_types::enter_panel_type_scattering(&mut c, id, b, ""));
    }
    assert!(panel_types::enter_panel_type_scattering(&mut c, id, 4, "0.8"));
    assert!(panel_types::enter_panel_type_scattering(&mut c, id, 5, "0.7"));
    assert!(detail(&c).contains("Scattering: 0.80 @ 2 kHz · 0.70 @ 4 kHz"), "{}", detail(&c));
    // Mixing 500 Hz / 1 kHz with other bands keeps every typed band visible.
    assert!(panel_types::enter_panel_type_scattering(&mut c, id, 0, "0.1"));
    assert!(panel_types::enter_panel_type_scattering(&mut c, id, 2, "0.4"));
    assert!(panel_types::enter_panel_type_scattering(&mut c, id, 3, "0.7"));
    assert!(
        detail(&c).contains("Scattering: 0.10 @ 125 Hz · 0.40 @ 500 Hz · 0.70 @ 1 kHz · 0.80 @ 2 kHz · 0.70 @ 4 kHz"),
        "{}",
        detail(&c)
    );
    // PlannerItem flags diffusers separately from absorbers for 2D/3D/Side styling.
    let items = build_items_with_locks(&c.layout, &c.selection, &HashMap::new());
    assert!(items[panel].diffuser && !items[object_item(&c.layout, 1)].diffuser);
}

#[test]
fn deleting_a_panel_type_moves_the_editor_to_one_that_is_left() {
    let mut c = test_controller(treated_layout());
    for _ in 0..3 {
        assert!(panel_types::add_panel_type(&mut c));
    }
    let ids: Vec<u32> = c.layout.panel_types.iter().map(|t| t.id).collect();
    let editor = |c: &Controller| {
        let patch = panel_types::build_panel_types(&c.layout, c.panel_type_edit);
        (patch.edit_index, patch.edit_id, patch.rows.len(), patch.points.len())
    };
    assert_eq!((c.panel_type_edit, editor(&c)), (Some(ids[2]), (2, ids[2] as i32, 3, 21)));

    // The last row: the editor shows the one before it, which is now the last.
    assert!(panel_types::delete_panel_type(&mut c, ids[2]));
    assert_eq!((c.panel_type_edit, editor(&c)), (Some(ids[1]), (1, ids[1] as i32, 2, 21)));
    // A value or a name typed for the deleted type arrives after it has gone: nothing changes.
    let before = c.layout.clone();
    assert!(!panel_types::enter_panel_type_point(&mut c, ids[2], 4, "0.5"));
    assert!(!c.layout.rename_panel_type(ids[2], "Late"));
    assert!(!panel_types::duplicate_panel_type(&mut c, ids[2]));
    assert_eq!((&c.layout, c.panel_type_edit), (&before, Some(ids[1])));

    // The first row, shown or not: the editor shows the one that took its place.
    c.panel_type_edit = Some(ids[0]);
    assert!(panel_types::delete_panel_type(&mut c, ids[0]));
    assert_eq!((c.panel_type_edit, editor(&c)), (Some(ids[1]), (0, ids[1] as i32, 1, 21)));

    // The only type: the editor shows none, and the chooser has the built-in values and the diffuser to add.
    assert!(panel_types::delete_panel_type(&mut c, ids[1]));
    assert_eq!((c.panel_type_edit, editor(&c)), (None, (-1, 0, 0, 0)));
    let patch = panel_types::build_panel_types(&c.layout, c.panel_type_edit);
    assert_eq!(patch.choices.len(), 2);
    // Its entry adds the ready-made diffuser to the piece as one edit, and is then gone.
    let panel = object_item(&c.layout, 0);
    assert!(apply_edit(&mut c, |c| panel_types::apply_panel_type_for_item(c, panel, 1)));
    let t = c.layout.panel_type_of(&c.layout.objects[0]).unwrap();
    assert_eq!((t.label(), t.is_diffuser()), ("Basic diffuser".to_string(), true));
    let choices = panel_types::build_panel_types(&c.layout, None).choices;
    assert_eq!(choices.iter().map(|s| s.as_str()).collect::<Vec<_>>(), ["Built-in", "Basic diffuser"]);
    let current = c.layout.clone();
    c.layout = c.undo.undo(current).unwrap();
    assert!(c.layout.panel_types.is_empty() && c.layout.objects[0].panel_type.is_none());
    assert!(!panel_types::delete_panel_type(&mut c, ids[1]));
}

#[test]
fn a_wall_panel_can_stand_off_its_wall_by_an_air_gap() {
    let _units = test_units::metric();
    let mut lay = sample_layout();
    // A 10 cm panel on the left wall, and a bed.
    lay.objects =
        vec![RoomObject::sized(ObjectKind::Panel10, 0.0, 2.0, 0.10, 0.60), RoomObject::new(ObjectKind::Bed, 3.0, 4.5)];
    let mut c = test_controller(lay);
    let room = c.layout.room;
    let (panel, bed) = (object_item(&c.layout, 0), object_item(&c.layout, 1));
    let cards = |c: &Controller| {
        build_selected_cards(&c.layout, &c.analysis, &SelectionState::default(), true, false, &HashMap::new())
    };
    let gap = |c: &Controller| c.layout.objects[0].air_gap;
    let near = |a: Option<f64>, b: f64| a.is_some_and(|a| (a - b).abs() < 1e-9);
    let shown = cards(&c);
    assert_eq!(shown[panel].air_gap_text.as_str(), "0 cm");
    assert!(shown[panel].air_gap_enabled);
    assert_eq!(shown[panel].air_gap_note.as_str(), "Flush on the wall");
    assert!(shown[bed].air_gap_text.is_empty() && !shown[bed].air_gap_enabled && shown[bed].air_gap_note.is_empty());
    let flush_detail = shown[panel].detail.to_string();
    assert!(flush_detail.contains("Flush against wall") && !flush_detail.contains("Air gap"), "{flush_detail}");

    // Typing what the field shows, or something that is not a length, changes nothing.
    assert!(!selection_actions::apply_air_gap_for_item(&mut c, panel, "0 cm"));
    assert!(!selection_actions::apply_air_gap_for_item(&mut c, panel, "0.00"));
    assert!(!selection_actions::apply_air_gap_for_item(&mut c, panel, "wide"));
    // Only a wall panel has an air gap to set.
    assert!(!selection_actions::apply_air_gap_for_item(&mut c, bed, "0.10"));
    assert_eq!((gap(&c), c.layout.objects[1].air_gap), (None, None));

    // A length with a unit, a sum, metres, and a bare number of centimetres.
    let before = c.layout.clone();
    assert!(selection_actions::apply_air_gap_for_item(&mut c, panel, "10cm"));
    assert!(near(gap(&c), 0.10), "{:?}", gap(&c));
    assert!(selection_actions::apply_air_gap_for_item(&mut c, panel, "10+5"));
    assert!(near(gap(&c), 0.15), "{:?}", gap(&c));
    assert!(selection_actions::apply_air_gap_for_item(&mut c, panel, "0.2 m"));
    assert!(near(gap(&c), 0.20), "{:?}", gap(&c));
    assert!(selection_actions::apply_air_gap_for_item(&mut c, panel, "5"));
    assert!(near(gap(&c), 0.05), "{:?}", gap(&c));
    assert!(selection_actions::apply_air_gap_for_item(&mut c, panel, "4in"));
    assert!(near(gap(&c), 0.1016), "{:?}", gap(&c));
    // Too large: the largest there is. Negative or zero: none, which is not stored as 0.
    assert!(selection_actions::apply_air_gap_for_item(&mut c, panel, "2 m"));
    assert!(near(gap(&c), sph_core::planner::AIR_GAP_MAX_M), "{:?}", gap(&c));
    assert!(selection_actions::apply_air_gap_for_item(&mut c, panel, "-0.5"));
    assert_eq!(gap(&c), None);
    assert_eq!(c.layout, before);
    // Just above the largest, with or without a unit, is the largest too.
    for over in ["31", "35 cm", "0.5 m"] {
        assert!(selection_actions::apply_air_gap_for_item(&mut c, panel, over), "{over}");
        assert!(near(gap(&c), sph_core::planner::AIR_GAP_MAX_M), "{over}: {:?}", gap(&c));
        assert!(selection_actions::apply_air_gap_for_item(&mut c, panel, "0"));
    }
    assert_eq!(c.layout, before);
    // A number alone is centimetres, or inches in imperial, however small it is.
    let read = |text: &str, imperial: bool| units::parse_small_in(text, 0.0, imperial).unwrap();
    for (text, imperial, m) in [
        ("0.3", false, 0.003),
        ("0.5", false, 0.005),
        ("1", false, 0.01),
        ("5", false, 0.05),
        ("30", false, 0.30),
        ("31", false, 0.31),
        ("25 mm", false, 0.025),
        ("0.125", true, 0.003175),
        ("1/8 in", true, 0.003175),
        ("0.5", true, 0.0127),
        ("1", true, 0.0254),
        ("6", true, 0.1524),
        ("10 cm", true, 0.10),
    ] {
        assert!((read(text, imperial) - m).abs() < 1e-9, "{text} {imperial}: {}", read(text, imperial));
    }
    assert!(units::parse_small_in("wide", 0.0, true).is_none());

    // The footprint stays on the wall; the card and the plan show the panel 10 cm off it.
    assert!(selection_actions::apply_air_gap_for_item(&mut c, panel, "10"));
    assert!(near(gap(&c), 0.10), "{:?}", gap(&c));
    assert_eq!((c.layout.objects[0].x, c.layout.objects[0].w), (0.0, 0.10));
    let shown = cards(&c);
    assert_eq!(shown[panel].air_gap_text.as_str(), "10 cm");
    assert_eq!(shown[panel].air_gap_note.as_str(), format!("Front face {} from the wall", units::short(0.20)));
    let item = build_items(&c.layout, None)[panel].clone();
    assert!((item.x - 0.05).abs() < 1e-6 && (item.gap_x - 0.10).abs() < 1e-6 && item.gap_y == 0.0);
    assert!(build_items(&c.layout, None)[bed].gap_x == 0.0);
    // Its text names the gap, and its 125 Hz figure is the one the gap gives it.
    let detail = shown[panel].detail.to_string();
    let mounted = |o: &RoomObject, types: &[sph_core::panel_type::PanelType]| {
        sph_core::mounting::material_gap(o, types, sph_core::mounting::mounting(room, o).gap).unwrap().alpha[0]
    };
    let with_gap = mounted(&c.layout.objects[0], &[]);
    let flush = sph_core::acoustics::object_material(ObjectKind::Panel10).unwrap().alpha[0];
    assert!(with_gap > flush + 0.05, "{with_gap} {flush}");
    assert!(detail.contains(&format!("Air gap of {} behind it", units::short(0.10))), "{detail}");
    assert!(detail.contains("about 33% lower in frequency"), "{detail}");
    assert!(detail.contains("On the wall") && !detail.contains("Flush against wall"), "{detail}");
    assert!(detail.contains(&format!("{with_gap:.2} @ 125 Hz")), "{detail}");
    assert!(flush_detail.contains(&format!("{flush:.2} @ 125 Hz")), "{flush_detail}");
    // A panel with a panel type: the same, on top of the type's values.
    let id = c.layout.add_panel_type("Hard board");
    for point in 0..sph_core::panel_type::PANEL_TYPE_HZ.len() {
        assert!(c.layout.set_panel_type_point(id, point, Some(0.30 + 0.03 * point as f64)));
    }
    assert!(c.layout.set_object_panel_type(0, Some(id)));
    let typed_gap = mounted(&c.layout.objects[0], &c.layout.panel_types);
    let typed_flush = c.layout.panel_types[0].octave_alpha_typed().unwrap();
    assert!(typed_gap > typed_flush[0] + 0.01, "{typed_gap} {typed_flush:?}");
    let detail = cards(&c)[panel].detail.to_string();
    assert!(detail.contains("Panel type: Hard board") && detail.contains("Air gap of"), "{detail}");
    // With a gap the thickness is more than a place: the note says so, and only then.
    assert!(detail.contains("only place it, and the thickness sets what the air gap does)"), "{detail}");
    assert!(detail.contains(&format!("{typed_gap:.2} @ 125 Hz · {:.2} @ 1 kHz", typed_flush[3])), "{detail}");
    assert!(c.layout.set_object_panel_type(0, None));

    // A gap that is not a whole centimetre is written in the notes as its field writes it.
    let ten = c.layout.clone();
    assert!(selection_actions::apply_air_gap_for_item(&mut c, panel, "2.5"));
    let shown = cards(&c);
    assert_eq!(shown[panel].air_gap_text.as_str(), "2.5 cm");
    assert_eq!(shown[panel].air_gap_note.as_str(), "Front face 12.5 cm from the wall");
    assert!(shown[panel].detail.contains("Air gap of 2.5 cm behind it"), "{}", shown[panel].detail);
    assert!(c.layout.set_object_panel_type(0, Some(id)));
    assert!(cards(&c)[panel].detail.contains("Air gap of 2.5 cm behind it"));
    c.layout = ten;
    assert!(!cards(&c)[panel].detail.contains("the thickness sets"));

    // One undo step takes the gap away again.
    let prev = c.layout.clone();
    assert!(selection_actions::apply_air_gap_for_item(&mut c, panel, "0"));
    c.push_undo_step(prev.clone());
    let current = c.layout.clone();
    c.layout = c.undo.undo(current).unwrap();
    assert!(near(gap(&c), 0.10));

    // Turned end-on to the wall it stands free: the gap stays set but has no effect, and the
    // field cannot be edited.
    assert!(selection_actions::apply_rotate_for_item(&mut c, panel));
    assert!(near(gap(&c), 0.10));
    assert!(sph_core::mounting::backing_wall(room, &c.layout.objects[0]).is_none());
    let shown = cards(&c);
    assert!(!shown[panel].air_gap_enabled);
    assert_eq!(shown[panel].air_gap_text.as_str(), "10 cm");
    assert_eq!(shown[panel].air_gap_note.as_str(), "Not on a wall");
    assert!(!shown[panel].detail.contains("Air gap"), "{}", shown[panel].detail);
    assert!(!selection_actions::apply_air_gap_for_item(&mut c, panel, "0.20"));
    let item = build_items(&c.layout, None)[panel].clone();
    assert!(item.gap_x == 0.0 && item.gap_y == 0.0);
    // Turned back and against the wall, the gap is in effect again.
    assert!(selection_actions::apply_rotate_for_item(&mut c, panel));
    c.layout.objects[0].x = 0.0;
    assert!(cards(&c)[panel].air_gap_enabled);
    assert!((build_items(&c.layout, None)[panel].gap_x - 0.10).abs() < 1e-6);

    // On the back wall the panel is drawn towards the front; in a room with no space for the
    // whole gap, as far as there is.
    c.layout.objects[0] =
        RoomObject { air_gap: Some(0.25), ..RoomObject::sized(ObjectKind::Panel5, 1.0, 5.95, 1.20, 0.05) };
    let item = build_items(&c.layout, None)[panel].clone();
    assert!(item.gap_x == 0.0 && (item.gap_y + 0.25).abs() < 1e-6, "{}", item.gap_y);
    let limit = sph_core::mounting::air_gap_limit(room, &c.layout.objects[0]);
    assert!((limit - sph_core::planner::AIR_GAP_MAX_M).abs() < 1e-9);
    assert!(selection_actions::apply_air_gap_for_item(&mut c, panel, "40cm"));
    assert!(near(gap(&c), limit));
}

/// One step of a drag of item `idx` on the plan, as the canvas does it: the pointer asks for the
/// item to be drawn with its centre at `(x, y)`, the whole of it inside the room; returns where
/// it is then drawn.
fn drag_drawn_to(lay: &mut Layout, idx: usize, x: f32, y: f32) -> (f32, f32) {
    let it = build_items(lay, None)[idx].clone();
    let (room_w, room_l) = (lay.room.width as f32, lay.room.length as f32);
    let x = x.clamp(it.width / 2.0, (room_w - it.width / 2.0).max(it.width / 2.0));
    let y = y.clamp(it.depth / 2.0, (room_l - it.depth / 2.0).max(it.depth / 2.0));
    let (px, py) = drag_place_for_drawn(lay, idx, x as f64, y as f64);
    apply_item_move(lay, idx, px as f32 as f64, py as f32 as f64, false);
    let it = build_items(lay, None)[idx].clone();
    (it.x + it.gap_x, it.y + it.gap_y)
}

#[test]
fn a_panel_with_an_air_gap_stays_under_the_pointer_while_it_is_dragged() {
    const IN: f32 = 0.0254;
    let run = |gap: f32, step: f32| {
        let mut lay = sample_layout();
        let room = lay.room;
        let (w, l) = (room.width as f32, room.length as f32);
        let (t, len) = (0.10_f32, 0.60_f32);
        for wall in [Wall::Left, Wall::Right, Wall::Front, Wall::Back] {
            // The centre of a panel standing `off` in front of the wall.
            let centre = |off: f32, along: f32| match wall {
                Wall::Left => (off + t / 2.0, along),
                Wall::Right => (w - off - t / 2.0, along),
                Wall::Front => (along, off + t / 2.0),
                Wall::Back => (along, l - off - t / 2.0),
            };
            let side = matches!(wall, Wall::Left | Wall::Right);
            let (cx, cy) = centre(0.0, 2.0);
            let (pw, pd) = if side { (t, len) } else { (len, t) };
            let panel = RoomObject::sized(
                ObjectKind::Panel10,
                (cx - pw / 2.0) as f64,
                (cy - pd / 2.0) as f64,
                pw as f64,
                pd as f64,
            );
            lay.objects = vec![RoomObject { air_gap: Some(gap as f64), ..panel }];
            let idx = object_item(&lay, 0);
            let backing = |lay: &Layout| sph_core::mounting::backing_wall(room, &lay.objects[0]);
            let close = |a: (f32, f32), b: (f32, f32)| (a.0 - b.0).abs() < 2e-6 && (a.1 - b.1).abs() < 2e-6;
            let dist = |a: (f32, f32), b: (f32, f32)| (a.0 - b.0).abs().max((a.1 - b.1).abs());
            assert_eq!(backing(&lay), Some(wall));

            // Pressed where it is drawn, the gap off the wall, and slid along the wall: it is
            // drawn under the pointer, and stays mounted with its footprint on the wall.
            for along in [2.0, 2.4, 1.1, 3.0] {
                let at = drag_drawn_to(&mut lay, idx, centre(gap, along).0, centre(gap, along).1);
                assert!(close(at, centre(gap, along)), "{wall:?} {along}: {at:?}");
                assert_eq!(backing(&lay), Some(wall));
                let foot = lay.objects[0].centre();
                assert!(close((foot.0 as f32, foot.1 as f32), centre(0.0, along)), "{wall:?} {along}: {foot:?}");
            }
            // Pulled 5 cm further into the room it follows the pointer and stands free there.
            let at = drag_drawn_to(&mut lay, idx, centre(gap + 0.05, 3.0).0, centre(gap + 0.05, 3.0).1);
            assert!(close(at, centre(gap + 0.05, 3.0)), "{wall:?}: {at:?}");
            assert_eq!(backing(&lay), None);
            let foot = lay.objects[0].centre();
            assert!(close((foot.0 as f32, foot.1 as f32), at), "{wall:?}: {foot:?}");

            // Out into the room and back against the wall in small steps: it is drawn under the
            // pointer all the way to where it is the gap off the wall, stays there while the
            // pointer goes on to the wall, and never moves further than the pointer does.
            let steps = (0.5 / step) as usize;
            let offs = (0..=steps).map(|i| i as f32 * step);
            let mut last = drag_drawn_to(&mut lay, idx, centre(0.0, 3.0).0, centre(0.0, 3.0).1);
            assert!(close(last, centre(gap, 3.0)), "{wall:?}: {last:?}");
            for off in offs.clone().chain(offs.rev()) {
                let at = drag_drawn_to(&mut lay, idx, centre(off, 3.0).0, centre(off, 3.0).1);
                assert!(close(at, centre(off.max(gap), 3.0)), "{wall:?} {off}: {at:?}");
                assert!(dist(at, last) <= step + 2e-6, "{wall:?} {off}: from {last:?} to {at:?}");
                last = at;
            }
            assert_eq!(backing(&lay), Some(wall));
            let foot = lay.objects[0].centre();
            assert!(close((foot.0 as f32, foot.1 as f32), centre(0.0, 3.0)), "{wall:?}: {foot:?}");
        }
        // The seat, a speaker, and a panel without a gap go where the pointer asks.
        lay.objects[0].air_gap = None;
        for idx in [0, 1, object_item(&lay, 0)] {
            assert_eq!(drag_place_for_drawn(&lay, idx, 1.3, 0.07), (1.3, 0.07));
        }
        assert_eq!(drag_place_for_drawn(&lay, item_count(&lay), 1.3, 0.07), (1.3, 0.07));
    };
    {
        let _units = test_units::metric();
        run(0.10, 0.002);
    }
    // A gap of 3 inches, the pointer moving an eighth of an inch at a time.
    let _units = test_units::imperial();
    run(3.0 * IN, IN / 8.0);
}

#[test]
fn files_saved_without_an_air_gap_load_and_save_unchanged() {
    // What a version without the air gap wrote: no such text anywhere in it.
    let saved = SavedPlanner { layout: treated_layout(), ..SavedPlanner::default() };
    let old_json = serde_json::to_string_pretty(&saved).unwrap();
    assert!(!old_json.contains("air_gap"), "{old_json}");
    let mut back: SavedPlanner = serde_json::from_str(&old_json).unwrap();
    back.sanitize();
    assert!(back.layout.objects.iter().all(|o| o.air_gap.is_none()));
    assert_eq!(back.layout.objects, saved.layout.objects);
    // Once read, it is written back and read again without a change.
    let json = serde_json::to_string_pretty(&back).unwrap();
    assert!(!json.contains("air_gap"));
    let mut again: SavedPlanner = serde_json::from_str(&json).unwrap();
    again.sanitize();
    assert_eq!(again, back);
    assert_eq!(serde_json::to_string_pretty(&again).unwrap(), json);
    let file = serde_json::to_string_pretty(&LayoutFile::new(back.layout.clone())).unwrap();
    assert!(!file.contains("air_gap"));
    assert_eq!(LayoutFile::parse(&file).unwrap(), back.layout);

    // A gap is saved with its panel, in planner.json and in an exported room file.
    let mut lay = treated_layout();
    lay.objects[0].air_gap = Some(0.10);
    let saved = SavedPlanner { layout: lay.clone(), ..SavedPlanner::default() };
    let json = serde_json::to_string_pretty(&saved).unwrap();
    assert!(json.contains("\"air_gap\": 0.1"), "{json}");
    let mut back: SavedPlanner = serde_json::from_str(&json).unwrap();
    back.sanitize();
    assert_eq!(back.layout.objects, lay.objects);
    assert_eq!(back.layout.objects[0].air_gap, Some(0.10));
    assert_eq!(back.layout.objects[1].air_gap, None);
    let json = serde_json::to_string_pretty(&back).unwrap();
    let file = serde_json::to_string_pretty(&LayoutFile::new(lay.clone())).unwrap();
    assert_eq!(LayoutFile::parse(&file).unwrap().objects[0].air_gap, Some(0.10));

    // A gap out of its range in a file is brought into it on loading; none or less is no gap.
    for (written, read) in
        [("0.9", Some(sph_core::planner::AIR_GAP_MAX_M)), ("-0.2", None), ("0.0", None), ("null", None)]
    {
        let edited = json.replace("\"air_gap\": 0.1", &format!("\"air_gap\": {written}"));
        let mut back: SavedPlanner = serde_json::from_str(&edited).unwrap();
        back.sanitize();
        assert_eq!(back.layout.objects[0].air_gap, read, "{written}");
    }
}
